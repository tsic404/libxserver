//! Predefined atoms and the instance-wide intern table (C-47).
//!
//! Atom IDs are server resources shared by every connection: predefined names
//! keep the X11 numbers and one interned name keeps one ID until the instance
//! ends.  Disconnecting a client therefore never renumbers an atom.

use std::collections::BTreeMap;

/// The predefined atom names in their frozen X11 order; index `n - 1` is the
/// atom with ID `n`.
const PREDEFINED: &[&str] = &[
    "PRIMARY",
    "SECONDARY",
    "ARC",
    "ATOM",
    "BITMAP",
    "CARDINAL",
    "COLORMAP",
    "CURSOR",
    "CUT_BUFFER0",
    "CUT_BUFFER1",
    "CUT_BUFFER2",
    "CUT_BUFFER3",
    "CUT_BUFFER4",
    "CUT_BUFFER5",
    "CUT_BUFFER6",
    "CUT_BUFFER7",
    "DRAWABLE",
    "FONT",
    "INTEGER",
    "PIXMAP",
    "POINT",
    "RECTANGLE",
    "RESOURCE_MANAGER",
    "RGB_COLOR_MAP",
    "RGB_BEST_MAP",
    "RGB_BLUE_MAP",
    "RGB_DEFAULT_MAP",
    "RGB_GRAY_MAP",
    "RGB_GREEN_MAP",
    "RGB_RED_MAP",
    "STRING",
    "VISUALID",
    "WINDOW",
    "WM_COMMAND",
    "WM_HINTS",
    "WM_CLIENT_MACHINE",
    "WM_ICON_NAME",
    "WM_ICON_SIZE",
    "WM_NAME",
    "WM_NORMAL_HINTS",
    "WM_SIZE_HINTS",
    "WM_ZOOM_HINTS",
    "MIN_SPACE",
    "NORM_SPACE",
    "MAX_SPACE",
    "END_SPACE",
    "SUPERSCRIPT_X",
    "SUPERSCRIPT_Y",
    "SUBSCRIPT_X",
    "SUBSCRIPT_Y",
    "UNDERLINE_POSITION",
    "UNDERLINE_THICKNESS",
    "STRIKEOUT_ASCENT",
    "STRIKEOUT_DESCENT",
    "ITALIC_ANGLE",
    "X_HEIGHT",
    "QUAD_WIDTH",
    "WEIGHT",
    "POINT_SIZE",
    "RESOLUTION",
    "COPYRIGHT",
    "NOTICE",
    "FONT_NAME",
    "FAMILY_NAME",
    "FULL_NAME",
    "CAP_HEIGHT",
    "WM_CLASS",
    "WM_TRANSIENT_FOR",
];

/// First ID handed to a name that is not predefined.
const FIRST_FREE_ATOM: u32 = PREDEFINED.len() as u32 + 1;

#[derive(Clone, Debug)]
pub(crate) struct Atoms {
    by_name: BTreeMap<Vec<u8>, u32>,
    by_id: BTreeMap<u32, Vec<u8>>,
    next: u32,
}

impl Atoms {
    pub(crate) fn new() -> Self {
        let mut by_name = BTreeMap::new();
        let mut by_id = BTreeMap::new();
        for (index, name) in PREDEFINED.iter().enumerate() {
            let id = index as u32 + 1;
            by_name.insert(name.as_bytes().to_vec(), id);
            by_id.insert(id, name.as_bytes().to_vec());
        }
        Self {
            by_name,
            by_id,
            next: FIRST_FREE_ATOM,
        }
    }

    /// Existing ID for an exact name, or `None` without creating it.
    pub(crate) fn id(&self, name: &[u8]) -> Option<u32> {
        self.by_name.get(name).copied()
    }

    /// Whether `atom` names a predefined or interned atom; zero never does.
    pub(crate) fn is_defined(&self, atom: u32) -> bool {
        self.by_id.contains_key(&atom)
    }

    /// The exact name bytes of a defined atom, without a terminator (C-142).
    pub(crate) fn name(&self, atom: u32) -> Option<&[u8]> {
        self.by_id.get(&atom).map(Vec::as_slice)
    }

    /// `InternAtom` lookup/creation. `Err(())` reports an exhausted atom table
    /// so the caller answers `BadAlloc` (C-47).
    pub(crate) fn intern(&mut self, name: &[u8], only_if_exists: bool) -> Result<u32, ()> {
        if let Some(atom) = self.id(name) {
            return Ok(atom);
        }
        if only_if_exists {
            return Ok(0);
        }
        let atom = self.next;
        self.next = self.next.checked_add(1).ok_or(())?;
        let owned = name.to_vec();
        self.by_name.insert(owned.clone(), atom);
        self.by_id.insert(atom, owned);
        Ok(atom)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn leave_one_atom_for_test(&mut self) {
        self.next = u32::MAX - 1;
    }

    /// Test-only control over how many fresh Atom IDs remain before the table
    /// reports exhaustion.  Existing names still resolve without consuming
    /// this room.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn set_atom_headroom_for_test(&mut self, headroom: u32) {
        self.next = u32::MAX.saturating_sub(headroom);
    }

    /// Intern all names as one transaction: every ID is reserved before the
    /// table changes, so an exhausted table leaves no partial atoms.
    pub(crate) fn intern_many_atomic(&mut self, names: &[&[u8]]) -> Result<Vec<u32>, ()> {
        let mut next = self.next;
        let mut ids = Vec::with_capacity(names.len());
        let mut additions = Vec::new();
        for name in names {
            if let Some(atom) = self.id(name) {
                ids.push(atom);
                continue;
            }
            let atom = next;
            next = next.checked_add(1).ok_or(())?;
            ids.push(atom);
            additions.push((name.to_vec(), atom));
        }
        self.next = next;
        for (name, atom) in additions {
            self.by_name.insert(name.clone(), atom);
            self.by_id.insert(atom, name);
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests;
