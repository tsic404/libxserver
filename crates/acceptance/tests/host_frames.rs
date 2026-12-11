//! G13 host-frame carriers: the composed frame must follow every change the
//! composition samples, must keep surfaces wider than `i16`, and must release
//! its cache on HIDE without touching delivered leases.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn border_recolour__reaches_the_composed_frame() -> Result<(), String> {
    // TC-285 / AC-178.
    acceptance::cairo_present::border_recolour__reaches_the_composed_frame()
}

#[test]
fn wide_span__keeps_pixels_and_damage_beyond_i16() -> Result<(), String> {
    // TC-330 / AC-213.
    acceptance::cairo_present::wide_span__keeps_pixels_and_damage_beyond_i16()
}

#[test]
fn render_changed_rows__keep_pixels_and_damage_beyond_i16() -> Result<(), String> {
    // TC-330 / AC-213.
    acceptance::cairo_present::render_changed_rows__keep_pixels_and_damage_beyond_i16()
}

#[test]
fn put_image_clip__keeps_pixels_and_damage_beyond_i16() -> Result<(), String> {
    // TC-285 / AC-178 drawing path, wide drawable.
    acceptance::cairo_present::put_image_clip__keeps_pixels_and_damage_beyond_i16()
}

#[test]
fn hide_and_remap__keeps_leases_and_recomposes_the_frame() -> Result<(), String> {
    // AC-108 / TC-179.
    acceptance::cairo_present::hide_and_remap__keeps_leases_and_recomposes_the_frame()
}
