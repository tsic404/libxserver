//! Selection ownership on the wire (AC-167).
//!
//! The design TC stays in the comment so the test name describes the
//! observable result.

#[test]
fn ownership_transfer__notifies_the_previous_owner_and_ignores_rejected_changes(
) -> Result<(), String> {
    // TC-272 / AC-167.
    acceptance::selection_ownership::ownership_transfer__notifies_previous_owner_and_ignores_rejected_changes()
}

#[test]
fn owner_retirement__clears_ownership_on_destroy_and_disconnect() -> Result<(), String> {
    // TC-272 / AC-167.
    acceptance::selection_ownership::owner_retirement__clears_on_destroy_and_disconnect()
}

#[test]
fn selection_time__follows_the_host_clock_quoted_by_clients() -> Result<(), String> {
    // C-163.
    acceptance::selection_ownership::selection_time__follows_the_host_clock_quoted_by_clients()
}
