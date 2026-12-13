//! Host-selected extension profiles (C-32, C-33, C-84).
//!
//! Build options decide what is linked; this table decides what a selection
//! enables.  The capability layer never advertises: a selection produces
//! complete descriptors that the protocol layer registers and discovers.

use crate::registry::ExtensionDescriptor;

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
        && present_minors == [0, 1, 2, 3, 4]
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
}
