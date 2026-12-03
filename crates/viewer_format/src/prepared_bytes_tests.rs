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
    FormatWriterOptions, GlobalFrame, NodeAttributeRange, NodeCell, PointDistanceQuantiles,
    PreparedPointBlock, SourcePointBlock, prepare_point_block,
};

const LEVEL: u32 = 41;
const ROWS: usize = 256;
/// Encoded size of one payload table entry, as `prepared_bytes` writes it.
const PAYLOAD_ENTRY_BYTES: usize = super::PAYLOAD_ENTRY_BYTES;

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
                // Off the quantization grid, so the quantization error is not zero.
                let off_grid = 1.0e-6 * (row % 7) as f64;
                std::array::from_fn(|axis| {
                    bounds.min()[axis]
                        + (bounds.max()[axis] - bounds.min()[axis]) * fraction
                        + off_grid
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
    // The comparison below proves less unless the fixture covers the Constant and Dictionary
    // codecs and both a block without derived columns and blocks with them; it also needs a
    // non-zero origin and quantization error to prove those fields cross.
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

    assert!(direct.iter().any(|block| block.quantization_error != 0.0));
    assert!(direct.iter().any(|block| block.origin_quanta != [0; 3]));

    let round_tripped: Vec<_> = direct
        .iter()
        .map(|block| PreparedPointBlock::from_bytes(&bytes_of(block)).unwrap())
        .collect();
    for (original, decoded) in direct.iter().zip(&round_tripped) {
        assert_eq!(
            original.quantization_error.to_bits(),
            decoded.quantization_error.to_bits()
        );
        assert_eq!(original.origin_quanta, decoded.origin_quanta);
    }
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

    // Tags and counts at known positions, read back from the end of a block with one empty range.
    let bytes_len = block.bytes.len();
    let table_at = length_at + 8 + bytes_len + 8;
    let entry_at = |index: usize| table_at + index * PAYLOAD_ENTRY_BYTES;
    let mut empty_range = prepared_blocks().remove(1);
    empty_range.ranges = vec![NodeAttributeRange::new(
        0,
        AttributeValues::U8(Vec::new()),
        AttributeValues::U8(Vec::new()),
    )];
    let with_range = bytes_of(&empty_range);
    assert!(PreparedPointBlock::from_bytes(&with_range).is_ok());
    let end = with_range.len();
    let hostile: [(&str, Vec<u8>, usize, &[u8]); 6] = [
        ("unknown codec", valid.clone(), entry_at(0) + 24, &[200]),
        ("unknown column kind", valid.clone(), entry_at(0) + 29, &[9]),
        ("unknown value tag", with_range.clone(), end - 18, &[99]),
        (
            "payload count far beyond the input",
            valid.clone(),
            table_at - 8,
            &u64::MAX.to_le_bytes(),
        ),
        (
            "range count far beyond the input",
            with_range.clone(),
            end - 30,
            &u64::MAX.to_le_bytes(),
        ),
        (
            "value count far beyond the input",
            with_range,
            end - 17,
            &u64::MAX.to_le_bytes(),
        ),
    ];
    for (name, mut bytes, at, patch) in hostile {
        bytes[at..at + patch.len()].copy_from_slice(patch);
        assert!(PreparedPointBlock::from_bytes(&bytes).is_err(), "{name}");
    }

    // Payload tables the writer would index out of range or underflow on.
    let broken: [(&str, Damage); 8] = [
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
        ("lengths overflow u64", |block| {
            block.payloads[0].stored_length = u64::MAX;
            block.payloads[1].offset = u64::MAX;
            block.payloads[1].stored_length = 1;
        }),
        ("derived column with a payload", |block| {
            let payload = block
                .payloads
                .iter_mut()
                .find(|payload| payload.stored_length != 0)
                .unwrap();
            payload.stored = StoredColumn::Derived { from: 0 };
        }),
        ("absent column with a payload", |block| {
            let payload = block
                .payloads
                .iter_mut()
                .find(|payload| payload.stored_length != 0)
                .unwrap();
            payload.stored = StoredColumn::Absent;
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

#[test]
fn ranges_of_every_attribute_type_round_trip() {
    use AttributeValues::*;
    let values = [
        U8(vec![0, 1, 254, 255]),
        I8(vec![i8::MIN, -1, 3, i8::MAX]),
        U16(vec![0, 7, 40_000, u16::MAX]),
        I16(vec![i16::MIN, -300, 5, i16::MAX]),
        U32(vec![1, 70_000, u32::MAX - 1, u32::MAX]),
        I32(vec![i32::MIN, -70_000, 9, i32::MAX]),
        U64(vec![1, u64::from(u32::MAX) + 1, u64::MAX - 1, u64::MAX]),
        I64(vec![i64::MIN, -(1 << 40), 12, i64::MAX]),
        F32(vec![
            -1.5,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
            2.25,
        ]),
        F64(vec![
            -1.5,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -0.0,
            2.25,
        ]),
    ];
    let mut block = prepared_blocks().remove(1);
    block.ranges = values
        .iter()
        .enumerate()
        .map(|(index, min)| {
            NodeAttributeRange::new(
                index as u32 + 1,
                min.clone(),
                values[(index + 3) % 10].clone(),
            )
        })
        .collect();

    let bytes = bytes_of(&block);
    let decoded = PreparedPointBlock::from_bytes(&bytes).unwrap();
    assert_eq!(bytes_of(&decoded), bytes);
    assert_eq!(decoded.ranges.len(), block.ranges.len());
    for (original, decoded) in block.ranges.iter().zip(&decoded.ranges) {
        assert_eq!(original.schema_index(), decoded.schema_index());
        for (a, b) in [
            (original.min(), decoded.min()),
            (original.max(), decoded.max()),
        ] {
            assert_eq!(bits_of(a), bits_of(b));
        }
    }
}

/// Variant name and every element as raw bits, so NaN and signed zero compare exactly.
fn bits_of(values: &AttributeValues) -> (&'static str, Vec<u64>) {
    use AttributeValues::*;
    match values {
        U8(v) => ("U8", v.iter().map(|&x| u64::from(x)).collect()),
        I8(v) => ("I8", v.iter().map(|&x| x as u64).collect()),
        U16(v) => ("U16", v.iter().map(|&x| u64::from(x)).collect()),
        I16(v) => ("I16", v.iter().map(|&x| x as u64).collect()),
        U32(v) => ("U32", v.iter().map(|&x| u64::from(x)).collect()),
        I32(v) => ("I32", v.iter().map(|&x| x as u64).collect()),
        U64(v) => ("U64", v.clone()),
        I64(v) => ("I64", v.iter().map(|&x| x as u64).collect()),
        F32(v) => ("F32", v.iter().map(|x| u64::from(x.to_bits())).collect()),
        F64(v) => ("F64", v.iter().map(|x| x.to_bits()).collect()),
    }
}
