//! Host per-press pairing acceptance (C-XINPUT-PAIR, AC-X02/X05-PAIR).

#[test]
fn button_pair_paired_release_keeps_original_recipient() -> Result<(), String> {
    acceptance::host_input_pairing::button_pair_paired_release_keeps_original_recipient()
}

#[test]
fn key_pair_paired_release_follows_original_focus_owner() -> Result<(), String> {
    acceptance::host_input_pairing::key_pair_paired_release_follows_original_focus_owner()
}

#[test]
fn pairing_failures_cancel_with_reason_and_preserve_other_state() -> Result<(), String> {
    acceptance::host_input_pairing::pairing_failures_cancel_with_reason_and_preserve_other_state()
}

#[test]
fn cooked_subscribers_release_together_or_cancel() -> Result<(), String> {
    // Traces to AC-X05-PAIR in the frozen host input pairing design.
    acceptance::host_input_pairing::cooked_subscribers_release_together_or_cancel()
}

#[test]
fn freeze_cancel_drops_press_and_delivers_other_events() -> Result<(), String> {
    acceptance::host_input_pairing::freeze_cancel_drops_press_and_delivers_other_events()
}

#[test]
fn thaw_delivered_press_pairs_and_releases() -> Result<(), String> {
    acceptance::host_input_pairing::thaw_delivered_press_pairs_and_releases()
}

#[test]
fn replay_invalidates_press_receipt() -> Result<(), String> {
    acceptance::host_input_pairing::replay_invalidates_press_receipt()
}

#[test]
fn explicit_grab_replay_is_rejected_without_a_reported_trigger() -> Result<(), String> {
    acceptance::host_input_pairing::explicit_grab_replay_is_rejected_without_a_reported_trigger()
}

#[test]
fn explicit_grab_matches_generation_and_rejects_reacquire() -> Result<(), String> {
    acceptance::host_input_pairing::explicit_grab_matches_generation_and_rejects_reacquire()
}

#[test]
fn explicit_grab_released_before_finish_pairs_original_window() -> Result<(), String> {
    acceptance::host_input_pairing::explicit_grab_released_before_finish_pairs_original_window()
}

#[test]
fn pointer_grab_owner_events_and_mask_select_only_owner() -> Result<(), String> {
    acceptance::host_input_pairing::pointer_grab_owner_events_and_mask_select_only_owner()
}

#[test]
fn release_without_release_mask_ends_implicit_pointer_grab() -> Result<(), String> {
    acceptance::host_input_pairing::release_without_release_mask_ends_implicit_pointer_grab()
}

#[test]
fn release_without_release_mask_ends_passive_pointer_grab() -> Result<(), String> {
    acceptance::host_input_pairing::release_without_release_mask_ends_passive_pointer_grab()
}

#[test]
fn key_release_without_focus_ends_passive_keyboard_grab() -> Result<(), String> {
    acceptance::host_input_pairing::key_release_without_focus_ends_passive_keyboard_grab()
}

#[test]
fn cross_device_freeze_keyboard_grab_freezes_pointer_press() -> Result<(), String> {
    acceptance::host_input_pairing::cross_device_freeze_keyboard_grab_freezes_pointer_press()
}

#[test]
fn passive_grabs_match_children_and_route_to_grab_owner() -> Result<(), String> {
    acceptance::host_input_pairing::passive_grabs_match_children_and_route_to_grab_owner()
}

#[test]
fn thaw_state_does_not_leak_to_a_new_grab() -> Result<(), String> {
    acceptance::host_input_pairing::thaw_state_does_not_leak_to_a_new_grab()
}

#[test]
fn queued_input_keeps_each_records_timestamp_and_cancel_is_isolated() -> Result<(), String> {
    acceptance::host_input_pairing::queued_input_keeps_each_records_timestamp_and_cancel_is_isolated(
    )
}

#[test]
fn pairing_failures_recreated_same_xid_keeps_other_state_and_expires_old_credential(
) -> Result<(), String> {
    acceptance::host_input_pairing::pairing_failures_recreated_same_xid_keeps_other_state_and_expires_old_credential()
}

#[test]
fn pairing_failures_disconnect_cancels_and_expires_old_credential() -> Result<(), String> {
    acceptance::host_input_pairing::pairing_failures_disconnect_cancels_and_expires_old_credential()
}

#[test]
fn pairing_failures_withdrawn_release_subscription_cancels() -> Result<(), String> {
    acceptance::host_input_pairing::pairing_failures_withdrawn_release_subscription_cancels()
}

#[test]
fn revocation_deactivate_busy_and_period_isolation() -> Result<(), String> {
    acceptance::host_input_pairing::revocation_deactivate_busy_and_period_isolation()
}

