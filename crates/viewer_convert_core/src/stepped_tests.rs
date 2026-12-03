use std::collections::HashMap;
use std::io::Cursor;

use super::*;
use crate::{
    BlockWorker, HybridConfig, HybridSpoolStore, LasFactory, MemBytes, MemSpoolStore, NoClock,
    convert_serial,
    pipeline::hybrid::{VecPageTier, VecRamTier},
    range_tests::{las_bytes, options, random_points},
};

type Out = Cursor<Vec<u8>>;
type Conversion<'a, S> = SteppedConversion<&'a S, Out>;

const WIDE: StepWindow = StepWindow {
    max_in_flight: 4,
    max_bytes: u64::MAX,
};

fn input() -> LasFactory<MemBytes> {
    // Identical points cannot be split: they end as a leaf read in several blocks of one spool.
    let mut points = random_points(3_000, 0.0);
    points.extend([[50.0; 3]; 400]);
    LasFactory::new(MemBytes(las_bytes(&points, false, |i| i as u16).into()))
}

fn hybrid() -> HybridSpoolStore<VecRamTier, VecPageTier> {
    let config = HybridConfig {
        ram_budget_bytes: 160 * 1024,
        page_bytes: 64 * 1024,
        zone_bytes: 1 << 20,
    };
    HybridSpoolStore::new(VecRamTier::new(), VecPageTier::new(64, None), config, true).unwrap()
}

fn start<'a, S: PlanStore + StoredRead>(
    store: &'a S,
    epoch: u32,
    on_progress: &mut dyn FnMut(ConversionProgress) -> bool,
) -> Conversion<'a, S> {
    SteppedConversion::plan(
        &input(),
        store,
        &NoClock,
        options(150, 0),
        Cursor::new(Vec::new()),
        Cursor::new(Vec::new()),
        epoch,
        on_progress,
    )
    .unwrap()
}

fn workers<S: PlanStore + StoredRead>(conversion: &Conversion<'_, S>) -> Vec<BlockWorker> {
    let mut context = Vec::new();
    conversion.worker_context(&mut context).unwrap();
    (0..4)
        .map(|_| BlockWorker::from_context(&context).unwrap())
        .collect()
}

/// Emits the next job with `window`, which must be admitted, and returns its id and bytes.
fn emit<S: PlanStore + StoredRead>(
    conversion: &mut Conversion<'_, S>,
    window: StepWindow,
) -> (JobId, Vec<u8>) {
    let mut job = Vec::new();
    match conversion.next_job(window, &mut job).unwrap() {
        Step::Job(id) => (id, job),
        other => panic!("expected a job, got {other:?}"),
    }
}

fn prepare(worker: &BlockWorker, job: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    worker.prepare(job, &mut out).unwrap();
    out
}

fn assert_protocol<T>(result: Result<T, ConvertError>, expected: &str) {
    let error = result.err();
    assert!(
        matches!(error, Some(ConvertError::PoolProtocol { reason }) if reason == expected),
        "wanted {expected:?}, got {error:?}"
    );
}

const DEAD: &str = "pool call after an error";

/// A pool of four workers: jobs are emitted until the window says `Wait`, completed in reverse
/// order and handed over as `cursor()` asks. Returns the output and the most jobs in flight.
fn run_pool<S: PlanStore + StoredRead>(
    store: &S,
    window: StepWindow,
    events: &mut Vec<String>,
) -> (crate::SerialOutput<Out>, usize) {
    let mut on_progress = |event| {
        events.push(format!("{event:?}"));
        true
    };
    let mut conversion = start(store, 0, &mut on_progress);
    let workers = workers(&conversion);
    let mut pending: Vec<(JobId, Vec<u8>)> = Vec::new();
    let mut done: HashMap<u32, Vec<u8>> = HashMap::new();
    let mut most = 0;
    let mut next_worker = 0;
    loop {
        let mut job = Vec::new();
        match conversion.next_job(window, &mut job).unwrap() {
            Step::Job(id) => {
                pending.push((id, job));
                most = most.max(pending.len());
            }
            Step::Wait => {
                assert!(!pending.is_empty(), "a window must admit a job when idle");
                for (id, job) in pending.drain(..).rev() {
                    done.insert(id.index, prepare(&workers[next_worker % 4], &job));
                    next_worker += 1;
                }
                while let Some(id) = conversion.cursor() {
                    let Some(bytes) = done.remove(&id.index) else {
                        break;
                    };
                    conversion
                        .apply_result(id, &bytes, &mut on_progress)
                        .unwrap();
                }
            }
            Step::Done => break,
        }
    }
    (conversion.finish().unwrap(), most)
}

