//! A prepared block must cross to another wasm instance and back without changing a byte of the
//! file the single writer produces.

use std::io::Cursor;

use viewer_core::{
    AttributeColumn, AttributeDataType, AttributeDescriptor, AttributeValues, BlockId, ColorRgb,
    CoordinateFrame, DatasetMetadata, NodeId, SpatialHierarchy, SpatialNode,
};

use crate::layout::StoredColumn;
use crate::test_support::{prefix_of, v8_crs};
use crate::{
    BlockCodec, DisplayColourSource, FormatError, FormatMetadata, FormatVersion, FormatWriter,
    FormatWriterOptions, GlobalFrame, NodeCell, PointDistanceQuantiles, PreparedPointBlock,
    SourcePointBlock, prepare_point_block,
};

const LEVEL: u32 = 41;
const ROWS: usize = 256;

type Damage = fn(&mut PreparedPointBlock);

fn schema() -> Vec<AttributeDescriptor> {
    vec![
        AttributeDescriptor::new("intensity", AttributeDataType::U16, 1).unwrap(),
        AttributeDescriptor::new("constant", AttributeDataType::U8, 1).unwrap(),
        AttributeDescriptor::new("palette", AttributeDataType::U8, 1).unwrap(),
    ]
}

fn options() -> FormatWriterOptions {
    FormatWriterOptions::new(0.01, 1 << 24).unwrap()
}

/// Node 0 (block 1) has two leaf children (blocks 2 and 3), so block 1 is a LOD block and the
/// others are leaves whose colour is derived from the intensity column.
fn dataset() -> (FormatMetadata, Vec<SourcePointBlock>) {
    let root_prefix = [prefix_of(0.5, LEVEL); 3];
    let prefixes: [[u64; 3]; 3] = [
        root_prefix,
        root_prefix.map(|p| p << 1),
        root_prefix.map(|p| (p << 1) | 1),
    ];
    let depths = [0_u32, 1, 1];
    let cells = (0..3)
        .map(|i| {
            let spacing = if i == 0 {
                2.0_f64.powi(41 - LEVEL as i32)
            } else {
                2.0_f64.powi(-5)
            };
            (NodeId::new(i as u64), NodeCell::new(prefixes[i], spacing))
        })
        .collect();
    let origin = root_prefix.map(|p| crate::cell_origin_quanta(LEVEL, p));
    let frame = GlobalFrame::new(
        LEVEL,
        root_prefix,
        origin,
        origin.map(|q| q + 100 * 32_768),
        v8_crs(),
        None,
        cells,
    )
    .unwrap();
    let mut nodes = Vec::new();
    let mut blocks = Vec::new();
    let mut state = 11_u64;
    for i in 0..3_usize {
        let bounds = frame.node_bounds(depths[i], prefixes[i]).unwrap();
        let id = BlockId::new(i as u64 + 1);
        nodes.push(
            SpatialNode::new(
                NodeId::new(i as u64),
                (i > 0).then(|| NodeId::new(0)),
                depths[i],
                bounds,
                ROWS as u64,
                0.0,
                vec![id],
            )
            .unwrap(),
        );
        let positions = (0..ROWS)
            .map(|row| {
                let fraction = (row as f64 + 0.5) / ROWS as f64;
                std::array::from_fn(|axis| {
                    bounds.min()[axis] + (bounds.max()[axis] - bounds.min()[axis]) * fraction
                })
            })
            .collect();
        let intensity: Vec<u16> = (0..ROWS)
            .map(|row| (row as u16).wrapping_mul(7919).wrapping_add(i as u16 * 301))
            .collect();
        let colors = intensity
            .iter()
            .map(|&value| ColorRgb::new((value >> 8) as u8, (value >> 8) as u8, (value >> 8) as u8))
            .collect();
        let palette: Vec<u8> = (0..ROWS)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                [3, 90, 177, 250][(state >> 60) as usize % 4]
            })
            .collect();
        let columns = vec![
            AttributeColumn::new(schema().remove(0), AttributeValues::U16(intensity), ROWS)
                .unwrap(),
            AttributeColumn::new(schema().remove(1), AttributeValues::U8(vec![5; ROWS]), ROWS)
                .unwrap(),
            AttributeColumn::new(schema().remove(2), AttributeValues::U8(palette), ROWS).unwrap(),
        ];
        blocks.push(SourcePointBlock::new(id, positions, colors, columns));
    }
    let hierarchy = SpatialHierarchy::new(nodes, schema(), Some(3 * ROWS as u64)).unwrap();
    let metadata = FormatMetadata::new(
        DatasetMetadata::new(
            CoordinateFrame::new(frame.frame_origin()).unwrap(),
            hierarchy,
        ),
        None,
        Some("sample-grid:256;leaf:64000".to_owned()),
        Vec::new(),
    )
    .unwrap()
    .with_global_frame(frame)
    .unwrap()
    .with_point_distance_quantiles(PointDistanceQuantiles::new(0.25, 0.5, 1.5).unwrap())
    .with_lod_attribute_columns(vec![0, 1, 2])
    .with_display_colour_source(DisplayColourSource::Intensity(0));
    (metadata, blocks)
}

