//! A planned block and how it is read back from its spool.

use std::io::Read;

use viewer_core::las::LasExtraByte;
use viewer_core::{AttributeColumn, AttributeValues, BlockId};
use viewer_format::SourcePointBlock;

use super::spool::{SpoolLayout, decode_point, read_records};
use crate::ConvertError;
use crate::blocks::WRITER_MAX_UNCOMPRESSED_BLOCK_BYTES;
use crate::pipeline::spool_frame::{FRAME_HEADER_BYTES, FrameHeader};
use crate::pipeline::spool_store::{
    SPOOL_IO_BUFFER_BYTES, SpoolExtent, SpoolId, SpoolStore, StoredExtent, StoredRead,
    stored_reader,
};
use crate::pool_wire::{Input, protocol, put_u64};
use crate::source::next_descriptor;

pub struct PlannedBlock {
    pub id: BlockId,
    pub(super) spool: SpoolId,
    pub(super) offset_points: u64,
    pub(super) point_count: usize,
    pub(super) layout: SpoolLayout,
    /// Descriptors of the Extra Byte columns (`v7.5-pre`); empty otherwise.
    pub(super) extras: std::sync::Arc<[LasExtraByte]>,
    pub is_source_points: bool,
    // Blocks sharing a spool stay in construction order when streamed. Only the
    // last range may release it; blocks are written in plan order, so by then every other
    // read of the spool has finished.
    pub(super) final_block_in_spool: bool,
}

impl PlannedBlock {
    pub fn point_count(&self) -> usize {
        self.point_count
    }

    pub fn payload_bytes(&self) -> Result<u64, ConvertError> {
        u64::try_from(self.point_count)
            .ok()
            .and_then(|points| points.checked_mul(self.layout.record_bytes() as u64))
            .ok_or(ConvertError::SizeOverflow)
    }

    /// Which bytes of which spool the block reads, as (spool, first point, points).
    #[cfg(test)]
    pub(crate) fn spool_range(&self) -> (SpoolId, u64, u64) {
        (self.spool, self.offset_points, self.point_count as u64)
    }

    pub fn release_spool_after_write(&self, store: &impl SpoolStore) -> Result<(), ConvertError> {
        if self.final_block_in_spool {
            store.delete(self.spool)?;
        }
        Ok(())
    }

    pub fn read<S: SpoolStore>(
        &self,
        store: &S,
        frame: viewer_core::CoordinateFrame,
    ) -> Result<SourcePointBlock, ConvertError> {
        let record_bytes_wide = self.layout.record_bytes() as u64;
        let extent = SpoolExtent {
            offset: self
                .offset_points
                .checked_mul(record_bytes_wide)
                .ok_or(ConvertError::SizeOverflow)?,
            len: (self.point_count as u64)
                .checked_mul(record_bytes_wide)
                .ok_or(ConvertError::SizeOverflow)?,
        };
        self.rows_from(store.reader(self.spool, extent)?, frame)
    }

    /// Appends the job a pool worker prepares this block from: `BJB1`, block id `u64`, point
    /// count `u64`, the spool layout ([`SpoolLayout::write_bytes`]), the [`StoredExtent`] (framed
    /// `u8`, skip `u64`, len `u64`), the stored byte count `u64` and the stored bytes. On error
    /// `out` is left as it was.
    pub fn write_job<S: StoredRead>(
        &self,
        store: &S,
        out: &mut Vec<u8>,
    ) -> Result<(), ConvertError> {
        let start = out.len();
        let record_bytes = self.layout.record_bytes() as u64;
        let extent = SpoolExtent {
            offset: self
                .offset_points
                .checked_mul(record_bytes)
                .ok_or(ConvertError::SizeOverflow)?,
            len: self.payload_bytes()?,
        };
        out.extend_from_slice(JOB_MAGIC);
        put_u64(out, self.id.get());
        put_u64(out, self.point_count as u64);
        self.layout.write_bytes(out);
        let extent_at = out.len();
        out.extend_from_slice(&[0; EXTENT_BYTES]);
        let stored_from = out.len();
        let stored = match store.read_stored(self.spool, extent, out) {
            Ok(stored) => stored,
            Err(error) => {
                out.truncate(start);
                return Err(error);
            }
        };
        let stored_len = (out.len() - stored_from) as u64;
        let mut fields = Vec::with_capacity(EXTENT_BYTES);
        fields.push(u8::from(stored.framed));
        put_u64(&mut fields, stored.skip);
        put_u64(&mut fields, stored.len);
        put_u64(&mut fields, stored_len);
        out[extent_at..stored_from].copy_from_slice(&fields);
        Ok(())
    }

    /// Decodes the rows of this block from `reader`, which yields exactly its logical bytes.
    pub fn rows_from<R: Read>(
        &self,
        reader: R,
        frame: viewer_core::CoordinateFrame,
    ) -> Result<SourcePointBlock, ConvertError> {
        decode_rows(
            BlockShape {
                id: self.id,
                point_count: self.point_count,
                layout: self.layout,
                extras: &self.extras,
            },
            reader,
            frame,
        )
    }
}

