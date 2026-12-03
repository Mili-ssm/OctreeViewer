//! `StoredRead` against `SpoolStore::reader`: the stored bytes, decoded elsewhere, are the bytes
//! the reader yields.

use std::io::Read;

use super::*;
use crate::pipeline::{
    hybrid::{
        HybridConfig, HybridSpoolStore,
        tiers::{VecPageTier, VecRamTier},
    },
    spool_frame::MAX_FRAME_RECORDS,
};

const RECORD_BYTES: usize = 13;
const RECORDS: usize = 3 * MAX_FRAME_RECORDS + 1_000;

type Hybrid = HybridSpoolStore<VecRamTier, VecPageTier>;

/// Records with a counter in the first bytes and a few distinct values after it.
fn records(count: usize, salt: u8) -> Vec<u8> {
    let mut data = Vec::with_capacity(count * RECORD_BYTES);
    for index in 0..count {
        let mut record = [salt; RECORD_BYTES];
        record[..8].copy_from_slice(&(index as u64 * 3).to_le_bytes());
        record[8] = (index % 5) as u8;
        data.extend_from_slice(&record);
    }
    data
}

fn spool<S: SpoolStore>(store: &S, id: u64, count: usize) -> Vec<u8> {
    let data = records(count, id as u8);
    store.create(SpoolId(id), RECORD_BYTES).unwrap();
    // Odd ids append in small pieces (short frames, carries); even ids at once (full frames).
    let piece = if id % 2 == 1 {
        RECORD_BYTES * 1_000 + 7
    } else {
        data.len()
    };
    for chunk in data.chunks(piece) {
        store.append(SpoolId(id), chunk).unwrap();
    }
    store.close(SpoolId(id)).unwrap();
    data
}

fn hybrid() -> Hybrid {
    // Room for roughly one compressed spool: the others spill.
    let config = HybridConfig {
        ram_budget_bytes: 120 * 1024,
        page_bytes: 64 * 1024,
        zone_bytes: 1 << 20,
    };
    HybridSpoolStore::new(VecRamTier::new(), VecPageTier::new(64, None), config, true).unwrap()
}

fn frame_bytes() -> u64 {
    (MAX_FRAME_RECORDS * RECORD_BYTES) as u64
}

fn record(index: u64) -> SpoolExtent {
    SpoolExtent {
        offset: index * RECORD_BYTES as u64,
        len: RECORD_BYTES as u64,
    }
}

/// Whole spool, mid-frame starts and ends, one record, the last record, inside one frame, across
/// three frames, empty.
fn extents() -> Vec<(&'static str, SpoolExtent)> {
    let total = (RECORDS * RECORD_BYTES) as u64;
    let frame = frame_bytes();
    vec![
        (
            "whole",
            SpoolExtent {
                offset: 0,
                len: total,
            },
        ),
        (
            "starts mid-frame",
            SpoolExtent {
                offset: frame + 5 * RECORD_BYTES as u64,
                len: total - frame - 5 * RECORD_BYTES as u64,
            },
        ),
        (
            "ends mid-frame",
            SpoolExtent {
                offset: 0,
                len: frame + 7 * RECORD_BYTES as u64,
            },
        ),
        ("one record", record(100)),
        ("last record", record(RECORDS as u64 - 1)),
        (
            "first record of a later frame",
            record(MAX_FRAME_RECORDS as u64),
        ),
        (
            "inside one frame",
            SpoolExtent {
                offset: 10 * RECORD_BYTES as u64,
                len: 500 * RECORD_BYTES as u64,
            },
        ),
        (
            "across three frames",
            SpoolExtent {
                offset: frame - 3 * RECORD_BYTES as u64,
                len: frame + frame + 9 * RECORD_BYTES as u64,
            },
        ),
        (
            "empty",
            SpoolExtent {
                offset: 11 * RECORD_BYTES as u64,
                len: 0,
            },
        ),
    ]
}

fn via_stored<S: StoredRead>(
    store: &S,
    id: SpoolId,
    extent: SpoolExtent,
) -> (StoredExtent, Vec<u8>) {
    let mut stored_bytes = Vec::new();
    let stored = store.read_stored(id, extent, &mut stored_bytes).unwrap();
    let mut out = Vec::new();
    stored_reader(&stored_bytes, stored, RECORD_BYTES)
        .unwrap()
        .read_to_end(&mut out)
        .unwrap();
    (stored, out)
}

fn via_reader<S: SpoolStore>(store: &S, id: SpoolId, extent: SpoolExtent) -> Vec<u8> {
    let mut out = Vec::new();
    store
        .reader(id, extent)
        .unwrap()
        .read_to_end(&mut out)
        .unwrap();
    out
}

fn assert_same_bytes<S: StoredRead>(store: &S, ids: &[u64]) {
    for &id in ids {
        for (label, extent) in extents() {
            let (_, decoded) = via_stored(store, SpoolId(id), extent);
            let expected = via_reader(store, SpoolId(id), extent);
            assert_eq!(decoded.len(), expected.len(), "spool {id}: {label}");
            assert!(decoded == expected, "spool {id}: {label}");
        }
    }
}

