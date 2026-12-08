//! XFIXES `SelectSelectionInput` and core selection ownership.
//!
//! Each test names the observable result; the design reference stays in the
//! comment so the test name describes the behavior under test.

#[test]
fn owner_changes__notify_each_subscription_once() -> Result<(), String> {
    // AC-169 / TC-274, C-165.
    acceptance::xfixes_selection::owner_changes_notify_each_subscription()
}

#[test]
fn zero_mask__removes_the_subscription() -> Result<(), String> {
    // AC-169 / TC-274, C-165.
    acceptance::xfixes_selection::zero_mask_removes_and_resubscribe_restores()
}

#[test]
fn owner_retirement__reports_window_destroy_then_client_close() -> Result<(), String> {
    // AC-169 / TC-274, C-165.
    acceptance::xfixes_selection::owner_retirement_reports_one_subtype()
}

#[test]
fn subscriber_retirement__stops_delivery() -> Result<(), String> {
    // AC-169 / TC-274, C-165.
    acceptance::xfixes_selection::subscriber_retirement_stops_its_delivery()
}

#[test]
fn invalid_inputs__keep_the_subscription() -> Result<(), String> {
    // AC-169 / TC-274, C-165.
    acceptance::xfixes_selection::rejected_inputs_preserve_subscriptions()
}

#[test]
fn selection_input__requires_version_one() -> Result<(), String> {
    // AC-169 / TC-274, C-72.
    acceptance::xfixes_selection::selection_input_requires_version_one()
}

#[test]
fn stale_and_future_stamps__leave_the_owner_unchanged() -> Result<(), String> {
    // AC-167 / TC-272, C-163.
    acceptance::xfixes_selection::set_selection_owner_ignores_stale_and_future_times()
}

#[test]
fn replaced_owner__receives_one_selection_clear() -> Result<(), String> {
    // AC-167 / TC-272, C-163.
    acceptance::xfixes_selection::selection_clear_reaches_the_replaced_connection()
}

#[test]
fn missing_selection_request__fails_the_pair_profile() -> Result<(), String> {
    // AC-169 / TC-274, C-84.
    acceptance::xfixes_selection::missing_selection_request_fails_the_pair()
}
