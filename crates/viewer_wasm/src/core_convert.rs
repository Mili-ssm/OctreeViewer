//! Browser converter over the shared `viewer_convert_core` serial path: the same planner and block
//! writer as the native CLI, with a Blob as input and two OPFS sync access handles as output.
//! Spools live in the hybrid store (JS RAM segments plus OPFS spill zones). Everything runs in one synchronous call inside a dedicated worker; cancelling means the host
//! terminates the worker and deletes the partial files.
use std::{cell::RefCell, io, rc::Rc};

use viewer_convert_core::{
    ByteSource, ConversionProgress, ConversionStage, ConvertError, ConvertOptions, HybridConfig,
    HybridSpoolStore, HybridStats, JobId, LasFactory, NoClock, SerialOutput, SpoolEstimate, Step,
    StepWindow, SteppedConversion, convert_serial, estimate_spools, inspect_source,
    validate_output_serial,
};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::Blob;

use crate::browser_io::BrowserBlobReader;
use crate::opfs::{OpfsReader, OpfsWriter};
use crate::spool_host::{JsPageTier, JsRamTier, SpoolHost};

/// Opens a fresh cached reader per call; `las::Reader` needs `Send + Sync`, which `JsValue` holds
/// on wasm32 without atomics (the same assumption `WasmLasOctConverter` makes).
struct BlobBytes {
    blob: Blob,
}

impl ByteSource for BlobBytes {
    type Reader = BrowserBlobReader;

    fn open(&self) -> Result<Self::Reader, ConvertError> {
        BrowserBlobReader::new(self.blob.clone(), false)
            .map_err(|error| io::Error::other(format!("{error:?}")).into())
    }

    fn len(&self) -> u64 {
        self.blob.size() as u64
    }
}

fn number(options: &JsValue, key: &str) -> Result<Option<f64>, JsValue> {
    if options.is_undefined() || options.is_null() {
        return Ok(None);
    }
    let value = js_sys::Reflect::get(options, &JsValue::from_str(key))?;
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    value
        .as_f64()
        .filter(|value| {
            value.is_finite() && *value >= 0.0 && (key == "maxError" || value.fract() == 0.0)
        })
        .map(Some)
        .ok_or_else(|| JsValue::from_str(&format!("option {key} must be a non-negative number")))
}

/// The browser keeps its own cap on `spatialWorkers`, below the core's: every worker holds its own
/// spools in a tab's memory (3.44 GiB of PSS with one, in M3b). The error is the core's text for 8.
const MAX_BROWSER_SPATIAL_WORKERS: usize = 8;

fn browser_spatial_workers(workers: usize) -> Result<usize, String> {
    if !(1..=MAX_BROWSER_SPATIAL_WORKERS).contains(&workers) {
        return Err(format!(
            "spatial worker count must be between 1 and {MAX_BROWSER_SPATIAL_WORKERS}, got {workers}"
        ));
    }
    Ok(workers)
}

/// Options V8 fixes: passing any of them is an error, never ignored.
const REMOVED_OPTIONS: [&str; 5] = [
    "formatVersion",
    "rowOrder",
    "pointsPerBlock",
    "spatialDivisions",
    "attrCodec",
];

