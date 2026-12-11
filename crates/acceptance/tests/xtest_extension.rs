//! XTEST 2.1 input tooling gate (AC-189-AC-192).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.  TC-304 (AC-193) is the
//! separate `xdotool` run acceptance.

#[test]
fn profile__advertises_xtest_only_when_selected() -> Result<(), String> {
    // TC-297 / AC-189.
    acceptance::xtest_protocol::profile__advertises_xtest_only_when_selected()
}

#[test]
fn incomplete_or_undeclared_requests__answer_bad_request_and_bad_length() -> Result<(), String> {
    // TC-298 / AC-189.
    acceptance::xtest_protocol::incomplete_or_undeclared_requests__answer_bad_request_and_bad_length(
    )
}

#[test]
fn immediate_input__follows_the_nested_seat_pointer() -> Result<(), String> {
    // TC-299 / AC-190.
    acceptance::xtest_protocol::immediate_input__follows_the_nested_seat_pointer()
}

#[test]
fn immediate_input__routes_keys_buttons_and_shared_state() -> Result<(), String> {
    // TC-300 / AC-190.
    acceptance::xtest_protocol::immediate_input__routes_keys_buttons_and_shared_state()
}

#[test]
fn immediate_input__validates_operands_without_side_effects() -> Result<(), String> {
    // TC-301 / AC-191.
    acceptance::xtest_protocol::immediate_input__validates_operands_without_side_effects()
}

#[test]
fn seat_authority__gates_injection_and_cancellation() -> Result<(), String> {
    // TC-302 / AC-191.
    acceptance::xtest_protocol::seat_authority__gates_injection_and_cancellation()
}

#[test]
fn group_lock__is_a_void_no_op_only_in_the_combined_profile() -> Result<(), String> {
    // TC-303 / AC-192.
    acceptance::xtest_protocol::group_lock__is_a_void_no_op_only_in_the_combined_profile()
}
