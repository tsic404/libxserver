//! G13 selection conversion on the wire (AC-168).
//!
//! The design TC stays in the comment so the test name describes the
//! observable result.

#[test]
fn conversion_exchange__carries_targets_and_utf8_text_through_properties() -> Result<(), String> {
    // TC-273 / AC-168.
    acceptance::selection_conversion::conversion_exchange__carries_targets_and_utf8_text_through_properties()
}

#[test]
fn unowned_selection__answers_with_none_property_and_no_error() -> Result<(), String> {
    // TC-273 / AC-168.
    acceptance::selection_conversion::unowned_selection__answers_with_none_property_and_no_error()
}

#[test]
fn conversion_operands__reject_unknown_atoms_and_windows() -> Result<(), String> {
    // TC-273 / AC-168.
    acceptance::selection_conversion::conversion_operands__reject_unknown_atoms_and_windows()
}
