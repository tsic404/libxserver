//! XWM policy and instance quota carriers (X01, X02, ABI v2).
//!
//! Each test states the observable behavior it proves; the design clause
//! stays in the comment.

#[test]
fn large_root__clears_copies_and_reads_back() -> Result<(), String> {
    // TC-X01: a screen above the eager pixel limit is readable and writable.
    acceptance::xwm_policy::large_root__clears_copies_and_reads_back()
}

#[test]
fn big_requests__oversize_declaration_closes_once() -> Result<(), String> {
    // TC-X01: a frame above the fixed BIG-REQUESTS cap closes once.
    acceptance::xwm_policy::big_requests__oversize_declaration_closes_once()
}

#[test]
fn root_redirect__is_owned_by_the_xwm_role() -> Result<(), String> {
    // TC-X02: only the unique XWM may select root SubstructureRedirect.
    acceptance::xwm_policy::root_redirect__is_owned_by_the_xwm_role()
}

#[test]
fn xwm_disconnect__clears_root_properties() -> Result<(), String> {
    // TC-X02: a leaving XWM leaves no root management state behind.
    acceptance::xwm_policy::xwm_disconnect__clears_root_properties()
}

#[test]
fn close_requests__carry_distinct_ids() -> Result<(), String> {
    // TC-X02: each close request has its own non-zero request id.
    acceptance::xwm_policy::close_requests__carry_distinct_ids()
}

#[test]
fn instance_quotas__reject_the_next_window_and_pixmap() -> Result<(), String> {
    // TC-X01: max_windows and max_pixmaps reject the next creation.
    acceptance::xwm_policy::instance_quotas__reject_the_next_window_and_pixmap()
}

#[test]
fn xwm_quota__counts_every_family() -> Result<(), String> {
    // TC-X02: the XWM sub-quota counts every resource family.
    acceptance::xwm_policy::xwm_quota__counts_every_family()
}
