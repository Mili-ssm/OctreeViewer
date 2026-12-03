use super::*;
use crate::pipeline::{
    hybrid::tiers::{VecPageTier, VecRamTier},
    spool_store::MemSpoolStore,
};

type Store = HybridSpoolStore<VecRamTier, VecPageTier>;

fn store() -> Store {
    let config = HybridConfig::web(u64::MAX);
    HybridSpoolStore::new(VecRamTier::new(), VecPageTier::new(2, None), config, true).unwrap()
}

/// xorshift64: a seeded sequence with no dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

fn read_all(reader: &mut impl Read) -> Vec<u8> {
    let mut out = Vec::new();
    reader.read_to_end(&mut out).unwrap();
    out
}

fn outcome<T>(result: Result<T, ConvertError>) -> Result<(), String> {
    result.map(drop).map_err(|error| error.to_string())
}

fn config(budget: u64, page_bytes: u32, zone_bytes: u64) -> HybridConfig {
    HybridConfig {
        ram_budget_bytes: budget,
        page_bytes,
        zone_bytes,
    }
}

fn spilling_store(budget: u64, zones: u32, quota: Option<u64>, page: u32, zone: u64) -> Store {
    HybridSpoolStore::new(
        VecRamTier::new(),
        VecPageTier::new(zones, quota),
        config(budget, page, zone),
        true,
    )
    .unwrap()
}

fn is_spilled(store: &Store, id: u64) -> bool {
    lock(&store.inner.state).spools[&SpoolId(id)].spilled
}

#[test]
fn matches_mem_store_on_a_random_operation_sequence() {
    random_sequence(&store(), 0x9E37_79B9_7F4A_7C15);
}

#[test]
fn without_zones_nothing_spills_and_the_budget_stays_soft() {
    let store = spilling_store(0, 0, None, HYBRID_PAGE_BYTES, HYBRID_ZONE_BYTES);
    random_sequence(&store, 0x2545_F491_4F6C_DD1D);
    let stats = store.stats();
    assert_eq!(stats.spilled_spools, 0, "{stats:?}");
    assert!(stats.over_budget_peak_bytes > 0, "{stats:?}");
}

#[test]
fn spilling_matches_mem_store_on_random_operation_sequences() {
    for (budget, seed) in [
        (64 * 1024, 0xDEAD_BEEF_1234_5678),
        (0, 0x0123_4567_89AB_CDEF),
    ] {
        // Small zones exercise page lists, tails and zone release.
        let hybrid = spilling_store(budget, 2048, None, 64 * 1024, 1 << 20);
        random_sequence(&hybrid, seed);
        let stats = hybrid.stats();
        assert!(
            stats.spilled_spools > 5 && stats.page_read_bytes > 0,
            "{stats:?}"
        );
        assert!(stats.zones_released > 0, "{stats:?}");
        assert!(hybrid.inner.ram.max_read_len() <= SPOOL_IO_BUFFER_BYTES);
        assert!(hybrid.inner.pages.max_read_len() <= SPOOL_IO_BUFFER_BYTES);
    }
}

