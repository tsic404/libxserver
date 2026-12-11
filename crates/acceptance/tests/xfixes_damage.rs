//! G8 gate: XFIXES regions, GC region clips, and DAMAGE 1.1.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn pair_profiles__advertise_together_with_disjoint_ranges() -> Result<(), String> {
    // TC-121 / AC-73.
    acceptance::xfixes_region::profiles_and_ranges_advertise_the_pair()
}

#[test]
fn incomplete_pair__fails_before_service() -> Result<(), String> {
    // TC-122 / AC-73.
    acceptance::xfixes_region::incomplete_pair__fails_before_service()
}

#[test]
fn versions__cap_in_major_minor_order_per_connection() -> Result<(), String> {
    // TC-123 / AC-74.
    acceptance::xfixes_region::versions__cap_in_major_minor_order()
}

#[test]
fn unsupported_operations__fail_without_ending_the_session() -> Result<(), String> {
    // TC-124 / AC-74.
    acceptance::xfixes_region::gating__rejects_unnegotiated_and_excluded_minors()
}

#[test]
#[ignore = "integration: independent pixman oracle process"]
fn region_operations__match_the_pixman_oracle() -> Result<(), String> {
    // TC-126 / AC-76.
    acceptance::xfixes_region::region_operations__match_the_pixman_oracle()
}

#[test]
#[ignore = "integration: independent pixman oracle process"]
fn region_edges__clip_without_wrapping() -> Result<(), String> {
    // TC-127 / AC-76.
    acceptance::xfixes_region::region_edges__clip_without_wrapping()
}

#[test]
fn gc_clip__keeps_its_snapshot_at_the_origin() -> Result<(), String> {
    // TC-128 / AC-77.
    acceptance::xfixes_region::gc_clip__keeps_its_snapshot_at_the_origin()
}

#[test]
fn gc_clip__bounds_include_inferiors_at_its_origin() -> Result<(), String> {
    // TC-339 / C-76 and C-147.
    acceptance::xfixes_region::gc_clip__bounds_include_inferiors_at_its_origin()
}

#[test]
fn gc_clip__intersects_shape_and_removes_on_none() -> Result<(), String> {
    // TC-129 and TC-130 / AC-77.
    acceptance::xfixes_region::gc_clip__intersects_shape_and_replacement_removes_it()
}

#[test]
fn rejected_regions__preserve_targets_and_session() -> Result<(), String> {
    // TC-139 / AC-82.
    acceptance::xfixes_region::rejected_regions__preserve_targets_and_session()
}

#[test]
fn rejected_region_creation__keeps_ids_available() -> Result<(), String> {
    // TC-140 / AC-82.
    acceptance::xfixes_region::rejected_region_creation__keeps_ids_available()
}

#[test]
fn rejected_clip_setup__reports_the_operand() -> Result<(), String> {
    // TC-140 / AC-82.
    acceptance::xfixes_region::rejected_clip_setup__reports_the_operand()
}

#[test]
fn generated_codecs__match_independent_records() -> Result<(), String> {
    // TC-125 / AC-75.
    acceptance::xfixes_damage_codec::run()
}

#[test]
fn damage_levels__report_the_contracted_area() -> Result<(), String> {
    // TC-131 / AC-78.
    acceptance::damage_protocol::levels_report_the_contracted_area()
}

#[test]
fn raw_writes__repeat_identical_render_fills() -> Result<(), String> {
    // TC-131 / AC-78, C-79, C-80.
    acceptance::damage_protocol::raw_level__repeats_identical_render_writes()
}

#[test]
fn damage_events__carry_recipient_fields() -> Result<(), String> {
    // TC-132 / AC-78.
    acceptance::damage_protocol::events_carry_recipient_fields()
}

#[test]
fn damage_initial__covers_viewable_windows_only() -> Result<(), String> {
    // TC-133 / AC-78.
    acceptance::damage_protocol::initial_damage_covers_viewable_windows_only()
}

#[test]
fn damage_subtract__returns_removed_coverage() -> Result<(), String> {
    // TC-134 and TC-135 / AC-79.
    acceptance::damage_protocol::subtract_returns_removed_coverage()
}

#[test]
fn damage_add__reports_without_painting() -> Result<(), String> {
    // TC-136 / AC-80.
    acceptance::damage_protocol::add_reports_without_painting()
}

#[test]
fn damage_monitors__stay_with_their_owner() -> Result<(), String> {
    // TC-137 and TC-138 / AC-81.
    acceptance::damage_protocol::monitors_stay_with_their_owner()
}

#[test]
fn rejected_damage__reports_the_operand() -> Result<(), String> {
    // TC-140 / AC-82.
    acceptance::damage_protocol::rejected_damage_reports_the_operand()
}

#[test]
fn damage__follows_committed_writes_not_presentation() -> Result<(), String> {
    // TC-141 / AC-83.
    acceptance::damage_protocol::damage_follows_committed_writes()
}
