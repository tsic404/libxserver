//! G1 gate: generator determinism and independently checked wire records.
//!
//! Each test maps to one design TC; the design number stays in the comment so
//! the test name can describe the observable result instead.

#[test]
fn clean_regeneration__verifies_locked_inputs_and_writes_byte_identical_artifacts(
) -> Result<(), String> {
    // TC-01 / AC-1.
    acceptance::regeneration::run()
}

#[test]
fn invalid_definition_selection__fails_naming_definition_without_artifacts() -> Result<(), String> {
    // TC-02 / AC-1.
    acceptance::definition_selection::run()
}

#[test]
fn get_geometry_request_reply__match_independent_bytes_in_both_byte_orders() -> Result<(), String> {
    // TC-03 / AC-2.
    acceptance::geometry_roundtrip::run()
}

#[test]
fn invalid_declared_frame_shape__reports_bad_length_and_keeps_next_request_aligned(
) -> Result<(), String> {
    // TC-04 / AC-2.
    acceptance::declared_frame_shape::run()
}

#[test]
fn change_window_attributes_mask_values__decode_into_selected_slots() -> Result<(), String> {
    // TC-05 / AC-3.
    acceptance::window_attribute_masks::run()
}

#[test]
fn change_window_attributes_value_count__reports_bad_length_and_undefined_bit_bad_value(
) -> Result<(), String> {
    // TC-06 / AC-3.
    acceptance::window_attribute_values::run()
}

#[test]
fn poly_fill_rectangle_list__decodes_signed_rectangles_in_wire_order() -> Result<(), String> {
    // TC-07 / AC-4.
    acceptance::rectangle_list::run()
}

#[test]
fn split_poly_fill_rectangle_frame__completes_and_partial_rectangle_reports_bad_length(
) -> Result<(), String> {
    // TC-08 / AC-4.
    acceptance::split_rectangle_frame::run()
}

#[test]
fn list_fonts_with_info_item_and_terminator__match_independent_records() -> Result<(), String> {
    // TC-09 / AC-5.
    acceptance::font_info_records::run()
}

#[test]
fn list_fonts_with_info_stream__carries_one_sequence_and_stops_at_terminator() -> Result<(), String>
{
    // TC-10 / AC-5.
    acceptance::font_info_stream::run()
}