const JOB_MAGIC: &[u8; 4] = b"BJB1";
/// Framed flag, skip, len and stored byte count of a job.
const EXTENT_BYTES: usize = 1 + 3 * 8;

/// A block job read back from [`PlannedBlock::write_job`], checked as far as its own bytes allow.
pub(crate) struct BlockJob<'a> {
    pub(crate) id: BlockId,
    pub(crate) point_count: usize,
    pub(crate) layout: SpoolLayout,
    stored: StoredExtent,
    stored_bytes: &'a [u8],
}

impl<'a> BlockJob<'a> {
    /// Validates before anything is allocated: the point count against the extent, the extent
    /// against the stored bytes and the frame skip against the first frame.
    pub(crate) fn parse(bytes: &'a [u8]) -> Result<Self, ConvertError> {
        let mut input = Input(bytes);
        if input.take(JOB_MAGIC.len())? != JOB_MAGIC {
            return Err(protocol("block job header is not BJB1"));
        }
        let id = BlockId::new(input.u64()?);
        let point_count = input.len()?;
        let (layout, used) = SpoolLayout::from_bytes(input.0)?;
        input.take(used)?;
        let framed = match input.u8()? {
            0 => false,
            1 => true,
            _ => return Err(protocol("block job framed flag is not 0 or 1")),
        };
        let stored = StoredExtent {
            framed,
            skip: input.u64()?,
            len: input.u64()?,
        };
        let stored_len = input.len()?;
        let stored_bytes = input.take(stored_len)?;
        input.finish()?;

        let payload = (point_count as u64).checked_mul(layout.record_bytes() as u64);
        if payload != Some(stored.len) {
            return Err(protocol("block job point count disagrees with its extent"));
        }
        if stored.len > WRITER_MAX_UNCOMPRESSED_BLOCK_BYTES as u64 {
            return Err(protocol("block job extent is larger than a block may be"));
        }
        if stored.framed {
            if stored.len > 0 {
                let header = stored_bytes
                    .first_chunk::<FRAME_HEADER_BYTES>()
                    .ok_or_else(|| protocol("block job has no frame header"))?;
                if stored.skip >= u64::from(FrameHeader::parse(*header).logical_len) {
                    return Err(protocol("block job skip is beyond its first frame"));
                }
            } else if stored.skip != 0 || !stored_bytes.is_empty() {
                return Err(protocol("block job has bytes for an empty extent"));
            }
        } else if stored.skip != 0 || stored_bytes.len() as u64 != stored.len {
            return Err(protocol("block job raw bytes disagree with their extent"));
        }
        Ok(Self {
            id,
            point_count,
            layout,
            stored,
            stored_bytes,
        })
    }

    #[cfg(test)]
    pub(crate) fn skip(&self) -> u64 {
        self.stored.skip
    }

    /// Decodes the rows; `extras` are the descriptors of the whole conversion.
    pub(crate) fn rows(
        &self,
        extras: &[LasExtraByte],
        frame: viewer_core::CoordinateFrame,
    ) -> Result<SourcePointBlock, ConvertError> {
        let reader = stored_reader(self.stored_bytes, self.stored, self.layout.record_bytes())?;
        decode_rows(
            BlockShape {
                id: self.id,
                point_count: self.point_count,
                layout: self.layout,
                extras,
            },
            reader,
            frame,
        )
    }
}

/// What decoding the rows of a block needs of it; a pool worker has no `PlannedBlock`.
#[derive(Clone, Copy)]
pub(crate) struct BlockShape<'a> {
    pub(crate) id: BlockId,
    pub(crate) point_count: usize,
    pub(crate) layout: SpoolLayout,
    pub(crate) extras: &'a [LasExtraByte],
}

