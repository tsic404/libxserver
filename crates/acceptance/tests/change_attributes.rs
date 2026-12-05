//! Core window attribute changes needed by the G9 GTK3 startup path.
//!
//! Names describe the observable result; the design reference stays in the
//! comment.

#[test]
fn background_pixmap_none__is_accepted() -> Result<(), String> {
    // C-53 creation form, repeated by the GTK3 X11 backend; AC-97 / TC-161.
    acceptance::change_attributes::background_pixmap_none__is_accepted()
}

#[test]
fn nonzero_background_pixmap__reports_bad_implementation() -> Result<(), String> {
    // C-53 keeps nonzero background pixmaps outside the subset.
    acceptance::change_attributes::nonzero_background_pixmap__reports_bad_implementation()
}

#[test]
fn undefined_attribute_bit__reports_bad_value() -> Result<(), String> {
    // C-7 mask encoding: undefined bits remain BadValue.
    acceptance::change_attributes::undefined_attribute_bit__reports_bad_value()
}
