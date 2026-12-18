//! G10 gate: Generic Events for Present and the software copy subset.
//!
//! Each test owns one design TC; the TC/AC references stay in comments and the
//! test names describe the observable result.

#[test]
fn present_pair__requires_the_complete_dependency_chain() -> Result<(), String> {
    // AC-100 / TC-162, TC-163.
    acceptance::present::pair_selection__requires_the_complete_dependency_chain()
}

#[test]
fn version_queries__cap_per_connection_and_gate_minors() -> Result<(), String> {
    // AC-101 / TC-164.
    acceptance::present::version_queries__cap_per_connection_and_gate_minors()
}

#[test]
fn generic_event_records__match_independent_bytes() -> Result<(), String> {
    // AC-102 / TC-165.
    acceptance::present::generic_event_records__match_independent_bytes()
}

#[test]
fn event_selection__follows_live_contexts() -> Result<(), String> {
    // AC-103 / TC-166–TC-170.
    acceptance::present::event_selection__follows_live_contexts_and_reports_operands()
}

#[test]
fn present_copy__touches_only_the_translated_clip() -> Result<(), String> {
    // AC-104 / TC-171, TC-172.
    acceptance::present::present_copy__touches_only_the_translated_clip()
}

#[test]
fn software_clock__wakes_the_descriptor_without_frames() -> Result<(), String> {
    // AC-105 / TC-173, TC-174.
    acceptance::present::software_clock__wakes_the_descriptor_without_host_frames()
}

#[test]
fn completion__identifies_the_operation_and_auxiliaries() -> Result<(), String> {
    // AC-106 / TC-175, TC-176.
    acceptance::present::completion__identifies_the_operation_and_auxiliary_windows()
}

#[test]
fn queued_work__stays_bound_to_the_admitted_pixmap() -> Result<(), String> {
    // AC-107 / TC-177, TC-178.
    acceptance::present::queued_work__stays_bound_to_the_admitted_pixmap()
}

#[test]
fn frame_credit__cannot_delay_or_repeat_the_copy() -> Result<(), String> {
    // AC-108 / TC-179, TC-180.
    acceptance::present::frame_credit__cannot_delay_or_repeat_the_copy()
}

#[test]
fn rejected_presents__leave_state_unchanged() -> Result<(), String> {
    // AC-109 / TC-181, TC-182.
    acceptance::present::rejected_presents__leave_state_unchanged()
}

#[test]
fn damage__tracks_the_present_write_not_feedback() -> Result<(), String> {
    // AC-110 / TC-183.
    acceptance::present::damage__tracks_the_present_write_not_display_feedback()
}

#[test]
fn surface_identity__frames_follow_present_and_retire() -> Result<(), String> {
    // AC-111 / TC-184.
    acceptance::present::surface_identity__frames_follow_present_and_retire()
}

#[test]
fn present_copy__shape_clip_preserves_outside_pixels() -> Result<(), String> {
    // AC-104 / TC-172.
    acceptance::present::present_copy__shape_clip_preserves_pixels_outside()
}

#[test]
fn no_active_output__present_pixmap_completes_as_skip() -> Result<(), String> {
    acceptance::present::no_active_output__present_pixmap_completes_as_skip()
}