fn random_sequence(hybrid: &Store, seed: u64) {
    let mem = MemSpoolStore::new(true);
    let mut rng = Rng(seed);
    let mut next_id = 1u64;
    let mut data = Vec::new();
    let mut compared_reads = 0;
    for _ in 0..4000 {
        // Mostly existing ids, sometimes an unknown one, to compare errors too.
        let id = SpoolId(1 + rng.next(next_id + 1));
        match rng.next(8) {
            0 => {
                let id = SpoolId(next_id);
                next_id += 1;
                assert_eq!(outcome(hybrid.create(id, 1)), outcome(mem.create(id, 1)));
            }
            1 | 2 => {
                let size = match rng.next(6) {
                    0 => 0,
                    1 => 1_500_000 + rng.next(1_000_000) as usize,
                    2 => 30_000 + rng.next(10_000) as usize,
                    _ => rng.next(5_000) as usize,
                };
                data.clear();
                data.extend((0..size).map(|_| rng.next(256) as u8));
                assert_eq!(
                    outcome(hybrid.append(id, &data)),
                    outcome(mem.append(id, &data))
                );
            }
            3 => assert_eq!(outcome(hybrid.close(id)), outcome(mem.close(id))),
            4 => {
                let (a, b) = (hybrid.len(id), mem.len(id));
                assert_eq!(a.as_ref().ok(), b.as_ref().ok());
                assert_eq!(outcome(a), outcome(b));
            }
            5 | 6 => {
                let total = mem.len(id).unwrap_or(0);
                let offset = rng.next(total + 2);
                let extent = SpoolExtent {
                    offset,
                    len: rng.next(total + 2),
                };
                match (hybrid.reader(id, extent), mem.reader(id, extent)) {
                    (Ok(mut a), Ok(mut b)) => {
                        compared_reads += 1;
                        assert_eq!(read_all(&mut a), read_all(&mut b));
                    }
                    (a, b) => assert_eq!(outcome(a), outcome(b)),
                }
            }
            _ => assert_eq!(outcome(hybrid.delete(id)), outcome(mem.delete(id))),
        }
    }
    assert!(compared_reads > 50, "{compared_reads}");
    assert_eq!(hybrid.stats().live_payload_bytes, mem.stats().live_bytes);
    // Logical counters match; the stored ones add 8 header bytes per frame to random data.
    let (a, b) = (
        hybrid.ledger_totals().unwrap(),
        mem.ledger_totals().unwrap(),
    );
    assert_eq!((a.written, a.peak_live), (b.written, b.peak_live));
    assert!(a.physical_written >= a.written, "{a:?}");
    assert!(a.physical_written - a.written < a.written / 100, "{a:?}");
    for raw in 1..next_id {
        let id = SpoolId(raw);
        assert_eq!(outcome(hybrid.close(id)), outcome(mem.close(id)));
        assert_eq!(outcome(hybrid.delete(id)), outcome(mem.delete(id)));
    }
    assert_eq!((hybrid.live_ids(), hybrid.segment_count()), (0, 0));
    let stats = hybrid.stats();
    assert_eq!((stats.pages_in_use, stats.ram_retained_bytes), (0, 0));
    assert_eq!(hybrid.inner.ram.segment_count(), 0);
}

/// Incompressible bytes: frames are stored raw, so a spool's stored size is its length plus
/// 8 bytes per 8192-byte frame, and the size-driven tests below stay predictable.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut rng = Rng(seed | 1);
    (0..len).map(|_| rng.next(256) as u8).collect()
}

fn stored_len(store: &Store, id: u64) -> u64 {
    lock(&store.inner.state).spools[&SpoolId(id)].stored_len
}

fn filled(store: &Store, id: u64, len: usize) -> SpoolId {
    let spool = SpoolId(id);
    store.create(spool, 1).unwrap();
    store.append(spool, &noise(len, id + 1)).unwrap();
    let id = spool;
    store.close(id).unwrap();
    id
}

#[test]
fn tier_reads_never_exceed_the_io_buffer() {
    let store = store();
    let id = filled(&store, 1, 3_000_000);
    let mut reader = store
        .reader(
            id,
            SpoolExtent {
                offset: 5,
                len: 2_999_000,
            },
        )
        .unwrap();
    let mut big = vec![0; 4 << 20];
    let mut total = 0;
    loop {
        let n = reader.read(&mut big).unwrap();
        if n == 0 {
            break;
        }
        total += n;
    }
    assert_eq!(total, 2_999_000);
    assert!(store.inner.ram.max_read_len() <= SPOOL_IO_BUFFER_BYTES);
}

#[test]
fn segments_double_up_to_the_cap_and_the_last_is_trimmed_on_close() {
    let store = store();
    let id = SpoolId(1);
    store.create(id, 1).unwrap();
    // 32+64+128+256+512 KiB = 992 KiB, then 1 MiB segments.
    store.append(id, &noise(992 * 1024 + 1, 1)).unwrap();
    let k = 1024;
    assert_eq!(
        store.segment_capacities(id),
        [32 * k, 64 * k, 128 * k, 256 * k, 512 * k, 1024 * k]
    );
    store.append(id, &noise(1024 * 1024, 2)).unwrap();
    assert_eq!(store.segment_capacities(id).len(), 7);
    store.close(id).unwrap();
    // The sixth segment fills up and the seventh keeps 1 byte: one 32 KiB step.
    let caps = store.segment_capacities(id);
    assert_eq!(
        caps[..6],
        [32 * k, 64 * k, 128 * k, 256 * k, 512 * k, 1024 * k]
    );
    assert_eq!(caps[6], 32 * k);
    assert_eq!(
        store.stats().ram_retained_bytes,
        caps.iter().map(|c| u64::from(*c)).sum::<u64>()
    );
    assert_eq!(store.inner.ram.segment_count(), 7);
}

