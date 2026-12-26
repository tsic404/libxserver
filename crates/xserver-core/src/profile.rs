//! Host-selected extension profiles (C-32, C-33, C-84).
//!
//! Build options decide what is linked; this table decides what a selection
//! enables.  The capability layer never advertises: a selection produces
//! complete descriptors that the protocol layer registers and discovers.

use crate::registry::ExtensionDescriptor;
/// ABI major 2 profile bit 0: `core_modern` (Profile admission).  Adds the
/// core request family and BIG-REQUESTS; the core-only profile is the
/// absence of this bit.
pub const PROFILE_CORE_MODERN: u64 = 1 << 0;
/// ABI major 2 profile bit 1: `xwm_icccm_ewmh`.  It depends on
/// `core_modern` and the host XWM role endpoint.
pub const PROFILE_XWM_ICCCM_EWMH: u64 = 1 << 1;
/// ABI major 2 profile bits 2-8.  Bits 4 and 5 are the GPU tiers.
pub const PROFILE_RENDER_ARGB: u64 = 1 << 2;
pub const PROFILE_PRESENT_SOFTWARE: u64 = 1 << 3;
pub const PROFILE_DRI3_DMABUF: u64 = 1 << 4;
pub const PROFILE_PRESENT_TIMELINE: u64 = 1 << 5;
pub const PROFILE_XI2_MODERN: u64 = 1 << 6;
pub const PROFILE_RANDR_LOGICAL: u64 = 1 << 7;
pub const PROFILE_SHM_FD: u64 = 1 << 8;
/// Every bit the admission table assigns; any other bit is reserved.
pub const PROFILE_KNOWN: u64 = PROFILE_CORE_MODERN
    | PROFILE_XWM_ICCCM_EWMH
    | PROFILE_RENDER_ARGB
    | PROFILE_PRESENT_SOFTWARE
    | PROFILE_DRI3_DMABUF
    | PROFILE_PRESENT_TIMELINE
    | PROFILE_XI2_MODERN
    | PROFILE_RANDR_LOGICAL
    | PROFILE_SHM_FD;

/// Profiles this artifact implements.  A selection naming any other known bit
/// is refused instead of advertising an unimplemented capability.
pub const PROFILE_SUPPORTED: u64 = PROFILE_CORE_MODERN
    | PROFILE_XWM_ICCCM_EWMH
    | PROFILE_RENDER_ARGB
    | PROFILE_PRESENT_SOFTWARE
    | PROFILE_DRI3_DMABUF
    | PROFILE_PRESENT_TIMELINE
    | PROFILE_RANDR_LOGICAL
    | PROFILE_SHM_FD
    | PROFILE_XI2_MODERN;

/// Admission for an ABI major 2 `enabled_profiles` selection.  Reserved bits
/// and dependency gaps refuse the whole selection; no profile is implied.
pub fn admit_profiles(enabled: u64) -> Result<u64, ProfileError> {
    if enabled & !PROFILE_KNOWN != 0 {
        return Err(ProfileError::UnknownBits((enabled & !PROFILE_KNOWN) as u32));
    }
    if enabled & PROFILE_XWM_ICCCM_EWMH != 0 && enabled & PROFILE_CORE_MODERN == 0 {
        return Err(ProfileError::Unavailable("xwm_icccm_ewmh"));
    }
    // C-X03-ADMIT: `dri3_dmabuf` depends on `present_software`, and
    // `present_timeline` requires both preceding bits.
    if enabled & PROFILE_DRI3_DMABUF != 0 && enabled & PROFILE_PRESENT_SOFTWARE == 0 {
        return Err(ProfileError::Unavailable("dri3_dmabuf"));
    }
    if enabled & PROFILE_PRESENT_TIMELINE != 0 && enabled & PROFILE_DRI3_DMABUF == 0 {
        return Err(ProfileError::Unavailable("present_timeline"));
    }
    if enabled & !PROFILE_SUPPORTED != 0 {
        return Err(ProfileError::Unavailable("profile handlers"));
    }
    Ok(enabled)
}

