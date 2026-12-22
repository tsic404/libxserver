//! XWM policy and instance quota carriers (`core_modern`, XWM, ABI v2).
//!
//! Each test states the observable behavior it proves; the design clause
//! stays in the comment.

#[test]
fn large_root__clears_copies_and_reads_back() -> Result<(), String> {
    // A screen above the eager pixel limit is readable and writable.
    acceptance::xwm_policy::large_root__clears_copies_and_reads_back()
}

#[test]
fn big_requests__oversize_declaration_closes_once() -> Result<(), String> {
    // A frame above the fixed BIG-REQUESTS cap closes once.
    acceptance::xwm_policy::big_requests__oversize_declaration_closes_once()
}

#[test]
fn root_redirect__is_owned_by_the_xwm_role() -> Result<(), String> {
    // Only the unique XWM may select root SubstructureRedirect.
    acceptance::xwm_policy::root_redirect__is_owned_by_the_xwm_role()
}

#[test]
fn xwm_disconnect__clears_root_properties() -> Result<(), String> {
    // A leaving XWM leaves no root management state behind.
    acceptance::xwm_policy::xwm_disconnect__clears_root_properties()
}

#[test]
fn close_requests__carry_distinct_ids() -> Result<(), String> {
    // Each close request has its own non-zero request id.
    acceptance::xwm_policy::close_requests__carry_distinct_ids()
}

#[test]
fn instance_quotas__reject_the_next_window_and_pixmap() -> Result<(), String> {
    // Instance limits reject the next window and pixmap creation.
    acceptance::xwm_policy::instance_quotas__reject_the_next_window_and_pixmap()
}

#[test]
fn xwm_quota__counts_every_family() -> Result<(), String> {
    // The XWM sub-quota counts every resource family.
    acceptance::xwm_policy::xwm_quota__counts_every_family()
}
