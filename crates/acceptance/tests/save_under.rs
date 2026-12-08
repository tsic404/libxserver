//! Core `CreateWindow` save-under hint gate (AC-165).
//!
//! Each test owns the design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn save_under__reports_the_hint_and_exposes_normally() -> Result<(), String> {
    // TC-270 / AC-165.
    acceptance::save_under::reports_the_hint_and_exposes_normally()
}

#[test]
fn save_under__rejects_an_invalid_boolean_without_creating_a_window() -> Result<(), String> {
    // TC-270 / AC-165.
    acceptance::save_under::rejects_an_invalid_boolean_without_creating_a_window()
}
