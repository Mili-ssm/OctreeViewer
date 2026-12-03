//! Internal byte form of a [`PreparedPointBlock`], so a block prepared in one wasm instance can be
//! written by the single writer in another. It never reaches a file: the writer stores the
//! block's own payload bytes, and every `f64` crosses as its bit pattern so nothing is re-derived.
//!
//! Layout (little endian): `PBK1`, geometry encoding `u8`, block id `u64`, point count `u64`,
//! quantization error bits `u64`, origin quanta `3 x i64`, payload bytes (`u64` length, bytes),
//! payload table (`u64` count, then per entry offset `u64`, stored length `u64`, raw length `u64`,
//! codec `u8`, checksum `u32`, column kind `u8` (0 present, 1 absent, 2 derived), derived-from
//! `u64`, zero unless derived), ranges (`u64` count, then per range schema index `u32`, minimum,
//! maximum; a value set is a type tag `u8`, element count `u64`, the elements).

use viewer_core::{AttributeValues, BlockId};

use crate::layout::{PayloadDirectoryEntry, StoredColumn};
use crate::prepare::PreparedPointBlock;
use crate::{BlockCodec, FormatError, GeometryEncoding, NodeAttributeRange};

const MAGIC: &[u8; 4] = b"PBK1";
/// Encoded size of one payload table entry.
const PAYLOAD_ENTRY_BYTES: usize = 8 + 8 + 8 + 1 + 4 + 1 + 8;
/// Smallest encoded size of one range: index plus two empty value sets.
const MIN_RANGE_BYTES: usize = 4 + 2 * (1 + 8);

pub(crate) fn malformed(reason: &'static str) -> FormatError {
    FormatError::MalformedBlock(reason)
}

impl PreparedPointBlock {
    /// Appends the internal byte form of this block to `out`.
    pub fn to_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(MAGIC);
        out.push(self.geometry_encoding as u8);
        out.extend_from_slice(&self.id.get().to_le_bytes());
        out.extend_from_slice(&self.point_count.to_le_bytes());
        out.extend_from_slice(&self.quantization_error.to_bits().to_le_bytes());
        for quanta in self.origin_quanta {
            out.extend_from_slice(&quanta.to_le_bytes());
        }
        put_len(out, self.bytes.len());
        out.extend_from_slice(&self.bytes);
        put_len(out, self.payloads.len());
        for payload in &self.payloads {
            out.extend_from_slice(&payload.offset.to_le_bytes());
            out.extend_from_slice(&payload.stored_length.to_le_bytes());
            out.extend_from_slice(&payload.raw_length.to_le_bytes());
            out.push(payload.codec as u8);
            out.extend_from_slice(&payload.checksum.to_le_bytes());
            let (kind, from) = match payload.stored {
                StoredColumn::Present => (0, 0),
                StoredColumn::Absent => (1, 0),
                StoredColumn::Derived { from } => (2, from as u64),
            };
            out.push(kind);
            out.extend_from_slice(&from.to_le_bytes());
        }
        put_len(out, self.ranges.len());
        for range in &self.ranges {
            out.extend_from_slice(&range.schema_index().to_le_bytes());
            put_values(out, range.min());
            put_values(out, range.max());
        }
    }

    /// Rebuilds a block from [`Self::to_bytes`] output. Malformed input is an error, never a
    /// panic: the writer indexes the payload bytes with the table without checking it again.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut input = Input(bytes);
        if input.take(MAGIC.len())? != MAGIC {
            return Err(malformed("prepared block header is not PBK1"));
        }
        let tag = input.u8()?;
        let geometry_encoding = GeometryEncoding::try_from(tag)?;
        let id = BlockId::new(input.u64()?);
        let point_count = input.u64()?;
        let quantization_error = f64::from_bits(input.u64()?);
        let origin_quanta = [input.i64()?, input.i64()?, input.i64()?];
        let length = input.len(1)?;
        let payload_bytes = input.take(length)?.to_vec();

        let count = input.len(PAYLOAD_ENTRY_BYTES)?;
        let mut payloads = Vec::with_capacity(count);
        for _ in 0..count {
            let offset = input.u64()?;
            let stored_length = input.u64()?;
            let raw_length = input.u64()?;
            let codec = BlockCodec::try_from(input.u8()?)?;
            let checksum = input.u32()?;
            let kind = input.u8()?;
            let from = input.u64()?;
            let stored = match (kind, from) {
                (0, 0) => StoredColumn::Present,
                (1, 0) => StoredColumn::Absent,
                (2, from) => StoredColumn::Derived {
                    from: usize::try_from(from)
                        .map_err(|_| malformed("derived column index out of range"))?,
                },
                _ => return Err(malformed("invalid stored column kind")),
            };
            // Absent and derived columns keep their slot with zero lengths (see `layout.rs`).
            if !stored.is_present() && (stored_length != 0 || raw_length != 0) {
                return Err(malformed("absent or derived column has a payload"));
            }
            payloads.push(PayloadDirectoryEntry {
                offset,
                stored_length,
                raw_length,
                codec,
                checksum,
                stored,
            });
        }
        ensure_payloads_tile(&payloads, payload_bytes.len())?;

        let count = input.len(MIN_RANGE_BYTES)?;
        let mut ranges = Vec::with_capacity(count);
        for _ in 0..count {
            let schema_index = input.u32()?;
            let min = input.values()?;
            let max = input.values()?;
            ranges.push(NodeAttributeRange::new(schema_index, min, max));
        }
        if !input.0.is_empty() {
            return Err(malformed("trailing bytes after prepared block"));
        }
        Ok(Self {
            geometry_encoding,
            id,
            point_count,
            quantization_error,
            origin_quanta,
            bytes: payload_bytes,
            payloads,
            ranges,
        })
    }
}

