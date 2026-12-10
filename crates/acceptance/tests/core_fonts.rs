//! Core bitmap font gate (AC-161).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn core_fonts__open_shipped_names_and_report_catalog_metrics() -> Result<(), String> {
    // TC-265 / AC-161.
    acceptance::core_fonts::opens_shipped_fonts_and_reports_catalog_metrics()
}

#[test]
fn core_fonts__reject_unknown_names_and_ids_and_keep_live_gc_fonts() -> Result<(), String> {
    // TC-266 / AC-161.
    acceptance::core_fonts::rejects_unknown_fonts_and_keeps_live_gc_fonts()
}

#[test]
fn core_text__paint_ink_advances_and_image_background() -> Result<(), String> {
    // TC-265 / AC-161.
    acceptance::core_fonts::paints_ink_advances_and_image_background()
}

#[test]
fn core_fonts__build_glyph_cursors_install_and_retire() -> Result<(), String> {
    // TC-265, TC-266 / AC-161.
    acceptance::core_fonts::glyph_cursors_install_and_retire()
}

#[test]
fn core_fonts__keep_the_gc_font_through_unrelated_value_changes() -> Result<(), String> {
    // C-157 / AC-161.
    acceptance::core_fonts::gc_value_change__keeps_the_bound_font_drawing()
}

#[test]
fn core_text__accept_poly_text8_alignment_padding() -> Result<(), String> {
    // C-157 / AC-161.
    acceptance::core_fonts::poly_text8__ignores_trailing_alignment_padding()
}

#[test]
fn core_text__fixed_alias_items_keep_ink_and_deltas_through_the_live_gc() -> Result<(), String> {
    // AC-202 `fixed` alias regression only; the frozen Symbol criterion stays a gap.
    acceptance::core_fonts::fixed_alias_items__keep_ink_and_deltas_through_the_live_gc()
}
