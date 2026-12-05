//! Gate for the native xeyes 1.3.1 startup subset (AC-50..AC-55).
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn atom_lookups__keep_predefined_ids_and_bind_new_atoms() -> Result<(), String> {
    // TC-79 / AC-50.
    acceptance::native_startup::atom_lookups_keep_predefined_ids_and_bind_new_atoms()
}

#[test]
fn absent_resource_property__returns_an_empty_reply_and_keeps_the_session() -> Result<(), String> {
    // TC-80 / AC-50.
    acceptance::native_startup::absent_resource_property_returns_empty_and_bad_atoms_keep_session()
}

#[test]
fn property_replacements__notify_only_subscribers_in_commit_order() -> Result<(), String> {
    // TC-81 / AC-51.
    acceptance::native_startup::property_replacements_notify_only_subscribers_in_commit_order()
}

#[test]
fn xypixmap_upload__preserves_bits_and_rejects_bad_forms() -> Result<(), String> {
    // TC-82 / AC-52.
    acceptance::native_startup::xypixmap_upload_preserves_bits_and_rejects_bad_forms()
}

#[test]
fn default_colormap__returns_black_and_white_records() -> Result<(), String> {
    // TC-83 / AC-53.
    acceptance::native_startup::default_colormap_queries_return_black_and_white()
}

#[test]
fn child_mapping__exposes_after_parent_notifications() -> Result<(), String> {
    // TC-84 / AC-54.
    acceptance::native_startup::child_mapping_exposes_after_parent_notifications()
}

#[test]
fn invalid_startup_operands__report_errors_without_events() -> Result<(), String> {
    // TC-85 / AC-54.
    acceptance::native_startup::invalid_create_and_missing_parent_report_errors_without_events()
}

#[test]
fn depth24_ellipses__stay_inside_the_shaped_child() -> Result<(), String> {
    // TC-86 / AC-55.
    acceptance::native_startup::depth24_ellipses_stay_inside_the_shaped_child()
}

#[test]
fn map_alloc_failures__report_the_requesting_opcode() -> Result<(), String> {
    // C-6/C-25 regression for the shared map entry point.
    acceptance::native_startup::map_alloc_failures_report_the_requesting_opcode()
}

#[test]
fn omitted_background__clears_keep_filled_pixels() -> Result<(), String> {
    // C-53/C-54: omitted BackgroundPixmap is None.
    acceptance::native_startup::omitted_background__clears_keep_filled_pixels()
}

#[test]
fn interned_names__stay_within_the_retained_byte_budget() -> Result<(), String> {
    // C-25/C-47: atom names share the retained-byte budget.
    acceptance::native_startup::interned_names__stay_within_the_retained_byte_budget()
}

#[test]
fn property_payloads__stay_within_the_retained_byte_budget() -> Result<(), String> {
    // C-25/C-49: property payloads share the retained-byte budget.
    acceptance::native_startup::property_payloads__stay_within_the_retained_byte_budget()
}
