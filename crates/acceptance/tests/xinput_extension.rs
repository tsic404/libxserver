//! G13 gate: the XInput 2.0 single-seat subset (AC-174, C-173–C-178).
//!
//! Each test names the observable result it proves; the TC/AC references stay
//! in comments so the design traceability survives without numbering the
//! test objects.

#[test]
fn profile_bits__select_xi2_alone_and_share_one_generic_event_registration() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::profile_bits__select_xi2_alone_and_share_one_generic_event_registration()
}

#[test]
fn discovery__reports_2_0_and_a_contiguous_error_base_in_both_byte_orders() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::discovery__reports_2_0_and_a_contiguous_error_base_in_both_byte_orders()
}

#[test]
fn producers__dispatch_on_their_own_opcodes_on_one_connection() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::producers__dispatch_on_their_own_opcodes_on_one_connection()
}

#[test]
fn device_pair__reports_one_logical_pointer_and_keyboard() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::device_pair__reports_one_logical_pointer_and_keyboard()
}

#[test]
fn query_pointer__reports_the_committed_seat_position() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::query_pointer__reports_the_committed_seat_position()
}

#[test]
fn subscriptions__replace_clear_and_retire_with_the_window() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::subscriptions__replace_clear_and_retire_with_the_window()
}

#[test]
fn delivery__reaches_only_matching_clients_in_both_byte_orders() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::delivery__reaches_only_matching_clients_in_both_byte_orders()
}

#[test]
fn crossing_and_focus__use_the_xi2_record_shapes() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::crossing_and_focus__use_the_xi2_record_shapes()
}

#[test]
fn grabs__route_only_their_own_device_and_discard_unselected_records() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::grabs__route_only_their_own_device_and_discard_unselected_records()
}

#[test]
fn ungrab_device__needs_the_owner_and_the_held_device() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::ungrab_device__needs_the_owner_and_the_held_device()
}

#[test]
fn grabs__retire_with_the_window_and_not_with_its_reused_id() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::grabs__retire_with_the_window_and_not_with_its_reused_id()
}

#[test]
fn seat_cancellation__stops_delivery_and_retires_grabs() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::seat_cancellation__stops_delivery_and_retires_grabs()
}

#[test]
fn change_cursor__accepts_none_and_refuses_a_cursor_resource() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::change_cursor__accepts_none_and_refuses_a_cursor_resource()
}

#[test]
fn host_events__produce_no_xi2_records() -> Result<(), String> {
    // AC-174 / TC-281.
    acceptance::xinput_protocol::host_events__produce_no_xi2_records()
}
