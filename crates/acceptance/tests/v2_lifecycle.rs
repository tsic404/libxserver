//! TC-V2-LIFECYCLE through the public ABI major 2 stream.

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
