//! G5a gate: profile selection and the extension mechanism.
//!
//! Each test maps to one design TC; the design number stays in the comment so
//! the test name can describe the observable result.  The frozen G1-G4 gates
//! keep running unchanged in the other test files (TC-36).

#[test]
fn selection_zero_artifact__keeps_core_only_discovery_and_geometry() -> Result<(), String> {
    // TC-51 / AC-22.
    acceptance::tc51::run()
}

#[test]
fn test_extension_toggle__lists_only_the_exact_registered_name() -> Result<(), String> {
    // TC-37 / AC-23.
    acceptance::tc37::run()
}

#[test]
fn incomplete_or_unavailable_selection__is_rejected_before_service() -> Result<(), String> {
    // TC-38 / AC-23.
    acceptance::tc38::run()
}

#[test]
fn discovery_and_echo32__follow_the_dynamically_allocated_major() -> Result<(), String> {
    // TC-39 / AC-24.
    acceptance::tc39::run()
}

#[test]
fn framed_extension_errors__keep_opcode_minor_and_sequence_and_session() -> Result<(), String> {
    // TC-40 / AC-24.
    acceptance::tc40::run()
}