/// Builds the options from a JS object; absent keys keep the CLI defaults (R2). Keys: `maxError`,
/// `maxMemoryMiB` and `spatialWorkers`. `formatVersion`, `rowOrder`, `pointsPerBlock` and
/// `spatialDivisions` are refused: V8 is the only format and fixes them.
fn parse_options(options: &JsValue) -> Result<ConvertOptions, JsValue> {
    let defaults = ConvertOptions::default();
    let invalid = |error: ConvertError| JsValue::from_str(&error.to_string());
    if !options.is_undefined() && !options.is_null() {
        for key in REMOVED_OPTIONS {
            let value = js_sys::Reflect::get(options, &key.into())?;
            if value.is_undefined() {
                continue;
            }
            return Err(JsValue::from_str(&match key {
                "attrCodec" => "option attrCodec was removed (ADR 0060): attribute payloads are stored with LZ4 only".to_owned(),
                _ => format!("option {key} was removed: V8 is the only format and fixes it"),
            }));
        }
    }
    let max_error = number(options, "maxError")?.unwrap_or(defaults.max_quantization_error());
    let memory = number(options, "maxMemoryMiB")?
        .map(|mib| (mib as u64).checked_mul(1024 * 1024))
        .map_or(Ok(defaults.max_memory_budget_bytes()), |bytes| {
            bytes.ok_or_else(|| JsValue::from_str("option maxMemoryMiB overflows bytes"))
        })?;
    let mut converted = ConvertOptions::with_memory_budget(max_error, memory).map_err(invalid)?;
    if let Some(workers) = number(options, "spatialWorkers")? {
        converted = converted
            .with_spatial_workers(
                browser_spatial_workers(workers as usize)
                    .map_err(|text| JsValue::from_str(&text))?,
            )
            .map_err(invalid)?;
    }
    Ok(converted)
}

/// Reads a JS number that must be a whole number in `0..=max`; anything else is a thrown error.
fn whole_number(name: &str, value: f64, max: u64) -> Result<u64, JsValue> {
    if value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value <= max as f64 {
        return Ok(value as u64);
    }
    Err(JsValue::from_str(&format!(
        "{name} must be a whole number between 0 and {max}"
    )))
}

fn job_id(epoch: f64, index: f64) -> Result<JobId, JsValue> {
    Ok(JobId {
        epoch: whole_number("epoch", epoch, u32::MAX.into())? as u32,
        index: whole_number("index", index, u32::MAX.into())? as u32,
    })
}

/// Largest integer a JS number holds exactly.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Current size of this instance's linear memory in bytes.
pub(crate) fn memory_bytes() -> f64 {
    wasm_bindgen::memory()
        .unchecked_into::<js_sys::WebAssembly::Memory>()
        .buffer()
        .unchecked_into::<js_sys::ArrayBuffer>()
        .byte_length()
        .into()
}

/// What a throwing progress callback threw, kept for the call that fails because of it.
type Thrown = Rc<RefCell<Option<JsValue>>>;

/// Turns progress events into calls of the host callback `{ stage, processedPoints, totalPoints }`;
/// the callback may return `false` to stop the conversion. A callback that throws also stops it:
/// the exception is kept in `thrown` for [`WasmCoreConverter::failure`].
fn progress_reporter(
    callback: Option<js_sys::Function>,
    thrown: Thrown,
) -> impl FnMut(ConversionProgress) -> bool {
    move |progress| {
        let Some(callback) = &callback else {
            return true;
        };
        let event = js_sys::Object::new();
        let fields = [
            ("stage", JsValue::from_str(stage_name(progress.stage))),
            (
                "processedPoints",
                JsValue::from_f64(progress.points_processed as f64),
            ),
            (
                "totalPoints",
                JsValue::from_f64(progress.total_points as f64),
            ),
        ];
        for (key, value) in fields {
            let _ = js_sys::Reflect::set(&event, &JsValue::from_str(key), &value);
        }
        match callback.call1(&JsValue::NULL, &event) {
            Ok(keep) => keep != JsValue::FALSE,
            Err(exception) => {
                thrown.borrow_mut().get_or_insert(exception);
                false
            }
        }
    }
}

type Stepped = SteppedConversion<HybridSpoolStore<JsRamTier, JsPageTier>, OpfsWriter>;

fn new_store(
    host: &SpoolHost,
    budget: u64,
) -> Result<HybridSpoolStore<JsRamTier, JsPageTier>, JsValue> {
    let host: &JsValue = host.as_ref();
    HybridSpoolStore::new(
        JsRamTier(host.clone().unchecked_into()),
        JsPageTier(host.clone().unchecked_into()),
        HybridConfig::web(budget),
        false,
    )
    .map_err(|error| conversion_error("spool setup failed", &error))
}

