//! G13 gate: thin lines, GC clips, depth-1 packed uploads, bit gravity and
//! the RENDER/XFIXES cursor requests.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn thin_lines__join_and_cross_write_each_pixel_once() -> Result<(), String> {
    // TC-315 / AC-203.
    acceptance::drawing_requests::thin_lines__join_and_cross_write_each_pixel_once()
}

#[test]
fn thin_lines__operand_and_mode_errors_are_classified() -> Result<(), String> {
    // TC-316 / AC-203.
    acceptance::drawing_requests::thin_lines__operand_and_mode_errors_are_classified()
}

#[test]
fn thin_lines__axis_aligned_damage_covers_written_pixels() -> Result<(), String> {
    // TC-315 / AC-203 damage extent.
    acceptance::drawing_requests::thin_lines__axis_aligned_damage_covers_written_pixels()
}

#[test]
fn thin_lines__full_span_damage_reaches_the_last_pixel() -> Result<(), String> {
    // TC-315 / AC-203 full-span damage extent.
    acceptance::drawing_requests::thin_lines__full_span_damage_reaches_the_last_pixel()
}

#[test]
fn thin_lines__tiled_gc_is_rejected_without_writes() -> Result<(), String> {
    // TC-315 / AC-203 solid-only line GCs.
    acceptance::drawing_requests::thin_lines__tiled_gc_is_rejected_without_writes()
}

#[test]
fn rectangle_clips__bound_uploads_and_copy_destinations() -> Result<(), String> {
    // TC-317 / AC-204.
    acceptance::drawing_requests::rectangle_clips__bound_uploads_and_copy_destinations()
}

#[test]
fn region_clips__are_replaced_by_rectangles_and_cleared() -> Result<(), String> {
    // TC-317 / AC-204 with XFIXES selected.
    acceptance::drawing_requests::region_clips__are_replaced_by_rectangles_and_cleared()
}

#[test]
fn rectangle_clips__accepts_legal_lists_for_each_ordering() -> Result<(), String> {
    // TC-318 / AC-204 ordering acceptance.
    acceptance::drawing_requests::rectangle_clips__accepts_legal_lists_for_each_ordering()
}

#[test]
fn rectangle_clips__rejections_keep_the_last_clip() -> Result<(), String> {
    // TC-318 / AC-204.
    acceptance::drawing_requests::rectangle_clips__rejections_keep_the_last_clip()
}

#[test]
fn bitmap_upload__writes_padded_bits_without_color_mapping() -> Result<(), String> {
    // TC-319 / AC-205.
    acceptance::drawing_requests::bitmap_upload__writes_padded_bits_without_color_mapping()
}

#[test]
fn bit_gravity__northwest_keeps_and_forget_discards() -> Result<(), String> {
    // TC-320 / AC-206.
    acceptance::drawing_requests::bit_gravity__northwest_keeps_and_forget_discards()
}

#[test]
fn bit_gravity__resize_exposes_newly_uncovered_pixels() -> Result<(), String> {
    // TC-320 / AC-206 exposure extent.
    acceptance::drawing_requests::bit_gravity__resize_exposes_newly_uncovered_pixels()
}

#[test]
fn bit_gravity__rejections_keep_committed_attributes() -> Result<(), String> {
    // TC-321 / AC-206.
    acceptance::drawing_requests::bit_gravity__rejections_keep_committed_attributes()
}

#[test]
fn nearest_filter__keeps_the_default_sampler() -> Result<(), String> {
    // TC-322 / AC-207.
    acceptance::drawing_requests::nearest_filter__keeps_the_default_sampler()
}

#[test]
fn picture_filter_framing__precedes_the_version_gate() -> Result<(), String> {
    // TC-346 / AC-207.
    acceptance::drawing_requests::picture_filter_framing__precedes_the_version_gate()
}

#[test]
fn render_cursor__outlives_source_and_retires_its_id() -> Result<(), String> {
    // TC-323 / AC-208.
    acceptance::drawing_requests::render_cursor__outlives_source_and_retires_its_id()
}

#[test]
fn cursor_name__interns_exact_bytes_for_a_live_cursor() -> Result<(), String> {
    // TC-324 / AC-209.
    acceptance::drawing_requests::cursor_name__interns_exact_bytes_for_a_live_cursor()
}

#[test]
fn new_minors__follow_selection_and_negotiation() -> Result<(), String> {
    // TC-325 / AC-210.
    acceptance::drawing_requests::new_minors__follow_selection_and_negotiation()
}

#[test]
fn bitmap_cursor__accepts_depth_one_sources_with_either_mask_form() -> Result<(), String> {
    // TC-340 / AC-220.
    acceptance::drawing_requests::bitmap_cursor__accepts_depth_one_sources_with_either_mask_form()
}

#[test]
fn bitmap_cursor__rejects_bad_operands_and_recovers_the_budget() -> Result<(), String> {
    // TC-341 / AC-221.
    acceptance::drawing_requests::bitmap_cursor__rejects_bad_operands_and_recovers_the_budget()
}

#[test]
fn render_scratch_budget__refuses_before_writing() -> Result<(), String> {
    // TC-322 / AC-72, C-25.
    acceptance::drawing_requests::render_scratch_budget__refuses_before_writing()
}
