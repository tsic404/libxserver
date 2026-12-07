//! Core `QueryTree` (15) gate (AC-171).
//!
//! Each test owns one design TC branch; the TC number stays in the comment so
//! the test name describes the observable result.

#[test]
fn query_tree__reports_parent_and_bottom_to_top_children_across_map_restack_and_destroy(
) -> Result<(), String> {
    // TC-277 / AC-171.
    acceptance::query_tree::reports_parent_and_bottom_to_top_children()
}

#[test]
fn query_tree__includes_unmapped_and_input_only_children() -> Result<(), String> {
    // TC-277 / AC-171.
    acceptance::query_tree::includes_unmapped_and_input_only_children()
}

#[test]
fn query_tree__rejects_non_windows_and_malformed_frames_without_changing_the_tree(
) -> Result<(), String> {
    // TC-277 / AC-171.
    acceptance::query_tree::rejects_non_windows_and_malformed_frames()
}
