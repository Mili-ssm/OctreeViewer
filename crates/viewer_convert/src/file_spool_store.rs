//! Native spool store: one file per spool under a work directory.
//!
//! `SOURCE` is stored raw (range reads address it by record offset); every other spool
//! is a sequence of byte-plane LZ4 frames (see `spool_frame`), so its file is smaller than its
//! logical length. Offsets in `SpoolExtent` and `len` are always logical.

use std::{
    cell::RefCell,
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Mutex, atomic::Ordering},
};

use viewer_convert_core::ConvertError;
use viewer_convert_core::pipeline::spool_store::{
    LedgerTotals, Phase, SPOOL_IO_BUFFER_BYTES, SpoolAccounting, SpoolExtent, SpoolId, SpoolLedger,
    SpoolStore, entry_in, lifecycle_error, lock,
};

use viewer_convert_core::pipeline::spool_frame::{FrameEncoder, FrameReader, ReadAt, index_start};

thread_local! {
    static ENCODED: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

struct FileEntry {
    phase: Phase,
    /// The file exists on disk (`SOURCE` always; the others from the first append).
    created: bool,
    /// Logical length, including the bytes still in `carry`.
    len: u64,
    /// Size of one record: frames hold whole records only.
    record_bytes: usize,
    /// `SOURCE` only: one writer from `create` to `close`.
    writer: Option<BufWriter<File>>,
    /// Appended bytes that do not yet fill a record (framed spools only).
    carry: Vec<u8>,
    /// Bytes on disk.
    physical_len: u64,
    frames: u64,
    /// `(logical, physical)` offset of the start of frames 0, 64, 128, ...
    sparse_index: Vec<(u64, u64)>,
    /// A write failed: the spool can only be deleted.
    failed: bool,
}

impl FileEntry {
    fn new(phase: Phase, created: bool, len: u64, record_bytes: usize) -> Self {
        Self {
            phase,
            created,
            len,
            record_bytes,
            writer: None,
            carry: Vec::new(),
            physical_len: 0,
            frames: 0,
            sparse_index: Vec::new(),
            failed: false,
        }
    }
}

#[derive(Default)]
struct OpenSpools {
    entries: HashMap<SpoolId, FileEntry>,
}

/// Where a framed append continues; taken from the entry under the lock, so the encoding and the
/// write run outside it (the lifecycle gives each spool a single writer).
struct FrameCursor {
    first: bool,
    record_bytes: usize,
    carry: Vec<u8>,
    logical: u64,
    physical: u64,
    frames: u64,
}

struct FramedAppend {
    carry: Vec<u8>,
    physical: u64,
    frames: u64,
    index: Vec<(u64, u64)>,
}

fn write_frames(path: &Path, cursor: FrameCursor, bytes: &[u8]) -> io::Result<FramedAppend> {
    let mut options = OpenOptions::new();
    options.write(true);
    if cursor.first {
        options.create_new(true);
    } else {
        options.append(true);
    }
    let mut file = options.open(path)?;
    let mut encoder = FrameEncoder {
        record_bytes: cursor.record_bytes,
        carry: cursor.carry,
        logical: cursor.logical,
        stored: cursor.physical,
        frames: cursor.frames,
        index: Vec::new(),
    };
    ENCODED.with_borrow_mut(|out| encoder.append(bytes, out, |piece| file.write_all(piece)))?;
    Ok(FramedAppend {
        carry: encoder.carry,
        physical: encoder.stored,
        frames: encoder.frames,
        index: encoder.index,
    })
}

/// The stored stream of a spool file: reads at physical offsets, moving the cursor only when a
/// frame header walk skips a payload (a relative seek keeps the buffered bytes).
struct FileAt {
    file: BufReader<File>,
    pos: u64,
}

impl ReadAt for FileAt {
    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        if offset != self.pos {
            let delta = i64::try_from(i128::from(offset) - i128::from(self.pos))
                .map_err(|_| io::Error::other("spool offset out of range"))?;
            self.file.seek_relative(delta)?;
            self.pos = offset;
        }
        self.file.read_exact(out)?;
        self.pos += out.len() as u64;
        Ok(())
    }
}

/// Delivers exactly the requested logical bytes of a framed spool, decoding one frame at a time.
pub(crate) struct FramedReader {
    file: FileAt,
    frames: FrameReader,
}

fn ensure_sound(entry: &FileEntry, id: SpoolId, operation: &str) -> Result<(), ConvertError> {
    if entry.failed {
        Err(lifecycle_error(id, operation, "an earlier write failed"))
    } else {
        Ok(())
    }
}

