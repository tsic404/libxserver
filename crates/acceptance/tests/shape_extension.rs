//! G6 gate: SHAPE 1.1 discovery, client regions, notifications, rejection,
//! frames, and pointer routing.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn profile_selection__advertises_only_enabled_extensions() -> Result<(), String> {
    // TC-57 / AC-34.
    acceptance::shape_protocol::profiles_advertise_only_the_selected_extensions()
}

#[test]
fn unavailable_selections__fail_before_service() -> Result<(), String> {
    // TC-58 / AC-34.
    acceptance::shape_protocol::unavailable_or_unknown_selections_fail_before_service()
}

#[test]
fn discovery_and_version__work_in_either_order() -> Result<(), String> {
    // TC-59 / AC-35.
    acceptance::shape_protocol::discovery_and_version_work_in_either_order()
}

#[test]
fn unknown_minor_and_overlong_version__are_rejected() -> Result<(), String> {
    // TC-60 / AC-35.
    acceptance::shape_protocol::unknown_minor_and_overlong_version_are_rejected()
}

#[test]
fn bitmap_shape__is_readable_from_another_connection() -> Result<(), String> {
    // TC-61 / AC-36.
    acceptance::shape_protocol::committed_bitmap_shape_is_readable_by_another_client()
}

#[test]
fn combine_operations__produce_the_defined_coverage() -> Result<(), String> {
    // TC-62 / AC-37.
    acceptance::shape_protocol::combine_operations_produce_the_defined_coverage()
}

#[test]
fn offset_and_empty_regions__keep_signed_coordinates() -> Result<(), String> {
    // TC-63 / AC-37.
    acceptance::shape_protocol::offset_and_empty_regions_keep_signed_coordinates()
}

#[test]
fn shape_notifications__follow_per_client_selection() -> Result<(), String> {
    // TC-64 / AC-38.
    acceptance::shape_protocol::notifications_follow_per_client_selection()
}

#[test]
fn invalid_shape_edits__preserve_state_and_connection() -> Result<(), String> {
    // TC-68 and TC-69 / AC-42.
    acceptance::shape_protocol::invalid_edits_preserve_shape_and_connection()
}

#[test]
fn ordering_and_input_only_operands__are_rejected() -> Result<(), String> {
    // TC-72 and TC-73 / AC-45.
    acceptance::shape_protocol::ordering_and_input_only_claims_are_rejected()
}

#[test]
fn missing_window_and_pixmap__report_the_missing_resource() -> Result<(), String> {
    // TC-74 and TC-75 / AC-46.
    acceptance::shape_protocol::missing_window_and_pixmap_errors_keep_the_session()
}

#[test]
fn root_bounding_edit__leaves_the_root_unshaped() -> Result<(), String> {
    // TC-76 / AC-47.
    acceptance::shape_protocol::root_bounding_edits_leave_the_root_unshaped()
}

#[test]
fn combine__falls_back_to_the_source_default_region() -> Result<(), String> {
    // TC-77 / AC-48.
    acceptance::shape_protocol::combine_uses_the_source_default_region()
}

#[test]
fn injected_pointer__follows_effective_input() -> Result<(), String> {
    // TC-65 / AC-39.
    acceptance::shape_rendering::pointer_routing_respects_effective_input()
}

#[test]
fn frames__reflect_bounding_and_clip_changes() -> Result<(), String> {
    // TC-66 and TC-67 / AC-40, AC-41.
    acceptance::shape_rendering::frames_reflect_bounding_changes_and_damage()?;
    acceptance::shape_rendering::clip_changes_reveal_border_pixels()
}
