//! A block encoder rebuilt from bytes must hold metadata equal to the original, so it prepares
//! blocks like it; and bytes from another instance must never panic the decoder.

use viewer_core::las::extra::{EXTRA_OPTION_OFFSET, EXTRA_OPTION_SCALE};
use viewer_core::las::{LasExtraByte, LasExtraByteFields};
use viewer_core::{
    AttributeDataType, AttributeDescriptor, AttributeValues, BlockId, CoordinateFrame,
    DatasetMetadata, HierarchySemantics, NodeId, SpatialHierarchy, SpatialNode,
};

use super::*;
use crate::test_support::{prefix_of, v8_crs};
use crate::{CrsRecord, SourceScaleOffset, cell_origin_quanta};

const LEVEL: u32 = 41;

/// `(id, parent, depth, prefix, blocks)` of one node.
type NodeSpec = (u64, Option<u64>, u32, [u64; 3], Vec<u64>);

/// What differs between the datasets; the tree is the same.
struct Variant {
    crs: CrsRecord,
    schema: Vec<AttributeDescriptor>,
    semantics: HierarchySemantics,
    source: Option<SourceScaleOffset>,
}

fn attribute(name: &str, data_type: AttributeDataType, components: u32) -> AttributeDescriptor {
    AttributeDescriptor::new(name, data_type, components).unwrap()
}

