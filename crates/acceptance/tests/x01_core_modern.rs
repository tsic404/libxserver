//! X01 `core_modern` request family (AC-X01, TC-X01).
//!
//! The TC number stays in the comment; each test name states the observable
//! behavior it proves.

#[test]
fn incremental_requests__are_rejected_on_the_core_only_surface() -> Result<(), String> {
    // TC-X01: the default profile keeps its core-only request set.
    acceptance::x01_core_modern::incremental_requests__are_rejected_on_the_core_only_surface()
}

#[test]
fn destroy_subwindows__removes_children_with_notifications() -> Result<(), String> {
    // TC-X01: DestroySubwindows commits one notification per child.
    acceptance::x01_core_modern::destroy_subwindows__removes_children_with_notifications()
}

#[test]
fn change_save_set__refuses_own_window_and_survives_disconnect() -> Result<(), String> {
    // TC-X01: save-set ownership and disconnect transfer.
    acceptance::x01_core_modern::change_save_set__refuses_own_window_and_survives_disconnect()
}

#[test]
fn reparent_window__moves_a_window_and_rejects_cycles() -> Result<(), String> {
    // TC-X01: ReparentWindow validation, event and tree result.
    acceptance::x01_core_modern::reparent_window__moves_a_window_and_rejects_cycles()
}

#[test]
fn unmap_subwindows__unmaps_each_child() -> Result<(), String> {
    // TC-X01: UnmapSubwindows commits one notification per mapped child.
    acceptance::x01_core_modern::unmap_subwindows__unmaps_each_child()
}

#[test]
fn circulate_window__restacks_mapped_children() -> Result<(), String> {
    // TC-X01: both circulate directions and their errors.
    acceptance::x01_core_modern::circulate_window__restacks_mapped_children()
}

#[test]
fn list_properties__reports_committed_atoms() -> Result<(), String> {
    // TC-X01: ListProperties reply and BadWindow.
    acceptance::x01_core_modern::list_properties__reports_committed_atoms()
}

#[test]
fn change_property_append__extends_matching_and_replaces_other() -> Result<(), String> {
    // TC-X01: Append keeps matching type/format and replaces otherwise.
    acceptance::x01_core_modern::change_property_append__extends_matching_and_replaces_other()
}

#[test]
fn passive_grabs__conflict_and_disconnect_cleanup() -> Result<(), String> {
    // TC-X01: passive grab conflict, ungrab and disconnect cleanup.
    acceptance::x01_core_modern::passive_grabs__conflict_and_disconnect_cleanup()
}

#[test]
fn warp_pointer__moves_the_authorized_pointer_only() -> Result<(), String> {
    // TC-X01: WarpPointer authority and source-rectangle gate.
    acceptance::x01_core_modern::warp_pointer__moves_the_authorized_pointer_only()
}

#[test]
fn big_requests__enable_and_declared_length_frames() -> Result<(), String> {
    // TC-X01: BIG-REQUESTS Enable and the CARD32 frame length.
    acceptance::x01_core_modern::big_requests__enable_and_declared_length_frames()
}

#[test]
fn big_requests__reject_invalid_declared_lengths() -> Result<(), String> {
    // TC-X01: a declared length below two units closes the connection.
    acceptance::x01_core_modern::big_requests__reject_invalid_declared_lengths()
}

#[test]
fn passive_grabs__activate_on_match_and_retire_on_destroy() -> Result<(), String> {
    // TC-X01: passive grab activation, release and window retirement.
    acceptance::x01_core_modern::passive_grabs__activate_on_match_and_retire_on_destroy()
}

#[test]
fn change_property__append_is_a_profile_addition() -> Result<(), String> {
    // TC-X01: Append is profile-gated and Prepend is outside the forms.
    acceptance::x01_core_modern::change_property__append_is_a_profile_addition()
}

#[test]
fn incremental_requests__follow_big_endian_clients() -> Result<(), String> {
    // TC-X01: the same request family in the opposite byte order.
    acceptance::x01_core_modern::incremental_requests__follow_big_endian_clients()
}

#[test]
fn passive_grabs__match_any_modifier() -> Result<(), String> {
    // TC-X01: AnyModifier matches modified input and conflicts with exact grabs.
    acceptance::x01_core_modern::passive_grabs__match_any_modifier()
}