/// Converts a LAS/LAZ Blob into the `.oct` / `.octattrs` pair behind two OPFS sync access handles.
#[wasm_bindgen]
pub struct WasmCoreConverter {
    input: Blob,
    geometry: JsValue,
    attributes: JsValue,
    options: ConvertOptions,
    spool_budget: u64,
    on_progress: Option<js_sys::Function>,
    /// The exception `on_progress` threw, until the failing call reports it.
    thrown: Thrown,
    spool_host: SpoolHost,
    epoch: u32,
    /// The conversion of the stepped API, between `plan()` and `finish()`.
    stepped: Option<Stepped>,
    /// What this converter was used for: it runs `convert()` or the stepped path, once.
    run: Run,
}

/// The first call that claimed a converter; it never goes back to `Unused`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Unused,
    Converted,
    Planned,
    /// `plan()` threw: the conversion does not exist.
    PlanFailed,
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen exports receive JS handles and owned strings by value"
)]
#[wasm_bindgen]
impl WasmCoreConverter {
    /// `options` is a plain object (see `parse_options`) plus `spoolBudgetBytes`, the RAM the
    /// spools may retain before spilling to the zones of `spool_host`. `on_progress` receives
    /// `{ stage, processedPoints, totalPoints }` and may return `false` to stop the conversion.
    #[wasm_bindgen(constructor)]
    pub fn new(
        input: Blob,
        geometry_handle: JsValue,
        attributes_handle: JsValue,
        options: JsValue,
        on_progress: Option<js_sys::Function>,
        spool_host: SpoolHost,
    ) -> Result<WasmCoreConverter, JsValue> {
        Ok(Self {
            options: parse_options(&options)?,
            spool_budget: spool_budget(&options)?,
            spool_host,
            input,
            geometry: geometry_handle,
            attributes: attributes_handle,
            on_progress,
            thrown: Thrown::default(),
            epoch: epoch(&options)?,
            stepped: None,
            run: Run::Unused,
        })
    }

    /// Reads the LAS/LAZ header of `input` and returns the spool estimate for `options` as
    /// `{ sourceSpoolBytes, livePeakBytes, nodes, spilledPeakBytes, zones, outputBytes,
    /// ramOnlyBytes }`, so the host can open `zones` spill zones before converting.
    pub fn estimate(input: Blob, options: JsValue) -> Result<JsValue, JsValue> {
        let parsed = parse_options(&options)?;
        let budget = spool_budget(&options)?;
        let factory = LasFactory::new(BlobBytes { blob: input });
        let source = inspect_source(&factory)
            .map_err(|error| conversion_error("reading the source header failed", &error))?;
        let estimate = estimate_spools(&source, parsed, HybridConfig::web(budget))
            .map_err(|error| conversion_error("spool estimate failed", &error))?;
        estimate_object(estimate)
    }

    /// Converts, flushes and validates by reading the handles back. Returns
    /// `{ pointCount, blockCount, spool }` (point count as a string: it may exceed 2^53; `spool`
    /// holds the `HybridStats` counters). A full output or spill zone throws an `Error` named
    /// `QuotaExceededError`.
    pub fn convert(&mut self) -> Result<JsValue, JsValue> {
        if self.run != Run::Unused {
            return Err(JsValue::from_str(
                "convert() needs a converter that was not used before",
            ));
        }
        self.run = Run::Converted;
        let mut report = self.reporter();
        let factory = self.factory();
        let store = new_store(&self.spool_host, self.spool_budget)?;
        let output = convert_serial(
            &factory,
            &store,
            &NoClock,
            self.options,
            OpfsWriter::new(self.geometry.clone())?,
            OpfsWriter::new(self.attributes.clone())?,
            &mut report,
        )
        .map_err(|error| self.failure("conversion failed", &error))?;
        self.publish(output, store.stats(), &mut report)
    }

    /// Plans the conversion and keeps it for the stepped calls below (the block pool of ADR 0063).
    /// Throws if the converter was used before, by `plan()` or `convert()`.
    pub fn plan(&mut self) -> Result<(), JsValue> {
        if self.run != Run::Unused {
            return Err(JsValue::from_str(
                "plan() needs a converter that was not used before",
            ));
        }
        self.run = Run::PlanFailed;
        let conversion = self.plan_conversion()?;
        self.stepped = Some(conversion);
        self.run = Run::Planned;
        Ok(())
    }

