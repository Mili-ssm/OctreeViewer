//! Format metadata fixtures for unit tests: one tree (children not in id order, LOD and leaf
//! blocks) in four variants, shared by the byte round-trip tests of metadata and block encoders.

use viewer_core::las::extra::{EXTRA_OPTION_OFFSET, EXTRA_OPTION_SCALE};
use viewer_core::las::{LasExtraByte, LasExtraByteFields};
use viewer_core::{
    AttributeDataType, AttributeDescriptor, AttributeValues, BlockId, CoordinateFrame,
    DatasetMetadata, HierarchySemantics, NodeId, SpatialHierarchy, SpatialNode,
};

use crate::test_support::{prefix_of, v8_crs};
use crate::{CrsRecord, SourceScaleOffset, cell_origin_quanta};
use crate::{
    DisplayColourSource, FormatMetadata, GlobalFrame, NodeAttributeRange, NodeCell,
    PointDistanceQuantiles,
};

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

pub(crate) fn positions_only() -> FormatMetadata {
    metadata(Variant {
        crs: CrsRecord::local(),
        schema: Vec::new(),
        semantics: HierarchySemantics::Replacement,
        source: None,
    })
}

pub(crate) fn rgb_and_intensity_with_lod() -> FormatMetadata {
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

pub(crate) fn with_extra_bytes() -> FormatMetadata {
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

pub(crate) fn non_local_crs() -> FormatMetadata {
    metadata(Variant {
        crs: v8_crs(),
        schema: vec![attribute("classification", AttributeDataType::U8, 1)],
        semantics: HierarchySemantics::Additive,
        source: Some(SourceScaleOffset::new([0.01; 3], [0.0; 3]).unwrap()),
    })
    .with_display_colour_source(DisplayColourSource::None)
}
