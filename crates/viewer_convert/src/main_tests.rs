use super::{clamp_spatial_workers, spatial_workers_note};

#[test]
fn spatial_workers_above_the_machine_are_lowered_to_it() {
    assert_eq!(clamp_spatial_workers(16, 8), 8);
    assert_eq!(clamp_spatial_workers(8, 8), 8);
    assert_eq!(clamp_spatial_workers(3, 8), 3);
    assert_eq!(clamp_spatial_workers(0, 8), 0);
}

#[test]
fn the_workers_note_names_the_request_and_each_reason() {
    assert_eq!(spatial_workers_note(4, 8, 4), None);
    assert_eq!(
        spatial_workers_note(16, 8, 4).as_deref(),
        Some("spatial workers: 4 (requested 16; 8 cores; the memory budget holds 4)")
    );
    assert_eq!(
        spatial_workers_note(16, 8, 8).as_deref(),
        Some("spatial workers: 8 (requested 16; 8 cores)")
    );
    assert_eq!(
        spatial_workers_note(4, 8, 2).as_deref(),
        Some("spatial workers: 2 (requested 4; the memory budget holds 2)")
    );
}
