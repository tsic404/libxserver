//! Desktop bridge library wire surface (TC-X07, C-X07-ADMIT/XWIRE).
//!
//! Each test names the observable wire behavior; the design reference stays
//! in the comment so the test name describes the behavior under test.

#[test]
fn bridge_profile__admits_bits_zero_and_three_and_keeps_core_only() -> Result<(), String> {
    // TC-X07 库线面与选择 / C-X07-ADMIT, C-X07-XWIRE.
    acceptance::desktop_bridge_wire::bridge_profiles__admit_wire_bits_and_keep_core_only()
}

#[test]
fn selection_observation__tracks_live_owners_and_rejects_forgeries() -> Result<(), String> {
    // TC-X07 库线面与选择 / C-X07-XWIRE, C-140, C-163, C-165.
    acceptance::desktop_bridge_wire::selection_observation__tracks_live_owners_and_rejects_forgeries(
    )
}

#[test]
fn selection_conversion__routes_owned_and_unowned_requests() -> Result<(), String> {
    // TC-X07 库线面与选择 / C-X07-XWIRE, C-164.
    acceptance::desktop_bridge_wire::selection_conversion__routes_owned_and_unowned_requests()
}

#[test]
fn properties__carry_typed_values_incr_markers_and_reject_quota() -> Result<(), String> {
    // TC-X07 库线面与选择 / C-X07-XWIRE, C-48, C-49, C-50.
    acceptance::desktop_bridge_wire::properties__carry_typed_values_incr_markers_and_reject_quota()
}

#[test]
fn client_messages__route_xdnd_payloads_without_receipts() -> Result<(), String> {
    // TC-X07 库线面与选择 / C-X07-XWIRE, C-143, C-144.
    acceptance::desktop_bridge_wire::client_messages__route_xdnd_payloads_without_receipts()
}
