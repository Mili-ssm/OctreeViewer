//! Bodies of the fuzz targets, shared by `fuzz_targets/*` (libFuzzer) and `tests/corpus_replay.rs`.
//! Each function is exactly what the matching target runs on one input.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use viewer_convert::{ConvertOptions, convert_file};
use viewer_convert_core::las_preflight::preflight_las;
use viewer_core::BlockId;
use viewer_format::{FormatReader, PagedReader};

// --- fuzz_format_reader ---

/// Opens the file and decodes XYZ, colors and every attribute column of every block.
/// Errors are fine; panics and over-allocation are the findings.
fn read_all(primary: &[u8], attributes: Option<&[u8]>) {
    let Ok(mut reader) = FormatReader::new(Cursor::new(primary)) else {
        return;
    };
    if let Some(attributes) = attributes
        && reader.attach_attributes(Cursor::new(attributes)).is_err()
    {
        return;
    }
    let columns = reader
        .format_metadata()
        .dataset()
        .hierarchy()
        .attributes()
        .len() as u32;
    let Ok(stats) = reader.block_storage_stats() else {
        return;
    };
    let ids: Vec<BlockId> = stats.iter().map(|block| block.id).collect();
    for id in ids {
        let _ = reader.read_positions(id);
        let _ = reader.read_display_colors(id);
        for column in 0..columns {
            let _ = reader.read_attribute(id, column);
        }
    }
}

/// Body of `fuzz_format_reader`.
pub fn format_reader(data: &[u8]) {
    // Variant 1: monolithic file.
    read_all(data, None);
    // Variant 2: first 4 bytes (LE) are the split point between `.oct` and `.octattrs`.
    if let Some((head, rest)) = data.split_first_chunk::<4>() {
        let split = (u32::from_le_bytes(*head) as usize).min(rest.len());
        let (primary, attributes) = rest.split_at(split);
        read_all(primary, Some(attributes));
    }
}

// --- fuzz_paged_reader ---

/// Pages visited per input: a hostile file can chain far more pages than any real one.
const MAX_PAGES: usize = 256;

/// Opens a V8 file from its tail and follows every child pointer, reading the stored
/// bytes of every block. Errors are fine; panics and over-allocation are the findings.
fn walk(bytes: &[u8]) {
    let Ok(mut reader) = PagedReader::open(Cursor::new(bytes)) else {
        return;
    };
    let mut pending: Vec<_> = reader.root_page().child_pages().collect();
    for node in reader.root_page().nodes().to_vec() {
        for block in node.blocks() {
            let _ = reader.read_block_bytes(block);
        }
    }
    let mut visited = 0;
    while let Some((anchor, pointer)) = pending.pop() {
        visited += 1;
        if visited > MAX_PAGES {
            return;
        }
        let Ok(page) = reader.read_child_page(anchor, pointer) else {
            continue;
        };
        for node in page.nodes() {
            for block in node.blocks() {
                let _ = reader.read_block_bytes(block);
            }
        }
        pending.extend(page.child_pages());
        if visited % 8 == 0 {
            reader.release_page(pointer);
        }
    }
}

/// Body of `fuzz_paged_reader`.
pub fn paged_reader(data: &[u8]) {
    walk(data)
}

// --- fuzz_las_preflight ---

/// Per-process scratch file stem, preferably on tmpfs. Files are removed after every iteration
/// because `fuzz_target!` has no teardown; nothing but two short-lived files is ever left behind.
fn scratch_stem() -> &'static Path {
    static STEM: OnceLock<PathBuf> = OnceLock::new();
    STEM.get_or_init(|| {
        let base = if Path::new("/dev/shm").is_dir() {
            PathBuf::from("/dev/shm")
        } else {
            std::env::temp_dir()
        };
        base.join(format!("octree-fuzz-las-{}", std::process::id()))
    })
}

// The LAZ chunk-table check runs inside `viewer_convert`'s `convert_file`, so once the header
// preflight accepts the input the whole converter entry point runs: chunk-table check, `las`
// reader (laz + laz-parallel) and conversion. Errors are fine; a panic, abort or allocation
// above the libFuzzer limits after a successful preflight is a bypass.
//
// `convert_file` contains panics raised inside the third-party LAZ decoder and returns them as
// errors, but libfuzzer-sys installs a panic hook that aborts before `catch_unwind` can run.
// Replace it once per process with a quiet hook. Invariant: a panic that is *not* caught by
// our code still unwinds into libfuzzer-sys's own `catch_unwind`, which aborts and reports it,
// so real bypasses stay visible.
fn allow_contained_panics() {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| std::panic::set_hook(Box::new(|_| {})));
}

/// Body of `fuzz_las_preflight`.
pub fn las_preflight(data: &[u8]) {
    allow_contained_panics();
    let len = data.len() as u64;
    if preflight_las(&mut Cursor::new(data), len).is_err() {
        return;
    }
    let stem = scratch_stem();
    let input = stem.with_extension("laz");
    let output = stem.with_extension("oct");
    std::fs::write(&input, data).unwrap();
    let _ = convert_file(&input, &output, ConvertOptions::default());
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_file(output.with_extension("octattrs"));
    let _ = std::fs::remove_file(&output);
}
