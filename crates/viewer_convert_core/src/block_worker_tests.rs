use std::sync::Arc;

use viewer_core::las::{LasExtraByte, LasExtraByteFields};
use viewer_format::OwnedBlockEncoder;

use super::*;
use crate::{
    HybridConfig, HybridSpoolStore, LasFactory, MemBytes, MemSpoolStore, NoClock, SourceFactory,
    blocks::prepare_planned_block,
    pipeline::{
        hybrid::{VecPageTier, VecRamTier},
        spool_store::{PlanStore, StoredRead},
    },
    range_tests::{ExtraBytes, las_bytes, las_bytes_with_extras, options, random_points},
    spatial::executor::SerialExecutor,
    spatial::{BlockJob, PlannedBlock, SpoolLayout, build_spatial_plan_from_source},
};

fn source_and_plan<S: PlanStore>(
    store: &S,
    options: ConvertOptions,
) -> (crate::source::SourceInfo, ConversionPlan) {
    source_and_plan_of(store, options, None)
}

fn source_and_plan_of<S: PlanStore>(
    store: &S,
    options: ConvertOptions,
    extras: Option<&ExtraBytes>,
) -> (crate::source::SourceInfo, ConversionPlan) {
    // Identical points cannot be split: they end as a leaf read in several blocks of one spool.
    let mut points = random_points(3_000, 0.0);
    points.extend([[50.0; 3]; 400]);
    let bytes = las_bytes_with_extras(&points, false, |i| i as u16, extras);
    let input = LasFactory::new(MemBytes(bytes.into()));
    let source = crate::inspect_source(&input)
        .unwrap()
        .for_options(options)
        .unwrap();
    let full = input.split(1, 1).unwrap().into_iter().next().unwrap();
    let mut first = input.open(full).unwrap();
    let spatial = build_spatial_plan_from_source(
        &mut first,
        &input,
        &source,
        options,
        store,
        &NoClock,
        &SerialExecutor,
        &mut |_| true,
        false,
    )
    .unwrap();
    let frame = source.frame;
    (source, ConversionPlan::from_spatial(spatial, frame))
}

fn hybrid() -> HybridSpoolStore<VecRamTier, VecPageTier> {
    let config = HybridConfig {
        ram_budget_bytes: 160 * 1024,
        page_bytes: 64 * 1024,
        zone_bytes: 1 << 20,
    };
    HybridSpoolStore::new(VecRamTier::new(), VecPageTier::new(64, None), config, true).unwrap()
}

fn context(plan: &ConversionPlan, options: ConvertOptions) -> Vec<u8> {
    let mut bytes = Vec::new();
    BlockWorker::context_bytes(plan, options, &mut bytes).unwrap();
    bytes
}

fn job<S: StoredRead>(block: &PlannedBlock, store: &S) -> Vec<u8> {
    let mut bytes = Vec::new();
    block.write_job(store, &mut bytes).unwrap();
    bytes
}

fn direct<S: PlanStore>(
    encoder: &OwnedBlockEncoder,
    block: &PlannedBlock,
    store: &S,
    plan: &ConversionPlan,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    prepare_planned_block(encoder, block, store, plan.frame)
        .unwrap()
        .to_bytes(&mut bytes);
    bytes
}

fn encoder(plan: &ConversionPlan, options: ConvertOptions) -> OwnedBlockEncoder {
    OwnedBlockEncoder::new(
        options.format_version(),
        plan.metadata.clone(),
        writer_options(options).unwrap(),
    )
    .unwrap()
}

fn prepared(worker: &BlockWorker, job: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    worker.prepare(job, &mut out).unwrap();
    out
}

/// Extra Bytes of a `u16` (2 B) and an `f32` (4 B), each different per point.
fn extra_descriptors() -> Vec<u8> {
    let mut data = Vec::new();
    for (las_type, name) in [(3_u8, "amplitude"), (9, "ratio")] {
        let mut record = vec![0_u8; 192];
        record[2] = las_type;
        record[4..4 + name.len()].copy_from_slice(name.as_bytes());
        data.extend(record);
    }
    data
}

fn extra_point(index: usize) -> Vec<u8> {
    let mut bytes = ((index * 7 % 60_000) as u16).to_le_bytes().to_vec();
    bytes.extend((index as f32 * 0.25 - 3.0).to_le_bytes());
    bytes
}

