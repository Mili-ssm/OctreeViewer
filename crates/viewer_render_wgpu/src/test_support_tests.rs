//! The fake GPU must keep catching a table entry that points at another page than the one in its
//! slot: the placement of the fake pages (and with it the data bound) must not hide it.

use super::*;

#[test]
#[should_panic(expected = "table entry names page")]
fn fake_gpu_rejects_an_entry_that_points_at_another_page() {
    let key = LevelKey {
        session: 0,
        node: NodeId::new(2),
        depth: 4,
        color_gen: 0,
    };
    let mut gpu = FakeGpu::default();
    gpu.upload_level(&fake_level(key, 2), &[0, 1]).unwrap();
    let frame = PageFrame {
        grid: grid(),
        coordinate_origin: ORIGIN,
        visual_scale: 1.0,
        eye_scaled: [0.0; 3],
    };
    let entry_of = |slot: u32| gpu.page_at[&slot].entry(&frame, 0, 0);
    // Each slot gets the entry of the other page.
    let swapped = [(0, entry_of(1)), (1, entry_of(0))];
    let _ = gpu.set_active_pages(&swapped, &frame);
}
