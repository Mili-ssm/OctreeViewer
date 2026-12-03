use super::*;
use crate::options::{DEFAULT_MEMORY_BUDGET_BYTES, LEAF_POINT_LIMIT, SAMPLE_GRID};

const DIVISIONS: u8 = 2;

#[test]
fn a_huge_cloud_still_gets_the_requested_workers_at_the_default_budget() {
    // 1.5 G points: about 23 k leaves, an index of tens of MB against a ~244 MB share.
    let expected = expected_index_bytes(1_500_000_000, LEAF_POINT_LIMIT);
    assert!(expected < 64 * 1024 * 1024, "{expected}");
    let (workers, _) = memory_limited_batch(
        DEFAULT_MEMORY_BUDGET_BYTES,
        LEAF_POINT_LIMIT,
        1,
        0,
        expected,
        4,
        DIVISIONS,
        SAMPLE_GRID,
    )
    .expect("a batch");
    assert_eq!(workers, 4);
}

#[test]
fn split_range_capacity_is_what_the_batch_reservations_leave() {
    let per_range = range_memory_bytes(LEAF_POINT_LIMIT, DIVISIONS, SAMPLE_GRID).unwrap();
    let reserved =
        peak_memory_bytes_for_index(LEAF_POINT_LIMIT, 1_000, 4, DIVISIONS, SAMPLE_GRID).unwrap();
    let capacity = |budget| {
        split_range_capacity(budget, LEAF_POINT_LIMIT, 1_000, 4, DIVISIONS, SAMPLE_GRID).unwrap()
    };
    assert_eq!(capacity(reserved), 0);
    assert_eq!(capacity(reserved + per_range - 1), 0);
    assert_eq!(capacity(reserved + 3 * per_range), 3);
    assert_eq!(capacity(0), 0);
    // The peak of a plan that held `n` ranges is the reservations plus `n` ranges.
    let peak =
        split_peak_memory_bytes(LEAF_POINT_LIMIT, 4, 0, 4, 3, DIVISIONS, SAMPLE_GRID).unwrap();
    let index = index_bytes(4, 0);
    let base =
        peak_memory_bytes_for_index(LEAF_POINT_LIMIT, index, 4, DIVISIONS, SAMPLE_GRID).unwrap();
    assert_eq!(peak, base + 3 * per_range);
}

#[test]
fn the_peak_estimate_uses_the_reservations_the_admission_rule_holds() {
    let (nodes, blocks) = (1000, 700);
    for threads in [2, 4, 8] {
        let peak = peak_memory_bytes(
            LEAF_POINT_LIMIT,
            nodes,
            blocks,
            threads,
            DIVISIONS,
            SAMPLE_GRID,
        )
        .unwrap();
        // A budget equal to the peak leaves exactly this index as the batch's share.
        let budget = branch_memory_budget(
            peak,
            LEAF_POINT_LIMIT,
            0,
            0,
            threads,
            DIVISIONS,
            SAMPLE_GRID,
        )
        .unwrap();
        let base = estimate_memory(LEAF_POINT_LIMIT, 0, 0, DIVISIONS, SAMPLE_GRID).unwrap();
        assert_eq!(
            budget - base,
            index_bytes(nodes, blocks),
            "{threads} threads"
        );
    }
    assert_eq!(
        peak_memory_bytes(LEAF_POINT_LIMIT, nodes, blocks, 1, DIVISIONS, SAMPLE_GRID).unwrap(),
        estimate_memory(LEAF_POINT_LIMIT, nodes, blocks, DIVISIONS, SAMPLE_GRID).unwrap()
    );
}
