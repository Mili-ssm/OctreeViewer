use super::*;
use viewer_convert_core::pipeline::spool_frame::{FrameHeader, MAX_FRAME_RECORDS};

fn message(result: Result<impl Sized, ConvertError>) -> String {
    result.err().expect("the call must be rejected").to_string()
}

#[test]
fn source_spool_id_cannot_be_reused_and_delete_removes_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), true);
    store.create(SpoolId::SOURCE, 1).unwrap();
    store.append(SpoolId::SOURCE, b"source").unwrap();
    store.close(SpoolId::SOURCE).unwrap();
    assert!(dir.path().join("source.spool").exists());
    store.delete(SpoolId::SOURCE).unwrap();
    assert!(!dir.path().join("source.spool").exists());
    assert!(message(store.create(SpoolId::SOURCE, 1)).contains("already used"));
}

#[test]
fn file_store_matches_the_lifecycle_and_native_names() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), true);
    store.create(SpoolId::SOURCE, 1).unwrap();
    store.append(SpoolId::SOURCE, b"source").unwrap();
    store.close(SpoolId::SOURCE).unwrap();
    store.create(SpoolId(7), 1).unwrap();
    assert!(!dir.path().join("spool-7.spool").exists(), "created lazily");
    store.append(SpoolId(7), b"ab").unwrap();
    store.append(SpoolId(7), b"cd").unwrap();
    assert!(message(store.reader(SpoolId(7), SpoolExtent { offset: 0, len: 4 })).contains("read"));
    store.close(SpoolId(7)).unwrap();
    assert_eq!(
        fs::read(dir.path().join("source.spool")).unwrap(),
        b"source"
    );
    assert_eq!(
        fs::metadata(dir.path().join("spool-7.spool"))
            .unwrap()
            .len(),
        20
    );
    let mut out = Vec::new();
    store
        .reader(SpoolId(7), SpoolExtent { offset: 1, len: 2 })
        .unwrap()
        .read_to_end(&mut out)
        .unwrap();
    assert_eq!(out, b"bc");
    assert!(message(store.append(SpoolId(7), b"e")).contains("append"));
    store.delete(SpoolId(7)).unwrap();
    store.delete(SpoolId::SOURCE).unwrap();
    assert!(message(store.create(SpoolId(7), 1)).contains("already used"));
    assert_eq!(
        store.ledger_totals(),
        Some(LedgerTotals {
            written: 10,
            peak_live: 10,
            // Source raw (6) + two 2-byte raw frames of 10 bytes each.
            physical_written: 26,
            physical_peak_live: 26,
        })
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn create_rejects_a_zero_record_size() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    assert!(message(store.create(SpoolId(3), 0)).contains("record size"));
}

const RECORD: usize = 42;

/// Compressible records: a counter in the first bytes, constant tail.
fn records(count: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(count * RECORD);
    for index in 0..count {
        let mut record = [0x5A_u8; RECORD];
        record[..8].copy_from_slice(&(index as u64 * 3).to_le_bytes());
        data.extend_from_slice(&record);
    }
    data
}

/// Logical start of every frame, read from the file's headers.
fn frame_starts(path: &Path) -> Vec<usize> {
    let bytes = fs::read(path).unwrap();
    let (mut at, mut logical, mut starts) = (0, 0, Vec::new());
    while at < bytes.len() {
        let header = FrameHeader::parse(bytes[at..at + 8].try_into().unwrap());
        starts.push(logical);
        logical += header.logical_len as usize;
        at += 8 + header.stored_len as usize;
    }
    starts
}

fn framed(store: &FileSpoolStore, id: u64, data: &[u8], chunk: usize) -> SpoolId {
    let id = SpoolId(id);
    store.create(id, RECORD).unwrap();
    for part in data.chunks(chunk) {
        store.append(id, part).unwrap();
    }
    store.close(id).unwrap();
    id
}

fn read(store: &FileSpoolStore, id: SpoolId, offset: u64, len: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    store
        .reader(id, SpoolExtent { offset, len })
        .unwrap()
        .read_to_end(&mut out)?;
    Ok(out)
}

#[test]
fn framed_spool_round_trips_unaligned_appends() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    let data = records(20_000);
    let id = framed(&store, 1, &data, 65_536);
    assert_eq!(store.len(id).unwrap(), data.len() as u64);
    assert_eq!(read(&store, id, 0, data.len() as u64).unwrap(), data);
    assert!(
        fs::metadata(dir.path().join("spool-1.spool"))
            .unwrap()
            .len()
            < data.len() as u64
    );
}

