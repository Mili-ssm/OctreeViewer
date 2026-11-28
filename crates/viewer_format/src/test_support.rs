//! V8 fixtures for unit tests. The single-node `v8` fixture lives in `tests/common`, shared with
//! the integration tests; this module includes it and adds the one-column block the unit tests use.
//! `extern crate self` in `lib.rs` lets the shared files name this crate as `viewer_format`.

use viewer_core::{AttributeColumn, AttributeDataType, AttributeDescriptor, AttributeValues};

use crate::SourcePointBlock;

#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/common/v8_fixture.rs"]
mod v8_fixture;

pub(crate) use common::{COLORS, POINTS, prefix_of};
pub(crate) use v8_fixture::{
    V8_BLOCK, v8_crs, v8_metadata, v8_metadata_at, v8_options, write_v8_split,
};

pub(crate) fn intensity() -> AttributeDescriptor {
    AttributeDescriptor::new("intensity", AttributeDataType::U16, 1).unwrap()
}

/// Four points with one `u16` intensity column, as block `V8_BLOCK`.
pub(crate) fn v8_block() -> SourcePointBlock {
    let column = AttributeColumn::new(
        intensity(),
        AttributeValues::U16(vec![0, 100, 200, 65535]),
        4,
    )
    .unwrap();
    SourcePointBlock::new(V8_BLOCK, POINTS.to_vec(), COLORS.to_vec(), vec![column])
}

/// The matching `(primary, attributes)` pair.
pub(crate) fn v8_pair() -> (Vec<u8>, Vec<u8>) {
    write_v8_split(v8_block(), v8_metadata(4, vec![intensity()]))
}