/// Node 0 has children 3, 1 and 2 in that order (not id order), and node 3 has child 4: a
/// rebuilt hierarchy equals the original only if the children keep that order.
fn metadata(variant: Variant) -> FormatMetadata {
    let (root_prefix, origin) = if variant.crs.is_local() {
        ([0; 3], [5 * 32_768; 3])
    } else {
        let prefix = [prefix_of(0.5, LEVEL); 3];
        (prefix, prefix.map(|p| cell_origin_quanta(LEVEL, p)))
    };
    let child = |bit: u64| root_prefix.map(|p| (p << 1) | bit);
    let grandchild = |bit: u64| child(1).map(|p| (p << 1) | bit);
    // (id, parent, depth, prefix, blocks) in input order.
    let layout: [NodeSpec; 5] = [
        (0, None, 0, root_prefix, vec![10]),
        (3, Some(0), 1, child(1), vec![13, 14]),
        (1, Some(0), 1, child(0), vec![11]),
        (
            2,
            Some(0),
            1,
            [child(0)[0], child(1)[1], child(0)[2]],
            vec![12],
        ),
        (4, Some(3), 2, grandchild(1), vec![15]),
    ];
    let cells = layout
        .iter()
        .map(|(id, _, _, prefix, _)| (NodeId::new(*id), NodeCell::new(*prefix, 2.0_f64.powi(-5))))
        .collect();
    let frame = GlobalFrame::new(
        LEVEL,
        root_prefix,
        origin,
        origin.map(|q| q + 100 * 32_768),
        variant.crs,
        variant.source,
        cells,
    )
    .unwrap();
    let nodes = layout
        .iter()
        .map(|(id, parent, depth, prefix, blocks)| {
            let node = SpatialNode::new(
                NodeId::new(*id),
                parent.map(NodeId::new),
                *depth,
                frame.node_bounds(*depth, *prefix).unwrap(),
                100 + id,
                0.125 * *id as f64,
                blocks.iter().copied().map(BlockId::new).collect(),
            )
            .unwrap();
            if *id == 2 {
                node.with_spacing(0.375).unwrap()
            } else {
                node
            }
        })
        .collect();
    let hierarchy =
        SpatialHierarchy::new_with_semantics(nodes, variant.schema, None, variant.semantics)
            .unwrap();
    assert_eq!(
        hierarchy.child_ids(NodeId::new(0)),
        [NodeId::new(3), NodeId::new(1), NodeId::new(2)],
        "the tree must not list children in id order"
    );
    FormatMetadata::new(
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
}

fn positions_only() -> FormatMetadata {
    metadata(Variant {
        crs: CrsRecord::local(),
        schema: Vec::new(),
        semantics: HierarchySemantics::Replacement,
        source: None,
    })
}

fn rgb_and_intensity_with_lod() -> FormatMetadata {
    let ranges = |low: u16, high: u16| {
        vec![
            NodeAttributeRange::new(
                0,
                AttributeValues::U16(vec![low]),
                AttributeValues::U16(vec![high]),
            ),
            NodeAttributeRange::new(
                1,
                AttributeValues::U16(vec![low, 1, 2]),
                AttributeValues::U16(vec![high, 3, 4]),
            ),
        ]
    };
    let base = metadata(Variant {
        crs: v8_crs(),
        schema: vec![
            attribute("intensity", AttributeDataType::U16, 1),
            attribute("rgb", AttributeDataType::U16, 3),
        ],
        semantics: HierarchySemantics::Replacement,
        source: None,
    });
    // Rebuilt through `with_dataset` so the ranges (one node with an empty list) sit in the map.
    let ranges = [
        (NodeId::new(0), ranges(1, 900)),
        (NodeId::new(3), ranges(7, 70)),
        (NodeId::new(2), Vec::new()),
    ]
    .into_iter()
    .collect();
    base.with_dataset(
        DatasetMetadata::new(
            base.dataset().coordinate_frame(),
            base.dataset().hierarchy().clone(),
        ),
        ranges,
    )
    .with_visual_scale(2.5)
    .unwrap()
    .with_point_distance_quantiles(PointDistanceQuantiles::new(0.25, 0.5, 1.5).unwrap())
    .with_lod_attribute_columns(vec![0])
    .with_display_colour_source(DisplayColourSource::Rgb(1))
}

fn with_extra_bytes() -> FormatMetadata {
    let extra = LasExtraByte::new(
        "height",
        LasExtraByteFields {
            las_type: 1,
            options: EXTRA_OPTION_SCALE | EXTRA_OPTION_OFFSET,
            no_data: [[0; 8]; 3],
            scale: [0.01, 1.0, 1.0],
            offset: [-3.5, 0.0, 0.0],
        },
    )
    .unwrap();
    metadata(Variant {
        crs: CrsRecord::local(),
        schema: vec![
            attribute("intensity", AttributeDataType::U16, 1),
            attribute("height", AttributeDataType::U8, 1),
        ],
        semantics: HierarchySemantics::Replacement,
        source: Some(SourceScaleOffset::new([0.001; 3], [10.0, 20.0, 30.0]).unwrap()),
    })
    .with_las_extra_bytes(vec![extra])
    .with_display_colour_source(DisplayColourSource::Intensity(0))
    .with_lod_attribute_columns(Vec::new())
}

fn non_local_crs() -> FormatMetadata {
    metadata(Variant {
        crs: v8_crs(),
        schema: vec![attribute("classification", AttributeDataType::U8, 1)],
        semantics: HierarchySemantics::Additive,
        source: Some(SourceScaleOffset::new([0.01; 3], [0.0; 3]).unwrap()),
    })
    .with_display_colour_source(DisplayColourSource::None)
}

fn bytes_of(metadata: &FormatMetadata) -> Vec<u8> {
    let mut bytes = Vec::new();
    metadata.to_context_bytes(&mut bytes);
    bytes
}

#[test]
fn the_bytes_rebuild_an_equal_metadata() {
    let datasets = [
        ("positions only", positions_only()),
        (
            "rgb and intensity with lod blocks",
            rgb_and_intensity_with_lod(),
        ),
        ("extra bytes", with_extra_bytes()),
        ("non-local crs", non_local_crs()),
    ];
    for (name, original) in datasets {
        let rebuilt = FormatMetadata::from_context_bytes(&bytes_of(&original)).unwrap();
        assert_eq!(rebuilt, original, "{name}");
    }
}

#[test]
fn malformed_metadata_bytes_are_an_error() {
    let original = rgb_and_intensity_with_lod();
    let valid = bytes_of(&original);
    assert!(FormatMetadata::from_context_bytes(&valid).is_ok());

    for length in 0..valid.len() {
        assert!(
            FormatMetadata::from_context_bytes(&valid[..length]).is_err(),
            "truncated to {length} of {}",
            valid.len()
        );
    }
    let mut wrong_header = valid.clone();
    wrong_header[3] = b'0';
    assert!(FormatMetadata::from_context_bytes(&wrong_header).is_err());
    let mut trailing = valid.clone();
    trailing.push(0);
    assert!(FormatMetadata::from_context_bytes(&trailing).is_err());

    // Where the nodes start: after the header, the frame flag, the index prefix and the data bounds.
    let mut prefix = Vec::new();
    write_index_prefix(
        &mut IndexWriter {
            writer: &mut prefix,
            checksum: Crc32::new(),
            length: 0,
        },
        &original,
        original.global_frame().unwrap(),
    )
    .unwrap();
    let count_at = 4 + 1 + prefix.len() + 48;
    assert_eq!(valid[count_at..count_at + 8], 5_u64.to_le_bytes());

    let mut too_many = valid.clone();
    too_many[count_at..count_at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(FormatMetadata::from_context_bytes(&too_many).is_err());
    let mut more_than_left = valid.clone();
    more_than_left[count_at..count_at + 8].copy_from_slice(&(valid.len() as u64).to_le_bytes());
    assert!(FormatMetadata::from_context_bytes(&more_than_left).is_err());

    // The second node (id 3) names a parent that does not exist.
    let hierarchy = original.dataset().hierarchy();
    let mut root_record = Vec::new();
    put_node(
        &mut root_record,
        hierarchy.node(NodeId::new(0)).unwrap(),
        original.global_frame().unwrap().node_cell(NodeId::new(0)),
    );
    let parent_at = count_at + 8 + root_record.len() + 8 + 1;
    assert_eq!(valid[parent_at..parent_at + 8], 0_u64.to_le_bytes());
    let mut orphan = valid.clone();
    orphan[parent_at..parent_at + 8].copy_from_slice(&99_u64.to_le_bytes());
    assert!(FormatMetadata::from_context_bytes(&orphan).is_err());

    // A metadata without a global frame is not a block encoder context.
    let mut no_frame = valid[..5].to_vec();
    no_frame[4] = 0;
    assert!(FormatMetadata::from_context_bytes(&no_frame).is_err());
}
