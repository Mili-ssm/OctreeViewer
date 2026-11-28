#![no_main]

use libfuzzer_sys::fuzz_target;

// `convert_file` contains panics raised inside the third-party LAZ decoder and returns them as
// errors, but libfuzzer-sys installs a panic hook that aborts before `catch_unwind` can run.
// Replace it once per process with a quiet hook. Invariant: a panic that is *not* caught by
// our code still unwinds into libfuzzer-sys's own `catch_unwind`, which aborts and reports it,
// so real bypasses stay visible.
fn allow_contained_panics() {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| std::panic::set_hook(Box::new(|_| {})));
}

fuzz_target!(|data: &[u8]| {
    allow_contained_panics();
    octree_viewer_fuzz::las_preflight(data)
});
