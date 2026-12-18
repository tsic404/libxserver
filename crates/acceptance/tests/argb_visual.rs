//! X04 ARGB Window Visual, premultiplied composition and surface frames.

#[test]
fn setup__advertises_the_argb_visual_only_under_render_argb() -> Result<(), String> {
    // AC-X04: the depth-32 ARGB Window Visual exists only under `render_argb`.
    acceptance::argb_visual::setup__advertises_the_argb_visual_only_under_render_argb()
}

#[test]
fn profile__render_argb_brings_its_extension_set() -> Result<(), String> {
    // AC-X04: the profile admission and the request sets it depends on.
    acceptance::argb_visual::profile__render_argb_brings_its_extension_set()
}

#[test]
fn depth_32_window__needs_the_argb_profile_and_a_matching_colormap() -> Result<(), String> {
    // TC-X04: depth-32 Pixmap succeeds and depth-32 Window fails without the
    // profile; under `render_argb` a compatible Colormap/Visual Window succeeds.
    acceptance::argb_visual::depth_32_window__needs_the_argb_profile_and_a_matching_colormap()
}

#[test]
fn composite_over__matches_the_premultiplied_alpha_oracle() -> Result<(), String> {
    // TC-X04: the X04 pixel example, including the zero-alpha contribution.
    acceptance::argb_visual::composite_over__matches_the_premultiplied_alpha_oracle()
}

#[test]
fn composite_manager_probe__keeps_ownership_with_the_xwm_role() -> Result<(), String> {
    // AC-X04: `_NET_WM_CM_S0` is a compositor-manager ownership probe, held by
    // the screen's role connection only.
    acceptance::argb_visual::composite_manager_probe__keeps_ownership_with_the_xwm_role()
}