    /// The bytes a `WasmBlockWorker` is built from; an owned copy, so it can be transferred.
    #[wasm_bindgen(js_name = workerContext)]
    pub fn worker_context(&mut self) -> Result<js_sys::Uint8Array, JsValue> {
        let mut bytes = Vec::new();
        self.live()?
            .worker_context(&mut bytes)
            .map_err(|error| conversion_error("worker context failed", &error))?;
        Ok(js_sys::Uint8Array::from(bytes.as_slice()))
    }

    /// The next block to prepare: `{ kind: "job", epoch, index, bytes }`, `{ kind: "wait" }` while
    /// results must come back first, or `{ kind: "done" }`. At most `maxInFlight` jobs and about
    /// `maxBytes` of them are out at once.
    #[wasm_bindgen(js_name = nextJob)]
    pub fn next_job(&mut self, max_in_flight: f64, max_bytes: f64) -> Result<JsValue, JsValue> {
        let window = StepWindow {
            max_in_flight: whole_number("maxInFlight", max_in_flight, u32::MAX.into())? as u32,
            max_bytes: whole_number("maxBytes", max_bytes, MAX_SAFE_INTEGER)?,
        };
        let mut bytes = Vec::new();
        let step = self
            .live()?
            .next_job(window, &mut bytes)
            .map_err(|error| conversion_error("next job failed", &error))?;
        let object = js_sys::Object::new();
        let set = |key: &str, value: JsValue| js_sys::Reflect::set(&object, &key.into(), &value);
        match step {
            Step::Job(id) => {
                set("kind", "job".into())?;
                set("epoch", id.epoch.into())?;
                set("index", id.index.into())?;
                set("bytes", js_sys::Uint8Array::from(bytes.as_slice()).into())?;
            }
            Step::Wait => {
                set("kind", "wait".into())?;
            }
            Step::Done => {
                set("kind", "done".into())?;
            }
        }
        Ok(object.into())
    }

    /// The only result `applyResult` accepts now, `{ epoch, index }`, or `undefined`.
    pub fn cursor(&mut self) -> Result<JsValue, JsValue> {
        let Some(id) = self.live()?.cursor() else {
            return Ok(JsValue::UNDEFINED);
        };
        let object = js_sys::Object::new();
        js_sys::Reflect::set(&object, &"epoch".into(), &id.epoch.into())?;
        js_sys::Reflect::set(&object, &"index".into(), &id.index.into())?;
        Ok(object.into())
    }

    /// Writes the block of job `(epoch, index)` from the bytes a worker prepared. It must be the
    /// job `cursor()` names; any error ends the conversion.
    #[wasm_bindgen(js_name = applyResult)]
    pub fn apply_result(&mut self, epoch: f64, index: f64, bytes: &[u8]) -> Result<(), JsValue> {
        let id = job_id(epoch, index)?;
        let mut report = self.reporter();
        self.live()?
            .apply_result(id, bytes, &mut report)
            .map_err(|error| self.failure("applying a block failed", &error))
    }

    /// Prepares and writes the next block on this instance: `"job"`, or `"done"` after the last.
    #[wasm_bindgen(js_name = stepInline)]
    pub fn step_inline(&mut self) -> Result<String, JsValue> {
        let mut report = self.reporter();
        match self
            .live()?
            .step_inline(&mut report)
            .map_err(|error| self.failure("conversion failed", &error))?
        {
            Step::Job(_) => Ok("job".to_owned()),
            Step::Done => Ok("done".to_owned()),
            Step::Wait => Err(JsValue::from_str("stepInline cannot wait for results")),
        }
    }

    /// A worker failed on job `(epoch, index)`: the conversion is dead and `finish` throws.
    pub fn fail(&mut self, epoch: f64, index: f64) -> Result<(), JsValue> {
        let id = job_id(epoch, index)?;
        self.live()?
            .fail(id)
            .map_err(|error| conversion_error("worker failure rejected", &error))
    }

