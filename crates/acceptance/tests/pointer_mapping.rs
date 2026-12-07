//! Core `GetPointerMapping` (117) gate (AC-171, C-172).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn pointer_mapping__reports_the_identity_buttons() -> Result<(), String> {
    // TC-278 / AC-171 with C-172.
    acceptance::pointer_mapping::pointer_mapping__reports_the_identity_buttons()
}

#[test]
fn pointer_mapping__survives_focus_and_pointer_activity() -> Result<(), String> {
    // TC-278 / AC-171.
    acceptance::pointer_mapping::pointer_mapping__survives_focus_and_pointer_activity()
}

#[test]
fn pointer_mapping__leaves_session_state_unchanged() -> Result<(), String> {
    // TC-278 / AC-171.
    acceptance::pointer_mapping::pointer_mapping__leaves_session_state_unchanged()
}

#[test]
fn pointer_mapping__stays_read_only_and_rejects_misframes() -> Result<(), String> {
    // C-172: no SetPointerMapping, no GetModifierMapping.
    acceptance::pointer_mapping::pointer_mapping__stays_read_only_and_rejects_misframes()
}
