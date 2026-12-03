//! Conversion plan and the per-block route shared by every block-writing phase: both the native
//! parallel `stream_blocks` and a serial loop prepare a block with [`prepare_planned_block`]
//! and append it with [`write_prepared`], so their output bytes agree by construction.

use std::io::{Seek, Write};

use viewer_core::{BlockId, CoordinateFrame};
use viewer_format::{
    BlockEncoder, FormatBlockEncoder, FormatError, FormatMetadata, FormatWriter,
    FormatWriterOptions, GeometryCodecDiagnostics, PreparedOctreeWriter,
};

use crate::error::ConvertError;
use crate::options::ConvertOptions;
use crate::pipeline::spool_store::SpoolStore;
use crate::spatial::{PlannedBlock, SpatialPlan};

/// Largest uncompressed block payload the writer and encoder accept.
pub const WRITER_MAX_UNCOMPRESSED_BLOCK_BYTES: usize = 64 * 1024 * 1024;

pub struct ConversionPlan {
    pub metadata: FormatMetadata,
    pub frame: CoordinateFrame,
    pub point_count: u64,
    pub block_count: u64,
    pub blocks: Vec<PlannedBlock>,
    pub source_block_ids: Vec<BlockId>,
    pub omitted_dimensions: Vec<String>,
    pub estimated_peak_memory_bytes: u64,
    /// What the block and validation stages reserve (see `SpatialPlan`).
    pub later_stages_reserved_bytes: u64,
    pub spatial_workers_used: usize,
}

impl ConversionPlan {
    pub fn from_spatial(spatial: SpatialPlan, frame: CoordinateFrame) -> Self {
        let block_count = spatial.blocks.len() as u64;
        let source_block_ids = spatial
            .blocks
            .iter()
            .filter(|block| block.is_source_points)
            .map(|block| block.id)
            .collect();
        Self {
            metadata: spatial.metadata,
            frame,
            point_count: spatial.point_count,
            block_count,
            blocks: spatial.blocks,
            source_block_ids,
            omitted_dimensions: spatial.omitted_dimensions,
            estimated_peak_memory_bytes: spatial.estimated_peak_memory_bytes,
            later_stages_reserved_bytes: spatial.later_stages_reserved_bytes,
            spatial_workers_used: spatial.spatial_workers_used,
        }
    }
}

/// The writer options of a conversion: the coordinator and every pool worker build them here.
pub fn writer_options(options: ConvertOptions) -> Result<FormatWriterOptions, ConvertError> {
    let mut writer_options = FormatWriterOptions::new(
        options.max_quantization_error,
        WRITER_MAX_UNCOMPRESSED_BLOCK_BYTES as u64,
    )
    .map_err(ConvertError::Format)?;
    if let Some(bytes) = options.page_target_bytes {
        writer_options = writer_options.with_page_target_bytes(bytes);
    }
    Ok(writer_options)
}

/// The split-pair writer for `options` with the options it was built from, in the order the
/// converter has always used (writer options, then writer) so error precedence is unchanged.
pub fn split_writer<W: Write + Seek>(
    options: ConvertOptions,
    metadata: &FormatMetadata,
    geometry: W,
    attributes: W,
) -> Result<(FormatWriter<W>, FormatWriterOptions), ConvertError> {
    let writer_options = writer_options(options)?;
    let writer = FormatWriter::new_split_for_version(
        options.format_version(),
        geometry,
        attributes,
        metadata.clone(),
        writer_options,
    )?;
    Ok((writer, writer_options))
}

/// The split-pair writer and its block encoder for `options` (writer options, writer, encoder).
pub fn output_writer<W: Write + Seek>(
    options: ConvertOptions,
    metadata: &FormatMetadata,
    geometry: W,
    attributes: W,
) -> Result<(FormatWriter<W>, FormatBlockEncoder<'_>), ConvertError> {
    let (writer, writer_options) = split_writer(options, metadata, geometry, attributes)?;
    let encoder = FormatBlockEncoder::new(options.format_version(), metadata, writer_options)?;
    Ok((writer, encoder))
}

/// Reads one planned block from its spool and encodes it.
// Inlining it into `convert_serial` made the wasm block stage ~6% slower (Belvedere, Node V8,
// 03-12-2026): LLVM inlined it and the row-decode loop compiled worse.
#[inline(never)]
pub fn prepare_planned_block<E: BlockEncoder, S: SpoolStore>(
    encoder: &E,
    block: &PlannedBlock,
    store: &S,
    frame: CoordinateFrame,
) -> Result<E::PreparedBlock, ConvertError> {
    encoder
        .prepare(block.read(store, frame)?)
        .map_err(ConvertError::Format)
}

/// [`prepare_planned_block`] also returning the encoder's candidate diagnostics.
#[inline]
pub fn prepare_planned_block_with_diagnostics<E: BlockEncoder, S: SpoolStore>(
    encoder: &E,
    block: &PlannedBlock,
    store: &S,
    frame: CoordinateFrame,
) -> Result<(E::PreparedBlock, Option<GeometryCodecDiagnostics>), ConvertError> {
    encoder
        .prepare_with_diagnostics(block.read(store, frame)?)
        .map_err(ConvertError::Format)
}

/// Appends a prepared block, then releases its spool when this was the last block reading it.
/// The caller guarantees that every read of a shared spool has finished.
#[inline]
pub fn write_prepared<W, S>(
    writer: &mut W,
    block: &PlannedBlock,
    prepared: W::PreparedBlock,
    store: &S,
) -> Result<(), ConvertError>
where
    W: PreparedOctreeWriter<Error = FormatError> + ?Sized,
    S: SpoolStore,
{
    writer.write_prepared_block(prepared)?;
    block.release_spool_after_write(store)
}