#[test]
fn a_carry_before_multi_frame_appends_keeps_offsets_exact() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    // 1_000_003-byte appends leave a varying partial record and split into several frames each.
    let data = records(MAX_FRAME_RECORDS * 70 + 5);
    let id = framed(&store, 1, &data, 1_000_003);
    assert!(lock(&store.open).entries[&id].sparse_index.len() >= 2);
    let starts = frame_starts(&dir.path().join("spool-1.spool"));
    let end = data.len();
    let index: Vec<usize> = lock(&store.open).entries[&id]
        .sparse_index
        .iter()
        .map(|&(logical, _)| usize::try_from(logical).unwrap())
        .collect();
    assert!(
        index.iter().all(|at| starts.contains(at)),
        "index entries are frame starts"
    );
    for &at in starts.iter().chain(&index).filter(|&&at| at > 0) {
        for offset in [at - RECORD, at, (at + RECORD).min(end)] {
            let len = (3 * RECORD).min(end - offset);
            let got = read(&store, id, offset as u64, len as u64).unwrap();
            assert_eq!(got, &data[offset..offset + len], "offset {offset}");
        }
    }
}

#[test]
fn framed_reads_honour_offsets_inside_and_across_frames() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    // More than 64 frames, so the sparse index has several entries.
    let count = MAX_FRAME_RECORDS * 70 + 13;
    let data = records(count);
    let id = framed(&store, 1, &data, 65_536);
    assert!(lock(&store.open).entries[&id].sparse_index.len() >= 2);
    let end = data.len();
    // Exact sparse-index boundaries, the byte before them and a frame start that is not one.
    let index: Vec<usize> = lock(&store.open).entries[&id]
        .sparse_index
        .iter()
        .map(|&(logical, _)| logical as usize)
        .collect();
    assert!(
        index.len() >= 3 && index[1].is_multiple_of(RECORD),
        "{index:?}"
    );
    let mut boundary_cases = Vec::new();
    for &at in &index[1..3] {
        boundary_cases.push((at, RECORD * 3));
        boundary_cases.push((at - RECORD, RECORD * 3));
        boundary_cases.push((at - 1, RECORD + 2));
    }
    let starts = frame_starts(&dir.path().join("spool-1.spool"));
    for frame in [1, 65] {
        boundary_cases.push((starts[frame], RECORD * 5));
        boundary_cases.push((starts[frame] - RECORD, RECORD * 5));
    }
    let cases = boundary_cases.into_iter().chain([
        (0, 42 * 100),
        (42 * 100, 42 * 5),
        (42 * 8191, 42 * 3),
        (42 * 8192 + 42 * 5, 42 * 8192 * 2 + 17),
        (42 * 8192 * 64 + 42, 42 * 8192 + 42 * 9),
        (42 * 8192 * 64 + 1, 100),
        (end - 42, 42),
        (end - 42 * 8192 - 42 * 13, 42 * 8192 + 42 * 13),
        (end, 0),
        (7, 0),
    ]);
    for (offset, len) in cases {
        let got = read(&store, id, offset as u64, len as u64).unwrap();
        assert_eq!(got, data[offset..offset + len], "{offset}+{len}");
    }
}

#[test]
fn ledger_counts_physical_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), true);
    let data = records(5_000);
    let id = framed(&store, 1, &data, 65_536);
    let totals = store.ledger_totals().unwrap();
    assert_eq!(totals.written, data.len() as u64);
    assert!(totals.physical_written < totals.written);
    assert_eq!(
        totals.physical_written,
        fs::metadata(dir.path().join("spool-1.spool"))
            .unwrap()
            .len()
    );
    let ledger = store.ledger.as_ref().unwrap();
    assert_eq!(ledger.live.load(Ordering::Relaxed), data.len() as u64);
    assert_eq!(
        ledger.physical_live.load(Ordering::Relaxed),
        totals.physical_written
    );
    store.delete(id).unwrap();
    assert_eq!(ledger.live.load(Ordering::Relaxed), 0);
    assert_eq!(ledger.physical_live.load(Ordering::Relaxed), 0);
}

#[test]
fn deleted_spools_release_their_frame_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    let id = framed(&store, 1, &records(MAX_FRAME_RECORDS * 3), 1 << 20);
    assert!(!lock(&store.open).entries[&id].sparse_index.is_empty());
    store.delete(id).unwrap();
    let open = lock(&store.open);
    assert_eq!(open.entries[&id].carry.capacity(), 0);
    assert_eq!(open.entries[&id].sparse_index.capacity(), 0);
}

#[test]
fn close_rejects_a_partial_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    store.create(SpoolId(1), RECORD).unwrap();
    store.append(SpoolId(1), &[1; 10]).unwrap();
    assert!(message(store.close(SpoolId(1))).contains("whole number of records"));
}

#[test]
fn source_spool_stays_raw() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), true);
    let data = records(1_000);
    store.create(SpoolId::SOURCE, RECORD).unwrap();
    store.append(SpoolId::SOURCE, &data).unwrap();
    store.close(SpoolId::SOURCE).unwrap();
    assert_eq!(fs::read(dir.path().join("source.spool")).unwrap(), data);
    assert_eq!(
        read(&store, SpoolId::SOURCE, 42, 84).unwrap(),
        data[42..126]
    );
    let totals = store.ledger_totals().unwrap();
    assert_eq!(totals.physical_written, totals.written);
}

