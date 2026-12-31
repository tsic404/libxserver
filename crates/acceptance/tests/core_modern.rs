//! `core_modern` request family acceptance carriers.
//!
//! The TC number stays in the comment; each test name states the observable
//! behavior it proves.

#[test]
fn incremental_requests__are_rejected_on_the_core_only_surface() -> Result<(), String> {
    // The default profile keeps its core-only request set.
    acceptance::core_modern::incremental_requests__are_rejected_on_the_core_only_surface()
}

#[test]
fn destroy_subwindows__removes_children_with_notifications() -> Result<(), String> {
    // DestroySubwindows commits one notification per child.
    acceptance::core_modern::destroy_subwindows__removes_children_with_notifications()
}

#[test]
fn change_save_set__refuses_own_window_and_survives_disconnect() -> Result<(), String> {
    // Save-set ownership and disconnect transfer.
    acceptance::core_modern::change_save_set__refuses_own_window_and_survives_disconnect()
}

#[test]
fn reparent_window__moves_a_window_and_rejects_cycles() -> Result<(), String> {
    // ReparentWindow validation, event and tree result.
    acceptance::core_modern::reparent_window__moves_a_window_and_rejects_cycles()
}

#[test]
fn unmap_subwindows__unmaps_each_child() -> Result<(), String> {
    // UnmapSubwindows commits one notification per mapped child.
    acceptance::core_modern::unmap_subwindows__unmaps_each_child()
}

#[test]
fn circulate_window__restacks_mapped_children() -> Result<(), String> {
    // Both circulate directions and their errors.
    acceptance::core_modern::circulate_window__restacks_mapped_children()
}

#[test]
fn list_properties__reports_committed_atoms() -> Result<(), String> {
    // ListProperties reply and BadWindow.
    acceptance::core_modern::list_properties__reports_committed_atoms()
}

#[test]
fn change_property_append__extends_matching_and_replaces_other() -> Result<(), String> {
    // Append keeps matching type/format and replaces otherwise.
    acceptance::core_modern::change_property_append__extends_matching_and_replaces_other()
}

#[test]
fn passive_grabs__conflict_and_disconnect_cleanup() -> Result<(), String> {
    // Passive grab conflict, ungrab and disconnect cleanup.
    acceptance::core_modern::passive_grabs__conflict_and_disconnect_cleanup()
}

#[test]
fn warp_pointer__moves_the_authorized_pointer_only() -> Result<(), String> {
    // WarpPointer authority and source-rectangle gate.
    acceptance::core_modern::warp_pointer__moves_the_authorized_pointer_only()
}

#[test]
fn query_pointer__reports_the_topmost_mapped_immediate_child() -> Result<(), String> {
    // Direct-child lookup, border, stacking, descent and no-hit semantics.
    acceptance::core_modern::query_pointer__reports_the_topmost_mapped_immediate_child()
}

#[test]
fn big_requests__enable_and_declared_length_frames() -> Result<(), String> {
    // BIG-REQUESTS Enable and the CARD32 frame length.
    acceptance::core_modern::big_requests__enable_and_declared_length_frames()
}

#[test]
fn big_requests__reject_invalid_declared_lengths() -> Result<(), String> {
    // A declared length below two units closes the connection.
    acceptance::core_modern::big_requests__reject_invalid_declared_lengths()
}

#[test]
fn passive_grabs__activate_on_match_and_retire_on_destroy() -> Result<(), String> {
    // Passive grab activation, release and window retirement.
    acceptance::core_modern::passive_grabs__activate_on_match_and_retire_on_destroy()
}

#[test]
fn change_property__append_is_a_profile_addition() -> Result<(), String> {
    // Append is profile-gated and Prepend is outside the forms.
    acceptance::core_modern::change_property__append_is_a_profile_addition()
}

#[test]
fn incremental_requests__follow_big_endian_clients() -> Result<(), String> {
    // The same request family in the opposite byte order.
    acceptance::core_modern::incremental_requests__follow_big_endian_clients()
}

#[test]
fn passive_grabs__match_any_modifier() -> Result<(), String> {
    // AnyModifier matches modified input and conflicts with exact grabs.
    acceptance::core_modern::passive_grabs__match_any_modifier()
}