/// Decodes `shape.point_count` rows from `reader` (exactly the block's logical bytes).
pub(crate) fn decode_rows<R: Read>(
    shape: BlockShape<'_>,
    mut reader: R,
    frame: viewer_core::CoordinateFrame,
) -> Result<SourcePointBlock, ConvertError> {
    let BlockShape {
        id,
        point_count,
        layout,
        extras,
    } = shape;
    let record_bytes = layout.record_bytes();
    let batch_capacity = (SPOOL_IO_BUFFER_BYTES / record_bytes).max(1);
    let mut record_buffer = vec![0; batch_capacity * record_bytes];
    let mut positions = Vec::with_capacity(point_count);
    let mut colors = Vec::with_capacity(point_count);
    let mut intensities = Vec::with_capacity(point_count);
    let mut classifications = Vec::with_capacity(point_count);
    let mut return_numbers = Vec::with_capacity(point_count);
    let mut returns_per_pulse = Vec::with_capacity(point_count);
    let mut scan_angles = Vec::with_capacity(point_count);
    let mut user_data = Vec::with_capacity(point_count);
    let mut point_source_ids = Vec::with_capacity(point_count);
    let mut gps_times = Vec::with_capacity(if layout.has_gps_time { point_count } else { 0 });
    let mut rgb_values = Vec::with_capacity(if layout.has_color {
        point_count.saturating_mul(3)
    } else {
        0
    });
    let mut nir_values = Vec::with_capacity(if layout.has_nir { point_count } else { 0 });
    let mut las_flags = Vec::with_capacity(if layout.has_flags { point_count } else { 0 });
    let mut extra_values: Vec<_> = extras
        .iter()
        .map(|extra| extra.new_values(point_count))
        .collect();
    let mut remaining = point_count;
    while remaining > 0 {
        let requested = remaining.min(batch_capacity);
        let buffer_bytes = requested * record_bytes;
        let records = read_records(&mut reader, &mut record_buffer[..buffer_bytes], layout)?;
        if records != requested {
            return Err(ConvertError::PointCountMismatch {
                expected: point_count as u64,
                actual: (point_count - remaining + records) as u64,
            });
        }
        for bytes in record_buffer[..buffer_bytes].chunks_exact(record_bytes) {
            let point = decode_point(bytes, layout);
            positions.push(std::array::from_fn(|axis| {
                point.position[axis] - frame.origin()[axis]
            }));
            colors.push(point.display_color);
            intensities.push(point.intensity);
            classifications.push(point.classification);
            return_numbers.push(point.return_number);
            returns_per_pulse.push(point.returns_per_pulse);
            scan_angles.push(point.scan_angle);
            user_data.push(point.user_data);
            point_source_ids.push(point.point_source_id);
            if layout.has_gps_time {
                gps_times.push(point.gps_time);
            }
            if layout.has_color {
                rgb_values.extend_from_slice(&point.rgb);
            }
            if layout.has_nir {
                nir_values.push(point.nir);
            }
            if layout.has_flags {
                las_flags.push(point.las_flags);
            }
            let mut offset = 0;
            for (extra, values) in extras.iter().zip(&mut extra_values) {
                let end = offset + extra.byte_len();
                extra.push_values(&point.extra[offset..end], values);
                offset = end;
            }
        }
        remaining -= records;
    }

    let mut descriptors =
        viewer_core::las::las_attribute_schema_for(&viewer_core::las::LasSchemaSpec {
            has_gps_time: layout.has_gps_time,
            has_color: layout.has_color,
            has_nir: layout.has_nir,
            las_flags: layout.has_flags,
            extra_bytes: extras,
        })?
        .into_iter();
    let mut attributes = Vec::with_capacity(10);
    attributes.push(AttributeColumn::new(
        next_descriptor(&mut descriptors, "intensity"),
        AttributeValues::U16(intensities),
        point_count,
    )?);
    attributes.push(AttributeColumn::new(
        next_descriptor(&mut descriptors, "classification"),
        AttributeValues::U8(classifications),
        point_count,
    )?);
    attributes.push(AttributeColumn::new(
        next_descriptor(&mut descriptors, "return_number"),
        AttributeValues::U8(return_numbers),
        point_count,
    )?);
    attributes.push(AttributeColumn::new(
        next_descriptor(&mut descriptors, "number_of_returns"),
        AttributeValues::U8(returns_per_pulse),
        point_count,
    )?);
    attributes.push(AttributeColumn::new(
        next_descriptor(&mut descriptors, "scan_angle_degrees"),
        AttributeValues::F32(scan_angles),
        point_count,
    )?);
    attributes.push(AttributeColumn::new(
        next_descriptor(&mut descriptors, "user_data"),
        AttributeValues::U8(user_data),
        point_count,
    )?);
    attributes.push(AttributeColumn::new(
        next_descriptor(&mut descriptors, "point_source_id"),
        AttributeValues::U16(point_source_ids),
        point_count,
    )?);
    if layout.has_gps_time {
        attributes.push(AttributeColumn::new(
            next_descriptor(&mut descriptors, "gps_time"),
            AttributeValues::F64(gps_times),
            point_count,
        )?);
    }
    if layout.has_color {
        attributes.push(AttributeColumn::new(
            next_descriptor(&mut descriptors, "rgb"),
            AttributeValues::U16(rgb_values),
            point_count,
        )?);
    }
    if layout.has_nir {
        attributes.push(AttributeColumn::new(
            next_descriptor(&mut descriptors, "nir"),
            AttributeValues::U16(nir_values),
            point_count,
        )?);
    }
    if layout.has_flags {
        attributes.push(AttributeColumn::new(
            next_descriptor(&mut descriptors, viewer_core::las::extra::LAS_FLAGS_NAME),
            AttributeValues::U8(las_flags),
            point_count,
        )?);
    }
    for values in extra_values {
        let descriptor = descriptors
            .next()
            .expect("LAS attribute schema covers every column");
        attributes.push(AttributeColumn::new(descriptor, values, point_count)?);
    }
    Ok(SourcePointBlock::new(id, positions, colors, attributes))
}

#[cfg(test)]
#[path = "block_tests.rs"]
mod tests;
