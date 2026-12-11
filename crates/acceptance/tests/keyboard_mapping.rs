//! Core keyboard and modifier mapping reads (C-179, C-180, AC-187, AC-188).
//!
//! Each test owns one design case; the case number stays in the comment so
//! the test name describes the observable result.

#[test]
fn keyboard_mapping__reports_two_levels_for_a_span() -> Result<(), String> {
    // AC-188 / TC-296 with C-180.
    acceptance::keyboard_mapping::keyboard_mapping__reports_two_levels_for_a_span()
}

#[test]
fn keyboard_mapping__reads_the_full_range_and_empty_span() -> Result<(), String> {
    // AC-188 / TC-296 with C-180.
    acceptance::keyboard_mapping::keyboard_mapping__reads_the_full_range_and_empty_span()
}

#[test]
fn keyboard_mapping__rejects_bad_spans_and_misframes() -> Result<(), String> {
    // AC-188 / TC-296 with C-180.
    acceptance::keyboard_mapping::keyboard_mapping__rejects_bad_spans_and_misframes()
}

#[test]
fn modifier_mapping__reports_the_fixed_rows() -> Result<(), String> {
    // AC-187 / TC-294 with C-179.
    acceptance::keyboard_mapping::modifier_mapping__reports_the_fixed_rows()
}

#[test]
fn modifier_mapping__is_read_only_and_rejects_misframes() -> Result<(), String> {
    // AC-187 / TC-295 with C-179.
    acceptance::keyboard_mapping::modifier_mapping__is_read_only_and_rejects_misframes()
}

#[test]
fn modifier_mapping__reads_while_a_modifier_is_held() -> Result<(), String> {
    // AC-187 / TC-294 with C-179 and C-91.
    acceptance::keyboard_mapping::modifier_mapping__reads_while_a_modifier_is_held()
}
