//! Same-depth `CopyArea` gate (AC-186).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn same_depth_copy__translates_clips_and_keeps_depth_bits() -> Result<(), String> {
    // TC-293 / AC-186.
    acceptance::same_depth_copy::same_depth_copies__translate_clip_and_mask_by_depth()
}

#[test]
fn same_depth_copy__applies_gc_function_and_plane_mask() -> Result<(), String> {
    // TC-293 / AC-186.
    acceptance::same_depth_copy::same_depth_copies__apply_gc_function_and_plane_mask()
}

#[test]
fn same_depth_copy__reports_holes_exposures_and_damage() -> Result<(), String> {
    // TC-293 / AC-186.
    acceptance::same_depth_copy::same_depth_copies__report_holes_and_damage_by_depth()
}

#[test]
fn same_depth_copy__admits_equal_depths_and_keeps_other_refusals() -> Result<(), String> {
    // TC-293 / AC-186.
    acceptance::same_depth_copy::same_depth_copies__replace_the_equal_non_24_refusal()
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn same_depth_copy__accepts_a_shared_depth_32_source() -> Result<(), String> {
    // TC-293 / AC-186: the MIT-SHM depth-32 source needs a real segment.
    acceptance::same_depth_copy::same_depth_copies__accept_shared_depth_32_sources()
}

#[test]
fn same_depth_copy__respects_the_gc_region_clip() -> Result<(), String> {
    // TC-293 / AC-186.
    acceptance::same_depth_copy::same_depth_copies__respect_the_gc_region_clip()
}