/// Extensions a selected profile brings with it.  An ABI major 2
/// instance has no separate `enabled_extensions` field, so the profile itself
/// admits the request sets it depends on: `render_argb` reuses RENDER, XFIXES,
/// DAMAGE and SHAPE (C-38–C-45, C-62–C-83), and `shm_fd` adds the MIT-SHM FD
/// minors to the SysV set.  An incomplete descriptor refuses the whole
/// selection instead of advertising half of it (C-9, C-33).
pub fn profile_extensions(profiles: u64) -> Result<Vec<ExtensionDescriptor>, ProfileError> {
    let mut selected = Vec::new();
    if profiles & PROFILE_RENDER_ARGB != 0 {
        for descriptor in [
            crate::registry::shape_extension(),
            crate::registry::render_extension_argb(),
            crate::registry::xfixes_extension(),
            crate::registry::damage_extension(),
        ] {
            if !descriptor.is_complete() {
                return Err(ProfileError::Unavailable("render_argb"));
            }
            push_unique(&mut selected, descriptor);
        }
    }
    if profiles & PROFILE_PRESENT_SOFTWARE != 0 {
        let damage = crate::registry::damage_extension();
        let xfixes = crate::registry::xfixes_extension();
        let generic = crate::registry::generic_event_extension();
        // The negotiated Present cap follows the highest selected GPU tier
        // (C-X03-WIRE); a software-only selection keeps 1.0.
        let present = if profiles & PROFILE_PRESENT_TIMELINE != 0 {
            crate::registry::present_extension_v14()
        } else if profiles & PROFILE_DRI3_DMABUF != 0 {
            crate::registry::present_extension_v12()
        } else {
            crate::registry::present_extension()
        };
        if !request_sets_complete(&xfixes, &damage)
            || !present_request_sets_complete(&generic, &present)
            || ![
                damage.clone(),
                xfixes.clone(),
                generic.clone(),
                present.clone(),
            ]
            .iter()
            .all(ExtensionDescriptor::is_complete)
        {
            return Err(ProfileError::Unavailable("present_software"));
        }
        for descriptor in [damage, xfixes, generic, present] {
            push_unique(&mut selected, descriptor);
        }
    }
    if profiles & PROFILE_DRI3_DMABUF != 0 {
        let timeline = profiles & PROFILE_PRESENT_TIMELINE != 0;
        let dri3 = crate::registry::dri3_extension(timeline);
        let sync = crate::registry::sync_extension();
        if !dri3.is_complete() || !sync.is_complete() {
            return Err(ProfileError::Unavailable("dri3_dmabuf"));
        }
        push_unique(&mut selected, dri3);
        push_unique(&mut selected, sync);
    }
    if profiles & PROFILE_RANDR_LOGICAL != 0 {
        for descriptor in [
            crate::registry::randr_logical_extension(),
            crate::registry::xinerama_extension(),
        ] {
            if !descriptor.is_complete() {
                return Err(ProfileError::Unavailable("randr_logical"));
            }
            push_unique(&mut selected, descriptor);
        }
    }
    if profiles & PROFILE_SHM_FD != 0 {
        let descriptor = crate::registry::shm_fd_extension();
        if !descriptor.is_complete() {
            return Err(ProfileError::Unavailable("shm_fd"));
        }
        push_unique(&mut selected, descriptor);
    }
    Ok(selected)
}

fn push_unique(selected: &mut Vec<ExtensionDescriptor>, descriptor: ExtensionDescriptor) {
    if !selected
        .iter()
        .any(|existing| existing.name == descriptor.name)
    {
        selected.push(descriptor);
    }
}

/// `enabled_extensions` bit for XC-MISC 1.1 (C-32).
pub const ENABLED_XC_MISC: u32 = 0x1;
/// `enabled_extensions` bit for SHAPE 1.1 (C-32).
pub const ENABLED_SHAPE: u32 = 0x2;
/// `enabled_extensions` bit for RENDER 0.11 (C-32).
pub const ENABLED_RENDER: u32 = 0x4;
/// `enabled_extensions` bit selecting XFIXES and DAMAGE together (C-84).
pub const ENABLED_XFIXES_DAMAGE: u32 = 0x8;
/// `enabled_extensions` bit for Present with Generic Events (C-100).
pub const ENABLED_PRESENT: u32 = 0x10;
/// `enabled_extensions` bit selecting XKEYBOARD 1.0 (C-85).
pub const ENABLED_XKB: u32 = 0x20;
/// `enabled_extensions` bit selecting RANDR 1.6 (C-114).
pub const ENABLED_RANDR: u32 = 0x40;
/// `enabled_extensions` bit adding the MIT-SHM 1.2 SysV subset (C-128).
pub const ENABLED_SHM: u32 = 0x80;
/// `enabled_extensions` bit selecting XInput 2.0 for the nested seat (C-174).
pub const ENABLED_XI2: u32 = 0x100;
/// `enabled_extensions` bit selecting XTEST 2.1 input tooling (C-181).
pub const ENABLED_XTEST: u32 = 0x200;

