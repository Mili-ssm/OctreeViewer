//! Internal byte form of a [`FormatMetadata`], so a block encoder running in another wasm instance
//! can be rebuilt and prepare blocks bit for bit like the original. It never reaches a file and
//! needs no compatibility with the file format: the paged index cannot serve because it holds
//! block offsets that do not exist before writing. Every `f64` crosses as its bit pattern.
//!
//! Layout (little endian): `FMD1`, global frame flag `u8` (the block encoder needs the frame; a
//! metadata without one encodes to that flag alone and does not decode), then
//! - the index prefix of the file format (`write_index_prefix`: dataset origin, frame root, source
//!   count, CRS record, source scale and offset, sampling policy, semantics, visual scale, schema);
//! - the data bounds (`6 x f64`);
//! - the nodes (`u64` count, then per node in preorder following `child_ids`: id, parent flag and
//!   id, level `u32`, bounds `6 x f64`, point count, geometric error, spacing flag and `f64`,
//!   block ids (`u64` count, ids), cell flag then prefix `3 x u64` and spacing `f64`);
//! - the node attribute ranges (`u64` entry count, then per entry node id, `u64` range count and per
//!   range schema index `u32`, minimum and maximum as in `prepared_bytes`);
//! - the LAS extra bytes (`u64` count, then name string, type, options, `no_data` `3 x 8` bytes,
//!   scale and offset `3 x f64` each);
//! - three optional fields, each a flag `u8` then the value: distance quantiles (`3 x f64`), LOD
//!   columns (`u64` count, `u32` each), display colour source (kind `u8`, schema index `u32`).
//!
//! Nodes come in preorder because a node's children keep the order the hierarchy was built in, and
//! the derived `PartialEq` of the rebuilt hierarchy depends on it.

use viewer_core::las::{LasExtraByte, LasExtraByteFields};
use viewer_core::{
    BlockId, CoordinateFrame, DatasetMetadata, NodeId, SpatialBounds, SpatialHierarchy, SpatialNode,
};

use crate::global_frame::{GlobalFrame, NodeCell};
use crate::index_codec::{IndexWriter, parse_index_prefix, write_index_prefix, write_string};
use crate::prepared_bytes::{Input, malformed, put_len};
use crate::reader_limits::FormatReaderLimits;
use crate::slice_cursor::SliceCursor;
use crate::{
    Crc32, DisplayColourSource, FormatError, FormatMetadata, NodeAttributeRange,
    PointDistanceQuantiles,
};

const MAGIC: &[u8; 4] = b"FMD1";
/// Smallest encoded size of a node: every optional part absent.
const MIN_NODE_BYTES: usize = 8 + 1 + 4 + 48 + 8 + 8 + 1 + 8 + 1;
/// Smallest encoded size of a node's range entry: node id and an empty range list.
const MIN_RANGE_ENTRY_BYTES: usize = 8 + 8;
/// Smallest encoded size of a LAS extra bytes descriptor: an empty name and the fixed fields.
const MIN_EXTRA_BYTES: usize = 4 + 1 + 1 + 24 + 48;

impl FormatMetadata {
    /// Appends the internal byte form of this metadata to `out`.
    ///
    /// # Errors
    /// [`FormatError::StringTooLong`] for a metadata string over `u32::MAX` bytes; `out` may then
    /// hold a partial encoding.
    pub fn to_context_bytes(&self, out: &mut Vec<u8>) -> Result<(), FormatError> {
        out.extend_from_slice(MAGIC);
        let Some(frame) = self.global_frame() else {
            out.push(0);
            return Ok(());
        };
        out.push(1);
        let mut writer = IndexWriter {
            writer: out,
            checksum: Crc32::new(),
            length: 0,
        };
        self.encode(&mut writer, frame)
    }