fn serial(events: &mut Vec<String>) -> crate::SerialOutput<Out> {
    convert_serial(
        &input(),
        &MemSpoolStore::new(false),
        &NoClock,
        options(150, 0),
        Cursor::new(Vec::new()),
        Cursor::new(Vec::new()),
        &mut |event| {
            events.push(format!("{event:?}"));
            true
        },
    )
    .unwrap()
}

fn assert_matches_serial(
    (output, most): (crate::SerialOutput<Out>, usize),
    events: &[String],
    expected: &crate::SerialOutput<Out>,
    expected_events: &[String],
) {
    assert!(most > 1, "results must overlap");
    assert_eq!(output.geometry.get_ref(), expected.geometry.get_ref());
    assert_eq!(output.attributes.get_ref(), expected.attributes.get_ref());
    assert_eq!(events, expected_events, "same progress as serial");
}

#[test]
fn results_applied_from_a_pool_match_the_serial_bytes() {
    let mut expected_events = Vec::new();
    let expected = serial(&mut expected_events);
    let mut events = Vec::new();
    let output = run_pool(&MemSpoolStore::new(false), WIDE, &mut events);
    assert_matches_serial(output, &events, &expected, &expected_events);

    let hybrid = hybrid();
    let mut events = Vec::new();
    let output = run_pool(&hybrid, WIDE, &mut events);
    assert_matches_serial(output, &events, &expected, &expected_events);
    assert!(hybrid.stats().spilled_spools > 0, "{:?}", hybrid.stats());
}

#[test]
fn a_result_out_of_order_is_refused() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let workers = workers(&conversion);
    let _first = emit(&mut conversion, WIDE);
    let (second, job) = emit(&mut conversion, WIDE);
    let bytes = prepare(&workers[0], &job);
    assert_protocol(
        conversion.apply_result(second, &bytes, &mut |_| true),
        "result out of plan order",
    );
    assert_eq!(conversion.cursor(), None, "the conversion is dead");
}

#[test]
fn a_result_for_another_block_is_refused() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let workers = workers(&conversion);
    let (first, _) = emit(&mut conversion, WIDE);
    let (_, job) = emit(&mut conversion, WIDE);
    let other = prepare(&workers[0], &job);
    assert_protocol(
        conversion.apply_result(first, &other, &mut |_| true),
        "result is for another block",
    );
    assert_eq!(conversion.cursor(), None, "the conversion is dead");
    assert_protocol(conversion.next_job(WIDE, &mut Vec::new()), DEAD);
}

#[test]
fn a_result_of_another_epoch_is_refused() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 5, &mut |_| true);
    let workers = workers(&conversion);
    let (id, job) = emit(&mut conversion, WIDE);
    assert_eq!(id.epoch, 5);
    let bytes = prepare(&workers[0], &job);
    let late = JobId { epoch: 4, ..id };
    assert_protocol(
        conversion.apply_result(late, &bytes, &mut |_| true),
        "result of another conversion",
    );
    assert_protocol(conversion.apply_result(id, &bytes, &mut |_| true), DEAD);
}

#[test]
fn a_repeated_result_is_refused() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let workers = workers(&conversion);
    let (id, job) = emit(&mut conversion, WIDE);
    let _second = emit(&mut conversion, WIDE);
    let bytes = prepare(&workers[0], &job);
    conversion.apply_result(id, &bytes, &mut |_| true).unwrap();
    assert_protocol(
        conversion.apply_result(id, &bytes, &mut |_| true),
        "result already applied",
    );
}

#[test]
fn a_result_with_no_job_in_flight_is_refused() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let id = JobId { epoch: 0, index: 0 };
    assert_protocol(
        conversion.apply_result(id, &[], &mut |_| true),
        "result with no job in flight",
    );
}

#[test]
fn nothing_is_accepted_after_a_failure() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let workers = workers(&conversion);
    let (id, job) = emit(&mut conversion, WIDE);
    let bytes = prepare(&workers[0], &job);
    conversion.fail(id).unwrap();
    assert_eq!(conversion.cursor(), None);
    assert_protocol(conversion.next_job(WIDE, &mut Vec::new()), DEAD);
    assert_protocol(conversion.worker_context(&mut Vec::new()), DEAD);
    assert_protocol(conversion.apply_result(id, &bytes, &mut |_| true), DEAD);
    assert_protocol(
        conversion.step_inline(&mut |_| true),
        "step_inline called after an error",
    );
    assert_protocol(conversion.finish(), "finish called after an error");
}

