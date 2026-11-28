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

use viewer_convert_core::pipeline::spool_frame::{
    FRAME_HEADER_BYTES, FrameHeader, MAX_FRAME_RECORDS, decode_frame, encode_frame,
};

/// One sparse-index entry (16 bytes) per this many frames; a frame holds at most one append
/// (32-64 KiB for child spools), so the index costs well under 0.001 % of the live logical bytes.
/// A per-frame table would cost 64 times more (1-2 GB for ~4 TB of live spools at the ESC-1
/// scale), and a header walk from the file start would make block reads quadratic on large leaf
/// spools; readers walk at most 63 headers from the nearest entry.
const INDEX_STRIDE_FRAMES: u64 = 64;
/// Encoded frames are written in batches of about this size.
const WRITE_BATCH_BYTES: usize = 1 << 20;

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
    let FrameCursor {
        first,
        record_bytes,
        mut carry,
        mut logical,
        mut physical,
        mut frames,
    } = cursor;
    let joined;
    let data = if carry.is_empty() {
        bytes
    } else {
        carry.extend_from_slice(bytes);
        joined = carry;
        &joined
    };
    let (body, tail) = data.split_at(data.len() - data.len() % record_bytes);
    let mut index = Vec::new();
    let mut options = OpenOptions::new();
    options.write(true);
    if first {
        options.create_new(true);
    } else {
        options.append(true);
    }
    let mut file = options.open(path)?;
    ENCODED.with_borrow_mut(|out| {
        out.clear();
        for chunk in body.chunks(MAX_FRAME_RECORDS * record_bytes) {
            if frames.is_multiple_of(INDEX_STRIDE_FRAMES) {
                index.push((logical, physical + out.len() as u64));
            }
            encode_frame(chunk, record_bytes, out);
            logical += chunk.len() as u64;
            frames += 1;
            if out.len() >= WRITE_BATCH_BYTES {
                file.write_all(out)?;
                physical += out.len() as u64;
                out.clear();
            }
        }
        file.write_all(out)?;
        physical += out.len() as u64;
        out.clear();
        Ok::<_, io::Error>(())
    })?;
    Ok(FramedAppend {
        carry: tail.to_vec(),
        physical,
        frames,
        index,
    })
}

/// Delivers exactly the requested logical bytes of a framed spool, decoding one frame at a time.
pub(crate) struct FramedReader {
    file: BufReader<File>,
    record_bytes: usize,
    /// Logical bytes still to deliver.
    remaining: u64,
    /// Logical bytes to drop from the first frame decoded.
    skip: u64,
    payload: Vec<u8>,
    frame: Vec<u8>,
    pos: usize,
    /// Kind of the first error: later reads fail the same way instead of skipping a frame.
    poisoned: Option<io::ErrorKind>,
}

fn ensure_sound(entry: &FileEntry, id: SpoolId, operation: &str) -> Result<(), ConvertError> {
    if entry.failed {
        Err(lifecycle_error(id, operation, "an earlier write failed"))
    } else {
        Ok(())
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

/// The header is untrusted: checked before any length is used to skip or allocate.
fn validate_header(header: FrameHeader, record_bytes: usize) -> io::Result<()> {
    let logical = header.logical_len as usize;
    if !logical.is_multiple_of(record_bytes) || logical / record_bytes > MAX_FRAME_RECORDS {
        return Err(invalid("spool frame length is not a valid record multiple"));
    }
    if header.stored_len > header.logical_len
        || (header.stored_len == header.logical_len) != header.raw
    {
        return Err(invalid("spool frame header is inconsistent"));
    }
    Ok(())
}

impl FramedReader {
    fn open(
        path: &Path,
        record_bytes: usize,
        start: (u64, u64),
        extent: SpoolExtent,
    ) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let (mut logical, physical) = start;
        file.seek(SeekFrom::Start(physical))?;
        let mut file = BufReader::with_capacity(SPOOL_IO_BUFFER_BYTES, file);
        if extent.len > 0 {
            loop {
                let header = read_header(&mut file)?;
                validate_header(header, record_bytes)?;
                let end = logical + u64::from(header.logical_len);
                if end > extent.offset {
                    file.seek_relative(-(FRAME_HEADER_BYTES as i64))?;
                    break;
                }
                file.seek_relative(i64::from(header.stored_len))?;
                logical = end;
            }
        }
        Ok(Self {
            file,
            record_bytes,
            remaining: extent.len,
            skip: extent.offset - logical,
            payload: Vec::new(),
            frame: Vec::new(),
            pos: 0,
            poisoned: None,
        })
    }

    fn load_frame(&mut self) -> io::Result<()> {
        let header = read_header(&mut self.file)?;
        validate_header(header, self.record_bytes)?;
        self.payload.resize(header.stored_len as usize, 0);
        self.file.read_exact(&mut self.payload).map_err(truncated)?;
        decode_frame(header, &self.payload, self.record_bytes, &mut self.frame)?;
        self.pos = usize::try_from(self.skip).unwrap_or(usize::MAX);
        self.skip = 0;
        if self.pos > self.frame.len() {
            return Err(invalid("spool frame ends before the requested offset"));
        }
        Ok(())
    }
}

fn truncated(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        invalid("spool file ends inside a frame")
    } else {
        error
    }
}

fn read_header(file: &mut BufReader<File>) -> io::Result<FrameHeader> {
    let mut bytes = [0; FRAME_HEADER_BYTES];
    file.read_exact(&mut bytes).map_err(truncated)?;
    Ok(FrameHeader::parse(bytes))
}

impl Read for FramedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(kind) = self.poisoned {
            return Err(kind.into());
        }
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.frame.len() {
            if let Err(error) = self.load_frame() {
                self.poisoned = Some(error.kind());
                return Err(error);
            }
        }
        let wanted = usize::try_from(self.remaining).unwrap_or(usize::MAX);
        let count = buf.len().min(self.frame.len() - self.pos).min(wanted);
        buf[..count].copy_from_slice(&self.frame[self.pos..self.pos + count]);
        self.pos += count;
        self.remaining -= count as u64;
        Ok(count)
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
            let after = entry
                .sparse_index
                .partition_point(|&(logical, _)| logical <= extent.offset);
            let start = after
                .checked_sub(1)
                .map_or((0, 0), |at| entry.sparse_index[at]);
            (entry.record_bytes, start)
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
