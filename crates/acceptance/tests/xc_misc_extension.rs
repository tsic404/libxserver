//! XC-MISC 1.1 wire behavior and XID grants.
//!
//! Each test maps to one design TC; the design number stays in the comment so
//! the test name describes the observable result.  TC-51 stays in the
//! profile-selection file because the default profile's verdict is unchanged; TC-52 runs its
//! installed C-host carrier through `tests/acceptance/extension-selection/run.sh` instead.

#[test]
fn grants_and_ordinary_creates__stay_unique_and_reusable() -> Result<(), String> {
    // TC-41 / AC-25.
    acceptance::granted_ids::run()
}

#[test]
fn list_replies__honor_demand_the_reply_cap_and_the_output_bound() -> Result<(), String> {
    // TC-42 / AC-26.
    acceptance::grant_reply_limits::run()
}

#[test]
fn exhausted_credit__returns_empty_replies_and_keeps_failed_grants() -> Result<(), String> {
    // TC-43 / AC-27.
    acceptance::grant_exhaustion::run()
}

#[test]
fn full_allocation__grants_nothing_until_one_live_id_is_freed() -> Result<(), String> {
    // TC-44 / AC-27.
    acceptance::allocation_exhaustion::run()
}

#[test]
fn grants__are_isolated_per_connection_and_reclaimed_on_close() -> Result<(), String> {
    // TC-45 / AC-28.
    acceptance::grant_isolation::run()
}

#[test]
fn reused_allocation_slot__can_reserve_the_previous_unused_grant() -> Result<(), String> {
    // TC-46 / AC-28.
    acceptance::allocation_reuse::run()
}

#[test]
#[ignore = "integration: real XCB client process"]
fn xcb_client_fixture__creates_pixmaps_with_granted_ids() -> Result<(), String> {
    // TC-47 / AC-29.
    acceptance::xcb_grant_fixture::run()
}

#[test]
fn granted_creates__cannot_bypass_the_pixel_budget() -> Result<(), String> {
    // TC-48 / AC-30.
    acceptance::pixel_budget::run()
}

#[test]
fn rejected_grant_reply__commits_nothing_and_reclaims_its_client() -> Result<(), String> {
    // TC-49 / AC-30.
    acceptance::output_admission::run()
}

#[test]
fn profile_selection__links_only_the_available_complete_implementation() -> Result<(), String> {
    // TC-50 / AC-31.
    acceptance::profile_selection::run()
}

#[test]
fn version_and_id_replies__match_independent_encodings_in_both_orders() -> Result<(), String> {
    // TC-53 / AC-29.
    acceptance::xc_misc_versions::run()
}