#[test]
fn stored_bytes_decode_to_what_the_reader_yields() {
    let mem = MemSpoolStore::new(false);
    spool(&mem, 1, RECORDS);
    assert_same_bytes(&mem, &[1]);

    let hybrid = hybrid();
    let ids = [1, 2, 3, 4];
    for id in ids {
        spool(&hybrid, id, RECORDS);
    }
    let stats = hybrid.stats();
    let in_ram = ids
        .iter()
        .filter(|id| !hybrid.segment_capacities(SpoolId(**id)).is_empty())
        .count();
    assert!(stats.spilled_spools > 0, "{stats:?}");
    assert!(in_ram > 0, "no spool is left in RAM: {stats:?}");
    assert_same_bytes(&hybrid, &ids);
    assert!(hybrid.stats().page_read_bytes > stats.page_read_bytes);
}

#[test]
fn a_raw_spool_is_copied_without_frames() {
    let hybrid = hybrid();
    let data = records(RECORDS, 9);
    hybrid.create(SpoolId::SOURCE, RECORD_BYTES).unwrap();
    hybrid.append(SpoolId::SOURCE, &data).unwrap();
    hybrid.close(SpoolId::SOURCE).unwrap();
    for (label, extent) in extents() {
        let (stored, decoded) = via_stored(&hybrid, SpoolId::SOURCE, extent);
        assert_eq!(
            (stored.framed, stored.skip, stored.len),
            (false, 0, extent.len),
            "{label}"
        );
        let start = extent.offset as usize;
        assert!(
            decoded == data[start..start + extent.len as usize],
            "{label}"
        );
    }
}

#[test]
fn an_extent_starting_inside_a_frame_reports_its_skip() {
    let hybrid = hybrid();
    spool(&hybrid, 2, RECORDS);
    let extent = record(MAX_FRAME_RECORDS as u64 + 3);
    let mut bytes = Vec::new();
    let stored = hybrid.read_stored(SpoolId(2), extent, &mut bytes).unwrap();
    assert_eq!(
        stored,
        StoredExtent {
            framed: true,
            skip: 3 * RECORD_BYTES as u64,
            len: RECORD_BYTES as u64
        }
    );
    // Only the frame holding the record travels, not those before it.
    let whole = via_stored_len(
        &hybrid,
        SpoolExtent {
            offset: 0,
            len: (RECORDS * RECORD_BYTES) as u64,
        },
    );
    assert!(bytes.len() < whole / 2, "{} of {whole}", bytes.len());
}

fn via_stored_len<S: StoredRead>(store: &S, extent: SpoolExtent) -> usize {
    let mut bytes = Vec::new();
    store.read_stored(SpoolId(2), extent, &mut bytes).unwrap();
    bytes.len()
}

#[test]
fn reading_stored_bytes_leaves_nothing_pinned() {
    let hybrid = hybrid();
    spool(&hybrid, 1, RECORDS);
    spool(&hybrid, 2, RECORDS);
    let mut bytes = vec![1, 2, 3];
    hybrid
        .read_stored(SpoolId(1), record(5), &mut bytes)
        .unwrap();
    assert_eq!(&bytes[..3], [1, 2, 3], "bytes are appended");
    hybrid.delete(SpoolId(1)).unwrap();
    hybrid.delete(SpoolId(2)).unwrap();
    assert_eq!(hybrid.live_ids(), 0);
}

fn failures<S: StoredRead>(store: &S, requests: &[(u64, SpoolExtent)]) {
    for &(id, extent) in requests {
        let mut out = vec![7];
        let stored = store.read_stored(SpoolId(id), extent, &mut out).err();
        let reader = store.reader(SpoolId(id), extent).err();
        assert_eq!(
            stored.map(|e| e.to_string()),
            reader.map(|e| e.to_string()),
            "spool {id} {extent:?}"
        );
        assert_eq!(out, [7], "out is left as it was");
    }
}

#[test]
fn requests_outside_the_spool_are_errors() {
    let mem = MemSpoolStore::new(false);
    let hybrid = hybrid();
    let total = (RECORDS * RECORD_BYTES) as u64;
    spool(&mem, 1, RECORDS);
    spool(&hybrid, 1, RECORDS);
    mem.create(SpoolId(2), RECORD_BYTES).unwrap();
    hybrid.create(SpoolId(2), RECORD_BYTES).unwrap();
    let past_end = SpoolExtent {
        offset: total - 1,
        len: 2,
    };
    let overflow = SpoolExtent {
        offset: u64::MAX,
        len: 2,
    };
    let requests = [(1, past_end), (1, overflow), (2, record(0)), (3, record(0))];
    failures(&mem, &requests);
    failures(&hybrid, &requests);
}

#[test]
fn stored_bytes_that_do_not_hold_the_extent_are_errors() {
    let mem = MemSpoolStore::new(false);
    spool(&mem, 1, 10);
    let mut bytes = Vec::new();
    let stored = mem.read_stored(SpoolId(1), record(2), &mut bytes).unwrap();
    assert!(stored_reader(&bytes[..bytes.len() - 1], stored, RECORD_BYTES).is_err());

    let hybrid = hybrid();
    spool(&hybrid, 1, RECORDS);
    let mut bytes = Vec::new();
    let stored = hybrid
        .read_stored(SpoolId(1), record(2), &mut bytes)
        .unwrap();
    let mut short = stored_reader(&bytes[..bytes.len() - 1], stored, RECORD_BYTES).unwrap();
    assert!(short.read_to_end(&mut Vec::new()).is_err());
    let mut small: &[u8] = &bytes[..3];
    assert!(
        crate::pipeline::spool_frame::ReadAt::read_at(&mut small, 2, &mut [0; 4]).is_err(),
        "a slice read past the end is an error"
    );
}