#[test]
fn a_failure_of_another_epoch_is_refused() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 5, &mut |_| true);
    let (id, _) = emit(&mut conversion, WIDE);
    assert_protocol(
        conversion.fail(JobId { epoch: 4, ..id }),
        "failure of another conversion",
    );
    assert_protocol(conversion.next_job(WIDE, &mut Vec::new()), DEAD);
}

#[test]
fn a_failure_of_a_job_not_in_flight_is_refused() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let (id, _) = emit(&mut conversion, WIDE);
    let not_emitted = JobId {
        index: id.index + 1,
        ..id
    };
    assert_protocol(
        conversion.fail(not_emitted),
        "failure of a job not in flight",
    );
    assert_protocol(conversion.next_job(WIDE, &mut Vec::new()), DEAD);

    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let workers = workers(&conversion);
    let (id, job) = emit(&mut conversion, WIDE);
    let bytes = prepare(&workers[0], &job);
    conversion.apply_result(id, &bytes, &mut |_| true).unwrap();
    assert_protocol(conversion.fail(id), "failure of a job not in flight");
}

#[test]
fn a_malformed_or_cancelled_result_kills_the_conversion() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let workers = workers(&conversion);
    let (id, job) = emit(&mut conversion, WIDE);
    let bytes = prepare(&workers[0], &job);
    for garbage in [&[][..], &[1, 2, 3], &bytes[..bytes.len() / 2]] {
        let store = MemSpoolStore::new(false);
        let mut fresh = start(&store, 0, &mut |_| true);
        let (id, _) = emit(&mut fresh, WIDE);
        assert!(fresh.apply_result(id, garbage, &mut |_| true).is_err());
        assert_protocol(fresh.next_job(WIDE, &mut Vec::new()), DEAD);
    }
    let result = conversion.apply_result(id, &bytes, &mut |_| false);
    assert!(
        matches!(result, Err(ConvertError::Cancelled { .. })),
        "{result:?}"
    );
    assert_protocol(conversion.next_job(WIDE, &mut Vec::new()), DEAD);
    assert_protocol(conversion.finish(), "finish called after an error");
}

/// Counts the `ReadingAndWritingBlocks` events of a whole inline run.
fn block_count() -> usize {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let mut count = 0;
    let mut counting = |event: ConversionProgress| {
        count += usize::from(event.stage == ConversionStage::ReadingAndWritingBlocks);
        true
    };
    while matches!(conversion.step_inline(&mut counting), Ok(Step::Job(_))) {}
    count
}

/// Returns `false` on the `last`-th block event and `true` before it.
fn cancel_on_block(last: usize) -> impl FnMut(ConversionProgress) -> bool {
    let mut seen = 0;
    move |event| {
        seen += usize::from(event.stage == ConversionStage::ReadingAndWritingBlocks);
        seen < last
    }
}

#[test]
fn cancelling_on_the_last_block_ends_the_conversion_without_a_panic() {
    let blocks = block_count();
    assert!(blocks > 1);

    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let mut cancel = cancel_on_block(blocks);
    for _ in 1..blocks {
        assert!(matches!(
            conversion.step_inline(&mut cancel),
            Ok(Step::Job(_))
        ));
    }
    let result = conversion.step_inline(&mut cancel);
    assert!(
        matches!(result, Err(ConvertError::Cancelled { .. })),
        "{result:?}"
    );
    assert_protocol(conversion.finish(), "finish called after an error");

    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let workers = workers(&conversion);
    let mut cancel = cancel_on_block(blocks);
    for index in 0..blocks {
        let (id, job) = emit(&mut conversion, WIDE);
        let bytes = prepare(&workers[0], &job);
        let result = conversion.apply_result(id, &bytes, &mut cancel);
        if index + 1 < blocks {
            result.unwrap();
        } else {
            assert!(
                matches!(result, Err(ConvertError::Cancelled { .. })),
                "{result:?}"
            );
        }
    }
    assert_protocol(conversion.finish(), "finish called after an error");
}

#[test]
fn finishing_early_is_refused() {
    let store = MemSpoolStore::new(false);
    let blocks_left = "finish called with blocks left to write";
    assert_protocol(start(&store, 0, &mut |_| true).finish(), blocks_left);
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let _in_flight = emit(&mut conversion, WIDE);
    assert_protocol(conversion.finish(), blocks_left);
}

#[test]
fn stepping_inline_with_jobs_in_flight_is_refused() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let _in_flight = emit(&mut conversion, WIDE);
    assert_protocol(
        conversion.step_inline(&mut |_| true),
        "step_inline called with jobs in flight",
    );
}

