//! G9 GTK3 probe core closure gate (AC-143–AC-153).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn atom_names__survive_creator_disconnect_and_reject_bad_atoms() -> Result<(), String> {
    // TC-237, TC-238 / AC-143.
    acceptance::probe_core_requests::atom_name_lookups_survive_the_creator()
}

#[test]
fn send_event__routes_only_to_matching_selections_and_creators() -> Result<(), String> {
    // TC-239, TC-240 / AC-144.
    acceptance::probe_core_requests::send_event_reaches_only_selected_connections()
}

#[test]
fn synthetic_events__preserve_payload_across_formats_and_orders() -> Result<(), String> {
    // TC-241, TC-242 / AC-145.
    acceptance::probe_core_requests::synthetic_client_messages_keep_payload_and_sequence()
}

#[test]
fn withdrawal_notice__delivers_only_to_root_subscribers_in_recipient_order() -> Result<(), String> {
    // TC-241 / AC-145, ADR-015.
    acceptance::probe_core_requests::withdrawal_notice_reaches_only_root_subscribers()
}

#[test]
fn withdrawal_notice__crosses_byte_orders_in_core_and_xkb_profiles() -> Result<(), String> {
    // TC-241 / AC-145, ADR-015.
    acceptance::probe_core_requests::withdrawal_notice_crosses_byte_orders()
}

#[test]
fn withdrawal_notice__delivers_once_and_runs_no_action() -> Result<(), String> {
    // TC-241 / AC-145, ADR-015.
    acceptance::probe_core_requests::withdrawal_notice_delivers_once_and_runs_no_action()
}

#[test]
fn withdrawal_notice__request_errors_precede_the_layout_rule_and_recover() -> Result<(), String> {
    // TC-241 / AC-145, ADR-015.
    acceptance::probe_core_requests::withdrawal_notice_request_errors_precede_the_layout_rule()
}

#[test]
fn translations__use_committed_geometry_and_report_the_topmost_child() -> Result<(), String> {
    // TC-243, TC-244 / AC-146.
    acceptance::probe_core_requests::translations_follow_committed_geometry()
}

#[test]
fn copy_area__translates_and_clips_pixels() -> Result<(), String> {
    // TC-245, TC-246 / AC-147.
    acceptance::probe_core_requests::copy_area_translates_and_clips_pixels()
}

#[test]
fn copy_area__applies_gc_raster_state_independently_of_fill_style() -> Result<(), String> {
    // TC-247 / AC-148.
    acceptance::probe_core_requests::copy_area_uses_gc_raster_state()
}

#[test]
fn copy_area__reports_hole_exposures_and_damage() -> Result<(), String> {
    // TC-248, TC-249 / AC-149.
    acceptance::probe_core_requests::copy_area_reports_holes_and_damage()
}

#[test]
fn copy_area__frames_cover_only_written_pixels() -> Result<(), String> {
    // TC-249 / AC-149.
    acceptance::probe_core_requests::copy_area_frames_cover_only_written_pixels()
}

#[test]
fn colormaps__validate_creation_and_decode_colors() -> Result<(), String> {
    // TC-250, TC-251 / AC-150, AC-151.
    acceptance::probe_core_requests::colormap_creation_and_queries_validate()
}

#[test]
fn window_creation__binds_live_maps_without_reassignment() -> Result<(), String> {
    // TC-252 / AC-152.
    acceptance::probe_core_requests::window_creation_binds_live_maps()
}

#[test]
fn map_retirement__clears_references_without_touching_pixels() -> Result<(), String> {
    // TC-253, TC-254 / AC-153.
    acceptance::probe_core_requests::map_retirement_clears_bindings()
}

#[test]
fn change_window_attributes__accepts_background_pixmap_none() -> Result<(), String> {
    // AC-154 / TC-255 core compatibility.
    acceptance::probe_core_requests::change_window_attributes_accepts_background_pixmap_none()
}

#[test]
fn configure_window__stacks_root_children_and_reports_above() -> Result<(), String> {
    // AC-154 / TC-255 core compatibility.
    acceptance::probe_core_requests::configure_window_stacks_root_children()
}

#[test]
fn change_window_attributes__accepts_cursor_none() -> Result<(), String> {
    // AC-154 / TC-255 pointer-enter cursor reset.
    acceptance::probe_core_requests::change_window_attributes_accepts_cursor_none()
}

#[test]
fn send_event__delivers_a_synthetic_shm_completion_to_the_creator() -> Result<(), String> {
    // TC-242 / AC-145.
    acceptance::probe_core_requests::send_event_delivers_a_synthetic_shm_completion()
}

#[test]
fn copy_area__window_source_supplies_only_visible_pixels() -> Result<(), String> {
    // TC-269 / AC-164.
    acceptance::probe_core_requests::copy_area_copies_only_visible_window_pixels()
}
