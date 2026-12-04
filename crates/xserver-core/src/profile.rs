//! Host-selected extension profiles (C-32, C-33).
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

const KNOWN_BITS: u32 = ENABLED_XC_MISC | ENABLED_SHAPE | ENABLED_RENDER;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileError {
    /// A bit outside the public selection set (C-32).
    UnknownBits(u32),
    /// A known selection this artifact was not built with, or whose required
    /// dependency is absent (C-33).
    Unavailable(&'static str),
}

/// Turn a version 2 `enabled_extensions` selection into the complete
/// implementations it enables.  `0` is core-only.
pub fn select(enabled: u32) -> Result<Vec<ExtensionDescriptor>, ProfileError> {
    select_with_linked(enabled, KNOWN_BITS)
}

/// The same selection against an explicit set of linked extension bits.
/// `select` passes every bit this artifact links; a build that omits an
/// implementation reports that selection as unavailable (C-33).
pub fn select_with_linked(
    enabled: u32,
    linked: u32,
) -> Result<Vec<ExtensionDescriptor>, ProfileError> {
    if enabled & !KNOWN_BITS != 0 {
        return Err(ProfileError::UnknownBits(enabled & !KNOWN_BITS));
    }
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
    Ok(selected)
}