#[test]
fn the_window_bounds_jobs_in_flight() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let workers = workers(&conversion);
    let blocks = conversion.plan.blocks.len();
    assert!(blocks > 3);

    // Room for one block but not for two.
    let (_, job) = emit(&mut conversion, WIDE);
    let cost = job.len() as u64 + conversion.plan.blocks[0].payload_bytes().unwrap();
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let narrow = StepWindow {
        max_in_flight: 4,
        max_bytes: cost + 1,
    };
    let (first, job) = emit(&mut conversion, narrow);
    assert_eq!(first.index, 0);
    let mut spare = Vec::new();
    assert_eq!(conversion.next_job(narrow, &mut spare).unwrap(), Step::Wait);
    assert!(spare.is_empty(), "a refused job leaves `out` alone");
    let bytes = prepare(&workers[0], &job);
    conversion
        .apply_result(first, &bytes, &mut |_| true)
        .unwrap();
    assert_eq!(emit(&mut conversion, narrow).0.index, 1);

    // The cheap pre-check passes (logical bytes only) but the job's own bytes do not fit: the job
    // is read, then taken back, and the bytes already in `out` stay.
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let (first, job) = emit(&mut conversion, WIDE);
    let second_logical = conversion.plan.blocks[1].payload_bytes().unwrap();
    let tight = StepWindow {
        max_in_flight: 4,
        max_bytes: cost + second_logical,
    };
    let mut spare = b"keep".to_vec();
    assert_eq!(conversion.next_job(tight, &mut spare).unwrap(), Step::Wait);
    assert_eq!(spare, b"keep", "a job read then refused is taken back");
    let bytes = prepare(&workers[0], &job);
    conversion
        .apply_result(first, &bytes, &mut |_| true)
        .unwrap();
    assert_eq!(emit(&mut conversion, tight).0.index, 1);

    // `max_bytes` 0 and `max_in_flight` 0 still admit one at a time, to the end.
    for window in [
        StepWindow {
            max_in_flight: 8,
            max_bytes: 0,
        },
        StepWindow {
            max_in_flight: 0,
            max_bytes: u64::MAX,
        },
    ] {
        let store = MemSpoolStore::new(false);
        let mut conversion = start(&store, 0, &mut |_| true);
        for index in 0..blocks {
            let (id, job) = emit(&mut conversion, window);
            assert_eq!(id.index as usize, index);
            assert_eq!(
                conversion.next_job(window, &mut Vec::new()).unwrap(),
                Step::Wait
            );
            let bytes = prepare(&workers[0], &job);
            conversion.apply_result(id, &bytes, &mut |_| true).unwrap();
        }
        assert_eq!(
            conversion.next_job(window, &mut Vec::new()).unwrap(),
            Step::Done
        );
        conversion.finish().unwrap();
    }
}

#[test]
fn a_shared_spool_is_released_after_its_last_block() {
    let store = MemSpoolStore::new(false);
    let mut conversion = start(&store, 0, &mut |_| true);
    let workers = workers(&conversion);
    let mut last_block = HashMap::new();
    let mut blocks_of = HashMap::<_, usize>::new();
    for (index, block) in conversion.plan.blocks.iter().enumerate() {
        let spool = block.spool_range().0;
        last_block.insert(spool, index);
        *blocks_of.entry(spool).or_default() += 1;
    }
    assert!(
        blocks_of.values().any(|&blocks| blocks > 1),
        "a shared spool"
    );
    let live = store.stats().live_spools;
    assert!(live >= last_block.len());

    let blocks = conversion.plan.blocks.len();
    let mut jobs = Vec::new();
    for _ in 0..blocks {
        jobs.push(emit(
            &mut conversion,
            StepWindow {
                max_in_flight: u32::MAX,
                max_bytes: u64::MAX,
            },
        ));
    }
    assert_eq!(store.stats().live_spools, live, "emitting releases nothing");
    // Results arrive in reverse; they are applied as the cursor reaches them.
    let mut arrived = HashMap::new();
    for (id, job) in jobs.iter().rev() {
        arrived.insert(id.index, prepare(&workers[0], job));
        while let Some(next) = conversion.cursor() {
            let Some(bytes) = arrived.remove(&next.index) else {
                break;
            };
            conversion
                .apply_result(next, &bytes, &mut |_| true)
                .unwrap();
            let released = last_block
                .values()
                .filter(|&&last| last <= next.index as usize)
                .count();
            assert_eq!(store.stats().live_spools, live - released, "{next:?}");
        }
    }
    assert!(arrived.is_empty());
    conversion.finish().unwrap();
}
