//! Profile selection and the extension mechanism.
//!
//! Each test maps to one design TC; the design number stays in the comment so
//! the test name can describe the observable result.  The wire-generation,
//! core-session, C-host and example gates
//! keep running unchanged in the other test files (TC-36).

#[test]
fn selection_zero_artifact__keeps_core_only_discovery_and_geometry() -> Result<(), String> {
    // TC-51 / AC-22.
    acceptance::core_only_profile::run()
}

#[test]
fn test_extension_toggle__lists_only_the_exact_registered_name() -> Result<(), String> {
    // TC-37 / AC-23.
    acceptance::extension_discovery::run()
}

#[test]
fn incomplete_or_unavailable_selection__is_rejected_before_service() -> Result<(), String> {
    // TC-38 / AC-23.
    acceptance::extension_requirements::run()
}

#[test]
fn discovery_and_echo32__follow_the_dynamically_allocated_major() -> Result<(), String> {
    // TC-39 / AC-24.
    acceptance::echo32_dispatch::run()
}

#[test]
fn framed_extension_errors__keep_opcode_minor_and_sequence_and_session() -> Result<(), String> {
    // TC-40 / AC-24.
    acceptance::extension_errors::run()
}
