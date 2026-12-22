//! Core startup acceptance carriers (AC-138–AC-142).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn window_attributes__reflect_committed_state_and_per_client_masks() -> Result<(), String> {
    // TC-230 / AC-138.
    acceptance::startup_requests::window_attribute_replies_reflect_committed_state()
}

#[test]
fn non_window_attribute_queries__report_bad_window_and_keep_the_session() -> Result<(), String> {
    // TC-231 / AC-138.
    acceptance::startup_requests::window_attribute_queries_reject_non_windows()
}

#[test]
fn first_property_deletion__notifies_subscribers_once_and_keeps_the_atom() -> Result<(), String> {
    // TC-232 / AC-139.
    acceptance::startup_requests::deleted_properties_notify_once_and_keep_the_atom()
}

#[test]
fn property_deletion_errors__report_bad_window_or_atom_without_change() -> Result<(), String> {
    // TC-233 / AC-139.
    acceptance::startup_requests::property_deletion_rejects_bad_window_and_atom()
}

#[test]
fn defined_selection_atoms__report_no_owner_on_every_connection() -> Result<(), String> {
    // TC-234 / AC-140.
    acceptance::startup_requests::selection_owner_lookups_report_none()
}

#[test]
fn server_grabs__consume_sequences_without_blocking_other_connections() -> Result<(), String> {
    // TC-235 / AC-141.
    acceptance::startup_requests::server_grabs_leave_other_connections_free()
}

#[test]
fn misframed_startup_requests__report_bad_length_and_keep_the_stream() -> Result<(), String> {
    // TC-236 / AC-142.
    acceptance::startup_requests::misframed_startup_requests_keep_the_stream()
}