    fn encode(
        &self,
        index: &mut IndexWriter<'_, Vec<u8>>,
        frame: &GlobalFrame,
    ) -> Result<(), FormatError> {
        write_index_prefix(index, self, frame)?;
        index
            .writer
            .push(u8::from(self.sampling_policy().is_some()));
        let hierarchy = self.dataset().hierarchy();
        let data_bounds = hierarchy.stats().data_bounds;
        put_f64s(index.writer, &data_bounds.min());
        put_f64s(index.writer, &data_bounds.max());

        put_len(index.writer, hierarchy.stats().node_count);
        let mut pending = vec![hierarchy.root_id()];
        while let Some(id) = pending.pop() {
            let Some(node) = hierarchy.node(id) else {
                continue;
            };
            put_node(index.writer, node, frame.node_cell(id));
            pending.extend(hierarchy.child_ids(id).iter().rev().copied());
        }

        let entries: Vec<_> = self.node_range_entries().collect();
        put_len(index.writer, entries.len());
        for (id, ranges) in entries {
            index.writer.extend_from_slice(&id.get().to_le_bytes());
            put_len(index.writer, ranges.len());
            for range in ranges {
                index
                    .writer
                    .extend_from_slice(&range.schema_index().to_le_bytes());
                crate::prepared_bytes::put_values(index.writer, range.min());
                crate::prepared_bytes::put_values(index.writer, range.max());
            }
        }

        put_len(index.writer, self.las_extra_bytes().len());
        for extra in self.las_extra_bytes() {
            write_string(index, Some(extra.name()))?;
            let fields = extra.fields();
            index
                .writer
                .extend_from_slice(&[fields.las_type, fields.options]);
            for no_data in fields.no_data {
                index.writer.extend_from_slice(&no_data);
            }
            put_f64s(index.writer, &fields.scale);
            put_f64s(index.writer, &fields.offset);
        }

        match self.point_distance_quantiles() {
            Some(q) => {
                index.writer.push(1);
                put_f64s(index.writer, &[q.p1, q.p5, q.p50]);
            }
            None => index.writer.push(0),
        }
        match self.lod_attribute_columns() {
            Some(columns) => {
                index.writer.push(1);
                put_len(index.writer, columns.len());
                for column in columns {
                    index.writer.extend_from_slice(&column.to_le_bytes());
                }
            }
            None => index.writer.push(0),
        }
        match self.display_colour_source() {
            None => index.writer.push(0),
            Some(source) => {
                let (kind, schema) = match source {
                    DisplayColourSource::None => (1, 0),
                    DisplayColourSource::Rgb(schema) => (2, schema),
                    DisplayColourSource::Intensity(schema) => (3, schema),
                };
                index.writer.extend_from_slice(&[1, kind]);
                index.writer.extend_from_slice(&schema.to_le_bytes());
            }
        }
        Ok(())
    }

    /// Rebuilds metadata from [`Self::to_context_bytes`] output. Malformed input is an error,
    /// never a panic; every count is checked against the remaining input before it is reserved.
    pub fn from_context_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut input = Input(bytes);
        if input.take(MAGIC.len())? != MAGIC {
            return Err(malformed("metadata header is not FMD1"));
        }
        if input.u8()? != 1 {
            return Err(FormatError::InvalidMetadata(
                "a block encoder context needs a global frame",
            ));
        }
        let limits = FormatReaderLimits::default();
        let prefix = with_cursor(&mut input, |cursor| parse_index_prefix(cursor, &limits))?;
        // The prefix reads an empty policy as absent; the flag tells them apart.
        let sampling_policy = match input.u8()? {
            0 if prefix.sampling_policy.is_none() => None,
            1 => Some(prefix.sampling_policy.unwrap_or_default()),
            0 => return Err(malformed("absent sampling policy has text")),
            tag => {
                return Err(FormatError::InvalidTag {
                    field: "sampling policy flag",
                    tag,
                });
            }
        };
        let data_bounds = SpatialBounds::new(input.f64s()?, input.f64s()?)?;

        let count = input.len(MIN_NODE_BYTES)?;
        let mut nodes = Vec::with_capacity(count);
        let mut cells = Vec::new();
        for _ in 0..count {
            let id = NodeId::new(input.u64()?);
            let parent = input.option(Input::u64)?.map(NodeId::new);
            let level = input.u32()?;
            let bounds = SpatialBounds::new(input.f64s()?, input.f64s()?)?;
            let point_count = input.u64()?;
            let geometric_error = input.f64()?;
            let spacing = input.option(Input::f64)?;
            let blocks_count = input.len(8)?;
            let blocks = (0..blocks_count)
                .map(|_| input.u64().map(BlockId::new))
                .collect::<Result<Vec<_>, _>>()?;
            let mut node = SpatialNode::new(
                id,
                parent,
                level,
                bounds,
                point_count,
                geometric_error,
                blocks,
            )?;
            if let Some(spacing) = spacing {
                node = node.with_spacing(spacing)?;
            }
            nodes.push(node);
            if let Some(cell) = input.option(|input| {
                Ok(NodeCell::new(
                    [input.u64()?, input.u64()?, input.u64()?],
                    input.f64()?,
                ))
            })? {
                cells.push((id, cell));
            }
        }

        let count = input.len(MIN_RANGE_ENTRY_BYTES)?;
        let mut ranges = Vec::with_capacity(count);
        for _ in 0..count {
            let id = NodeId::new(input.u64()?);
            let range_count = input.len(4 + 2 * (1 + 8))?;
            let mut node_ranges = Vec::with_capacity(range_count);
            for _ in 0..range_count {
                node_ranges.push(NodeAttributeRange::new(
                    input.u32()?,
                    input.values()?,
                    input.values()?,
                ));
            }
            ranges.push((id, node_ranges));
        }

        let count = input.len(MIN_EXTRA_BYTES)?;
        let mut extra_bytes = Vec::with_capacity(count);
        for _ in 0..count {
            let name = with_cursor(&mut input, |cursor| cursor.string(limits.max_string_bytes))?
                .unwrap_or_default();
            let las_type = input.u8()?;
            let options = input.u8()?;
            let no_data = [input.array()?, input.array()?, input.array()?];
            let fields = LasExtraByteFields {
                las_type,
                options,
                no_data,
                scale: input.f64s()?,
                offset: input.f64s()?,
            };
            extra_bytes.push(
                LasExtraByte::new(name, fields)
                    .map_err(|_| FormatError::InvalidMetadata("invalid LAS extra bytes"))?,
            );
        }

