//! Host-selected extension profiles (C-32, C-33).
//!
//! Build options decide what is linked; this table decides what a selection
//! enables.  The capability layer never advertises: a selection produces
//! complete descriptors that the protocol layer registers and discovers.

use crate::registry::ExtensionDescriptor;

/// `enabled_extensions` bit for XC-MISC 1.1 (C-32).
pub const ENABLED_XC_MISC: u32 = 0x1;

const KNOWN_BITS: u32 = ENABLED_XC_MISC;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileError {
    /// A bit outside the public selection set (C-32).
    UnknownBits(u32),
    /// A known selection this artifact was not built with, or whose required
    /// dependency is absent (C-33).
    Unavailable(&'static str),
}

/// Turn a version 2 `enabled_extensions` selection into the complete
/// implementations it enables.  `0` is core-only.  XC-MISC's wire requests and
/// its XID-grant authority belong to the next gate, so this artifact rejects
/// that selection instead of advertising an incomplete extension (C-33).
pub fn select(enabled: u32) -> Result<Vec<ExtensionDescriptor>, ProfileError> {
    if enabled & !KNOWN_BITS != 0 {
        return Err(ProfileError::UnknownBits(enabled & !KNOWN_BITS));
    }
    if enabled & ENABLED_XC_MISC != 0 {
        return Err(ProfileError::Unavailable("XC-MISC"));
    }
    Ok(Vec::new())
}