fn with_extras() -> ExtraBytes<'static> {
    ExtraBytes {
        descriptors: extra_descriptors(),
        record_len: 6,
        point: &extra_point,
    }
}

fn assert_workers_match_direct<S: PlanStore + StoredRead>(store: &S) {
    assert_workers_match_direct_of(store, None);
}

fn assert_workers_match_direct_of<S: PlanStore + StoredRead>(
    store: &S,
    extras: Option<&ExtraBytes>,
) {
    let with_extras = extras.is_some();
    let options = options(150, 0);
    let (_, plan) = source_and_plan_of(store, options, extras);
    if with_extras {
        assert_eq!(plan.metadata.las_extra_bytes().len(), 2, "two descriptors");
        assert!(
            plan.blocks
                .iter()
                .all(|block| job(block, store)[LAYOUT_AT + 1] == 6),
            "every layout announces 6 extra bytes"
        );
    }
    assert!(plan.blocks.len() > 3);
    assert!(plan.blocks.iter().any(|block| block.is_source_points));
    assert!(plan.blocks.iter().any(|block| !block.is_source_points));
    let worker = BlockWorker::from_context(&context(&plan, options)).unwrap();
    let encoder = encoder(&plan, options);
    let expected: Vec<_> = plan
        .blocks
        .iter()
        .map(|block| direct(&encoder, block, store, &plan))
        .collect();
    for (block, expected) in plan.blocks.iter().zip(&expected).rev() {
        assert_eq!(
            &prepared(&worker, &job(block, store)),
            expected,
            "block {:?}",
            block.id
        );
    }
    for (block, expected) in plan.blocks.iter().zip(&expected) {
        assert_eq!(&prepared(&worker, &job(block, store)), expected);
    }
}

#[test]
fn a_worker_prepares_every_block_like_the_direct_path() {
    assert_workers_match_direct(&MemSpoolStore::new(false));
    let store = hybrid();
    assert_workers_match_direct(&store);
    let stats = store.stats();
    assert!(stats.spilled_spools > 0, "{stats:?}");
    assert!(stats.ram_retained_bytes > 0, "{stats:?}");
}

#[test]
fn a_worker_prepares_blocks_with_extra_bytes_like_the_direct_path() {
    assert_workers_match_direct_of(&MemSpoolStore::new(false), Some(&with_extras()));
    assert_workers_match_direct_of(&hybrid(), Some(&with_extras()));
}

#[test]
fn blocks_sharing_a_frame_each_carry_it() {
    let store = hybrid();
    let options = options(150, 0);
    let (_, plan) = source_and_plan(&store, options);
    let worker = BlockWorker::from_context(&context(&plan, options)).unwrap();
    let encoder = encoder(&plan, options);
    let pair = plan
        .blocks
        .windows(2)
        .find(|pair| {
            let (a, b) = (pair[0].spool_range(), pair[1].spool_range());
            a.0 == b.0
                && a.1 + a.2 == b.1
                && BlockJob::parse(&job(&pair[1], &store)).unwrap().skip() > 0
        })
        .expect("two neighbouring blocks of one spool, the second starting inside a frame");
    let jobs = [job(&pair[0], &store), job(&pair[1], &store)];
    let expected = [
        direct(&encoder, &pair[0], &store, &plan),
        direct(&encoder, &pair[1], &store, &plan),
    ];
    assert!(BlockJob::parse(&jobs[1]).unwrap().skip() > 0);
    for order in [[0, 1], [1, 0]] {
        for index in order {
            assert_eq!(prepared(&worker, &jobs[index]), expected[index]);
        }
    }
}

const LAYOUT_AT: usize = 20;
const LAYOUT_BYTES: usize = 50;
const FRAMED_AT: usize = LAYOUT_AT + LAYOUT_BYTES;
const SKIP_AT: usize = FRAMED_AT + 1;
const LEN_AT: usize = SKIP_AT + 8;
const STORED_LEN_AT: usize = LEN_AT + 8;
const STORED_AT: usize = STORED_LEN_AT + 8;

fn reason(result: Result<(), ConvertError>) -> &'static str {
    match result {
        Err(ConvertError::PoolProtocol { reason }) => reason,
        other => panic!("expected a pool protocol error, got {other:?}"),
    }
}

