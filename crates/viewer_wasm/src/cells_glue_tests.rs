use std::collections::BTreeSet;

use viewer_render_wgpu::CutApply;

use super::{CellsStats, StatValue, cell_stats_entries};

/// The `(key, type, nullable)` rows of `cell-stats-keys.json`: one object per line, so no JSON
/// crate is needed (one in the dev-dependencies breaks the type inference of unrelated tests).
fn shared_keys() -> BTreeSet<(String, String, bool)> {
    let text = include_str!("../cell-stats-keys.json");
    let string_field = |line: &str, name: &str| -> String {
        let after = line
            .split_once(&format!("\"{name}\": \""))
            .unwrap_or_else(|| panic!("`{name}` missing in {line}"))
            .1;
        after.split('"').next().expect("closing quote").to_owned()
    };
    text.lines()
        .filter(|line| line.trim_start().starts_with('{'))
        .map(|line| {
            let nullable = line.contains("\"nullable\": true");
            assert!(nullable || line.contains("\"nullable\": false"), "{line}");
            (
                string_field(line, "key"),
                string_field(line, "type"),
                nullable,
            )
        })
        .collect()
}

fn type_name(value: &StatValue) -> Option<&'static str> {
    match value {
        StatValue::Number(_) => Some("number"),
        StatValue::Bool(_) => Some("boolean"),
        StatValue::Text(_) => Some("string"),
        StatValue::Null => None,
    }
}

/// `(key, type, nullable)` as the entries show them over every stats value given: nullable when
/// any of them is null, the type of the non-null ones.
fn observed(all: &[CellsStats]) -> BTreeSet<(String, String, bool)> {
    let mut seen: Vec<(&str, Option<&str>, bool)> = Vec::new();
    for stats in all {
        for (index, (key, value)) in cell_stats_entries("enabled", stats).iter().enumerate() {
            if seen.len() <= index {
                seen.push((key, None, false));
            }
            assert_eq!(seen[index].0, *key, "the entry order must not change");
            match type_name(value) {
                Some(name) => {
                    assert!(
                        seen[index].1.is_none_or(|t| t == name),
                        "{key} changes type"
                    );
                    seen[index].1 = Some(name);
                }
                None => seen[index].2 = true,
            }
        }
    }
    seen.into_iter()
        .map(|(key, ty, nullable)| (key.to_owned(), ty.expect("a type").to_owned(), nullable))
        .collect()
}

#[test]
fn cell_stats_keys_match_the_shared_json() {
    let filled = CellsStats {
        cut_digest_at_rest: Some(0xabc),
        cut_apply: Some(CutApply::Applied),
        continuity_min_side: Some(0.5),
        ..CellsStats::default()
    };
    let retained = CellsStats {
        cut_apply: Some(CutApply::RetainedPrevious),
        ..filled.clone()
    };
    let actual = observed(&[CellsStats::default(), filled, retained]);
    let expected = shared_keys();
    let extra: Vec<_> = actual.difference(&expected).collect();
    let missing: Vec<_> = expected.difference(&actual).collect();
    assert!(
        extra.is_empty() && missing.is_empty(),
        "cell-stats-keys.json out of sync with cell_stats_entries\n  emitted, not in the JSON: {extra:?}\n  in the JSON, not emitted: {missing:?}"
    );
}