/// The writer slices the bytes at `payloads[0]` and rebases the later offsets against it, so the
/// table must start at 0, leave no gap or overlap and end exactly at the bytes' end.
fn ensure_payloads_tile(
    payloads: &[PayloadDirectoryEntry],
    bytes_len: usize,
) -> Result<(), FormatError> {
    let mut end = 0_u64;
    for payload in payloads {
        if payload.offset != end {
            return Err(malformed("payload table is not contiguous from offset 0"));
        }
        end = end
            .checked_add(payload.stored_length)
            .ok_or_else(|| malformed("payload table overflows"))?;
    }
    if payloads.is_empty() || end != bytes_len as u64 {
        return Err(malformed("payload table does not cover the block bytes"));
    }
    Ok(())
}

pub(crate) fn put_len(out: &mut Vec<u8>, length: usize) {
    out.extend_from_slice(&(length as u64).to_le_bytes());
}

macro_rules! values_codec {
    ($($tag:literal $variant:ident $ty:ty, $put:expr, $get:expr;)*) => {
        pub(crate) fn put_values(out: &mut Vec<u8>, values: &AttributeValues) {
            match values {
                $(AttributeValues::$variant(items) => {
                    out.push($tag);
                    put_len(out, items.len());
                    for item in items {
                        out.extend_from_slice(&$put(*item).to_le_bytes());
                    }
                })*
            }
        }

        impl Input<'_> {
            pub(crate) fn values(&mut self) -> Result<AttributeValues, FormatError> {
                match self.u8()? {
                    $($tag => {
                        let count = self.len(std::mem::size_of::<$ty>())?;
                        let mut items = Vec::with_capacity(count);
                        for _ in 0..count {
                            items.push($get(self.array()?));
                        }
                        Ok(AttributeValues::$variant(items))
                    })*
                    tag => Err(FormatError::InvalidTag { field: "attribute values", tag }),
                }
            }
        }
    };
}

values_codec! {
    0 U8 u8, |v| v, u8::from_le_bytes;
    1 I8 i8, |v| v, i8::from_le_bytes;
    2 U16 u16, |v| v, u16::from_le_bytes;
    3 I16 i16, |v| v, i16::from_le_bytes;
    4 U32 u32, |v| v, u32::from_le_bytes;
    5 I32 i32, |v| v, i32::from_le_bytes;
    6 U64 u64, |v| v, u64::from_le_bytes;
    7 I64 i64, |v| v, i64::from_le_bytes;
    8 F32 f32, f32::to_bits, |bytes| f32::from_bits(u32::from_le_bytes(bytes));
    9 F64 f64, f64::to_bits, |bytes| f64::from_bits(u64::from_le_bytes(bytes));
}

/// A cursor over the remaining input; every read checks what is left first.
pub(crate) struct Input<'a>(pub(crate) &'a [u8]);

impl<'a> Input<'a> {
    pub(crate) fn take(&mut self, count: usize) -> Result<&'a [u8], FormatError> {
        if count > self.0.len() {
            return Err(malformed("input is truncated"));
        }
        let (head, rest) = self.0.split_at(count);
        self.0 = rest;
        Ok(head)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], FormatError> {
        let mut array = [0; N];
        array.copy_from_slice(self.take(N)?);
        Ok(array)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, FormatError> {
        Ok(self.array::<1>()?[0])
    }

    pub(crate) fn u32(&mut self) -> Result<u32, FormatError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, FormatError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub(crate) fn i64(&mut self) -> Result<i64, FormatError> {
        Ok(i64::from_le_bytes(self.array()?))
    }

    pub(crate) fn f64(&mut self) -> Result<f64, FormatError> {
        Ok(f64::from_bits(self.u64()?))
    }

    /// An element count whose elements of `element_bytes` each still fit in the remaining input,
    /// so a caller may reserve that many without trusting the sender.
    pub(crate) fn len(&mut self, element_bytes: usize) -> Result<usize, FormatError> {
        let count = usize::try_from(self.u64()?).map_err(|_| malformed("length out of range"))?;
        if count > self.0.len() / element_bytes {
            return Err(malformed("length exceeds the remaining input"));
        }
        Ok(count)
    }
}

#[cfg(test)]
#[path = "prepared_bytes_tests.rs"]
mod tests;
