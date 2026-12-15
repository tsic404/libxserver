//! Embedded host surface sync for X01 restacking and reparenting (C-16).

#[test]
fn circulate__updates_host_surface_stacking() -> Result<(), String> {
    // TC-X01: CirculateWindow keeps the host surface stacking index in order.
    acceptance::x01_surface_sync::circulate__updates_host_surface_stacking()
}

#[test]
fn reparent__invalidates_the_old_top_level_surface() -> Result<(), String> {
    // TC-X01: a moved mapped child leaves the old surface's frame.
    acceptance::x01_surface_sync::reparent__invalidates_the_old_top_level_surface()
}