#[test]
fn truncated_spool_reports_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    let data = records(MAX_FRAME_RECORDS * 4);
    let id = framed(&store, 1, &data, 1 << 20);
    let path = dir.path().join("spool-1.spool");
    let size = fs::metadata(&path).unwrap().len();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(size / 2)
        .unwrap();
    let error = read(&store, id, 0, data.len() as u64).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    // A start offset past the surviving frames fails when the reader is opened.
    let opened = store.reader(
        id,
        SpoolExtent {
            offset: (data.len() - RECORD) as u64,
            len: RECORD as u64,
        },
    );
    assert!(opened.is_err());
}

#[test]
fn concurrent_readers_of_one_spool_agree() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    let data = records(MAX_FRAME_RECORDS * 5 + 77);
    let id = framed(&store, 1, &data, 65_536);
    std::thread::scope(|scope| {
        for thread in 0..4_usize {
            let (store, data) = (&store, &data);
            scope.spawn(move || {
                let offset = RECORD * (thread * 9_000 + 5);
                let len = RECORD * 10_000;
                let got = read(store, id, offset as u64, len as u64).unwrap();
                assert_eq!(got, data[offset..offset + len]);
            });
        }
    });
}

#[test]
fn a_failed_write_leaves_the_spool_deletable_and_the_ledger_balanced() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), true);
    let data = records(2_000);
    let id = SpoolId(1);
    store.create(id, RECORD).unwrap();
    store.append(id, &data[..RECORD * 1_000]).unwrap();
    let path = dir.path().join("spool-1.spool");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    if File::options().append(true).open(&path).is_ok() {
        return; // permissions are not enforced (running as root)
    }
    assert!(store.append(id, &data[RECORD * 1_000..]).is_err());
    assert!(message(store.append(id, b"x")).contains("earlier write failed"));
    assert!(message(store.close(id)).contains("earlier write failed"));
    store.delete(id).unwrap();
    assert!(!path.exists());
    // A second delete is a lifecycle error, not an I/O error on the missing file.
    assert!(message(store.delete(id)).contains("cannot delete"));
    let ledger = store.ledger.as_ref().unwrap();
    assert_eq!(ledger.live.load(Ordering::Relaxed), 0);
    assert_eq!(ledger.physical_live.load(Ordering::Relaxed), 0);
}

#[test]
fn a_corrupt_header_in_a_skipped_frame_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    let data = records(MAX_FRAME_RECORDS * 3);
    let id = framed(&store, 1, &data, 1 << 20);
    let path = dir.path().join("spool-1.spool");
    let mut bytes = fs::read(&path).unwrap();
    // The first frame is walked over to reach an offset in the second.
    let bad = u32::try_from(RECORD * 7 + 1).unwrap();
    bytes[..4].copy_from_slice(&bad.to_le_bytes());
    fs::write(&path, bytes).unwrap();
    let opened = store.reader(
        id,
        SpoolExtent {
            offset: (RECORD * (MAX_FRAME_RECORDS + 5)) as u64,
            len: RECORD as u64,
        },
    );
    assert!(
        opened
            .err()
            .unwrap()
            .to_string()
            .contains("record multiple")
    );
}

#[test]
fn a_reader_that_failed_keeps_failing() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), false);
    let data = records(MAX_FRAME_RECORDS * 3);
    let id = framed(&store, 1, &data, 1 << 20);
    let path = dir.path().join("spool-1.spool");
    let size = fs::metadata(&path).unwrap().len();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(size / 2)
        .unwrap();
    let mut reader = store
        .reader(
            id,
            SpoolExtent {
                offset: 0,
                len: data.len() as u64,
            },
        )
        .unwrap();
    let mut buf = vec![0; 1 << 20];
    let error = loop {
        if let Err(error) = reader.read(&mut buf) {
            break error;
        }
    };
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(reader.read(&mut buf).is_err());
}

#[test]
fn concurrent_appends_to_distinct_spools_read_back_identically() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSpoolStore::new(dir.path(), true);
    let datas: Vec<Vec<u8>> = (0..4).map(|n| records(20_000 + n * 1_001)).collect();
    std::thread::scope(|scope| {
        for (n, data) in datas.iter().enumerate() {
            let store = &store;
            scope.spawn(move || {
                let chunk = if n == 0 { 65_536 } else { RECORD * 777 };
                framed(store, n as u64 + 1, data, chunk);
            });
        }
    });
    for (n, data) in datas.iter().enumerate() {
        let id = SpoolId(n as u64 + 1);
        assert_eq!(read(&store, id, 0, data.len() as u64).unwrap(), *data);
    }
    let totals = store.ledger_totals().unwrap();
    assert_eq!(
        totals.written,
        datas.iter().map(|d| d.len() as u64).sum::<u64>()
    );
}
