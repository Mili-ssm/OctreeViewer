//! A block encoder rebuilt from bytes must hold metadata equal to the original, so it prepares
//! blocks like it; and bytes from another instance must never panic the decoder.

use viewer_core::NodeId;

use super::*;
use crate::test_metadata::{
    non_local_crs, positions_only, rgb_and_intensity_with_lod, with_extra_bytes,
};

fn bytes_of(metadata: &FormatMetadata) -> Vec<u8> {
    let mut bytes = Vec::new();
    metadata.to_context_bytes(&mut bytes).unwrap();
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
fn absent_and_empty_strings_survive_the_round_trip() {
    let base = positions_only();
    // `with_global_frame` derives the CRS label from the frame, so `crs` cannot be `Some("")`
    // independently of it; the sampling policy is the only free optional string.
    for policy in [None, Some(String::new()), Some("text".to_owned())] {
        let original =
            FormatMetadata::new(base.dataset().clone(), None, policy.clone(), Vec::new())
                .unwrap()
                .with_global_frame(base.global_frame().unwrap().clone())
                .unwrap();
        assert_eq!(original.sampling_policy(), policy.as_deref());
        let rebuilt = FormatMetadata::from_context_bytes(&bytes_of(&original)).unwrap();
        assert_eq!(rebuilt, original, "sampling policy {policy:?}");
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
    let count_at = 4 + 1 + prefix.len() + 1 + 48;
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

    // A node's children are found through parent pointers: renaming node 3 leaves its child (id 4)
    // pointing to a node that does not exist.
    let mut missing_child = valid.clone();
    let id_at = count_at + 8 + root_record.len();
    assert_eq!(valid[id_at..id_at + 8], 3_u64.to_le_bytes());
    missing_child[id_at..id_at + 8].copy_from_slice(&77_u64.to_le_bytes());
    assert!(FormatMetadata::from_context_bytes(&missing_child).is_err());

    // A metadata without a global frame is not a block encoder context.
    let mut no_frame = valid[..5].to_vec();
    no_frame[4] = 0;
    assert!(FormatMetadata::from_context_bytes(&no_frame).is_err());
}