#[test]
fn delete_fails_while_a_reader_is_alive() {
    let store = store();
    let id = filled(&store, 1, 100);
    let reader = store
        .reader(
            id,
            SpoolExtent {
                offset: 0,
                len: 100,
            },
        )
        .unwrap();
    let error = store.delete(id).unwrap_err().to_string();
    assert!(error.contains("spool has a live reader"), "{error}");
    drop(reader);
    store.delete(id).unwrap();
    assert_eq!((store.live_ids(), store.segment_count()), (0, 0));
    assert_eq!(store.stats().ram_retained_bytes, 0);
    assert_eq!(store.inner.ram.segment_count(), 0);
}

#[test]
fn freed_segment_keys_are_reused() {
    let store = store();
    let a = filled(&store, 1, 10);
    store.delete(a).unwrap();
    filled(&store, 2, 10);
    assert_eq!(lock(&store.inner.state).next_key, 1);
}

#[test]
fn a_spilled_input_is_read_from_pages_while_its_children_spill() {
    let store = spilling_store(0, 8, None, 64 * 1024, 1 << 22);
    let mut rng = Rng(42);
    let input: Vec<u8> = (0..1_300_000).map(|_| rng.next(256) as u8).collect();
    let id = SpoolId(1);
    store.create(id, 1).unwrap();
    store.append(id, &input).unwrap();
    store.close(id).unwrap();
    let extent = SpoolExtent {
        offset: 0,
        len: input.len() as u64,
    };
    let mut reader = store.reader(id, extent).unwrap();
    let mut seen = Vec::new();
    let mut chunk = vec![0; 20_000];
    let before = store.stats().spilled_spools;
    for child in 10..40u64 {
        let child_id = SpoolId(child);
        let bytes = vec![child as u8; 30_000 + rng.next(60_000) as usize];
        store.create(child_id, 1).unwrap();
        for piece in bytes.chunks(7_000) {
            store.append(child_id, piece).unwrap();
        }
        store.close(child_id).unwrap();
        let n = reader.read(&mut chunk).unwrap();
        seen.extend_from_slice(&chunk[..n]);
    }
    reader.read_to_end(&mut seen).unwrap();
    assert_eq!(seen, input);
    assert!(store.stats().spilled_spools > before + 10);
    drop(reader);
    store.delete(id).unwrap();
}

#[test]
fn a_pinned_ram_input_is_skipped_by_the_policy() {
    let store = spilling_store(u64::MAX, 8, None, 64 * 1024, 1 << 22);
    let input = noise(300_000, 5);
    let id = SpoolId(1);
    store.create(id, 1).unwrap();
    store.append(id, &input).unwrap();
    store.close(id).unwrap();
    let extent = SpoolExtent {
        offset: 0,
        len: input.len() as u64,
    };
    let mut reader = store.reader(id, extent).unwrap();
    // From here every allocation is over budget.
    lock(&store.inner.state).budget = 0;
    let mut seen = Vec::new();
    let mut chunk = vec![0; 10_000];
    for child in 10..60u64 {
        let child_id = SpoolId(child);
        store.create(child_id, 1).unwrap();
        for piece in noise(90_000, child).chunks(5_000) {
            store.append(child_id, piece).unwrap();
            assert!(!is_spilled(&store, 1), "the pinned input was spilled");
        }
        store.close(child_id).unwrap();
        let n = reader.read(&mut chunk).unwrap();
        seen.extend_from_slice(&chunk[..n]);
    }
    reader.read_to_end(&mut seen).unwrap();
    assert_eq!(seen, input);
    let stats = store.stats();
    assert!(stats.spilled_spools >= 50, "{stats:?}");
    assert!(stats.over_budget_peak_bytes >= 300_000, "{stats:?}");
    drop(reader);
    // Unpinned, the input is a normal victim at the next allocation.
    store.create(SpoolId(99), 1).unwrap();
    store.append(SpoolId(99), &[1]).unwrap();
    assert!(is_spilled(&store, 1));
    assert_eq!(read_all(&mut store.reader(id, extent).unwrap()), input);
}

