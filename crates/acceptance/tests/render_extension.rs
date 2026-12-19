//! G7 gate: RENDER 0.11 discovery, formats, pictures, compositing,
//! trapezoids, errors, and frame delivery.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn setup_pixel_layout__is_shared_by_every_profile() -> Result<(), String> {
    // TC-100 / AC-60.
    acceptance::render_protocol::setup_pixel_layout_is_shared()
}

#[test]
fn discovery__reports_only_the_selected_names() -> Result<(), String> {
    // TC-101 / AC-61.
    acceptance::render_protocol::discovery_reports_only_selected_names()
}

#[test]
fn unavailable_or_unknown_selection__is_rejected_before_service() -> Result<(), String> {
    // TC-102 / AC-61.
    acceptance::render_protocol::unavailable_or_unknown_selection_is_rejected()
}

#[test]
fn picture_formats__match_the_contract_in_both_orders() -> Result<(), String> {
    // TC-103 / AC-62.
    acceptance::render_protocol::picture_formats_match_the_contract()
}

#[test]
fn render_depths__create_and_read_back_with_render_selected() -> Result<(), String> {
    // TC-104 / AC-62.
    acceptance::render_protocol::render_depths_create_and_read_back()
}

#[test]
fn version_replies__cap_at_0_11() -> Result<(), String> {
    // TC-105 / AC-63.
    acceptance::render_protocol::version_replies_cap_at_0_11()
}

#[test]
fn out_of_set_requests__stay_recoverable() -> Result<(), String> {
    // TC-106 / AC-63.
    acceptance::render_protocol::out_of_set_requests_are_recoverable()
}

#[test]
fn picture_ids__follow_owner_and_pixmap_lifetime() -> Result<(), String> {
    // TC-107 / AC-64.
    acceptance::render_protocol::picture_ids_follow_owner_and_pixmap_lifetime()
}

#[test]
fn picture_creation__follows_the_connection_allocation() -> Result<(), String> {
    // TC-108 / AC-64.
    acceptance::render_protocol::picture_creation_ids_follow_the_allocation()
}

#[test]
fn picture_clips__restrict_writes_to_their_union() -> Result<(), String> {
    // TC-109 / AC-65.
    acceptance::render_protocol::picture_clips_restrict_writes()
}

#[test]
fn clipped_source__tiles_inside_its_clip() -> Result<(), String> {
    // TC-110 / AC-65.
    acceptance::render_protocol::clipped_source_tiles_with_normal_repeat()
}

#[test]
fn masked_over__uses_premultiplied_channels() -> Result<(), String> {
    // TC-111 / AC-66.
    acceptance::render_protocol::masked_over_uses_premultiplied_channels()
}

#[test]
fn src_operator__reads_pre_request_pixels_and_writes_black_past_bounds() -> Result<(), String> {
    // TC-112 / AC-66.
    acceptance::render_protocol::src_reads_pre_request_pixels_and_writes_black_past_bounds()
}

#[test]
fn overlapping_fill_rectangles__compose_in_order() -> Result<(), String> {
    // TC-113 / AC-67.
    acceptance::render_protocol::overlapping_fill_rectangles_compose_in_order()
}

#[test]
fn trapezoid_coverage__matches_the_contract() -> Result<(), String> {
    // TC-114 / AC-68.
    acceptance::render_protocol::trapezoid_coverage_matches_the_contract()
}

#[test]
fn overlapping_traps__saturate_an_explicit_mask() -> Result<(), String> {
    // TC-115 / AC-68.
    acceptance::render_protocol::overlapping_traps_saturate_an_explicit_mask()
}

#[test]
fn invalid_attributes_and_traps__preserve_state() -> Result<(), String> {
    // TC-116 / AC-69.
    acceptance::render_protocol::invalid_attributes_and_traps_preserve_state()
}

#[test]
fn picture_credit_and_raster_limit__are_recoverable() -> Result<(), String> {
    // TC-117 / AC-72.
    acceptance::render_protocol::picture_credit_and_raster_limit_are_recoverable()
}