/// Linked-implementation bits.  The public mask selects extensions, while
/// these name the implementations a build carries.  XFIXES and DAMAGE share
/// one public bit but are separate implementations, so a build missing either
/// half must refuse the pair (C-84). Present likewise needs both the Generic
/// Event envelope and its own request set (C-100).
pub const LINKED_XFIXES: u32 = 0x100;
pub const LINKED_DAMAGE: u32 = 0x200;
pub const LINKED_GENERIC_EVENT: u32 = 0x400;
pub const LINKED_PRESENT: u32 = 0x800;
/// A build without the XKB handlers cannot serve the selection (C-85).
pub const LINKED_XKB: u32 = 0x1000;
/// A build without the RANDR read subset cannot serve the selection (C-114).
pub const LINKED_RANDR: u32 = 0x2000;
/// A build without the SysV backing cannot serve the SHM selection (C-128).
pub const LINKED_SHM: u32 = 0x4000;
/// A build without the XI2 handlers cannot serve the `xi2` selection (C-174).
pub const LINKED_XI2: u32 = 0x8000;
/// A build without the XTEST handlers cannot serve the selection (C-181).
pub const LINKED_XTEST: u32 = 0x10_000;

/// Bits a host may select.  Anything else is an unknown selection (C-32).
const SELECTABLE_BITS: u32 = ENABLED_XC_MISC
    | ENABLED_SHAPE
    | ENABLED_RENDER
    | ENABLED_XFIXES_DAMAGE
    | ENABLED_PRESENT
    | ENABLED_XKB
    | ENABLED_RANDR
    | ENABLED_SHM
    | ENABLED_XI2
    | ENABLED_XTEST;

