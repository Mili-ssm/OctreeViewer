//! An encoder rebuilt from its context bytes must prepare blocks byte for byte like the borrowing
//! encoder, and bytes from another instance must never panic the decoder.

use viewer_core::{AttributeColumn, AttributeDataType, AttributeValues, ColorRgb, NodeId};

use super::*;
use crate::test_metadata::{
    non_local_crs, positions_only, rgb_and_intensity_with_lod, with_extra_bytes,
};
use crate::{BlockEncoder, DisplayColourSource, RowOrder, quanta_to_units};

fn options() -> FormatWriterOptions {
    FormatWriterOptions::new(0.001, 1 << 24).unwrap()
}

/// Block ids of the tree with whether each belongs to a node with children.
fn blocks_of(metadata: &FormatMetadata) -> Vec<(viewer_core::BlockId, bool)> {
    let hierarchy = metadata.dataset().hierarchy();
    // The fixture numbers its nodes 0..n.
    (0..hierarchy.stats().node_count as u64)
        .map(NodeId::new)
        .flat_map(|id| {
            let is_lod = !hierarchy.is_leaf(id);
            let node = hierarchy.node(id).unwrap();
            node.blocks().iter().map(move |block| (*block, is_lod))
        })
        .collect()
}

/// Six points inside the cell of the block's node, with one column per schema entry; a leaf whose
/// display colour is derived gets exactly the derived colours.
fn source_block(
    metadata: &FormatMetadata,
    id: viewer_core::BlockId,
    is_lod: bool,
) -> SourcePointBlock {
    const POINTS: usize = 6;
    let frame = metadata.global_frame().unwrap();
    let cell = frame.block_box(id).unwrap();
    let origin = metadata.dataset().coordinate_frame().origin();
    let positions = (0..POINTS as i64)
        .map(|i| {
            std::array::from_fn(|axis| {
                let quanta = cell.origin[axis] + 1_000 + 37 * i * (axis as i64 + 1);
                quanta_to_units(quanta) - origin[axis]
            })
        })
        .collect();
    let columns: Vec<_> = metadata
        .dataset()
        .hierarchy()
        .attributes()
        .iter()
        .map(|descriptor| {
            let count = POINTS * descriptor.component_count() as usize;
            let values = match descriptor.data_type() {
                AttributeDataType::U8 => {
                    AttributeValues::U8((0..count).map(|i| (i * 7) as u8).collect())
                }
                AttributeDataType::U16 => {
                    AttributeValues::U16((0..count).map(|i| (i * 4_001 + 300) as u16).collect())
                }
                other => panic!("fixture has no values for {other:?}"),
            };
            AttributeColumn::new(descriptor.clone(), values, POINTS).unwrap()
        })
        .collect();
    let derived_from = match (is_lod, metadata.display_colour_source()) {
        (false, Some(DisplayColourSource::Rgb(index) | DisplayColourSource::Intensity(index))) => {
            Some(index as usize)
        }
        _ => None,
    };
    let colors = match derived_from.map(|index| (columns[index].values(), &columns[index])) {
        Some((AttributeValues::U16(values), column)) => {
            crate::reader::derived_display_colors(values, column.descriptor().component_count())
                .collect()
        }
        _ => (0..POINTS as u8)
            .map(|i| ColorRgb::new(i, 10 * i, 255 - i))
            .collect(),
    };
    SourcePointBlock::new(id, positions, colors, columns)
}

fn context_of(encoder: &OwnedBlockEncoder) -> Vec<u8> {
    let mut bytes = Vec::new();
    encoder.context_bytes(&mut bytes).unwrap();
    bytes
}

