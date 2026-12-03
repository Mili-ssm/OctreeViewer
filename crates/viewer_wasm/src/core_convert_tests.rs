use super::browser_spatial_workers;

#[test]
fn the_browser_keeps_its_cap_of_eight_workers() {
    assert_eq!(browser_spatial_workers(4), Ok(4));
    assert!(browser_spatial_workers(0).is_err());
    assert_eq!(browser_spatial_workers(8), Ok(8));
    assert_eq!(
        browser_spatial_workers(9).unwrap_err(),
        "spatial worker count must be between 1 and 8, got 9"
    );
}
