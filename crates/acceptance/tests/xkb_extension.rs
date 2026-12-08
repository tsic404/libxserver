//! G9 gate: XKEYBOARD 1.0 read subset.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn profile__advertises_xkb_only_when_selected() -> Result<(), String> {
    // TC-145 / AC-87.
    acceptance::xkb_protocol::profile__advertises_xkb_only_when_selected()
}

#[test]
fn incomplete_handler_set__fails_before_service() -> Result<(), String> {
    // TC-146 / AC-87.
    acceptance::xkb_protocol::incomplete_handler_set__fails_before_service()
}

#[test]
fn core_startup_requests__coexist_with_xkb() -> Result<(), String> {
    // C-138-C-153 with the XKB request set on one profile.
    acceptance::xkb_protocol::core_startup_requests__coexist_with_xkb()
}

#[test]
fn negotiation__gates_each_connection() -> Result<(), String> {
    // TC-147 / AC-88.
    acceptance::xkb_protocol::negotiation__gates_each_connection()
}

#[test]
fn excluded_minors__answer_bad_request_without_side_effects() -> Result<(), String> {
    // TC-149 / AC-89.
    acceptance::xkb_protocol::excluded_minors__answer_bad_request_without_side_effects()
}

#[test]
fn invalid_requests__preserve_the_session() -> Result<(), String> {
    // TC-150 / AC-89.
    acceptance::xkb_protocol::invalid_requests__preserve_the_session()
}

#[test]
fn get_map__full_and_sliced_reads_agree() -> Result<(), String> {
    // TC-151 / AC-90.
    acceptance::xkb_protocol::get_map__full_and_sliced_reads_agree()
}

#[test]
fn get_names__shares_atoms_across_connections() -> Result<(), String> {
    // TC-152 / AC-91.
    acceptance::xkb_protocol::get_names__shares_atoms_across_connections()
}

#[test]
fn controls_and_compat__describe_the_static_group() -> Result<(), String> {
    // TC-153 / AC-92.
    acceptance::xkb_protocol::controls_and_compat__describe_the_static_group()
}

#[test]
fn indicators__report_no_host_state() -> Result<(), String> {
    // TC-154 / AC-93.
    acceptance::xkb_protocol::indicators__report_no_host_state()
}

#[test]
fn get_state__follows_committed_input() -> Result<(), String> {
    // TC-155 / AC-94.
    acceptance::xkb_protocol::get_state__follows_committed_input()
}

#[test]
fn deactivation__clears_state_before_queued_input() -> Result<(), String> {
    // TC-156 / AC-94.
    acceptance::xkb_protocol::deactivation__clears_state_before_queued_input()
}

#[test]
fn selection__filters_state_notifications() -> Result<(), String> {
    // TC-157 / AC-95.
    acceptance::xkb_protocol::selection__filters_state_notifications()
}

#[test]
fn selection__accepts_gtk3_shapes_and_rejects_bad_details() -> Result<(), String> {
    // TC-158 / AC-98.
    acceptance::xkb_protocol::selection__accepts_gtk3_shapes_and_rejects_bad_details()
}

#[test]
fn selection__emits_no_map_or_device_events() -> Result<(), String> {
    // TC-159 / AC-98.
    acceptance::xkb_protocol::selection__emits_no_map_or_device_events()
}

#[test]
fn per_client_flags__round_trip_without_extra_events() -> Result<(), String> {
    // TC-160 / AC-96.
    acceptance::xkb_protocol::per_client_flags__round_trip_without_extra_events()
}

#[test]
fn device_info__reports_core_keyboard_identity() -> Result<(), String> {
    // TC-276 / AC-171.
    acceptance::xkb_protocol::device_info__reports_core_keyboard_identity()
}

#[test]
fn level_names__follow_the_fixed_key_types() -> Result<(), String> {
    // TC-305 / AC-194.
    acceptance::xkb_protocol::level_names__follow_the_fixed_key_types()
}

#[test]
fn get_map__reply_uses_the_xkb_wire_offsets() -> Result<(), String> {
    // C-92 wire layout.
    acceptance::xkb_protocol::get_map__reply_uses_the_xkb_wire_offsets()
}
