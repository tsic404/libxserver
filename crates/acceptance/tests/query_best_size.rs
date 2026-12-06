//! Core `QueryBestSize` (97) gate (AC-157-AC-159).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn query_best_size__reports_screen_and_requested_sizes_across_profiles() -> Result<(), String> {
    // TC-261 / AC-157.
    acceptance::query_best_size::reports_screen_and_requested_sizes()
}

#[test]
fn query_best_size__rejects_invalid_requests_and_keeps_the_stream_aligned() -> Result<(), String> {
    // TC-262 / AC-158.
    acceptance::query_best_size::rejects_invalid_requests_without_losing_alignment()
}

#[test]
fn query_best_size__leaves_drawables_and_events_unchanged() -> Result<(), String> {
    // TC-263 / AC-159.
    acceptance::query_best_size::changes_no_drawable_or_event()
}
