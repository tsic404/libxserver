//! G13 calculator core requests.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn xybitmap_uploads__map_bits_to_both_destinations() -> Result<(), String> {
    // TC-308 / AC-197.
    acceptance::calculator_core::xybitmap_uploads__map_bits_to_both_destinations()
}

#[test]
fn xybitmap_writes__clip_under_function_and_mask() -> Result<(), String> {
    // TC-309 / AC-197.
    acceptance::calculator_core::xybitmap_writes__clip_under_function_and_mask()
}

#[test]
fn rejected_xybitmap_uploads__leave_the_pixmap_intact() -> Result<(), String> {
    // TC-310 / AC-198.
    acceptance::calculator_core::rejected_xybitmap_uploads__leave_the_pixmap_intact()
}

#[test]
fn admitted_gc_forms__work_with_existing_operations() -> Result<(), String> {
    // TC-311 / AC-199.
    acceptance::calculator_core::admitted_gc_forms__work_with_existing_operations()
}

#[test]
fn rejected_gc_forms__cannot_create_or_change_a_gc() -> Result<(), String> {
    // TC-312 / AC-200.
    acceptance::calculator_core::rejected_gc_forms__cannot_create_or_change_a_gc()
}

#[test]
fn poly_rectangle__paints_the_clipped_outline_only() -> Result<(), String> {
    // TC-313 / AC-201.
    acceptance::calculator_core::poly_rectangle__paints_the_clipped_outline_only()
}

#[test]
fn fill_rectangles__keeps_an_exact_far_edge() -> Result<(), String> {
    // ADR-011 A exact crossing boundary.
    acceptance::calculator_core::fill_rectangles__keeps_an_exact_far_edge()
}

#[test]
fn poly_rectangle__falls_back_for_a_high_side_clip() -> Result<(), String> {
    // ADR-011 A high-only clip boundary.
    acceptance::calculator_core::poly_rectangle__falls_back_for_a_high_side_clip()
}

#[test]
fn poly_rectangle__keeps_wide_coordinates() -> Result<(), String> {
    // C-195 boundary: coordinates beyond the signed 16-bit wire maximum.
    acceptance::calculator_core::poly_rectangle__keeps_wide_coordinates()
}

#[test]
fn symbol_face__resolves_and_draws_the_label_bytes() -> Result<(), String> {
    // TC-314 / AC-202.
    acceptance::calculator_core::symbol_face__resolves_and_draws_the_label_bytes()
}