        let quantiles = input
            .option(|input| Ok([input.f64()?, input.f64()?, input.f64()?]))?
            .map(|[p1, p5, p50]| PointDistanceQuantiles::new(p1, p5, p50))
            .transpose()?;
        let lod_columns = input.option(|input| {
            let count = input.len(4)?;
            (0..count)
                .map(|_| input.u32())
                .collect::<Result<Vec<_>, _>>()
        })?;
        let display = input.option(|input| {
            let kind = input.u8()?;
            let schema = input.u32()?;
            match kind {
                1 => Ok(DisplayColourSource::None),
                2 => Ok(DisplayColourSource::Rgb(schema)),
                3 => Ok(DisplayColourSource::Intensity(schema)),
                tag => Err(FormatError::InvalidTag {
                    field: "display colour source",
                    tag,
                }),
            }
        })?;
        if !input.0.is_empty() {
            return Err(malformed("trailing bytes after metadata"));
        }

        let frame = GlobalFrame::new(
            prefix.root_level,
            prefix.root_prefix,
            prefix.frame_origin_quanta,
            prefix.data_max_quanta,
            prefix
                .crs_record
                .ok_or(malformed("metadata has no CRS record"))?,
            prefix.source_scale_offset,
            cells,
        )?;
        let hierarchy = SpatialHierarchy::new_with_semantics(
            nodes,
            prefix.schema,
            prefix.source_point_count,
            prefix.semantics,
        )?
        .with_data_bounds(data_bounds)?;
        let metadata = Self::new(
            DatasetMetadata::new(CoordinateFrame::new(prefix.dataset_origin)?, hierarchy),
            None,
            sampling_policy,
            ranges,
        )?
        .with_visual_scale(prefix.visual_scale)?
        .with_las_extra_bytes(extra_bytes)
        .with_global_frame(frame)?;
        let metadata = match quantiles {
            Some(quantiles) => metadata.with_point_distance_quantiles(quantiles),
            None => metadata,
        };
        let metadata = match lod_columns {
            Some(columns) => metadata.with_lod_attribute_columns(columns),
            None => metadata,
        };
        Ok(match display {
            Some(source) => metadata.with_display_colour_source(source),
            None => metadata,
        })
    }
}

fn put_f64s(out: &mut Vec<u8>, values: &[f64]) {
    for value in values {
        out.extend_from_slice(&value.to_bits().to_le_bytes());
    }
}

fn put_node(out: &mut Vec<u8>, node: &SpatialNode, cell: Option<&NodeCell>) {
    out.extend_from_slice(&node.id().get().to_le_bytes());
    put_option(out, node.parent(), |out, parent| {
        out.extend_from_slice(&parent.get().to_le_bytes());
    });
    out.extend_from_slice(&node.level().to_le_bytes());
    put_f64s(out, &node.bounds().min());
    put_f64s(out, &node.bounds().max());
    out.extend_from_slice(&node.point_count().to_le_bytes());
    put_f64s(out, &[node.geometric_error()]);
    put_option(out, node.spacing(), |out, spacing| {
        put_f64s(out, &[spacing]);
    });
    put_len(out, node.blocks().len());
    for block in node.blocks() {
        out.extend_from_slice(&block.get().to_le_bytes());
    }
    put_option(out, cell, |out, cell| {
        for prefix in cell.prefix() {
            out.extend_from_slice(&prefix.to_le_bytes());
        }
        put_f64s(out, &[cell.spacing()]);
    });
}

fn put_option<T>(out: &mut Vec<u8>, value: Option<T>, put: impl FnOnce(&mut Vec<u8>, T)) {
    match value {
        Some(value) => {
            out.push(1);
            put(out, value);
        }
        None => out.push(0),
    }
}

impl Input<'_> {
    fn f64s<const N: usize>(&mut self) -> Result<[f64; N], FormatError> {
        let mut values = [0.0; N];
        for value in &mut values {
            *value = self.f64()?;
        }
        Ok(values)
    }

    fn option<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, FormatError>,
    ) -> Result<Option<T>, FormatError> {
        match self.u8()? {
            0 => Ok(None),
            1 => read(self).map(Some),
            tag => Err(FormatError::InvalidTag {
                field: "optional metadata field",
                tag,
            }),
        }
    }
}

/// Runs an index reader of the file format over the rest of the input and moves past what it read.
fn with_cursor<T>(
    input: &mut Input<'_>,
    read: impl FnOnce(&mut SliceCursor<'_>) -> Result<T, FormatError>,
) -> Result<T, FormatError> {
    let mut cursor = SliceCursor::new(input.0);
    let value = read(&mut cursor)?;
    input.0 = cursor.remaining_slice();
    Ok(value)
}

#[cfg(test)]
#[path = "metadata_bytes_tests.rs"]
mod tests;
