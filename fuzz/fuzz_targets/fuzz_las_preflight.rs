#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| octree_viewer_fuzz::las_preflight(data));
