//! Software frames through the public ABI major 2 stream (C-X04-FRAME).

use acceptance::software_frames as frames;

#[test]
fn upsert_precedes_frame_and_covers_the_subtree() {
    frames::delivery__upsert_precedes_frame_and_covers_the_subtree().expect("delivery");
}

#[test]
fn rejected_reads_add_no_lease_and_the_retry_does() {
    frames::capacity__rejected_reads_add_no_lease_and_the_retry_does().expect("capacity");
}

#[test]
fn argb_frame_is_premultiplied_and_depth24_is_bgrx() {
    frames::format__argb_frame_is_premultiplied_and_depth24_is_bgrx().expect("format");
}

#[test]
fn holding_survives_destroy_and_retires_once() {
    frames::lease__holding_survives_destroy_and_retires_once().expect("lease");
}

#[test]
fn retirement_restores_the_replacement_first_frame() {
    frames::lease__retirement_restores_the_replacement_first_frame()
        .expect("retirement restores the replacement");
}

#[test]
fn frame_byte_len_and_wire_resize_bad_alloc() {
    frames::storage__frame_byte_len_and_wire_resize_bad_alloc().expect("storage");
}

#[test]
fn resolve_window_over_budget_is_limit_and_keeps_the_request() {
    frames::storage__resolve_window_over_budget_is_limit_and_keeps_the_request()
        .expect("resolve limit");
}

#[test]
fn full_pool_retains_damage_until_the_token_returns() {
    frames::pressure__full_pool_retains_damage_until_the_token_returns().expect("pressure");
}

#[test]
fn pending_event_limit_defers_until_the_token_returns() {
    frames::credit__pending_event_limit_defers_until_the_token_returns().expect("credit");
}

#[test]
fn outstanding_frame_delays_destroy_until_settled() {
    frames::teardown__outstanding_frame_delays_destroy_until_settled().expect("teardown");
}
