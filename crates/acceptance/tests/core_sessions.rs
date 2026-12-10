//! G2 gate: headless X11 core sessions and explicit extension registration.
//!
//! Each test maps to one design TC; the design number stays in the comment so
//! the test name can describe the observable result instead.

#[test]
fn two_clients_with_opposite_byte_orders__see_one_root_and_disjoint_xid_allocations(
) -> Result<(), String> {
    // TC-11 / AC-6.
    acceptance::byte_order_clients::run()
}

#[test]
fn setup_and_frame_failures__report_protocol_errors_without_losing_alignment() -> Result<(), String>
{
    // TC-12 / AC-6.
    acceptance::setup_failures::run()
}

#[test]
fn committed_child_window__is_visible_to_observer_in_protocol_order() -> Result<(), String> {
    // TC-13 / AC-7.
    acceptance::child_window_order::run()
}

#[test]
fn foreign_xid_creation__reports_bad_id_choice_and_creates_no_resource() -> Result<(), String> {
    // TC-14 / AC-8.
    acceptance::foreign_xid::run()
}

#[test]
fn input_only_window__reports_zero_depth_and_rejects_fill_with_bad_match() -> Result<(), String> {
    // TC-15 / AC-8.
    acceptance::input_only_depth::run()
}

#[test]
fn window_and_pixmap_drawing__reads_back_expected_pixels_and_cleans_up_disconnect(
) -> Result<(), String> {
    // TC-16 / AC-9.
    acceptance::drawing_readback::run()
}

#[test]
fn default_profile__advertises_no_extension_and_rejects_unregistered_major() -> Result<(), String> {
    // TC-17 / AC-10.
    acceptance::default_profile_extensions::run()
}

#[test]
fn registered_test_extension__is_discoverable_and_echoes_distinct_value() -> Result<(), String> {
    // TC-18 / AC-11.
    acceptance::test_extension_echo::run()
}

#[test]
fn extension_registration__rejects_duplicate_and_exhausted_ranges() -> Result<(), String> {
    // TC-19 / AC-11.
    acceptance::extension_range_limits::run()
}