fn prepared_blocks() -> Vec<PreparedPointBlock> {
    let (metadata, blocks) = dataset();
    blocks
        .into_iter()
        .map(|block| prepare_point_block(block, &metadata, options()).unwrap())
        .collect()
}

fn write_all(prepared: impl IntoIterator<Item = PreparedPointBlock>) -> (Vec<u8>, Option<Vec<u8>>) {
    let mut writer = FormatWriter::new_split_for_version(
        FormatVersion::V8,
        Cursor::new(Vec::new()),
        Cursor::new(Vec::new()),
        dataset().0,
        options(),
    )
    .unwrap();
    for block in prepared {
        writer.write_prepared_block(block).unwrap();
    }
    let (primary, attributes) = writer.finish_pair().unwrap();
    (primary.into_inner(), attributes.map(Cursor::into_inner))
}

fn bytes_of(block: &PreparedPointBlock) -> Vec<u8> {
    let mut bytes = Vec::new();
    block.to_bytes(&mut bytes);
    bytes
}

#[test]
fn a_prepared_block_written_from_bytes_gives_the_same_file() {
    let direct = prepared_blocks();
    // The fixture must exercise every column kind, or the comparison below proves less.
    let codecs: Vec<_> = direct
        .iter()
        .flat_map(|block| block.payloads.iter().map(|payload| payload.codec))
        .collect();
    assert!(codecs.contains(&BlockCodec::Constant));
    assert!(codecs.contains(&BlockCodec::Dictionary));
    let stored: Vec<_> = direct
        .iter()
        .map(|block| {
            block
                .payloads
                .iter()
                .any(|payload| matches!(payload.stored, StoredColumn::Derived { .. }))
        })
        .collect();
    assert_eq!(
        stored,
        [false, true, true],
        "block 1 is LOD, 2 and 3 leaves"
    );

    let round_tripped: Vec<_> = direct
        .iter()
        .map(|block| PreparedPointBlock::from_bytes(&bytes_of(block)).unwrap())
        .collect();
    assert_eq!(write_all(round_tripped), write_all(prepared_blocks()));
}

#[test]
fn malformed_prepared_bytes_are_an_error() {
    let block = prepared_blocks().remove(1);
    let valid = bytes_of(&block);
    assert!(PreparedPointBlock::from_bytes(&valid).is_ok());

    assert!(PreparedPointBlock::from_bytes(&[]).is_err());
    let mut wrong_header = valid.clone();
    wrong_header[3] = b'0';
    assert!(PreparedPointBlock::from_bytes(&wrong_header).is_err());
    for length in 0..valid.len() {
        assert!(
            PreparedPointBlock::from_bytes(&valid[..length]).is_err(),
            "truncated to {length} of {}",
            valid.len()
        );
    }
    let mut trailing = valid.clone();
    trailing.push(0);
    assert!(PreparedPointBlock::from_bytes(&trailing).is_err());

    // Unknown enum tag, and a length that claims far more than the input holds.
    let mut unknown_geometry = valid.clone();
    unknown_geometry[4] = 200;
    assert!(PreparedPointBlock::from_bytes(&unknown_geometry).is_err());
    let length_at = 4 + 1 + 8 + 8 + 8 + 24;
    let mut huge = valid.clone();
    huge[length_at..length_at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(PreparedPointBlock::from_bytes(&huge).is_err());

    // Payload tables the writer would index out of range or underflow on.
    let broken: [(&str, Damage); 5] = [
        ("gap", |block| block.payloads[1].offset += 1),
        ("overlap", |block| block.payloads[1].offset -= 1),
        ("first offset not 0", |block| {
            for payload in &mut block.payloads {
                payload.offset += 1;
            }
        }),
        ("ends before the bytes do", |block| block.bytes.push(0)),
        ("ends after the bytes", |block| {
            block.bytes.pop();
        }),
    ];
    for (name, damage) in broken {
        let mut damaged = prepared_blocks().remove(1);
        damage(&mut damaged);
        let result = PreparedPointBlock::from_bytes(&bytes_of(&damaged));
        assert!(
            matches!(result, Err(FormatError::MalformedBlock(_))),
            "{name}"
        );
    }
}