#[test]
fn a_failed_append_poisons_the_spool_and_delete_releases_it() {
    let store = spilling_store(0, 1, Some(100_000), 256 * 1024, 1 << 30);
    let id = SpoolId(1);
    store.create(id, 1).unwrap();
    // The spill that fails is triggered by a segment allocation partway through an append.
    let error = (0..10)
        .find_map(|seed| store.append(id, &noise(100_000, seed)).err())
        .expect("the page quota is exhausted within 1 MB");
    let ConvertError::Io(error) = error else {
        panic!("expected an I/O error");
    };
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    let extent = SpoolExtent { offset: 0, len: 0 };
    for message in [
        store.append(id, b"x").unwrap_err().to_string(),
        store.close(id).unwrap_err().to_string(),
        store.reader(id, extent).err().unwrap().to_string(),
    ] {
        assert!(message.contains("earlier write failed"), "{message}");
    }
    store.delete(id).unwrap();
    assert_eq!((store.live_ids(), store.segment_count()), (0, 0));
    let stats = store.stats();
    assert_eq!((stats.pages_in_use, stats.ram_retained_bytes), (0, 0));
    assert_eq!(stats.live_payload_bytes, 0);
    assert_eq!(store.inner.ram.segment_count(), 0);
}

#[test]
fn a_short_page_write_is_a_storage_full_error() {
    let store = spilling_store(0, 1, Some(100_000), 256 * 1024, 1 << 30);
    let id = SpoolId(1);
    store.create(id, 1).unwrap();
    store.append(id, &noise(300_000, 6)).unwrap();
    let ConvertError::Io(error) = store.close(id).unwrap_err() else {
        panic!("expected an I/O error");
    };
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert_eq!(
        error.to_string(),
        "storage is full writing spill zone 0: wrote 100000 of 262144 bytes"
    );
    assert_eq!(store.stats().pages_in_use, 0);
}

#[test]
fn exhausted_zones_are_reported() {
    // One zone of two 64 KiB pages.
    let store = spilling_store(0, 1, None, 64 * 1024, 128 * 1024);
    filled(&store, 1, 40_000);
    filled(&store, 2, 40_000);
    let id = SpoolId(3);
    store.create(id, 1).unwrap();
    store.append(id, &noise(40_000, 7)).unwrap();
    let error = store.close(id).unwrap_err().to_string();
    assert!(error.contains("spill zones exhausted"), "{error}");
}

#[test]
fn empty_zones_are_released_and_low_pages_are_reused() {
    let store = spilling_store(0, 3, None, 64 * 1024, 128 * 1024);
    for id in 1..=4 {
        filled(&store, id, 40_000);
    }
    let stats = store.stats();
    assert_eq!((stats.pages_in_use, stats.pages_peak), (4, 4));
    assert_eq!(
        store.inner.pages.zone_len(1),
        64 * 1024 + stored_len(&store, 4) as usize
    );
    // Pages 2 and 3 fill zone 1.
    store.delete(SpoolId(3)).unwrap();
    assert_eq!(store.stats().zones_released, 0);
    store.delete(SpoolId(4)).unwrap();
    assert_eq!(store.stats().zones_released, 1);
    assert_eq!(store.inner.pages.zone_len(1), 0);
    // Page 0 frees up and is reused before any higher one.
    store.delete(SpoolId(1)).unwrap();
    filled(&store, 5, 40_000);
    filled(&store, 6, 40_000);
    let stats = store.stats();
    assert_eq!((stats.pages_in_use, stats.pages_peak), (3, 4));
    assert_eq!(lock(&store.inner.state).spools[&SpoolId(5)].pages, [0]);
    assert_eq!(lock(&store.inner.state).spools[&SpoolId(6)].pages, [2]);
}

