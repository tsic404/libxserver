//! X06 logical display / ABI v2 carriers (TC-X06 T).

#[test]
fn initial_snapshot_and_submission__validate_and_report_generation() {
    acceptance::logical_display::initial_snapshot_and_submission();
}

#[test]
fn same_generation_projections__match_randr_and_xinerama() {
    acceptance::logical_display::same_generation_projections();
}

#[test]
fn write_requests__validate_and_enqueue_candidates() {
    acceptance::logical_display::write_requests_and_candidates();
}

#[test]
fn decision_timeout__settles_wire_and_rejects_late_resolution() {
    acceptance::logical_display::timeout_and_late_resolution();
}

#[test]
fn accept_commit__notifies_and_updates_input_mapping() {
    acceptance::logical_display::accept_commit_notifications_and_input_mapping();
}

#[test]
fn hotplug__degrades_and_recovers_with_fresh_xids() {
    acceptance::logical_display::hotplug_degradation_and_recovery();
}

#[test]
fn undelivered_config_request__stays_stale_and_is_preserved_fifo() {
    acceptance::logical_display::undelivered_config_request_is_stale_and_preserved();
}

#[test]
fn full_queue_and_capacity__boundaries_are_exact() {
    acceptance::logical_display::full_queue_and_capacity_boundaries();
}

#[test]
fn profiles__discovery_and_static_fallback() {
    acceptance::logical_display::profile_discovery_and_static_fallback();
}

#[test]
fn root_resize__commits_backing_and_core_notify() {
    acceptance::logical_display::root_resize__commits_backing_and_core_notify();
}

#[test]
fn root_resize__quota_failure_keeps_topology_and_pending() {
    acceptance::logical_display::root_resize__quota_failure_keeps_topology_and_pending();
}

#[test]
fn root_resize__allocation_failure_returns_limit_without_side_effects() {
    acceptance::logical_display::root_resize__allocation_failure_returns_limit_without_side_effects(
    );
}

#[test]
fn topology_changed_slot__is_reserved_before_wire_cleanup() {
    acceptance::logical_display::topology_changed_slot__is_reserved_before_wire_cleanup();
}

#[test]
fn config_request_sequence__keeps_full_counter_across_wire_wrap() {
    acceptance::logical_display::config_request_sequence__keeps_full_counter_across_wire_wrap();
}

#[test]
fn crtc_coordinate__rejects_origin_overflow() {
    acceptance::logical_display::crtc_coordinate__rejects_origin_overflow();
}