#[test]
fn single_device_revoke_preserves_grab_and_unrelated_fifo() -> Result<(), String> {
    acceptance::host_input_pairing::single_device_revoke_preserves_grab_and_unrelated_fifo()
}

#[test]
fn modern_selection_raw_mask_is_refused() -> Result<(), String> {
    // Traces to AC-X05 in the frozen compatibility design.
    acceptance::host_input_pairing::modern_selection_raw_mask_is_refused()
}

#[test]
fn modern_xi2_advertises_scroll_touch_and_handles_selection_and_passive_grab() -> Result<(), String>
{
    acceptance::host_input_pairing::modern_xi2_advertises_scroll_touch_and_handles_selection_and_passive_grab()
}

#[test]
fn authorized_slaves_report_role_names_with_same_id() -> Result<(), String> {
    acceptance::host_input_pairing::authorized_slaves_report_role_names_with_same_id()
}

#[test]
fn authorized_keyboard_slave_press_releases_slave_and_master_views() -> Result<(), String> {
    acceptance::host_input_pairing::authorized_keyboard_slave_press_releases_slave_and_master_views(
    )
}

#[test]
fn slave_key_press_falls_back_to_core_for_master_view() -> Result<(), String> {
    acceptance::host_input_pairing::slave_key_press_falls_back_to_core_for_master_view()
}

#[test]
fn paired_release_covers_every_receiver_or_none() -> Result<(), String> {
    acceptance::host_input_pairing::paired_release_covers_every_receiver_or_none()
}

#[test]
fn host_key_events_report_pre_change_modifier_state() -> Result<(), String> {
    acceptance::host_input_pairing::host_key_events_report_pre_change_modifier_state()
}

#[test]
fn touch_selection_admission_gates_versions_and_mask_pairs() -> Result<(), String> {
    acceptance::host_input_pairing::touch_selection_admission_gates_versions_and_mask_pairs()
}

#[test]
fn touch_selection_admission_rejects_mixed_masks_and_keeps_plain_selection() -> Result<(), String> {
    acceptance::host_input_pairing::touch_selection_admission_rejects_mixed_masks_and_keeps_plain_selection()
}

#[test]
fn cross_protocol_master_grab_arbitration_and_slave_view_routing() -> Result<(), String> {
    acceptance::host_input_pairing::cross_protocol_master_grab_arbitration_and_slave_view_routing()
}

#[test]
fn core_grab_routes_matching_passive_xi2_press_without_second_grab() -> Result<(), String> {
    acceptance::host_input_pairing::core_grab_routes_matching_passive_xi2_press_without_second_grab(
    )
}

#[test]
fn touch_chain_settles_in_order_and_preaccept_does_not_jump() -> Result<(), String> {
    acceptance::host_input_pairing::touch_chain_settles_in_order_and_preaccept_does_not_jump()
}

#[test]
fn xi2_freeze_isolation_and_sync_refreezes() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_freeze_isolation_and_sync_refreezes()
}

#[test]
fn xi2_replay_skips_original_grab_and_keeps_core_fallback() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_replay_skips_original_grab_and_keeps_core_fallback()
}

#[test]
fn xi2_replay_routes_master_to_subordinate_grab() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_replay_routes_master_to_subordinate_grab()
}

#[test]
fn xi2_replay_routes_slave_to_subordinate_grab() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_replay_routes_slave_to_subordinate_grab()
}

#[test]
fn touch_preaccept_transfer_ends_views_on_reject_with_pending_end() -> Result<(), String> {
    acceptance::host_input_pairing::touch_preaccept_transfer_ends_views_on_reject_with_pending_end()
}

#[test]
fn touch_unmap_ancestor_ends_live_views_before_retiring_candidates() -> Result<(), String> {
    acceptance::host_input_pairing::touch_unmap_ancestor_ends_live_views_before_retiring_candidates(
    )
}

#[test]
fn touch_owner_disconnect_transfers_live_view_without_duplicate_begin() -> Result<(), String> {
    acceptance::host_input_pairing::touch_owner_disconnect_transfers_live_view_without_duplicate_begin()
}

#[test]
fn host_button_release_uses_committed_master_route() -> Result<(), String> {
    acceptance::host_input_pairing::host_button_release_uses_committed_master_route()
}

#[test]
fn seat_deactivate_orders_touch_release_state_device_hierarchy() -> Result<(), String> {
    acceptance::host_input_pairing::seat_deactivate_orders_touch_release_state_device_hierarchy()
}

#[test]
fn master_sync_grab_freezes_attached_slave_and_detached_slave_progresses() -> Result<(), String> {
    acceptance::host_input_pairing::master_sync_grab_freezes_attached_slave_and_detached_slave_progresses()
}