#[test]
fn an_encoder_rebuilt_from_its_context_prepares_identical_bytes() {
    let datasets = [
        ("positions only", positions_only()),
        (
            "rgb and intensity with lod blocks",
            rgb_and_intensity_with_lod(),
        ),
        ("extra bytes", with_extra_bytes()),
        ("non-local crs", non_local_crs()),
    ];
    for (name, metadata) in datasets {
        let blocks = blocks_of(&metadata);
        assert!(blocks.iter().any(|(_, is_lod)| *is_lod), "{name}: no lod");
        assert!(blocks.iter().any(|(_, is_lod)| !*is_lod), "{name}: no leaf");

        let borrowing = FormatBlockEncoder::new(FormatVersion::V8, &metadata, options()).unwrap();
        let owned = OwnedBlockEncoder::new(FormatVersion::V8, metadata.clone(), options()).unwrap();
        let rebuilt = OwnedBlockEncoder::from_context_bytes(&context_of(&owned)).unwrap();
        assert_eq!(rebuilt.metadata(), &metadata, "{name}");

        for (id, is_lod) in blocks {
            let source = || source_block(&metadata, id, is_lod);
            let mut expected = Vec::new();
            borrowing
                .prepare(source())
                .unwrap_or_else(|error| panic!("{name} block {id:?}: {error}"))
                .to_bytes(&mut expected);
            let mut actual = Vec::new();
            rebuilt.prepare(source()).unwrap().to_bytes(&mut actual);
            assert_eq!(actual, expected, "{name} block {id:?} (lod: {is_lod})");

            let (with_diagnostics, diagnostics) =
                rebuilt.prepare_with_diagnostics(source()).unwrap();
            let mut diagnosed = Vec::new();
            with_diagnostics.to_bytes(&mut diagnosed);
            assert_eq!(diagnosed, expected, "{name} block {id:?} with diagnostics");
            assert!(diagnostics.is_some());
        }
    }
}

#[test]
fn the_options_cross_with_every_field() {
    let metadata = positions_only();
    let options = FormatWriterOptions::new(0.0123, 777)
        .unwrap()
        .with_page_target_bytes(4_321)
        .with_row_order(RowOrder::Hybrid);
    let encoder = OwnedBlockEncoder::new(FormatVersion::V8, metadata, options).unwrap();
    let rebuilt = OwnedBlockEncoder::from_context_bytes(&context_of(&encoder)).unwrap();
    assert_eq!(rebuilt.options, options);
    assert_eq!(rebuilt.version, FormatVersion::V8);
}

#[test]
fn malformed_encoder_context_is_an_error() {
    let encoder =
        OwnedBlockEncoder::new(FormatVersion::V8, rgb_and_intensity_with_lod(), options()).unwrap();
    let valid = context_of(&encoder);
    assert!(OwnedBlockEncoder::from_context_bytes(&valid).is_ok());

    for length in 0..valid.len() {
        assert!(
            OwnedBlockEncoder::from_context_bytes(&valid[..length]).is_err(),
            "truncated to {length} of {}",
            valid.len()
        );
    }
    let mut trailing = valid.clone();
    trailing.push(0);
    assert!(OwnedBlockEncoder::from_context_bytes(&trailing).is_err());

    // Offsets: header 4, major 2, revision 4, error 8, block limit 8, page target 8, row order 1,
    // metadata length 8.
    let patch = |at: usize, with: &[u8]| {
        let mut bytes = valid.clone();
        bytes[at..at + with.len()].copy_from_slice(with);
        bytes
    };
    let cases = [
        ("header", patch(3, b"0")),
        ("unknown major", patch(4, &9_u16.to_le_bytes())),
        ("unknown revision", patch(6, &1_u32.to_le_bytes())),
        (
            "negative error",
            patch(10, &(-1.0_f64).to_bits().to_le_bytes()),
        ),
        ("nan error", patch(10, &f64::NAN.to_bits().to_le_bytes())),
        ("zero block limit", patch(18, &0_u64.to_le_bytes())),
        ("unknown row order", patch(34, &[9])),
        (
            "metadata longer than left",
            patch(35, &u64::MAX.to_le_bytes()),
        ),
        ("metadata one byte short", {
            let length = (valid.len() - 43 - 1) as u64;
            patch(35, &length.to_le_bytes())
        }),
        ("garbage metadata", patch(43, b"XXXX")),
    ];
    for (name, bytes) in cases {
        assert!(
            OwnedBlockEncoder::from_context_bytes(&bytes).is_err(),
            "{name}"
        );
    }
}