/// A worker, and a valid job of the first leaf block of a framed spool.
fn worker_and_job() -> (BlockWorker, Vec<u8>) {
    let store = hybrid();
    let options = options(150, 0);
    let (_, plan) = source_and_plan(&store, options);
    let worker = BlockWorker::from_context(&context(&plan, options)).unwrap();
    let block = plan.blocks.iter().find(|b| b.is_source_points).unwrap();
    let bytes = job(block, &store);
    assert_eq!(bytes[FRAMED_AT], 1, "the hybrid store keeps frames");
    prepared(&worker, &bytes);
    (worker, bytes)
}

fn patch(bytes: &[u8], at: usize, value: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes[at..at + value.len()].copy_from_slice(value);
    bytes
}

fn prepare_error(worker: &BlockWorker, job: &[u8]) -> &'static str {
    let mut out = vec![7];
    let reason = reason(worker.prepare(job, &mut out));
    assert_eq!(out, [7], "a failed prepare leaves `out` alone");
    reason
}

#[test]
fn malformed_job_bytes_are_an_error() {
    let (worker, valid) = worker_and_job();
    let len = u64::from_le_bytes(valid[LEN_AT..LEN_AT + 8].try_into().unwrap());
    let record_bytes = len / u64::from_le_bytes(valid[12..20].try_into().unwrap());

    assert!(prepare_error(&worker, &patch(&valid, 0, b"XJB1")).contains("BJB1"));
    for cut in (0..=STORED_AT + 8).chain([valid.len() - 1]) {
        prepare_error(&worker, &valid[..cut]);
    }
    let mut trailing = valid.clone();
    trailing.push(0);
    assert!(prepare_error(&worker, &trailing).contains("trailing"));
    assert!(prepare_error(&worker, &patch(&valid, FRAMED_AT, &[2])).contains("framed"));

    let more_points = u64::from_le_bytes(valid[12..20].try_into().unwrap()) + 1;
    assert!(
        prepare_error(&worker, &patch(&valid, 12, &more_points.to_le_bytes()))
            .contains("point count")
    );
    let other_len = len + record_bytes;
    assert!(
        prepare_error(&worker, &patch(&valid, LEN_AT, &other_len.to_le_bytes()))
            .contains("point count")
    );
    assert!(
        prepare_error(&worker, &patch(&valid, SKIP_AT, &u64::MAX.to_le_bytes()))
            .contains("first frame")
    );
    assert!(
        prepare_error(
            &worker,
            &patch(&valid, STORED_LEN_AT, &u64::MAX.to_le_bytes())
        )
        .contains("truncated")
    );

    // A point count and extent consistent with each other but above any block.
    let huge = 1_u64 << 40;
    let huge_job = patch(
        &patch(&valid, 12, &huge.to_le_bytes()),
        LEN_AT,
        &(huge * record_bytes).to_le_bytes(),
    );
    assert!(prepare_error(&worker, &huge_job).contains("larger"));

    // Extra bytes above the maximum, and extra bytes the descriptors do not describe (the
    // source layout of this conversion carries `las_flags` and no Extra Bytes).
    assert_eq!(valid[LAYOUT_AT] & 1 << 4, 1 << 4);
    let above_maximum = patch(&valid, LAYOUT_AT + 1, &[65]);
    assert!(prepare_error(&worker, &above_maximum).contains("extra bytes out of range"));
    let count = u64::from_le_bytes(valid[12..20].try_into().unwrap());
    let undescribed = patch(
        &patch(&valid, LAYOUT_AT + 1, &[3]),
        LEN_AT,
        &(count * (record_bytes + 3)).to_le_bytes(),
    );
    assert!(prepare_error(&worker, &undescribed).contains("descriptors"));

    // An empty extent carries no stored bytes.
    let mut stray = patch(&valid[..STORED_AT], 12, &0_u64.to_le_bytes());
    stray = patch(&stray, SKIP_AT, &0_u64.to_le_bytes());
    stray = patch(&stray, LEN_AT, &0_u64.to_le_bytes());
    stray = patch(&stray, STORED_LEN_AT, &1_u64.to_le_bytes());
    stray.push(0);
    assert!(prepare_error(&worker, &stray).contains("empty extent"));
}

