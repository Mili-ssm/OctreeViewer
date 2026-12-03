use std::collections::BTreeSet;

use viewer_core::BlockId;

use crate::prepared_bytes::{Input, malformed, put_len};
use crate::{
    BlockEncoder, FormatError, FormatMetadata, FormatVersion, FormatWriterOptions,
    PreparedPointBlock, SourcePointBlock,
};

/// Selects immutable encoding separately from the output sinks and their thread safety.
/// Supported layouts share quantization and attributes, with versioned geometry encoding.
pub struct FormatBlockEncoder<'a> {
    version: FormatVersion,
    metadata: &'a FormatMetadata,
    options: FormatWriterOptions,
    /// Blocks of nodes with children, built once: the rule for stored columns asks it per block.
    lod_blocks: BTreeSet<BlockId>,
}

impl<'a> FormatBlockEncoder<'a> {
    pub fn new(
        version: FormatVersion,
        metadata: &'a FormatMetadata,
        options: FormatWriterOptions,
    ) -> Result<Self, FormatError> {
        let lod_blocks = lod_blocks_of(version, metadata)?;
        Ok(Self {
            version,
            metadata,
            options,
            lod_blocks,
        })
    }
}

fn lod_blocks_of(
    version: FormatVersion,
    metadata: &FormatMetadata,
) -> Result<BTreeSet<BlockId>, FormatError> {
    version.ensure_writable()?;
    crate::prepare::lod_block_ids(metadata.dataset().hierarchy())
}

/// The one preparation path of both encoders.
fn prepare_block(
    parts: (
        FormatVersion,
        &FormatMetadata,
        FormatWriterOptions,
        &BTreeSet<BlockId>,
    ),
    block: SourcePointBlock,
    collect_diagnostics: bool,
) -> Result<(PreparedPointBlock, Option<crate::GeometryCodecDiagnostics>), FormatError> {
    let (version, metadata, options, lod_blocks) = parts;
    let block_is_lod = lod_blocks.contains(&block.id());
    crate::prepare::prepare_point_block_for_version_impl(
        version,
        block,
        metadata,
        options,
        block_is_lod,
        collect_diagnostics,
    )
}

impl BlockEncoder for FormatBlockEncoder<'_> {
    type PreparedBlock = PreparedPointBlock;

    fn prepare(&self, block: SourcePointBlock) -> Result<Self::PreparedBlock, FormatError> {
        prepare_block(
            (self.version, self.metadata, self.options, &self.lod_blocks),
            block,
            false,
        )
        .map(|(prepared, _)| prepared)
    }

    fn prepare_with_diagnostics(
        &self,
        block: SourcePointBlock,
    ) -> Result<(Self::PreparedBlock, Option<crate::GeometryCodecDiagnostics>), FormatError> {
        prepare_block(
            (self.version, self.metadata, self.options, &self.lod_blocks),
            block,
            true,
        )
    }

    fn encoded_payload_capacity_bytes(&self, block: &Self::PreparedBlock) -> usize {
        block.encoded_payload_capacity_bytes()
    }
}

const CONTEXT_MAGIC: &[u8; 4] = b"ENC1";

/// A [`FormatBlockEncoder`] that owns its metadata, so a struct can hold the conversion plan and
/// its encoder together, and an instance without the original metadata can rebuild it from
/// [`Self::context_bytes`].
pub struct OwnedBlockEncoder {
    version: FormatVersion,
    metadata: FormatMetadata,
    options: FormatWriterOptions,
    lod_blocks: BTreeSet<BlockId>,
}

impl OwnedBlockEncoder {
    pub fn new(
        version: FormatVersion,
        metadata: FormatMetadata,
        options: FormatWriterOptions,
    ) -> Result<Self, FormatError> {
        let lod_blocks = lod_blocks_of(version, &metadata)?;
        Ok(Self {
            version,
            metadata,
            options,
            lod_blocks,
        })
    }

    pub fn metadata(&self) -> &FormatMetadata {
        &self.metadata
    }

    /// Appends the context a worker needs to rebuild this encoder. Layout (little endian):
    /// `ENC1`, format major `u16` and revision `u32` (as in the file header), the writer options
    /// (see `FormatWriterOptions::put_context_bytes`), then the metadata as a `u64` length and
    /// its [`FormatMetadata::to_context_bytes`] bytes.
    pub fn context_bytes(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(CONTEXT_MAGIC);
        out.extend_from_slice(&self.version.major().to_le_bytes());
        out.extend_from_slice(&self.version.revision().to_le_bytes());
        self.options.put_context_bytes(out);
        let mut metadata = Vec::new();
        self.metadata.to_context_bytes(&mut metadata);
        put_len(out, metadata.len());
        out.extend_from_slice(&metadata);
    }