impl FramedReader {
    fn open(
        path: &Path,
        record_bytes: usize,
        start: (u64, u64),
        extent: SpoolExtent,
    ) -> io::Result<Self> {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(start.1))?;
        let mut file = FileAt {
            file: BufReader::with_capacity(SPOOL_IO_BUFFER_BYTES, file),
            pos: start.1,
        };
        let frames = FrameReader::open(record_bytes, start, extent, &mut file)?;
        Ok(Self { file, frames })
    }
}

impl Read for FramedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.frames.read(buf, &mut self.file)
    }
}

/// `SOURCE` is read raw, every other spool through its frames.
pub(crate) enum SpoolReader {
    Raw(io::Take<BufReader<File>>),
    Framed(FramedReader),
}

impl Read for SpoolReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Raw(reader) => reader.read(buf),
            Self::Framed(reader) => reader.read(buf),
        }
    }
}

/// Native store: `SOURCE` is `source.spool`, any other id `spool-{id}.spool`, under `root`.
///
/// `SOURCE` keeps one `BufWriter` from `create` to `close`. The others create their file at the
/// first `append` (`create_new`) and reopen it in append mode on each later one, so the number of
/// open descriptors never grows with the number of live spools. Encoding and writing happen outside
/// the `open` mutex, so concurrent workers compress in parallel.
pub(crate) struct FileSpoolStore {
    root: PathBuf,
    ledger: Option<SpoolLedger>,
    open: Mutex<OpenSpools>,
}

impl FileSpoolStore {
    pub fn new(root: &Path, diagnostics: bool) -> Self {
        Self {
            root: root.to_owned(),
            ledger: diagnostics.then(SpoolLedger::default),
            open: Mutex::new(OpenSpools::default()),
        }
    }

    fn path(&self, id: SpoolId) -> PathBuf {
        if id == SpoolId::SOURCE {
            self.root.join("source.spool")
        } else {
            self.root.join(format!("spool-{}.spool", id.0))
        }
    }
}

impl SpoolStore for FileSpoolStore {
    type Reader = SpoolReader;

    fn create(&self, id: SpoolId, record_bytes: usize) -> Result<(), ConvertError> {
        if record_bytes == 0 {
            return Err(lifecycle_error(
                id,
                "create",
                "record size must be positive",
            ));
        }
        let mut open = lock(&self.open);
        if open.entries.contains_key(&id) {
            return Err(lifecycle_error(id, "create", "id was already used"));
        }
        let writer = if id == SpoolId::SOURCE {
            Some(BufWriter::new(File::create(self.path(id))?))
        } else {
            None
        };
        let mut entry = FileEntry::new(Phase::Open, writer.is_some(), 0, record_bytes);
        entry.writer = writer;
        open.entries.insert(id, entry);
        Ok(())
    }

    fn append(&self, id: SpoolId, bytes: &[u8]) -> Result<(), ConvertError> {
        let added = bytes.len() as u64;
        let (cursor, writer) = {
            let mut open = lock(&self.open);
            let entry = entry_in(&mut open.entries, id, "append", Phase::Open, |e| e.phase)?;
            ensure_sound(entry, id, "append")?;
            if bytes.is_empty() {
                return Ok(());
            }
            entry
                .len
                .checked_add(added)
                .ok_or(ConvertError::SizeOverflow)?;
            if id == SpoolId::SOURCE {
                (None, entry.writer.take())
            } else {
                let logical = entry.len - entry.carry.len() as u64;
                let cursor = FrameCursor {
                    first: !entry.created,
                    record_bytes: entry.record_bytes,
                    carry: std::mem::take(&mut entry.carry),
                    logical,
                    physical: entry.physical_len,
                    frames: entry.frames,
                };
                (Some(cursor), None)
            }
        };
        // The entry is updated only after the write, so a failure leaves nothing half counted.
        let result = if let Some(cursor) = cursor {
            let before = cursor.physical;
            write_frames(&self.path(id), cursor, bytes).map(|done| (Some(done), before))
        } else {
            let mut writer = writer.expect("the SOURCE writer lives from create to close");
            let result = writer.write_all(bytes);
            lock(&self.open)
                .entries
                .get_mut(&id)
                .expect("the entry was found above")
                .writer = Some(writer);
            result.map(|()| (None, 0))
        };
        let mut open = lock(&self.open);
        let entry = open
            .entries
            .get_mut(&id)
            .expect("the entry was found above");
        let physical_added = match result {
            Ok((Some(done), before)) => {
                entry.physical_len = done.physical;
                entry.frames = done.frames;
                entry.sparse_index.extend(done.index);
                entry.carry = done.carry;
                entry.created = true;
                done.physical - before
            }
            Ok((None, _)) => {
                entry.physical_len += added;
                added
            }
            Err(error) => {
                entry.failed = true;
                // The file may exist even though the first write failed.
                entry.created = entry.created || self.path(id).exists();
                return Err(error.into());
            }
        };
        entry.len += added;
        drop(open);
        if let Some(ledger) = &self.ledger {
            ledger.add(added);
            ledger.add_physical(physical_added);
        }
        Ok(())
    }