#[test]
fn a_layout_disagreeing_with_the_descriptors_is_an_error() {
    let store = hybrid();
    let options = options(150, 0);
    let (_, plan) = source_and_plan_of(&store, options, Some(&with_extras()));
    let worker = BlockWorker::from_context(&context(&plan, options)).unwrap();
    let block = plan.blocks.iter().find(|b| b.is_source_points).unwrap();
    let valid = job(block, &store);
    assert_eq!(valid[LAYOUT_AT + 1], 6);
    prepared(&worker, &valid);
    let count = u64::from_le_bytes(valid[12..20].try_into().unwrap());
    let len = u64::from_le_bytes(valid[LEN_AT..LEN_AT + 8].try_into().unwrap());
    let record_bytes = len / count;
    for extra_len in [5_u8, 7] {
        let other = (record_bytes - 6 + u64::from(extra_len)) * count;
        let bad = patch(
            &patch(&valid, LAYOUT_AT + 1, &[extra_len]),
            LEN_AT,
            &other.to_le_bytes(),
        );
        assert!(prepare_error(&worker, &bad).contains("descriptors"));
    }
}

#[test]
fn malformed_worker_context_is_an_error() {
    let store = MemSpoolStore::new(false);
    let options = options(150, 0);
    let (_, plan) = source_and_plan(&store, options);
    let valid = context(&plan, options);
    BlockWorker::from_context(&valid).unwrap();
    let fails = |bytes: &[u8]| BlockWorker::from_context(bytes).err().unwrap();

    assert!(matches!(
        fails(&patch(&valid, 0, b"XWC1")),
        ConvertError::PoolProtocol { .. }
    ));
    for cut in (0..valid.len()).step_by(7).chain([valid.len() - 1]) {
        fails(&valid[..cut]);
    }
    let mut trailing = valid.clone();
    trailing.push(0);
    assert!(matches!(
        fails(&trailing),
        ConvertError::PoolProtocol { .. }
    ));
    // The encoder context is length-prefixed: a length past the end, and an origin that is not
    // finite.
    fails(&patch(&valid, 4, &u64::MAX.to_le_bytes()));
    let origin_at = valid.len() - 24;
    assert!(matches!(
        fails(&patch(&valid, origin_at, &f64::NAN.to_bits().to_le_bytes())),
        ConvertError::CoordinateFrame(_)
    ));
}

fn layout_bytes(layout: SpoolLayout) -> Vec<u8> {
    let mut bytes = Vec::new();
    layout.write_bytes(&mut bytes);
    bytes
}

fn extra(name: &str, las_type: u8) -> LasExtraByte {
    LasExtraByte::new(
        name,
        LasExtraByteFields {
            las_type,
            options: 1 | 8 | 16,
            no_data: [[9; 8], [0; 8], [0; 8]],
            scale: [0.5, 1.0, 1.0],
            offset: [3.0, 0.0, 0.0],
        },
    )
    .unwrap()
}

#[test]
fn the_layout_round_trips() {
    let bytes = las_bytes(&random_points(10, 0.0), false, |i| i as u16);
    let input = LasFactory::new(MemBytes(bytes.into()));
    let info = crate::inspect_source(&input).unwrap();
    let mut seen = 0;
    for mask in 0..32_u8 {
        let mut source = crate::inspect_source(&input).unwrap();
        source.point_format.has_gps_time = mask & 1 != 0;
        source.point_format.has_color = mask & 2 != 0;
        source.point_format.has_nir = mask & 4 != 0;
        source.point_format.is_extended = mask & 8 != 0;
        source.las_extra_bytes = (mask & 16 != 0)
            .then(|| Arc::from(vec![extra("a", 3), extra("b", 12), extra("c", 21)]));
        source.transforms.y = las::Transform {
            scale: 0.001,
            offset: -1234.5,
        };
        for layout in [
            SpoolLayout::source(&source),
            SpoolLayout::source(&source).lod(),
        ] {
            let encoded = layout_bytes(layout);
            let (back, used) = SpoolLayout::from_bytes(&encoded).unwrap();
            assert_eq!(used, encoded.len());
            assert_eq!(layout_bytes(back), encoded);
            assert_eq!(back.record_bytes(), layout.record_bytes());
            seen += 1;
        }
    }
    assert_eq!(seen, 64);

    let valid = layout_bytes(SpoolLayout::source(&info));
    for cut in 0..valid.len() {
        assert!(SpoolLayout::from_bytes(&valid[..cut]).is_err());
    }
    assert!(SpoolLayout::from_bytes(&patch(&valid, 0, &[0x40])).is_err());
    assert!(SpoolLayout::from_bytes(&patch(&valid, 2, &f64::NAN.to_bits().to_le_bytes())).is_err());
}
