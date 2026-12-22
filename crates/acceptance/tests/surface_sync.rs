//! Embedded host surface sync for `core_modern` restacking and reparenting (C-16).

#[test]
fn circulate__updates_host_surface_stacking() -> Result<(), String> {
    // CirculateWindow keeps the host surface stacking index in order.
    acceptance::surface_sync::circulate__updates_host_surface_stacking()
}

#[test]
fn reparent__invalidates_the_old_top_level_surface() -> Result<(), String> {
    // A moved mapped child leaves the old surface's frame.
    acceptance::surface_sync::reparent__invalidates_the_old_top_level_surface()
}
