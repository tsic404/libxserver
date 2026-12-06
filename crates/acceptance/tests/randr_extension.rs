//! G11 gate: RANDR 1.6 static read subset.
//!
//! Each test owns one design TC; the TC number stays in the comment so the
//! test name describes the observable result.

#[test]
fn profile__advertises_randr_only_when_selected() -> Result<(), String> {
    // TC-186 / AC-113.
    acceptance::randr_protocol::profile__advertises_randr_only_when_selected()
}

#[test]
fn incomplete_request_set__fails_before_service() -> Result<(), String> {
    // TC-187 / AC-113.
    acceptance::randr_protocol::incomplete_request_set__fails_before_service()
}

#[test]
fn query_version__caps_each_offer_at_1_6() -> Result<(), String> {
    // TC-188 / AC-114.
    acceptance::randr_protocol::query_version__caps_each_offer_at_1_6()
}

#[test]
fn excluded_minors__answer_bad_request_without_side_effects() -> Result<(), String> {
    // TC-189 / AC-115.
    acceptance::randr_protocol::excluded_minors__answer_bad_request_without_side_effects()
}

#[test]
fn screen_info_and_size_range__follow_the_host_geometry() -> Result<(), String> {
    // TC-190 / AC-116.
    acceptance::randr_protocol::screen_info_and_size_range__follow_the_host_geometry()
}

#[test]
fn resources__full_and_current_reads_agree() -> Result<(), String> {
    // TC-191 / AC-116.
    acceptance::randr_protocol::resources__full_and_current_reads_agree()
}

#[test]
fn output_and_crtc_reads__share_one_fixed_resource() -> Result<(), String> {
    // TC-192, TC-193 / AC-117.
    acceptance::randr_protocol::output_and_crtc_reads__share_one_fixed_resource()
}

#[test]
fn monitors_and_primary__name_the_same_output() -> Result<(), String> {
    // TC-194 / AC-118.
    acceptance::randr_protocol::monitors_and_primary__name_the_same_output()
}

#[test]
fn output_properties__stay_absent_and_emit_no_events() -> Result<(), String> {
    // TC-195, TC-196 / AC-119.
    acceptance::randr_protocol::output_properties__stay_absent_and_emit_no_events()
}

#[test]
fn control_reads__report_an_unadjusted_crtc() -> Result<(), String> {
    // TC-197, TC-198, TC-199 / AC-120.
    acceptance::randr_protocol::control_reads__report_an_unadjusted_crtc()
}

#[test]
fn invalid_inputs__fail_without_stopping_reads() -> Result<(), String> {
    // TC-200, TC-201 / AC-121.
    acceptance::randr_protocol::invalid_inputs__fail_without_stopping_reads()
}

#[test]
fn selection__stays_silent_on_the_static_screen() -> Result<(), String> {
    // TC-202 / AC-122.
    acceptance::randr_protocol::selection__stays_silent_on_the_static_screen()
}