    /// Flushes and validates the output like `convert()` and returns its summary. Consumes the
    /// conversion: every later stepped call throws.
    pub fn finish(&mut self) -> Result<JsValue, JsValue> {
        let conversion = self.live()?;
        let stats = conversion.store().stats();
        let conversion = self
            .stepped
            .take()
            .ok_or_else(|| JsValue::from_str("the conversion is finished"))?;
        let output = conversion
            .finish()
            .map_err(|error| self.failure("conversion failed", &error))?;
        let mut report = self.reporter();
        self.publish(output, stats, &mut report)
    }

    /// Current size of this instance's wasm memory in bytes.
    #[wasm_bindgen(js_name = memoryBytes)]
    pub fn memory_bytes(&self) -> f64 {
        memory_bytes()
    }
}

impl WasmCoreConverter {
    fn reporter(&self) -> impl FnMut(ConversionProgress) -> bool + use<> {
        progress_reporter(self.on_progress.clone(), self.thrown.clone())
    }

    /// The error a failed core call throws: the exception `on_progress` threw when that is what
    /// stopped the conversion (so it is never reported as a plain cancellation), else
    /// [`conversion_error`].
    fn failure(&self, context: &str, error: &ConvertError) -> JsValue {
        let Some(exception) = self.thrown.borrow_mut().take() else {
            return conversion_error(context, error);
        };
        let original = exception
            .dyn_ref::<js_sys::Error>()
            .map(|error| String::from(error.message()))
            .or_else(|| exception.as_string())
            .unwrap_or_else(|| format!("{exception:?}"));
        js_sys::Error::new(&format!("onProgress threw: {original}")).into()
    }

    fn factory(&self) -> LasFactory<BlobBytes> {
        LasFactory::new(BlobBytes {
            blob: self.input.clone(),
        })
    }

    fn plan_conversion(&self) -> Result<Stepped, JsValue> {
        let mut report = self.reporter();
        let store = new_store(&self.spool_host, self.spool_budget)?;
        SteppedConversion::plan(
            &self.factory(),
            store,
            &NoClock,
            self.options,
            OpfsWriter::new(self.geometry.clone())?,
            OpfsWriter::new(self.attributes.clone())?,
            self.epoch,
            &mut report,
        )
        .map_err(|error| self.failure("conversion failed", &error))
    }

    fn live(&mut self) -> Result<&mut Stepped, JsValue> {
        let message = match self.run {
            Run::Unused => "plan() has not been called",
            Run::Converted => "this converter ran convert(), not the stepped path",
            Run::Planned => "the conversion is finished",
            Run::PlanFailed => "plan() failed: there is no conversion",
        };
        self.stepped
            .as_mut()
            .ok_or_else(|| JsValue::from_str(message))
    }

    /// Flushes the written pair, validates it by reading the handles back and builds the summary
    /// of `convert()` and `finish()`.
    fn publish(
        &self,
        output: SerialOutput<OpfsWriter>,
        stats: HybridStats,
        report: &mut dyn FnMut(ConversionProgress) -> bool,
    ) -> Result<JsValue, JsValue> {
        let (mut geometry, mut attributes) = (output.geometry, output.attributes);
        std::io::Write::flush(&mut geometry)
            .and_then(|()| std::io::Write::flush(&mut attributes))
            .map_err(|error| conversion_error("flushing output", &ConvertError::Io(error)))?;
        validate_output_serial(
            OpfsReader::new(self.geometry.clone()),
            OpfsReader::new(self.attributes.clone()),
            &output.plan,
            report,
        )
        .map_err(|error| self.failure("output validation failed", &error))?;
        let result = js_sys::Object::new();
        js_sys::Reflect::set(
            &result,
            &"pointCount".into(),
            &JsValue::from_str(&output.plan.point_count.to_string()),
        )?;
        js_sys::Reflect::set(
            &result,
            &"blockCount".into(),
            &JsValue::from_f64(output.plan.block_count as f64),
        )?;
        js_sys::Reflect::set(&result, &"spool".into(), &stats_object(stats)?)?;
        Ok(result.into())
    }
}

