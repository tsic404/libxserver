//! Core GC subwindow mode and signed clip origins (AC-216–AC-219).
//!
//! The TC number stays in the comment so the test name describes the
//! observable result.

#[test]
fn gc_admission__accepts_include_inferiors_and_signed_origins() -> Result<(), String> {
    // TC-334, TC-335 / AC-216.
    acceptance::include_inferiors::gc_admission__accepts_include_inferiors_and_signed_origins()
}

#[test]
fn drawing__include_inferiors_uses_visible_descendant_pixels() -> Result<(), String> {
    // TC-336 / AC-217.
    acceptance::include_inferiors::drawing__include_inferiors_uses_visible_descendant_pixels()
}

#[test]
fn copy_area__subwindow_mode_applies_to_each_operand() -> Result<(), String> {
    // TC-337, TC-338 / AC-218.
    acceptance::include_inferiors::copy_area__subwindow_mode_applies_to_each_operand()
}

#[test]
fn clip_origin__shifts_only_an_installed_destination_clip() -> Result<(), String> {
    // TC-339 / AC-219.
    acceptance::include_inferiors::clip_origin__shifts_only_an_installed_destination_clip()
}
