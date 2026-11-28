//! One integration binary for the `v8` format: each module is a former test file.
#[path = "../common/mod.rs"]
mod common;
#[path = "../common/v8_fixture.rs"]
mod v8_fixture;
#[path = "../common/v8_tree.rs"]
mod v8_tree;

mod codecs;
mod display;
mod global_frame;
mod lod;
mod paged;
mod reader;
