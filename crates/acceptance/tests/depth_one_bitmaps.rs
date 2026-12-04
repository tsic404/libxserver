//! G6 gate: depth-1 pixmaps, bitmap read-back, and depth-1 fills.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn depth_one_pixmaps__create_and_report_depth_without_shape() -> Result<(), String> {
    // TC-54 / AC-32.
    acceptance::depth_one_bitmaps::depth_one_pixmaps_are_available_core_only()
}

#[test]
fn bitmap_fills__read_back_in_bitmap_order_with_zero_padding() -> Result<(), String> {
    // TC-55 / AC-33.
    acceptance::depth_one_bitmaps::bitmap_readback_keeps_bits_and_padding()
}

#[test]
fn arc_fills__respect_depth_plane_mask_and_function() -> Result<(), String> {
    // TC-56 / AC-33.
    acceptance::depth_one_bitmaps::arc_fills_respect_function_depth_and_plane_mask()
}

#[test]
fn get_image_formats__distinguish_drawable_depths() -> Result<(), String> {
    // TC-71 / AC-44.
    acceptance::depth_one_bitmaps::image_formats_distinguish_drawable_depths()
}

#[test]
fn oversized_pixmap_requests__return_bad_alloc_before_allocating() -> Result<(), String> {
    // C-25 preflight regression: a 65535x65535 request must not allocate.
    acceptance::depth_one_bitmaps::oversized_pixmap_requests_fail_before_allocating()
}
