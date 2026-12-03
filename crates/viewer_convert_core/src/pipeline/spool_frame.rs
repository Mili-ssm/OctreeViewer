//! Byte-plane LZ4 frames for spool records.
//!
//! Records are fixed-size; storing byte `k` of every record contiguously (planes) lets LZ4 find the
//! long runs in coordinates and repeated attributes, which a record-interleaved layout hides.
//! A frame is `logical_len: u32 LE`, `stored_len: u32 LE` (bit 31 = payload stored raw), payload.

use std::cell::RefCell;
use std::io;

use super::spool_store::SpoolExtent;

pub const FRAME_HEADER_BYTES: usize = 8;
pub const MAX_FRAME_RECORDS: usize = 8192;
const RAW_FLAG: u32 = 1 << 31;

thread_local! {
    // (planes, compressed) scratch; lengths persist so steady state never re-zeroes.
    static SCRATCH: RefCell<(Vec<u8>, Vec<u8>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub logical_len: u32,
    pub stored_len: u32,
    pub raw: bool,
}

impl FrameHeader {
    pub fn parse(bytes: [u8; FRAME_HEADER_BYTES]) -> Self {
        let logical_len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let stored = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        Self {
            logical_len,
            stored_len: stored & !RAW_FLAG,
            raw: stored & RAW_FLAG != 0,
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn grow(buffer: &mut Vec<u8>, len: usize) {
    if buffer.len() < len {
        buffer.resize(len, 0);
    }
}

/// Records per transpose tile: a tile of interleaved records stays in L1 while every plane
/// passes over it.
const TRANSPOSE_TILE_RECORDS: usize = 64;

/// Copies between record-interleaved and plane order; `src` and `dst` have the same length.
/// Tiled and plane-major with iterator zips, so the hot loops carry no per-byte bounds checks.
fn transpose(src: &[u8], dst: &mut [u8], record_bytes: usize, to_planes: bool) {
    let count = src.len() / record_bytes;
    let mut first = 0;
    while first < count {
        let tile = TRANSPOSE_TILE_RECORDS.min(count - first);
        let records = first * record_bytes..(first + tile) * record_bytes;
        for plane in 0..record_bytes {
            let planar = plane * count + first..plane * count + first + tile;
            if to_planes {
                let column = &mut dst[planar];
                let tile_src = &src[records.clone()];
                for (out, record) in column.iter_mut().zip(tile_src.chunks_exact(record_bytes)) {
                    *out = record[plane];
                }
            } else {
                let column = &src[planar];
                let tile_dst = &mut dst[records.clone()];
                for (record, byte) in tile_dst.chunks_exact_mut(record_bytes).zip(column) {
                    record[plane] = *byte;
                }
            }
        }
        first += tile;
    }
}

/// Appends header and payload to `out`. `records.len()` must be a multiple of `record_bytes` and at
/// most `MAX_FRAME_RECORDS` records. Allocates only by growing `out` (plus a per-thread scratch).
pub fn encode_frame(records: &[u8], record_bytes: usize, out: &mut Vec<u8>) {
    assert!(record_bytes > 0 && records.len().is_multiple_of(record_bytes));
    assert!(records.len() / record_bytes <= MAX_FRAME_RECORDS);
    let logical_len = u32::try_from(records.len()).expect("frame fits u32 by the record limit");
    let max = lz4_flex::block::get_maximum_output_size(records.len());
    let header_at = out.len();
    out.extend_from_slice(&[0; FRAME_HEADER_BYTES]);
    let (stored, flag) = SCRATCH.with_borrow_mut(|(planes, compressed)| {
        grow(planes, records.len());
        grow(compressed, max);
        let planes = &mut planes[..records.len()];
        transpose(records, planes, record_bytes, true);
        let written = lz4_flex::block::compress_into(planes, compressed)
            .expect("output sized with get_maximum_output_size");
        if written < records.len() {
            out.extend_from_slice(&compressed[..written]);
            (written, 0)
        } else {
            out.extend_from_slice(records);
            (records.len(), RAW_FLAG)
        }
    });
    let stored = u32::try_from(stored).expect("stored length fits u32") | flag;
    out[header_at..header_at + 4].copy_from_slice(&logical_len.to_le_bytes());
    out[header_at + 4..header_at + FRAME_HEADER_BYTES].copy_from_slice(&stored.to_le_bytes());
}

/// Replaces `out` with the original records; on error `out` is left empty. The header is
/// untrusted: every length is validated.
pub fn decode_frame(
    header: FrameHeader,
    payload: &[u8],
    record_bytes: usize,
    out: &mut Vec<u8>,
) -> io::Result<()> {
    out.clear();
    let result = decode_into(header, payload, record_bytes, out);
    if result.is_err() {
        out.clear();
    }
    result
}

fn decode_into(
    header: FrameHeader,
    payload: &[u8],
    record_bytes: usize,
    out: &mut Vec<u8>,
) -> io::Result<()> {
    let logical = header.logical_len as usize;
    if record_bytes == 0
        || !logical.is_multiple_of(record_bytes)
        || logical / record_bytes > MAX_FRAME_RECORDS
    {
        return Err(invalid("spool frame length is not a valid record multiple"));
    }
    if header.stored_len as usize != payload.len() {
        return Err(invalid("spool frame payload length mismatch"));
    }
    if header.raw {
        if payload.len() != logical {
            return Err(invalid("raw spool frame length mismatch"));
        }
        out.extend_from_slice(payload);
        return Ok(());
    }
    SCRATCH.with_borrow_mut(|(planes, _)| {
        grow(planes, logical);
        let planes = &mut planes[..logical];
        let written = lz4_flex::block::decompress_into(payload, planes)
            .map_err(|_| invalid("corrupt compressed spool frame"))?;
        if written != logical {
            return Err(invalid("spool frame decompressed size mismatch"));
        }
        out.resize(logical, 0);
        transpose(planes, out, record_bytes, false);
        Ok(())
    })
}

/// One sparse-index entry (16 bytes) per this many frames; a frame holds at most one append
/// (32-64 KiB for child spools), so the index costs well under 0.001 % of the live logical bytes.
/// A per-frame table would cost 64 times more (1-2 GB for ~4 TB of live spools at the ESC-1
/// scale), and a header walk from the stream start would make block reads quadratic on large leaf
/// spools; readers walk at most 63 headers from the nearest entry.
pub const INDEX_STRIDE_FRAMES: u64 = 64;

/// Encoded frames are handed to the sink in pieces of about this size (one frame over it at most).
pub const ENCODE_BATCH_BYTES: usize = 1 << 20;

/// The append side of a framed spool, shared by every store: joins the carry of a partial record
/// with the new bytes, cuts frames of at most `MAX_FRAME_RECORDS` records, records a sparse-index
/// entry every `INDEX_STRIDE_FRAMES` frames and flushes the encoded bytes in bounded pieces, so
/// the encode buffer does not grow with the size of an append.
///
/// A store builds one from the spool's state for each append and commits the fields back when
/// `append` succeeds; after an error the spool state is inconsistent and the store must refuse it.
pub struct FrameEncoder {
    pub record_bytes: usize,
    /// Bytes that do not yet fill a record.
    pub carry: Vec<u8>,
    /// Logical offset where the next frame starts (the carry follows it).
    pub logical: u64,
    /// Stored offset where the next frame starts.
    pub stored: u64,
    pub frames: u64,
    /// New `(logical, stored)` index entries of this append.
    pub index: Vec<(u64, u64)>,
}

impl FrameEncoder {
    /// Encodes `bytes` after the carry into `out` (a scratch buffer, left empty) and passes it to
    /// `sink` whenever it holds `ENCODE_BATCH_BYTES` or at the end.
    pub fn append<E>(
        &mut self,
        bytes: &[u8],
        out: &mut Vec<u8>,
        mut sink: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        let record_bytes = self.record_bytes;
        out.clear();
        let mut rest = bytes;
        if !self.carry.is_empty() {
            let whole = (self.carry.len() + rest.len()) / record_bytes * record_bytes;
            if whole == 0 {
                self.carry.extend_from_slice(rest);
                return Ok(());
            }
            // The first frame joins the carry with the head of `bytes`.
            let take = whole.min(MAX_FRAME_RECORDS * record_bytes) - self.carry.len();
            let mut joined = std::mem::take(&mut self.carry);
            joined.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            self.encode(&joined, out, &mut sink)?;
        }
        let body = rest.len() - rest.len() % record_bytes;
        for chunk in rest[..body].chunks(MAX_FRAME_RECORDS * record_bytes) {
            self.encode(chunk, out, &mut sink)?;
        }
        self.carry = rest[body..].to_vec();
        if !out.is_empty() {
            sink(out)?;
            self.stored += out.len() as u64;
            out.clear();
        }
        Ok(())
    }

    fn encode<E>(
        &mut self,
        chunk: &[u8],
        out: &mut Vec<u8>,
        sink: &mut impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        if self.frames.is_multiple_of(INDEX_STRIDE_FRAMES) {
            self.index
                .push((self.logical, self.stored + out.len() as u64));
        }
        encode_frame(chunk, self.record_bytes, out);
        self.logical += chunk.len() as u64;
        self.frames += 1;
        if out.len() >= ENCODE_BATCH_BYTES {
            sink(out)?;
            self.stored += out.len() as u64;
            out.clear();
        }
        Ok(())
    }
}

/// The `(logical, physical)` start of the frame at or before logical `offset` in a sparse index
/// holding the start of frames 0, 64, 128, ...; `(0, 0)` while the index is empty.
pub fn index_start(index: &[(u64, u64)], offset: u64) -> (u64, u64) {
    let after = index.partition_point(|&(logical, _)| logical <= offset);
    after.checked_sub(1).map_or((0, 0), |at| index[at])
}

/// The header is untrusted: checked before any length is used to skip or allocate.
fn validate_header(header: FrameHeader, record_bytes: usize) -> io::Result<()> {
    if record_bytes == 0 {
        return Err(invalid("spool record size is zero"));
    }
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

fn truncated(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        invalid("spool file ends inside a frame")
    } else {
        error
    }
}

/// Fills `out` from the stored stream at a physical offset; `UnexpectedEof` means a truncated
/// stream. Both stores implement it (a file, RAM segments and pages).
pub trait ReadAt {
    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> io::Result<()>;
}

/// Reads from bytes held in memory; a read past the end is `UnexpectedEof`.
impl ReadAt for &[u8] {
    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let range = usize::try_from(offset)
            .ok()
            .and_then(|start| Some(start..start.checked_add(out.len())?))
            .and_then(|range| self.get(range))
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        out.copy_from_slice(range);
        Ok(())
    }
}

fn read_header(source: &mut impl ReadAt, at: u64) -> io::Result<FrameHeader> {
    let mut bytes = [0; FRAME_HEADER_BYTES];
    source.read_at(at, &mut bytes).map_err(truncated)?;
    Ok(FrameHeader::parse(bytes))
}

/// The stored bytes of the frames that overlap an extent: `physical` is their range in the
/// stored stream and `skip` the logical bytes between the start of the first and the extent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredSpan {
    pub physical: (u64, u64),
    pub skip: u64,
}

/// Walks frame headers like `FrameReader::open`, from the `index_start` entry `start`, up to the
/// frame holding the end of `extent`. An empty extent spans no frame.
pub fn stored_span(
    record_bytes: usize,
    start: (u64, u64),
    extent: SpoolExtent,
    source: &mut impl ReadAt,
) -> io::Result<StoredSpan> {
    let (mut logical, mut next) = start;
    if extent.len == 0 {
        return Ok(StoredSpan {
            physical: (0, 0),
            skip: 0,
        });
    }
    let wanted_end = extent
        .offset
        .checked_add(extent.len)
        .ok_or_else(|| invalid("spool extent overflows"))?;
    let mut first = None;
    loop {
        let header = read_header(source, next)?;
        validate_header(header, record_bytes)?;
        let end = logical + u64::from(header.logical_len);
        let after = next + FRAME_HEADER_BYTES as u64 + u64::from(header.stored_len);
        if end > extent.offset && first.is_none() {
            first = Some((next, extent.offset - logical));
        }
        next = after;
        logical = end;
        if let Some((begin, skip)) = first
            && logical >= wanted_end
        {
            return Ok(StoredSpan {
                physical: (begin, next),
                skip,
            });
        }
    }
}

/// Delivers exactly the requested logical bytes of a framed spool, decoding one frame at a time.
/// It owns no storage: every call gets the `ReadAt` of the stored stream.
pub struct FrameReader {
    record_bytes: usize,
    /// Physical offset of the next frame to load.
    next: u64,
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

impl FrameReader {
    /// `start` is the `(logical, physical)` entry from `index_start`; frames are walked from there
    /// to the one holding `extent.offset`.
    pub fn open(
        record_bytes: usize,
        start: (u64, u64),
        extent: SpoolExtent,
        source: &mut impl ReadAt,
    ) -> io::Result<Self> {
        let (mut logical, mut next) = start;
        if extent.len > 0 {
            loop {
                let header = read_header(source, next)?;
                validate_header(header, record_bytes)?;
                let end = logical + u64::from(header.logical_len);
                if end > extent.offset {
                    break;
                }
                next += FRAME_HEADER_BYTES as u64 + u64::from(header.stored_len);
                logical = end;
            }
        }
        Ok(Self {
            record_bytes,
            next,
            remaining: extent.len,
            skip: extent.offset - logical,
            payload: Vec::new(),
            frame: Vec::new(),
            pos: 0,
            poisoned: None,
        })
    }

    fn load_frame(&mut self, source: &mut impl ReadAt) -> io::Result<()> {
        let header = read_header(source, self.next)?;
        validate_header(header, self.record_bytes)?;
        self.payload.resize(header.stored_len as usize, 0);
        source
            .read_at(self.next + FRAME_HEADER_BYTES as u64, &mut self.payload)
            .map_err(truncated)?;
        self.next += FRAME_HEADER_BYTES as u64 + u64::from(header.stored_len);
        decode_frame(header, &self.payload, self.record_bytes, &mut self.frame)?;
        self.pos = usize::try_from(self.skip).unwrap_or(usize::MAX);
        self.skip = 0;
        if self.pos > self.frame.len() {
            return Err(invalid("spool frame ends before the requested offset"));
        }
        Ok(())
    }

    pub fn read(&mut self, buf: &mut [u8], source: &mut impl ReadAt) -> io::Result<usize> {
        if let Some(kind) = self.poisoned {
            return Err(kind.into());
        }
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.frame.len() {
            if let Err(error) = self.load_frame(source) {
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }
    }

    fn structured(count: usize, record_bytes: usize) -> Vec<u8> {
        let mut rng = Lcg(7);
        let mut data = Vec::with_capacity(count * record_bytes);
        for index in 0..count {
            let mut record = vec![0xAB_u8; record_bytes];
            let coordinate = (index as u64 * 3 + rng.next() % 3).to_le_bytes();
            record[..8].copy_from_slice(&coordinate);
            record[8] = (rng.next() % 4) as u8;
            data.extend_from_slice(&record);
        }
        data
    }

    /// The append logic every store used before it was shared: whole append joined with the carry,
    /// chunked per append, one buffer for the append.
    fn reference_append(
        carry: &mut Vec<u8>,
        bytes: &[u8],
        record_bytes: usize,
        frames: &mut u64,
        logical: &mut u64,
        out: &mut Vec<u8>,
        index: &mut Vec<(u64, u64)>,
    ) {
        carry.extend_from_slice(bytes);
        let whole = carry.len() - carry.len() % record_bytes;
        let data = std::mem::take(carry);
        for chunk in data[..whole].chunks(MAX_FRAME_RECORDS * record_bytes) {
            if frames.is_multiple_of(INDEX_STRIDE_FRAMES) {
                index.push((*logical, out.len() as u64));
            }
            encode_frame(chunk, record_bytes, out);
            *logical += chunk.len() as u64;
            *frames += 1;
        }
        *carry = data[whole..].to_vec();
    }

    #[test]
    fn the_encoder_writes_the_same_frames_and_index_for_any_append_split() {
        let record_bytes = 13;
        let data = structured(MAX_FRAME_RECORDS * 140 + 9, record_bytes);
        let mut rng = Lcg(99);
        let (mut carry, mut frames, mut logical) = (Vec::new(), 0, 0);
        let (mut expected, mut expected_index) = (Vec::new(), Vec::new());
        let mut encoder = FrameEncoder {
            record_bytes,
            carry: Vec::new(),
            logical: 0,
            stored: 0,
            frames: 0,
            index: Vec::new(),
        };
        let (mut actual, mut scratch) = (Vec::new(), Vec::new());
        let mut largest_piece = 0;
        let mut rest = &data[..];
        while !rest.is_empty() {
            // Mostly small appends, sometimes several frames, so carries and batches both occur.
            let len = match rng.next() % 8 {
                0 => rng.next() as usize % (MAX_FRAME_RECORDS * record_bytes * 40),
                _ => rng.next() as usize % 50_000,
            }
            .min(rest.len());
            let (bytes, tail) = rest.split_at(len);
            rest = tail;
            reference_append(
                &mut carry,
                bytes,
                record_bytes,
                &mut frames,
                &mut logical,
                &mut expected,
                &mut expected_index,
            );
            encoder
                .append(bytes, &mut scratch, |piece| {
                    largest_piece = largest_piece.max(piece.len());
                    actual.extend_from_slice(piece);
                    Ok::<_, io::Error>(())
                })
                .unwrap();
            assert!(scratch.is_empty());
        }
        assert_eq!(actual, expected);
        assert_eq!(encoder.carry, carry);
        assert_eq!((encoder.frames, encoder.logical), (frames, logical));
        assert_eq!(encoder.stored, actual.len() as u64);
        // The reference stamps stored offsets relative to its own buffer, which is the whole stream.
        assert_eq!(encoder.index, expected_index);
        assert!(encoder.index.len() >= 2);
        assert!(largest_piece < ENCODE_BATCH_BYTES + FRAME_HEADER_BYTES + MAX_FRAME_RECORDS * 13);
    }

    #[test]
    fn a_sink_error_stops_the_encoder_and_is_returned() {
        let mut encoder = FrameEncoder {
            record_bytes: 13,
            carry: Vec::new(),
            logical: 0,
            stored: 0,
            frames: 0,
            index: Vec::new(),
        };
        let data = structured(MAX_FRAME_RECORDS * 300, 13);
        let mut calls = 0;
        let result = encoder.append(&data, &mut Vec::new(), |_| {
            calls += 1;
            Err(io::Error::other("full"))
        });
        assert_eq!(result.unwrap_err().to_string(), "full");
        assert_eq!(calls, 1);
    }

    fn decode(frame: &[u8], record_bytes: usize) -> io::Result<Vec<u8>> {
        let header = FrameHeader::parse(frame[..FRAME_HEADER_BYTES].try_into().unwrap());
        let mut out = vec![1, 2, 3];
        decode_frame(header, &frame[FRAME_HEADER_BYTES..], record_bytes, &mut out)?;
        Ok(out)
    }

    #[test]
    fn frames_round_trip_for_spool_and_lod_records() {
        for record_bytes in [42, 54] {
            for count in [1, 780, MAX_FRAME_RECORDS] {
                let records = structured(count, record_bytes);
                let mut frame = vec![9];
                encode_frame(&records, record_bytes, &mut frame);
                let frame = &frame[1..];
                assert_eq!(decode(frame, record_bytes).unwrap(), records);
                let header = FrameHeader::parse(frame[..8].try_into().unwrap());
                // Never larger than raw; raw frames are exactly header + records.
                assert!(frame.len() <= FRAME_HEADER_BYTES + records.len());
                if header.raw {
                    assert_eq!(frame.len(), FRAME_HEADER_BYTES + records.len());
                }
                if count > 1 {
                    assert!(
                        !header.raw && frame.len() < records.len(),
                        "{record_bytes} x {count}"
                    );
                }
            }
        }
    }

    #[test]
    fn tiled_transpose_matches_the_per_byte_reference_at_tile_edges() {
        for record_bytes in [1, 13, 54] {
            for count in [0, 1, 63, 64, 65, 127, 129, MAX_FRAME_RECORDS] {
                let records: Vec<u8> = (0..count * record_bytes)
                    .map(|i| (i.wrapping_mul(131) ^ (i >> 7)) as u8)
                    .collect();
                let mut expected = vec![0; records.len()];
                for record in 0..count {
                    for plane in 0..record_bytes {
                        expected[plane * count + record] = records[record * record_bytes + plane];
                    }
                }
                let mut planes = vec![0; records.len()];
                transpose(&records, &mut planes, record_bytes, true);
                assert_eq!(planes, expected, "to planes, {record_bytes} x {count}");
                let mut back = vec![0; records.len()];
                transpose(&planes, &mut back, record_bytes, false);
                assert_eq!(back, records, "from planes, {record_bytes} x {count}");
            }
        }
    }

    #[test]
    fn compressed_payload_holds_byte_planes() {
        for record_bytes in [42, 54] {
            let records = structured(780, record_bytes);
            let mut frame = Vec::new();
            encode_frame(&records, record_bytes, &mut frame);
            let mut expected = Vec::new();
            for plane in 0..record_bytes {
                expected.extend(
                    records
                        .chunks_exact(record_bytes)
                        .map(|record| record[plane]),
                );
            }
            let mut planes = vec![0; records.len()];
            let written =
                lz4_flex::block::decompress_into(&frame[FRAME_HEADER_BYTES..], &mut planes)
                    .unwrap();
            assert_eq!(written, records.len());
            assert_eq!(planes, expected);
        }
    }

    #[test]
    fn incompressible_frames_are_stored_raw() {
        let mut rng = Lcg(42);
        let records: Vec<u8> = (0..42 * 100).map(|_| rng.next() as u8).collect();
        let mut out = Vec::new();
        encode_frame(&records, 42, &mut out);
        assert!(FrameHeader::parse(out[..8].try_into().unwrap()).raw);
        assert_eq!(out.len(), FRAME_HEADER_BYTES + records.len());
        assert_eq!(decode(&out, 42).unwrap(), records);
    }

    #[test]
    fn corrupt_frames_are_invalid_data_and_leave_out_empty() {
        let records = structured(780, 42);
        let mut frame = Vec::new();
        encode_frame(&records, 42, &mut frame);
        let good = FrameHeader::parse(frame[..8].try_into().unwrap());
        assert!(!good.raw);
        let payload = &frame[FRAME_HEADER_BYTES..];
        let truncated = &payload[..payload.len() - 5];
        let len = |bytes: &[u8]| u32::try_from(bytes.len()).unwrap();
        let wrong_size_block = lz4_flex::block::compress(&records[..42 * 10]);
        let max_len = u32::try_from(MAX_FRAME_RECORDS * 42 + 42).unwrap();
        let cases: Vec<(&str, FrameHeader, &[u8], usize)> = vec![
            ("zero record_bytes", good, payload, 0),
            (
                "too many records",
                FrameHeader {
                    logical_len: max_len,
                    ..good
                },
                payload,
                42,
            ),
            (
                "not a multiple",
                FrameHeader {
                    logical_len: good.logical_len - 1,
                    ..good
                },
                payload,
                42,
            ),
            (
                "raw length differs",
                FrameHeader { raw: true, ..good },
                payload,
                42,
            ),
            (
                "stored_len differs",
                FrameHeader {
                    stored_len: good.stored_len + 1,
                    ..good
                },
                payload,
                42,
            ),
            (
                "truncated payload",
                FrameHeader {
                    stored_len: len(truncated),
                    ..good
                },
                truncated,
                42,
            ),
            (
                "valid block of wrong size",
                FrameHeader {
                    stored_len: len(&wrong_size_block),
                    ..good
                },
                &wrong_size_block,
                42,
            ),
        ];
        for (name, header, payload, record_bytes) in cases {
            let mut out = vec![1, 2, 3];
            let error = decode_frame(header, payload, record_bytes, &mut out).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name}");
            assert!(out.is_empty(), "{name}");
        }
    }
}