#[test]
fn render_writes__appear_in_frames_respecting_shape() -> Result<(), String> {
    // TC-118 / AC-70.
    acceptance::render_protocol::render_writes_appear_in_frames()
}

#[test]
#[ignore = "integration: independent C host over the installed library"]
fn render_demo__shows_a_smooth_edge_on_the_headless_host() -> Result<(), String> {
    // TC-119 / AC-71 (UAT).
    acceptance::chost::run_render_demo()
}

#[test]
fn operand_failures__are_classified_and_recoverable() -> Result<(), String> {
    // TC-120 / AC-72.
    acceptance::render_protocol::operand_failures_are_classified()
}

#[test]
fn saturate__scales_the_source_by_destination_alpha() -> Result<(), String> {
    // TC-279 / AC-172.
    acceptance::render_protocol::saturate_scales_the_source_by_destination_alpha()
}

#[test]
fn saturate__stays_out_of_fill_rectangles() -> Result<(), String> {
    // TC-279 / AC-172.
    acceptance::render_protocol::saturate_stays_out_of_fill_rectangles()
}

#[test]
fn bounded_transforms__admit_the_subset_and_reject_in_order() -> Result<(), String> {
    // TC-106 / AC-63.
    acceptance::render_gradient::picture_transform__admits_bounded_subset_with_ordered_errors()
}

#[test]
fn linear_gradients__admit_two_stops_and_reject_operands_in_order() -> Result<(), String> {
    // TC-343 / AC-63.
    acceptance::render_gradient::linear_gradient__creation_and_operand_errors_follow_the_contract()
}

#[test]
fn gradient_trapezoids__sample_registration_transform_filter_and_repeat() -> Result<(), String> {
    // TC-344, TC-345 / AC-66, AC-68.
    acceptance::render_gradient::gradient_trapezoids__sample_registered_transformed_pixels()
}

#[test]
fn drawable_transforms__sample_sources_and_masks_with_exact_mapping() -> Result<(), String> {
    // TC-106 / AC-63, AC-66.
    acceptance::render_gradient::drawable_transform__reflects_translates_and_clips_samples()
}

#[test]
fn drawable_bilinear_filters__sample_four_centered_taps() -> Result<(), String> {
    // TC-344, TC-322 / AC-207.
    acceptance::render_gradient::drawable_bilinear__samples_four_centered_taps()
}

#[test]
fn drawable_bilinear__clips_the_original_tap() -> Result<(), String> {
    // TC-344 / C-65–C-69.
    acceptance::render_gradient::drawable_bilinear__clips_the_original_tap()
}

#[test]
fn gradient_filters_and_attributes__follow_the_picture_matrix() -> Result<(), String> {
    // TC-346 / AC-69.
    acceptance::render_gradient::gradient_filters_and_attributes__follow_the_gradient_matrix()
}

#[test]
fn gradient_errors__preserve_state_and_allow_id_reuse() -> Result<(), String> {
    // TC-347 / AC-72.
    acceptance::render_gradient::gradient_errors__preserve_state_and_allow_reuse()
}

#[test]
fn gradient_composites__register_absolute_destination_pixels_and_clip() -> Result<(), String> {
    // TC-348 / AC-66.
    acceptance::render_gradient::gradient_composite__samples_rectangle_registration_and_clip()
}

#[test]
fn gradient_composites__reject_forbidden_roles_masks_and_operators_in_order() -> Result<(), String>
{
    // TC-349 / AC-72.
    acceptance::render_gradient::gradient_composite__rejects_forbidden_forms_in_order()
}

#[test]
fn composite_out_reverse_and_add__compose_premultiplied_channels() -> Result<(), String> {
    // TC-350 / AC-172.
    acceptance::render_composite::out_reverse_and_add__compose_premultiplied_channels()
}

#[test]
fn composite_operands__reject_invalid_forms_in_order_and_recover() -> Result<(), String> {
    // TC-349 / AC-72.
    acceptance::render_composite::composite_operand_errors__follow_ordered_validation_and_recover()
}
