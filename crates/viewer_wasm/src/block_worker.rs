//! The block-pool worker of ADR 0063: a second wasm instance that holds only the context of a
//! conversion and turns job bytes into prepared-block bytes. It never opens OPFS or a spool.
use viewer_convert_core::{BlockWorker, ConvertError};
use wasm_bindgen::prelude::*;

use crate::core_convert::memory_bytes;

fn thrown(context: &str, error: &ConvertError) -> JsValue {
    JsValue::from_str(&format!("{context}: {error}"))
}

#[wasm_bindgen]
pub struct WasmBlockWorker {
    worker: BlockWorker,
}

#[wasm_bindgen]
impl WasmBlockWorker {
    /// Builds a worker from `WasmCoreConverter.workerContext()`; malformed bytes throw.
    #[wasm_bindgen(constructor)]
    pub fn new(context: &[u8]) -> Result<WasmBlockWorker, JsValue> {
        BlockWorker::from_context(context)
            .map(|worker| Self { worker })
            .map_err(|error| thrown("worker context rejected", &error))
    }

    /// Prepares the block of `nextJob().bytes`; the result is an owned copy, so it can be
    /// transferred to the coordinator.
    pub fn prepare(&self, job: &[u8]) -> Result<js_sys::Uint8Array, JsValue> {
        let mut bytes = Vec::new();
        self.worker
            .prepare(job, &mut bytes)
            .map_err(|error| thrown("preparing a block failed", &error))?;
        Ok(js_sys::Uint8Array::from(bytes.as_slice()))
    }

    /// Current size of this instance's wasm memory in bytes.
    #[wasm_bindgen(js_name = memoryBytes)]
    pub fn memory_bytes(&self) -> f64 {
        memory_bytes()
    }
}
