//! Gate for the core pixmap probe depths (AC-62, AC-85, AC-86).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn probe_depths__are_advertised_and_follow_lifecycle() -> Result<(), String> {
    // TC-143 / AC-85.
    acceptance::probe_depths::probe_depths__are_advertised_and_follow_lifecycle()
}

#[test]
fn probe_depth_pixels__round_trip_with_depth_and_masks() -> Result<(), String> {
    // TC-144 / AC-86.
    acceptance::probe_depths::probe_depth_pixels__round_trip_with_depth_and_masks()
}

#[test]
fn render_absent__core_probe_pixmaps_still_work() -> Result<(), String> {
    // TC-104 (RENDER off) / AC-62.
    acceptance::probe_depths::render_absent__core_probe_pixmaps_still_work()
}