#[test]
fn victims_follow_the_four_tier_order() {
    let store = spilling_store(u64::MAX, 4, None, 64 * 1024, 1 << 22);
    // Closed without a hint: 5 closes before 6.
    filled(&store, 5, 10_000);
    filled(&store, 6, 20_000);
    // Consume ranks: the highest goes first.
    filled(&store, 3, 10_000);
    filled(&store, 4, 10_000);
    store.hint_consume_rank(SpoolId(3), 5);
    store.hint_consume_rank(SpoolId(4), 9);
    // Retained: the largest goes first, and it beats a rank.
    filled(&store, 1, 30_000);
    filled(&store, 2, 50_000);
    store.hint_retained(SpoolId(1));
    store.hint_retained(SpoolId(2));
    store.hint_consume_rank(SpoolId(2), 100);
    // Open spools of at least a page: the largest goes first; a small one never.
    for (id, len) in [(7, 70_000), (8, 100_000), (9, 1_000)] {
        store.create(SpoolId(id), 1).unwrap();
        store.append(SpoolId(id), &noise(len, id)).unwrap();
    }
    // A pinned retained spool is skipped.
    filled(&store, 10, 90_000);
    store.hint_retained(SpoolId(10));
    let pin = store
        .reader(SpoolId(10), SpoolExtent { offset: 0, len: 1 })
        .unwrap();
    let mut order = Vec::new();
    loop {
        let mut guard = lock(&store.inner.state);
        let Some(id) = guard.pick_victim() else { break };
        store.inner.spill_spool(&mut guard, id).unwrap();
        order.push(id.0);
    }
    assert_eq!(order, [2, 1, 4, 3, 5, 6, 8, 7]);
    assert!(!is_spilled(&store, 10) && !is_spilled(&store, 9));
    drop(pin);
}

#[test]
fn an_open_spilled_spool_keeps_a_one_page_tail() {
    let store = spilling_store(0, 2, None, 64 * 1024, 1 << 22);
    let mem = MemSpoolStore::new(false);
    let id = SpoolId(1);
    store.create(id, 1).unwrap();
    mem.create(id, 1).unwrap();
    let data = noise(400_000, 8);
    for piece in data.chunks(50_000) {
        store.append(id, piece).unwrap();
        mem.append(id, piece).unwrap();
    }
    assert!(is_spilled(&store, 1));
    assert_eq!(store.segment_capacities(id), [64 * 1024]);
    assert_eq!(store.stats().ram_retained_bytes, 64 * 1024);
    store.close(id).unwrap();
    mem.close(id).unwrap();
    assert_eq!(store.segment_count(), 0);
    assert_eq!(store.stats().ram_retained_bytes, 0);
    let extent = SpoolExtent {
        offset: 3,
        len: 399_000,
    };
    assert_eq!(
        read_all(&mut store.reader(id, extent).unwrap()),
        read_all(&mut mem.reader(id, extent).unwrap())
    );
}

/// Fixed-size records whose coordinates grow slowly: compressible like real spools.
fn records(count: usize, record_bytes: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(count * record_bytes);
    for index in 0..count {
        let mut record = vec![0xAB_u8; record_bytes];
        record[..8].copy_from_slice(&(index as u64 * 3).to_le_bytes());
        data.extend_from_slice(&record);
    }
    data
}

fn read_range(store: &Store, id: SpoolId, offset: u64, len: u64) -> Vec<u8> {
    read_all(&mut store.reader(id, SpoolExtent { offset, len }).unwrap())
}