/// The `epoch` option: the number that tags this conversion's jobs (default 0).
fn epoch(options: &JsValue) -> Result<u32, JsValue> {
    let Some(value) = number(options, "epoch")? else {
        return Ok(0);
    };
    Ok(whole_number("option epoch", value, u32::MAX.into())? as u32)
}

/// Spool RAM retained before spilling when the host gives no `spoolBudgetBytes`.
const DEFAULT_SPOOL_BUDGET_BYTES: u64 = 2 << 30;

fn spool_budget(options: &JsValue) -> Result<u64, JsValue> {
    Ok(number(options, "spoolBudgetBytes")?
        .map_or(DEFAULT_SPOOL_BUDGET_BYTES, |bytes| bytes as u64))
}

fn estimate_object(estimate: SpoolEstimate) -> Result<JsValue, JsValue> {
    let object = js_sys::Object::new();
    let fields = [
        ("sourceSpoolBytes", estimate.source_spool_bytes as f64),
        ("livePeakBytes", estimate.live_peak_bytes as f64),
        ("nodes", estimate.nodes as f64),
        ("spilledPeakBytes", estimate.spilled_peak_bytes as f64),
        ("zones", f64::from(estimate.zones)),
        ("outputBytes", estimate.output_bytes as f64),
        ("ramOnlyBytes", estimate.ram_only_bytes as f64),
    ];
    for (key, value) in fields {
        js_sys::Reflect::set(&object, &key.into(), &JsValue::from_f64(value))?;
    }
    Ok(object.into())
}

/// Out-of-space errors are thrown as `QuotaExceededError`, like the browser's own, so the host can
/// tell a full disk from a bug. The `io::Error` may sit under a format or spool error.
fn conversion_error(context: &str, error: &ConvertError) -> JsValue {
    let message = format!("{context}: {error}");
    let is_full = |io: &io::Error| io.kind() == io::ErrorKind::StorageFull;
    // `transparent` variants forward `source()`, so `Io` is matched before walking the chain.
    let mut full = matches!(error, ConvertError::Io(io) if is_full(io));
    let mut cause = std::error::Error::source(error);
    while let Some(current) = cause {
        full |= current.downcast_ref::<io::Error>().is_some_and(is_full);
        cause = current.source();
    }
    if full {
        let thrown = js_sys::Error::new(&message);
        thrown.set_name("QuotaExceededError");
        return thrown.into();
    }
    JsValue::from_str(&message)
}

fn stats_object(stats: HybridStats) -> Result<JsValue, JsValue> {
    let object = js_sys::Object::new();
    let fields = [
        ("livePayloadBytes", stats.live_payload_bytes as f64),
        ("ramRetainedBytes", stats.ram_retained_bytes as f64),
        ("ramPeakBytes", stats.ram_peak_bytes as f64),
        ("overBudgetPeakBytes", stats.over_budget_peak_bytes as f64),
        ("spilledBytes", stats.spilled_bytes as f64),
        ("spilledSpools", stats.spilled_spools as f64),
        ("pageReadBytes", stats.page_read_bytes as f64),
        ("pagesInUse", f64::from(stats.pages_in_use)),
        ("pagesPeak", f64::from(stats.pages_peak)),
        ("zonesReleased", f64::from(stats.zones_released)),
    ];
    for (key, value) in fields {
        js_sys::Reflect::set(&object, &key.into(), &JsValue::from_f64(value))?;
    }
    Ok(object.into())
}

fn stage_name(stage: ConversionStage) -> &'static str {
    match stage {
        ConversionStage::InspectingInput => "inspecting",
        ConversionStage::PlanningMetadata => "planning-metadata",
        ConversionStage::PlanningSpatialIndex => "planning",
        ConversionStage::BuildingSpatialHierarchy => "hierarchy",
        ConversionStage::ReadingAndWritingBlocks => "writing",
        ConversionStage::ValidatingOutput => "validating",
        ConversionStage::PublishingOutput => "publishing",
        ConversionStage::Complete => "complete",
    }
}

#[cfg(test)]
#[path = "core_convert_tests.rs"]
mod tests;
