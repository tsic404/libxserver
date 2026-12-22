//! Lifecycle and back-pressure carriers through the public ABI major 2 stream.

use acceptance::v2_lifecycle as lifecycle;

#[test]
fn destroy_subwindows_is_atomic_and_ordered() {
    lifecycle::batch__destroy_subwindows_is_atomic_and_ordered().expect("atomic batch");
}

#[test]
fn backlog_does_not_accumulate_and_buffered_work_wakes() {
    lifecycle::backlog__does_not_accumulate_and_buffered_work_wakes().expect("buffered work");
}

#[test]
fn zero_budget_probe_is_a_control() {
    lifecycle::backlog__zero_budget_probe_is_a_control().expect("zero-budget control");
}

#[test]
fn decision_retries_under_lifecycle_back_pressure() {
    lifecycle::decision__retries_under_lifecycle_back_pressure().expect("retry");
}

#[test]
fn backlog_is_not_per_connection() {
    lifecycle::backlog__is_not_per_connection().expect("per connection");
}

#[test]
fn frames_cross_transaction_order_and_generation() {
    lifecycle::frames__cross_transaction_order_and_generation().expect("cross transaction");
}

#[test]
fn disconnect_keeps_notifications_and_stop_drops_them() {
    lifecycle::teardown__disconnect_keeps_notifications_and_stop_drops_them().expect("teardown");
}

#[test]
fn unrelated_frame_is_not_capacity() {
    lifecycle::backlog__unrelated_frame_is_not_capacity().expect("unrelated frame");
}

#[test]
fn reparent_retires_old_and_reannounces_new() {
    lifecycle::reparent__retires_old_and_reannounces_new().expect("reparent retirement");
}

#[test]
fn empty_queue_batch_keeps_p_bound() {
    lifecycle::window_request__empty_queue_batch_keeps_p_bound().expect("empty batch");
}

#[test]
fn full_queue_waits_for_a_real_slot() {
    lifecycle::window_request__full_queue_waits_for_a_real_slot().expect("full queue");
}

#[test]
fn batch_commits_before_the_first_dequeue() {
    lifecycle::window_request__batch_commits_before_the_first_dequeue().expect("pre-dequeue batch");
}

#[test]
fn single_requests_wait_for_policy_room() {
    lifecycle::window_request__single_requests_wait_for_policy_room().expect("single requests");
}

#[test]
fn resume_recomputes_destroyed_target() {
    lifecycle::window_request__resume_recomputes_destroyed_target().expect("recompute target");
}

#[test]
fn mixed_batch_orders_policy_before_lifecycle() {
    lifecycle::window_request__mixed_batch_orders_policy_before_lifecycle()
        .expect("mixed batch order");
}

#[test]
fn cross_batch_work_waits_for_p() {
    lifecycle::window_request__cross_batch_work_waits_for_p().expect("cross batch");
}

#[test]
fn disconnect_cancels_p_and_termination_drops_remainders() {
    lifecycle::window_request__disconnect_cancels_p_and_termination_drops_remainders()
        .expect("disconnect cancellation");
}

#[test]
fn precommit_disconnect_generates_no_policy_events() {
    lifecycle::window_request__precommit_disconnect_generates_no_policy_events()
        .expect("pre-commit disconnect");
}

#[test]
fn post_commit_destroy_keeps_p_delivery() {
    lifecycle::window_request__post_commit_destroy_keeps_p_delivery()
        .expect("post-commit target destroy");
}
#[test]
fn post_commit_destroy_then_disconnect_keeps_q() {
    lifecycle::window_request__post_commit_destroy_then_disconnect_keeps_q()
        .expect("post-commit target destroy and initiator disconnect");
}

#[test]
fn write_half_close_pauses_commit() {
    lifecycle::window_request__write_half_close_pauses_commit().expect("write half-close");
}

#[test]
fn stale_resolve_precedes_capacity() {
    lifecycle::window_request__stale_resolve_precedes_capacity()
        .expect("stale resolve precedes capacity");
}
