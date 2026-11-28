//! Replays the git-tracked fuzz seeds and every saved regression input through the target bodies.
//!
//! Only the seeds that `.gitignore` admits (`seed-las-*`, `seed-laz-*`, `seed-sample*`) and
//! `regressions/<target>/` are replayed, selected by name so the test means the same in any
//! checkout; the local corpus grows to thousands of files and would take minutes in debug.
//! This is a panic regression check, not exploration: the replay verifies CRCs, which
//! `cfg(fuzzing)` builds skip.

use std::path::{Path, PathBuf};

/// Must match the un-ignore rules of `fuzz/.gitignore`.
const TRACKED_SEED_PREFIXES: [&str; 3] = ["seed-las-", "seed-laz-", "seed-sample"];

/// Tracked seeds of `corpus` plus every file of `regressions`, in file-name order.
fn replay_inputs(corpus: &Path, regressions: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for (dir, tracked_only) in [(corpus, true), (regressions, false)] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let wanted = if tracked_only {
                TRACKED_SEED_PREFIXES.iter().any(|p| name.starts_with(p))
            } else {
                path.is_file() && name != ".gitkeep"
            };
            if wanted {
                files.push(path);
            }
        }
    }
    files.sort_by_key(|path| path.file_name().unwrap().to_owned());
    files
}

fn inputs(target: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    replay_inputs(
        &root.join("corpus").join(target),
        &root.join("regressions").join(target),
    )
}

fn replay(target: &str, body: fn(&[u8])) {
    let files = inputs(target);
    assert!(!files.is_empty(), "no seeds found for {target}");
    for path in files {
        println!("{target}: {}", path.display());
        body(&std::fs::read(&path).unwrap());
    }
}

#[test]
fn format_reader_corpus_never_panics() {
    replay("fuzz_format_reader", octree_viewer_fuzz::format_reader);
}

#[test]
fn paged_reader_corpus_never_panics() {
    replay("fuzz_paged_reader", octree_viewer_fuzz::paged_reader);
}

// Panics contained by `convert_file` come back as errors and are ignored (their messages may
// print); this fails only on a panic that escapes it or on a failed assertion.
#[test]
fn las_preflight_corpus_never_panics() {
    replay("fuzz_las_preflight", octree_viewer_fuzz::las_preflight);
}

#[test]
fn regression_inputs_are_selected_and_gitkeep_is_not() {
    let root = std::env::temp_dir().join(format!("octree-fuzz-select-{}", std::process::id()));
    let (corpus, regressions) = (root.join("corpus"), root.join("regressions"));
    std::fs::create_dir_all(&corpus).unwrap();
    std::fs::create_dir_all(&regressions).unwrap();
    for (dir, name) in [
        (&corpus, "seed-las-b"),
        (&corpus, "0123abcd"),
        (&regressions, ".gitkeep"),
        (&regressions, "crash-a"),
    ] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let names: Vec<_> = replay_inputs(&corpus, &regressions)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(names, ["crash-a", "seed-las-b"]);
}