    /// Rebuilds an encoder from [`Self::context_bytes`]. Malformed input, a version this crate
    /// does not write or trailing bytes are an error, never a panic.
    pub fn from_context_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut input = Input(bytes);
        if input.take(CONTEXT_MAGIC.len())? != CONTEXT_MAGIC {
            return Err(malformed("encoder context header is not ENC1"));
        }
        let major = u16::from_le_bytes(input.array()?);
        let revision = input.u32()?;
        let version = match (major, revision) {
            (8, 0) => FormatVersion::V8,
            _ => FormatVersion::Unknown { major, revision },
        };
        let options = FormatWriterOptions::take_context_bytes(&mut input)?;
        let metadata_length = input.len(1)?;
        let metadata = FormatMetadata::from_context_bytes(input.take(metadata_length)?)?;
        if !input.0.is_empty() {
            return Err(malformed("trailing bytes after the encoder context"));
        }
        Self::new(version, metadata, options)
    }
}

impl BlockEncoder for OwnedBlockEncoder {
    type PreparedBlock = PreparedPointBlock;

    fn prepare(&self, block: SourcePointBlock) -> Result<Self::PreparedBlock, FormatError> {
        prepare_block(
            (self.version, &self.metadata, self.options, &self.lod_blocks),
            block,
            false,
        )
        .map(|(prepared, _)| prepared)
    }

    fn prepare_with_diagnostics(
        &self,
        block: SourcePointBlock,
    ) -> Result<(Self::PreparedBlock, Option<crate::GeometryCodecDiagnostics>), FormatError> {
        prepare_block(
            (self.version, &self.metadata, self.options, &self.lod_blocks),
            block,
            true,
        )
    }

    fn encoded_payload_capacity_bytes(&self, block: &Self::PreparedBlock) -> usize {
        block.encoded_payload_capacity_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FormatWriter;
    use std::io::Cursor;
    use viewer_core::{
        CoordinateFrame, DatasetMetadata, NodeId, SpatialBounds, SpatialHierarchy, SpatialNode,
    };

    fn metadata() -> FormatMetadata {
        let node = SpatialNode::new(
            NodeId::new(0),
            None,
            0,
            SpatialBounds::new([0.0; 3], [1.0; 3]).unwrap(),
            0,
            0.0,
            vec![],
        )
        .unwrap();
        FormatMetadata::new(
            DatasetMetadata::new(
                CoordinateFrame::new([0.0; 3]).unwrap(),
                SpatialHierarchy::new(vec![node], vec![], Some(0)).unwrap(),
            ),
            None,
            None,
            vec![],
        )
        .unwrap()
    }

    #[test]
    fn unsupported_output_versions_leave_both_sinks_untouched() {
        let metadata = metadata();
        let options = FormatWriterOptions::new(0.01, 1024).unwrap();
        for version in [
            FormatVersion::Unknown {
                major: 6,
                revision: 0,
            },
            FormatVersion::Unknown {
                major: 8,
                revision: 1,
            },
            FormatVersion::Unknown {
                major: 9,
                revision: 7,
            },
        ] {
            let mut primary = Cursor::new(vec![1, 2, 3]);
            let mut attributes = Cursor::new(vec![4, 5]);
            primary.set_position(2);
            attributes.set_position(1);
            assert!(
                matches!(FormatWriter::new_split_for_version(version, &mut primary, &mut attributes,
                metadata.clone(), options), Err(FormatError::UnsupportedFormatVersion(actual)) if actual == version)
            );
            assert_eq!(primary.get_ref(), &[1, 2, 3]);
            assert_eq!(attributes.get_ref(), &[4, 5]);
            assert_eq!(primary.position(), 2);
            assert_eq!(attributes.position(), 1);
            assert!(
                matches!(FormatBlockEncoder::new(version, &metadata, options),
                Err(FormatError::UnsupportedFormatVersion(actual)) if actual == version)
            );
        }
    }
}

#[cfg(test)]
#[path = "block_encoder_owned_tests.rs"]
mod block_encoder_owned_tests;