#[test]
fn master_keyboard_sync_grab_paired_freeze_blocks_attached_pointer() -> Result<(), String> {
    acceptance::host_input_pairing::master_keyboard_sync_grab_paired_freeze_blocks_attached_pointer(
    )
}

#[test]
fn paired_async_thaws_paired_master_both_directions_and_validates_time() -> Result<(), String> {
    acceptance::host_input_pairing::paired_async_thaws_paired_master_both_directions_and_validates_time()
}

#[test]
fn paired_async_time_bound_uses_latest_active_grab() -> Result<(), String> {
    acceptance::host_input_pairing::paired_async_time_bound_uses_latest_active_grab()
}

#[test]
fn xi2_grab_and_allow_times_cross_wire_wrap() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_grab_and_allow_times_cross_wire_wrap()
}

#[test]
fn paired_async_wrap_selects_latest_grab_and_thaws_target() -> Result<(), String> {
    acceptance::host_input_pairing::paired_async_wrap_selects_latest_grab_and_thaws_target()
}

#[test]
fn ordinary_and_tracked_input_time_crosses_half_range_and_wire_wrap() -> Result<(), String> {
    acceptance::host_input_pairing::ordinary_and_tracked_input_time_crosses_half_range_and_wire_wrap(
    )
}

#[test]
fn xtest_uses_server_event_time_at_high_clock() -> Result<(), String> {
    acceptance::host_input_pairing::xtest_uses_server_event_time_at_high_clock()
}

#[test]
fn xtest_after_thaw_uses_current_server_time() -> Result<(), String> {
    acceptance::host_input_pairing::xtest_after_thaw_uses_current_server_time()
}

#[test]
fn sync_device_group_and_discarded_events_keep_allowance() -> Result<(), String> {
    acceptance::host_input_pairing::sync_device_group_and_discarded_events_keep_allowance()
}

#[test]
fn xi2_replay_owner_events_keeps_target_passive_grab() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_replay_owner_events_keeps_target_passive_grab()
}

#[test]
fn xi2_replay_key_core_fallback_uses_original_focus() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_replay_key_core_fallback_uses_original_focus()
}

#[test]
fn xi2_replay_passive_grab_uses_original_modifiers() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_replay_passive_grab_uses_original_modifiers()
}

#[test]
fn xi2_replay_saturated_coordinates_preserve_window_offset() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_replay_saturated_coordinates_preserve_window_offset()
}

#[test]
fn xi2_replay_pointer_target_retired_does_not_reroute() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_replay_pointer_target_retired_does_not_reroute()
}

#[test]
fn touch_preaccept_handoff_retires_unbegun_candidates_after_accept() -> Result<(), String> {
    acceptance::host_input_pairing::touch_preaccept_handoff_retires_unbegun_candidates_after_accept(
    )
}

#[test]
fn touch_ancestor_unmap_skips_invalid_candidates_for_valid_successor() -> Result<(), String> {
    acceptance::host_input_pairing::touch_ancestor_unmap_skips_invalid_candidates_for_valid_successor()
}

#[test]
fn touch_owner_disconnect_preserves_later_ownership_candidates() -> Result<(), String> {
    acceptance::host_input_pairing::touch_owner_disconnect_preserves_later_ownership_candidates()
}

#[test]
fn explicit_sync_grab_replays_only_reported_report() -> Result<(), String> {
    acceptance::host_input_pairing::explicit_sync_grab_replays_only_reported_report()
}

#[test]
fn xi2_replay_core_passive_skip_keeps_successor() -> Result<(), String> {
    acceptance::host_input_pairing::xi2_replay_core_passive_skip_keeps_successor()
}

#[test]
fn touch_grab_invalidation_retires_old_candidates() -> Result<(), String> {
    acceptance::host_input_pairing::touch_grab_invalidation_retires_old_candidates()
}

#[test]
fn touch_allow_matches_same_connection_candidate_window() -> Result<(), String> {
    acceptance::host_input_pairing::touch_allow_matches_same_connection_candidate_window()
}

#[test]
fn topology_barrier_stops_input_and_retires_dropped_presses() -> Result<(), String> {
    acceptance::host_input_pairing::topology_barrier_stops_input_and_retires_dropped_presses()
}

#[test]
fn active_mapping_change_settles_queued_touch_begins_and_ends() -> Result<(), String> {
    acceptance::host_input_pairing::active_mapping_change_settles_queued_touch_begins_and_ends()
}

#[test]
fn active_mapping_change_settles_pending_releases_and_keeps_controls_usable() -> Result<(), String>
{
    acceptance::host_input_pairing::active_mapping_change_settles_pending_releases_and_keeps_controls_usable(
    )
}

#[test]
fn active_mapping_change_settles_frozen_derived_scroll_release() -> Result<(), String> {
    acceptance::host_input_pairing::active_mapping_change_settles_frozen_derived_scroll_release()
}
