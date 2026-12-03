use super::*;
use crate::{
    ConvertOptions, LasFactory, MemBytes, MemSpoolStore, NoClock,
    pipeline::{
        hybrid::{
            HybridConfig, HybridSpoolStore,
            tiers::{VecPageTier, VecRamTier},
        },
        point_source::SourceFactory,
        spool_store::{PlanStore, StoredRead, stored_reader},
    },
    range_tests::{las_bytes, options, random_points},
    spatial::{build_spatial_plan_from_source, executor::SerialExecutor},
};

fn plan<S: PlanStore>(store: &S, options: ConvertOptions) -> crate::blocks::ConversionPlan {
    let bytes = las_bytes(&random_points(6_000, 0.0), false, |i| i as u16);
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
    crate::blocks::ConversionPlan::from_spatial(spatial, source.frame)
}

fn extent(block: &PlannedBlock) -> SpoolExtent {
    let record_bytes = block.layout.record_bytes() as u64;
    SpoolExtent {
        offset: block.offset_points * record_bytes,
        len: block.point_count as u64 * record_bytes,
    }
}

fn assert_block_reads_agree<S: PlanStore + StoredRead>(store: &S) {
    let plan = plan(store, options(150, 0));
    assert!(plan.blocks.len() > 3);
    for block in &plan.blocks {
        let direct = block.read(store, plan.frame).unwrap();
        let via_reader = block
            .rows_from(
                store.reader(block.spool, extent(block)).unwrap(),
                plan.frame,
            )
            .unwrap();
        let mut bytes = Vec::new();
        let stored = store
            .read_stored(block.spool, extent(block), &mut bytes)
            .unwrap();
        let reader = stored_reader(&bytes, stored, block.layout.record_bytes()).unwrap();
        let via_stored = block.rows_from(reader, plan.frame).unwrap();
        assert_eq!(direct, via_reader, "block {:?}", block.id);
        assert_eq!(direct, via_stored, "block {:?}", block.id);
    }
}

#[test]
fn block_read_is_unchanged() {
    assert_block_reads_agree(&MemSpoolStore::new(false));
    let config = HybridConfig {
        ram_budget_bytes: 16 * 1024,
        page_bytes: 64 * 1024,
        zone_bytes: 1 << 20,
    };
    let hybrid =
        HybridSpoolStore::new(VecRamTier::new(), VecPageTier::new(64, None), config, true).unwrap();
    assert_block_reads_agree(&hybrid);
    assert!(hybrid.stats().spilled_spools > 0);
}