#[test]
fn framed_spools_read_back_across_frames_before_and_after_a_spill() {
    let store = spilling_store(u64::MAX, 8, None, 64 * 1024, 1 << 22);
    let record_bytes = 12;
    let data = records(400_000, record_bytes);
    let id = SpoolId(1);
    store.create(id, record_bytes).unwrap();
    // Odd sizes: partial records carry over, one append is larger than a segment, and after
    // the spill the pieces cross page boundaries.
    let mut rng = Rng(7);
    let mut at = 0;
    while at < data.len() {
        let step = match rng.next(4) {
            0 => 1_200_000,
            1 => 1,
            _ => 1 + rng.next(70_000) as usize,
        };
        let end = (at + step).min(data.len());
        store.append(id, &data[at..end]).unwrap();
        at = end;
        if at > 2_000_000 && !is_spilled(&store, 1) {
            // Spill while open: later appends go through the tail page.
            let mut guard = lock(&store.inner.state);
            store.inner.spill_spool(&mut guard, id).unwrap();
        }
    }
    assert!(is_spilled(&store, 1));
    store.close(id).unwrap();
    assert_eq!(store.len(id).unwrap(), data.len() as u64);
    let check = |store: &Store| {
        let mut rng = Rng(99);
        for _ in 0..200 {
            let offset = rng.next(data.len() as u64);
            let len = rng.next(data.len() as u64 - offset + 1).min(300_000);
            assert_eq!(
                read_range(store, id, offset, len),
                data[offset as usize..(offset + len) as usize]
            );
        }
        assert_eq!(read_range(store, id, 0, data.len() as u64), data);
    };
    check(&store);

    // The same spool entirely in RAM.
    let ram = spilling_store(u64::MAX, 8, None, 64 * 1024, 1 << 22);
    ram.create(id, record_bytes).unwrap();
    for piece in data.chunks(100_003) {
        ram.append(id, piece).unwrap();
    }
    ram.close(id).unwrap();
    assert!(!is_spilled(&ram, 1));
    check(&ram);
    let mut guard = lock(&ram.inner.state);
    ram.inner.spill_spool(&mut guard, id).unwrap();
    drop(guard);
    check(&ram);
}

#[test]
fn source_stays_raw_and_reads_by_offset() {
    let store = spilling_store(u64::MAX, 8, None, 64 * 1024, 1 << 22);
    let data = records(50_000, 8);
    store.create(SpoolId::SOURCE, 1).unwrap();
    store.append(SpoolId::SOURCE, &data).unwrap();
    store.close(SpoolId::SOURCE).unwrap();
    assert!(store.stats().ram_retained_bytes >= data.len() as u64);
    assert_eq!(
        read_range(&store, SpoolId::SOURCE, 1234, 5000),
        data[1234..6234]
    );
    let totals = store.ledger_totals().unwrap();
    assert_eq!(totals.physical_written, totals.written);
}

#[test]
fn compressible_spools_hold_and_spill_fewer_bytes_than_their_length() {
    let record_bytes = 16;
    let data = records(300_000, record_bytes);
    let logical = data.len() as u64;
    let fill = |store: &Store| {
        let id = SpoolId(1);
        store.create(id, record_bytes).unwrap();
        for piece in data.chunks(50_000) {
            store.append(id, piece).unwrap();
        }
        store.close(id).unwrap();
        assert_eq!(read_range(store, id, 0, logical), data);
    };
    // Budget below the logical size: uncompressed it would have to spill ~4.8 MB.
    let roomy = spilling_store(2 << 20, 8, None, 64 * 1024, 1 << 22);
    fill(&roomy);
    let stats = roomy.stats();
    assert_eq!(stats.spilled_spools, 0, "{stats:?}");
    assert!(stats.ram_retained_bytes < logical / 4, "{stats:?}");
    assert_eq!(stats.live_payload_bytes, logical);
    let totals = roomy.ledger_totals().unwrap();
    assert_eq!(totals.written, logical);
    assert!(totals.physical_written < logical / 4, "{totals:?}");
    assert_eq!(totals.physical_peak_live, totals.physical_written);

    // A budget below the stored size still spills, and only the stored bytes reach pages.
    let tight = spilling_store(1, 8, None, 64 * 1024, 1 << 22);
    fill(&tight);
    let stats = tight.stats();
    assert!(stats.spilled_spools > 0, "{stats:?}");
    assert!(stats.spilled_bytes < logical / 4, "{stats:?}");
    assert_eq!(
        stats.spilled_bytes,
        tight.ledger_totals().unwrap().physical_written
    );
}

#[test]
fn a_partial_record_cannot_be_closed_and_a_zero_record_size_is_rejected() {
    let store = store();
    assert!(store.create(SpoolId(1), 0).is_err());
    store.create(SpoolId(2), 4).unwrap();
    store.append(SpoolId(2), &[1, 2, 3, 4, 5]).unwrap();
    let error = store.close(SpoolId(2)).unwrap_err().to_string();
    assert!(error.contains("whole number of records"), "{error}");
}
