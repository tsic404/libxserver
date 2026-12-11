//! G13 gate: GTK4 software presentation and the C-212 seat and window-lifetime
//! errors a named close interval depends on.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn gtk4_cairo_path__presents_packed_uploads() -> Result<(), String> {
    // TC-330 / AC-213.
    acceptance::cairo_present::gtk4_cairo_path__presents_packed_uploads()
}

#[test]
fn seat_focus__refuses_while_the_seat_is_inactive() -> Result<(), String> {
    // TC-331 / AC-214.
    acceptance::seat_close::seat_focus__refuses_while_the_seat_is_inactive()
}

#[test]
fn retired_windows__reject_attribute_updates() -> Result<(), String> {
    // TC-332 / AC-214.
    acceptance::seat_close::retired_windows__reject_attribute_updates()
}