/// Every implementation this artifact carries.
const LINKED_BITS: u32 = ENABLED_XC_MISC
    | ENABLED_SHAPE
    | ENABLED_RENDER
    | LINKED_XFIXES
    | LINKED_DAMAGE
    | LINKED_GENERIC_EVENT
    | LINKED_PRESENT
    | LINKED_XKB
    | LINKED_RANDR
    | LINKED_SHM
    | LINKED_XI2
    | LINKED_XTEST;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileError {
    /// A bit outside the public selection set (C-32).
    UnknownBits(u32),
    /// A known selection this artifact was not built with, or whose required
    /// dependency is absent (C-33, C-84).
    Unavailable(&'static str),
}

/// Turn a version 2 `enabled_extensions` selection into the complete
/// implementations it enables.  `0` is core-only.
pub fn select(enabled: u32) -> Result<Vec<ExtensionDescriptor>, ProfileError> {
    select_with_linked(enabled, LINKED_BITS)
}

/// The same selection against an explicit set of linked implementation bits.
/// `select` passes every implementation this artifact links; a build that
/// omits an implementation reports that selection as unavailable (C-33).
pub fn select_with_linked(
    enabled: u32,
    linked: u32,
) -> Result<Vec<ExtensionDescriptor>, ProfileError> {
    if enabled & !SELECTABLE_BITS != 0 {
        return Err(ProfileError::UnknownBits(enabled & !SELECTABLE_BITS));
    }
    // XTEST is selected independently of every other bit (C-181), but the
    // combined selection adds the fixed-group XKB request (C-186).
    let xtest_selected = enabled & ENABLED_XTEST != 0;
    let mut selected = Vec::new();
    if enabled & ENABLED_XC_MISC != 0 {
        if linked & ENABLED_XC_MISC == 0 {
            return Err(ProfileError::Unavailable("XC-MISC"));
        }
        selected.push(crate::registry::xc_misc_extension());
    }
    if enabled & ENABLED_SHAPE != 0 {
        if linked & ENABLED_SHAPE == 0 {
            return Err(ProfileError::Unavailable("SHAPE"));
        }
        selected.push(crate::registry::shape_extension());
    }
    if enabled & ENABLED_RENDER != 0 {
        if linked & ENABLED_RENDER == 0 {
            return Err(ProfileError::Unavailable("RENDER"));
        }
        selected.push(crate::registry::render_extension());
    }
    if enabled & ENABLED_XFIXES_DAMAGE != 0 {
        // The pair is all-or-nothing: a build missing either request set
        // refuses the selection instead of advertising half of it (C-84).
        if linked & LINKED_XFIXES == 0 {
            return Err(ProfileError::Unavailable("XFIXES"));
        }
        if linked & LINKED_DAMAGE == 0 {
            return Err(ProfileError::Unavailable("DAMAGE"));
        }
        let xfixes = crate::registry::xfixes_extension();
        let damage = crate::registry::damage_extension();
        if !request_sets_complete(&xfixes, &damage) {
            return Err(ProfileError::Unavailable("XFIXES"));
        }
        selected.push(damage);
        selected.push(xfixes);
    }
    // Present and XI2 both speak through the one Generic Event Extension
    // registration; whichever is selected registers it exactly once
    // (C-100, C-101, C-174).
    let mut generic_selected = false;
    if enabled & ENABLED_PRESENT != 0 {
        // Present is defined in terms of Generic Events and uses XFIXES
        // regions; its selection neither implies nor omits the pair (C-100).
        if enabled & ENABLED_XFIXES_DAMAGE == 0 {
            return Err(ProfileError::Unavailable("Present"));
        }
        if linked & LINKED_GENERIC_EVENT == 0 {
            return Err(ProfileError::Unavailable("Generic Event Extension"));
        }
        if linked & LINKED_PRESENT == 0 {
            return Err(ProfileError::Unavailable("Present"));
        }
        let generic = crate::registry::generic_event_extension();
        let present = crate::registry::present_extension();
        if !present_request_sets_complete(&generic, &present) {
            return Err(ProfileError::Unavailable("Present"));
        }
        selected.push(present);
        generic_selected = true;
    }
    if enabled & ENABLED_XKB != 0 {
        // The selection needs every admitted request minor (C-85, C-86).
        if linked & LINKED_XKB == 0 {
            return Err(ProfileError::Unavailable("XKEYBOARD"));
        }
        let xkb = if xtest_selected {
            crate::registry::xkb_extension_with_latch_lock_state()
        } else {
            crate::registry::xkb_extension()
        };
        if !xkb.is_complete() {
            return Err(ProfileError::Unavailable("XKEYBOARD"));
        }
        selected.push(xkb);
    }
    if enabled & ENABLED_RANDR != 0 {
        // A partial read set must never be advertised (C-114, C-115).
        if linked & LINKED_RANDR == 0 {
            return Err(ProfileError::Unavailable("RANDR"));
        }
        let randr = crate::registry::randr_extension();
        if !randr.is_complete() {
            return Err(ProfileError::Unavailable("RANDR"));
        }
        selected.push(randr);
    }
    if enabled & ENABLED_SHM != 0 {
        // The SysV request set and backing are all-or-nothing (C-128).
        if linked & LINKED_SHM == 0 {
            return Err(ProfileError::Unavailable("MIT-SHM"));
        }
        let shm = crate::registry::shm_extension();
        if !shm.is_complete() {
            return Err(ProfileError::Unavailable("MIT-SHM"));
        }
        selected.push(shm);
    }
    if enabled & ENABLED_XI2 != 0 {
        // XI2 declares its own request set plus the shared GE envelope, and
        // depends on no other selection bit (C-174).
        if linked & LINKED_GENERIC_EVENT == 0 {
            return Err(ProfileError::Unavailable("Generic Event Extension"));
        }
        if linked & LINKED_XI2 == 0 {
            return Err(ProfileError::Unavailable("XInputExtension"));
        }
        let xinput = crate::registry::xinput_extension();
        if !xinput.is_complete() {
            return Err(ProfileError::Unavailable("XInputExtension"));
        }
        selected.push(xinput);
        generic_selected = true;
    }
    if xtest_selected {
        // The handler covers exactly its declared requests; an incomplete
        // implementation refuses the whole selection (C-181).
        if linked & LINKED_XTEST == 0 {
            return Err(ProfileError::Unavailable("XTEST"));
        }
        let xtest = crate::registry::xtest_extension();
        if !xtest.is_complete() {
            return Err(ProfileError::Unavailable("XTEST"));
        }
        selected.push(xtest);
    }
    if generic_selected {
        selected.push(crate::registry::generic_event_extension());
    }
    Ok(selected)
}

/// The Present pair declares exactly the GE version query and the five
/// Present minors, with no ordinary events or errors (C-101, C-103).
pub fn present_request_sets_complete(
    generic: &ExtensionDescriptor,
    present: &ExtensionDescriptor,
) -> bool {
    let mut generic_minors = generic.request_minors.clone();
    generic_minors.sort_unstable();
    let mut present_minors = present.request_minors.clone();
    present_minors.sort_unstable();
    generic.name == "Generic Event Extension"
        && generic_minors == [0]
        && generic.event_range == 0
        && generic.error_range == 0
        && present.name == "Present"
        && (present_minors == [0, 1, 2, 3, 4] || present_minors == [0, 1, 2, 3, 4, 5])
        && present.event_range == 0
        && present.error_range == 0
}
/// The pair's declared request sets, event ranges, and error ranges must be
/// exactly the contract's (C-72, C-77, C-84). A partial implementation, such
/// as one missing only `SetGCClipRegion`, never reaches service. XFIXES
/// reserves both protocol event codes, 0 and 1 (C-9, C-72).
pub fn request_sets_complete(xfixes: &ExtensionDescriptor, damage: &ExtensionDescriptor) -> bool {
    let mut xfixes_minors = xfixes.request_minors.clone();
    xfixes_minors.sort_unstable();
    let mut damage_minors = damage.request_minors.clone();
    damage_minors.sort_unstable();
    xfixes.name == "XFIXES"
        && xfixes_minors == [0, 2, 5, 10, 12, 13, 14, 15, 17, 18, 19, 20, 23]
        && xfixes.event_range == 2
        && xfixes.error_range == 1
        && damage.name == "DAMAGE"
        && damage_minors == [0, 1, 2, 3, 4]
        && damage.event_range == 1
        && damage.error_range == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{damage_extension, xfixes_extension};

    #[test]
    fn request_sets_complete__requires_both_xfixes_event_codes() {
        let damage = damage_extension();
        assert!(request_sets_complete(&xfixes_extension(), &damage));
        let mut undersized = xfixes_extension();
        undersized.event_range = 1;
        assert!(
            !request_sets_complete(&undersized, &damage),
            "a one-slot XFIXES range must not pass the profile contract"
        );
    }

    #[test]
    fn admit_profiles__refuses_unknown_bits_and_missing_dependencies() {
        assert_eq!(admit_profiles(0), Ok(0));
        assert_eq!(admit_profiles(PROFILE_CORE_MODERN), Ok(PROFILE_CORE_MODERN));
        assert_eq!(
            admit_profiles(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH),
            Ok(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH)
        );
        assert_eq!(
            admit_profiles(PROFILE_XWM_ICCCM_EWMH),
            Err(ProfileError::Unavailable("xwm_icccm_ewmh"))
        );
        assert_eq!(
            admit_profiles(1 << 31),
            Err(ProfileError::UnknownBits(1 << 31))
        );
        assert!(admit_profiles(PROFILE_RENDER_ARGB).is_ok());
        assert!(admit_profiles(PROFILE_PRESENT_SOFTWARE).is_ok());
        assert!(admit_profiles(PROFILE_RANDR_LOGICAL).is_ok());
        assert!(admit_profiles(PROFILE_SHM_FD).is_ok());
        assert!(admit_profiles(PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF).is_ok());
        assert!(admit_profiles(
            PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF | PROFILE_PRESENT_TIMELINE
        )
        .is_ok());
        assert_eq!(
            admit_profiles(PROFILE_DRI3_DMABUF),
            Err(ProfileError::Unavailable("dri3_dmabuf"))
        );
        assert_eq!(
            admit_profiles(PROFILE_PRESENT_TIMELINE),
            Err(ProfileError::Unavailable("present_timeline"))
        );
        assert_eq!(
            admit_profiles(PROFILE_PRESENT_SOFTWARE | PROFILE_PRESENT_TIMELINE),
            Err(ProfileError::Unavailable("present_timeline"))
        );
    }

    #[test]
    fn gpu_profiles__select_the_frozen_extension_tiers() {
        let dmabuf = profile_extensions(PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF)
            .expect("dmabuf descriptors must be complete");
        let dri3 = dmabuf
            .iter()
            .find(|descriptor| descriptor.name == "DRI3")
            .expect("DRI3 is selected");
        let present = dmabuf
            .iter()
            .find(|descriptor| descriptor.name == "Present")
            .expect("Present is selected");
        let sync = dmabuf
            .iter()
            .find(|descriptor| descriptor.name == "SYNC")
            .expect("SYNC is selected");
        assert_eq!((dri3.major_version, dri3.minor_version), (1, 2));
        assert_eq!(dri3.request_minors, (0..=8).collect::<Vec<u8>>());
        assert_eq!((present.major_version, present.minor_version), (1, 2));
        assert_eq!(present.request_minors, vec![0, 1, 2, 3, 4]);
        assert_eq!((sync.major_version, sync.minor_version), (3, 1));
        assert_eq!(sync.event_range, 2);
        assert_eq!(sync.error_range, 2);

        let timeline = profile_extensions(
            PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF | PROFILE_PRESENT_TIMELINE,
        )
        .expect("timeline descriptors must be complete");
        let dri3 = timeline
            .iter()
            .find(|descriptor| descriptor.name == "DRI3")
            .expect("DRI3 is selected");
        let present = timeline
            .iter()
            .find(|descriptor| descriptor.name == "Present")
            .expect("Present is selected");
        assert_eq!((dri3.major_version, dri3.minor_version), (1, 4));
        assert_eq!(dri3.request_minors, (0..=11).collect::<Vec<u8>>());
        assert_eq!((present.major_version, present.minor_version), (1, 4));
        assert_eq!(present.request_minors, vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn present_software__keeps_present_union_without_shape_or_render() {
        let extensions = profile_extensions(PROFILE_PRESENT_SOFTWARE)
            .expect("present_software descriptors must all be complete");
        let mut names: Vec<&str> = extensions
            .iter()
            .map(|descriptor| descriptor.name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["DAMAGE", "Generic Event Extension", "Present", "XFIXES"]
        );
    }

    #[test]
    fn combined_profiles__register_shared_names_once() {
        let extensions = profile_extensions(PROFILE_RENDER_ARGB | PROFILE_PRESENT_SOFTWARE)
            .expect("combined profile descriptors must be complete");
        let damage = extensions
            .iter()
            .filter(|descriptor| descriptor.name == "DAMAGE")
            .count();
        let xfixes = extensions
            .iter()
            .filter(|descriptor| descriptor.name == "XFIXES")
            .count();
        assert_eq!((damage, xfixes), (1, 1));
    }

    #[test]
    fn big_requests_extension__declares_one_complete_request() {
        let descriptor = crate::registry::big_requests_extension();
        assert_eq!(descriptor.name, "BIG-REQUESTS");
        assert_eq!(descriptor.major_version, 1);
        assert_eq!(descriptor.request_minors, vec![0]);
        assert!(descriptor.is_complete());
    }

    #[test]
    fn render_argb_extensions__stay_complete_and_exclude_full_render_only_requests() {
        let full_render = crate::registry::render_extension();
        assert!(full_render.request_minors.contains(&25));
        assert!(full_render.is_complete());

        let extensions = profile_extensions(PROFILE_RENDER_ARGB)
            .expect("render_argb descriptors must all be complete");
        let render = extensions
            .iter()
            .find(|descriptor| descriptor.name == "RENDER")
            .expect("render_argb includes RENDER");
        assert!(render.is_complete());
        assert_eq!(
            render.request_minors,
            vec![0, 1, 4, 5, 6, 7, 8, 10, 17, 19, 20, 22, 23, 24, 26, 27, 30, 33]
        );
        assert!(!render.request_minors.contains(&25));
        assert!(!render.request_minors.contains(&28));
        assert!(!render.request_minors.contains(&34));
    }
}
