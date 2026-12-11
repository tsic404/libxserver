//! Default-map color allocation gate (AC-195, AC-196).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn default_map_colors__return_deterministic_truecolor_pixels() -> Result<(), String> {
    // TC-306 / AC-195.
    acceptance::color_allocation::default_map_colors__return_deterministic_truecolor_pixels()
}

#[test]
fn rejected_color_requests__preserve_the_session() -> Result<(), String> {
    // TC-307 / AC-196.
    acceptance::color_allocation::rejected_color_requests__preserve_the_session()
}
