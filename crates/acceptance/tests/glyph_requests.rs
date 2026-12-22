//! RENDER glyph set lifetimes, composition and the C-210 error
//! table, plus GTK4 software presentation and the two C-212 close-time errors.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn glyph_sets__upload_draw_replace_and_retire() -> Result<(), String> {
    // TC-326 / AC-211.
    acceptance::glyph_requests::glyph_sets__upload_draw_replace_and_retire()
}

#[test]
fn glyph_credit__owner_disconnect_releases_only_its_sets() -> Result<(), String> {
    // TC-326 / AC-211 storage bound.
    acceptance::glyph_requests::glyph_credit__owner_disconnect_releases_only_its_sets()
}

#[test]
fn glyph_minors__follow_negotiation_and_report_bad_request() -> Result<(), String> {
    // TC-327 / AC-210, AC-211.
    acceptance::glyph_requests::glyph_minors__follow_negotiation_and_report_bad_request()
}

#[test]
fn glyph_composition__aligns_the_pen_and_clips() -> Result<(), String> {
    // TC-328 / AC-212.
    acceptance::glyph_requests::glyph_composition__aligns_the_pen_and_clips()
}

#[test]
fn glyph_errors__classify_without_state_change() -> Result<(), String> {
    // TC-329 / AC-212.
    acceptance::glyph_requests::glyph_errors__classify_without_state_change()
}

#[test]
fn glyph_work_budget__refuses_before_the_first_write() -> Result<(), String> {
    // TC-329 / AC-212 work bound.
    acceptance::glyph_requests::glyph_work_budget__refuses_before_the_first_write()
}

#[test]
fn glyphs32__follow_negotiation_and_draw_full_width_keys() -> Result<(), String> {
    // TC-327 / AC-211.
    acceptance::glyph_requests::glyphs32__follow_negotiation_and_draw_full_width_keys()
}

#[test]
fn glyphs32__classify_errors_in_order_without_state_change() -> Result<(), String> {
    // TC-329 / AC-212, TC-349 excluded glyph operators.
    acceptance::glyph_requests::glyphs32__classify_errors_in_order_without_state_change()
}

#[test]
fn render_argb_dispatch__rejects_minor_25_and_full_render_still_draws() -> Result<(), String> {
    // ADR-020 / C-33: render_argb excludes minor 25; the full render profile keeps it.
    acceptance::glyph_requests::render_argb_dispatch__rejects_minor_25_and_full_render_still_draws()
}