    fn close(&self, id: SpoolId) -> Result<(), ConvertError> {
        let writer = {
            let mut open = lock(&self.open);
            let entry = entry_in(&mut open.entries, id, "close", Phase::Open, |e| e.phase)?;
            ensure_sound(entry, id, "close")?;
            if !entry.carry.is_empty() {
                return Err(lifecycle_error(
                    id,
                    "close",
                    "length is not a whole number of records",
                ));
            }
            entry.phase = Phase::Closed;
            entry.writer.take()
        };
        if let Some(writer) = writer {
            writer
                .into_inner()
                .map_err(std::io::IntoInnerError::into_error)?
                .sync_all()?;
        }
        Ok(())
    }

    fn len(&self, id: SpoolId) -> Result<u64, ConvertError> {
        let mut open = lock(&self.open);
        let entry = entry_in(&mut open.entries, id, "len", Phase::Closed, |e| e.phase)?;
        ensure_sound(entry, id, "len")?;
        Ok(entry.len)
    }

    /// The extent is checked against the length recorded by `append` (like `MemSpoolStore`), so
    /// a planner bug is rejected here. A raw spool truncated on disk still ends the read early and
    /// the caller reports `PointCountMismatch`; a framed one fails with `InvalidData`.
    fn reader(&self, id: SpoolId, extent: SpoolExtent) -> Result<Self::Reader, ConvertError> {
        let (record_bytes, start) = {
            let mut open = lock(&self.open);
            let entry = entry_in(&mut open.entries, id, "read", Phase::Closed, |e| e.phase)?;
            ensure_sound(entry, id, "read")?;
            if extent
                .offset
                .checked_add(extent.len)
                .is_none_or(|end| end > entry.len)
            {
                return Err(lifecycle_error(id, "read", "extent is out of range"));
            }
            (
                entry.record_bytes,
                index_start(&entry.sparse_index, extent.offset),
            )
        };
        let path = self.path(id);
        if id == SpoolId::SOURCE {
            let mut file = File::open(path)?;
            if extent.offset > 0 {
                file.seek(SeekFrom::Start(extent.offset))?;
            }
            return Ok(SpoolReader::Raw(
                BufReader::with_capacity(SPOOL_IO_BUFFER_BYTES, file).take(extent.len),
            ));
        }
        Ok(SpoolReader::Framed(FramedReader::open(
            &path,
            record_bytes,
            start,
            extent,
        )?))
    }

    fn delete(&self, id: SpoolId) -> Result<(), ConvertError> {
        let (created, len, physical) = {
            let mut open = lock(&self.open);
            // A spool whose write failed never closes; it can still be deleted.
            if let Some(entry) = open
                .entries
                .get_mut(&id)
                .filter(|e| e.failed && e.phase == Phase::Open)
            {
                entry.phase = Phase::Closed;
            }
            let entry = entry_in(&mut open.entries, id, "delete", Phase::Closed, |e| e.phase)?;
            entry.phase = Phase::Deleted;
            drop(std::mem::take(&mut entry.carry));
            drop(std::mem::take(&mut entry.sparse_index));
            drop(entry.writer.take());
            (entry.created, entry.len, entry.physical_len)
        };
        if created {
            fs::remove_file(self.path(id))?;
        }
        if let Some(ledger) = &self.ledger {
            ledger.remove(len);
            ledger.remove_physical(physical);
        }
        Ok(())
    }
}

impl SpoolAccounting for FileSpoolStore {
    fn next_event_seq(&self) -> Option<u64> {
        self.ledger
            .as_ref()
            .map(|ledger| ledger.event_seq.fetch_add(1, Ordering::Relaxed))
    }

    fn ledger_totals(&self) -> Option<LedgerTotals> {
        self.ledger.as_ref().map(SpoolLedger::totals)
    }
}

#[cfg(test)]
#[path = "file_spool_store_tests.rs"]
mod tests;
