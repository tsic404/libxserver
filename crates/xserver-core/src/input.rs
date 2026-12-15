//! Seat authority, X focus, grabs, and injected input (C-20 - C-23).
//!
//! The host supplies root-space coordinates, keycodes, and button transitions
//! under one seat authority.  The X tree, viewability, active grabs, and X
//! focus decide recipients; this module owns the seat state machine and the
//! 32-byte input event envelopes, while window hit-testing stays in `server`.

use std::collections::{BTreeSet, VecDeque};

use xserver_wire::ByteOrder;

/// Wire value of focus `None`.
pub const FOCUS_NONE: u32 = 0;
/// Wire value of focus `PointerRoot`.
pub const FOCUS_POINTER_ROOT: u32 = 1;

pub const REVERT_TO_NONE: u8 = 0;
pub const REVERT_TO_POINTER_ROOT: u8 = 1;
pub const REVERT_TO_PARENT: u8 = 2;

pub const BUTTON1_MASK: u16 = 1 << 8;
pub const BUTTON2_MASK: u16 = 1 << 9;
pub const BUTTON3_MASK: u16 = 1 << 10;
pub const BUTTON4_MASK: u16 = 1 << 11;
pub const BUTTON5_MASK: u16 = 1 << 12;

pub const KEY_PRESS_MASK: u32 = 1 << 0;
pub const KEY_RELEASE_MASK: u32 = 1 << 1;
pub const BUTTON_PRESS_MASK: u32 = 1 << 2;
pub const BUTTON_RELEASE_MASK: u32 = 1 << 3;
pub const ENTER_WINDOW_MASK: u32 = 1 << 4;
pub const LEAVE_WINDOW_MASK: u32 = 1 << 5;
pub const POINTER_MOTION_MASK: u32 = 1 << 6;
pub const FOCUS_CHANGE_MASK: u32 = 1 << 21;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusTarget {
    None,
    PointerRoot,
    Window(u32),
}

impl FocusTarget {
    pub fn from_wire(value: u32) -> Self {
        match value {
            FOCUS_NONE => Self::None,
            FOCUS_POINTER_ROOT => Self::PointerRoot,
            window => Self::Window(window),
        }
    }

    pub fn wire(self) -> u32 {
        match self {
            Self::None => FOCUS_NONE,
            Self::PointerRoot => FOCUS_POINTER_ROOT,
            Self::Window(window) => window,
        }
    }

    pub fn window(self) -> Option<u32> {
        match self {
            Self::Window(window) => Some(window),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevertTo {
    None,
    PointerRoot,
    Parent,
}

impl RevertTo {
    pub fn from_wire(value: u8) -> Option<Self> {
        match value {
            REVERT_TO_NONE => Some(Self::None),
            REVERT_TO_POINTER_ROOT => Some(Self::PointerRoot),
            REVERT_TO_PARENT => Some(Self::Parent),
            _ => None,
        }
    }

    pub fn wire(self) -> u8 {
        match self {
            Self::None => REVERT_TO_NONE,
            Self::PointerRoot => REVERT_TO_POINTER_ROOT,
            Self::Parent => REVERT_TO_PARENT,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PointerGrab {
    pub owner: u64,
    pub window: u32,
    pub owner_events: bool,
    pub event_mask: u16,
    /// Installed by a passive `GrabButton` and released when the last button
    /// goes up (X01).
    pub passive: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct KeyboardGrab {
    pub owner: u64,
    pub window: u32,
    pub owner_events: bool,
    /// Installed by a passive `GrabKey` and released when the last key goes up
    /// (X01).
    pub passive: bool,
}

/// One accepted host input record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRecord {
    Motion { x: i32, y: i32 },
    ButtonPress { button: u8, x: i32, y: i32 },
    ButtonRelease { button: u8, x: i32, y: i32 },
    KeyPress { keycode: u8, x: i32, y: i32 },
    KeyRelease { keycode: u8, x: i32, y: i32 },
}

/// Seat state shared by injection, dispatch, and request handling.
#[derive(Debug)]
pub struct Seat {
    /// The compositor currently grants seat authority.
    pub active: bool,
    /// A deactivation was accepted and commits on the next positive dispatch.
    pub cancel_pending: bool,
    /// An activation was accepted and commits on the next positive dispatch.
    pub activate_pending: bool,
    pub pointer_x: i32,
    pub pointer_y: i32,
    /// Controls committed as down, in X number order.
    pub buttons: BTreeSet<u8>,
    pub keys: BTreeSet<u8>,
    pub focus: FocusTarget,
    pub revert: RevertTo,
    pub pointer_grab: Option<PointerGrab>,
    pub keyboard_grab: Option<KeyboardGrab>,
    pub queue: VecDeque<InputRecord>,
    /// Root-to-leaf windows currently under the pointer.
    pub pointer_path: Vec<u32>,
    /// Host timeline forwarded to X event `time` fields.
    pub time_ms: u32,
}

impl Default for Seat {
    fn default() -> Self {
        Self {
            active: false,
            cancel_pending: false,
            activate_pending: false,
            pointer_x: 0,
            pointer_y: 0,
            buttons: BTreeSet::new(),
            keys: BTreeSet::new(),
            focus: FocusTarget::None,
            revert: RevertTo::None,
            pointer_grab: None,
            keyboard_grab: None,
            queue: VecDeque::new(),
            pointer_path: Vec::new(),
            time_ms: 0,
        }
    }
}

impl Seat {
    /// Button and modifier state for the `state` field of input events.
    pub fn state_mask(&self) -> u16 {
        let mut mask = 0u16;
        for button in &self.buttons {
            mask |= button_mask(*button);
        }
        for keycode in &self.keys {
            mask |= modifier_mask(*keycode);
        }
        mask
    }

    /// Wire value for `GetInputFocus`.  An inactive seat reports `None`
    /// without leaving state to restore (C-22).
    pub fn reported_focus(&self) -> (u32, u8) {
        if !self.active {
            return (FOCUS_NONE, REVERT_TO_NONE);
        }
        match self.focus {
            FocusTarget::None => (FOCUS_NONE, self.revert.wire()),
            FocusTarget::PointerRoot => (FOCUS_POINTER_ROOT, self.revert.wire()),
            FocusTarget::Window(window) => (window, self.revert.wire()),
        }
    }
}

/// Fixed modifier map for the declared injected keycode range.  Keys outside
/// this table still deliver KeyPress/KeyRelease but set no modifier bit.
pub fn modifier_mask(keycode: u8) -> u16 {
    match keycode {
        50 | 62 => 1 << 0,   // Shift
        66 => 1 << 1,        // Lock
        37 | 105 => 1 << 2,  // Control
        64 | 113 => 1 << 3,  // Mod1
        77 => 1 << 4,        // Mod2
        78 => 1 << 5,        // Mod3
        133 | 134 => 1 << 6, // Mod4
        79 => 1 << 7,        // Mod5
        _ => 0,
    }
}

/// The eight core modifier rows (C-179) as ascending keycodes from the fixed
/// C-89 map, zero padded.  Shift, Control and Mod4 each name two keys.
pub fn modifier_keycodes() -> [[u8; 2]; 8] {
    let mut rows = [[0u8; 2]; 8];
    for keycode in 8..=255u8 {
        let mask = modifier_mask(keycode);
        if mask == 0 {
            continue;
        }
        let row = &mut rows[mask.trailing_zeros() as usize];
        if row[0] == 0 {
            row[0] = keycode;
        } else if row[1] == 0 {
            row[1] = keycode;
        }
    }
    rows
}

pub fn button_mask(button: u8) -> u16 {
    match button {
        1 => BUTTON1_MASK,
        2 => BUTTON2_MASK,
        3 => BUTTON3_MASK,
        4 => BUTTON4_MASK,
        5 => BUTTON5_MASK,
        _ => 0,
    }
}

pub const NOTIFY_NORMAL: u8 = 0;
pub const NOTIFY_ANCESTOR: u8 = 0;
pub const NOTIFY_NONLINEAR: u8 = 3;
pub const NOTIFY_POINTER_ROOT: u8 = 5;

/// KeyPress, KeyRelease, ButtonPress, ButtonRelease, and MotionNotify share
/// one 32-byte layout (C-6).
pub fn key_button_motion_event(
    order: ByteOrder,
    kind: u8,
    detail: u8,
    sequence: u16,
    time: u32,
    root: u32,
    event: u32,
    child: u32,
    root_xy: (i16, i16),
    event_xy: (i16, i16),
    state: u16,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = kind;
    bytes[1] = detail;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(time));
    bytes[8..12].copy_from_slice(&order.put_u32(root));
    bytes[12..16].copy_from_slice(&order.put_u32(event));
    bytes[16..20].copy_from_slice(&order.put_u32(child));
    bytes[20..22].copy_from_slice(&order.put_u16(root_xy.0 as u16));
    bytes[22..24].copy_from_slice(&order.put_u16(root_xy.1 as u16));
    bytes[24..26].copy_from_slice(&order.put_u16(event_xy.0 as u16));
    bytes[26..28].copy_from_slice(&order.put_u16(event_xy.1 as u16));
    bytes[28..30].copy_from_slice(&order.put_u16(state));
    bytes[30] = 1;
    bytes
}

pub fn crossing_event(
    order: ByteOrder,
    kind: u8,
    detail: u8,
    sequence: u16,
    time: u32,
    root: u32,
    event: u32,
    child: u32,
    root_xy: (i16, i16),
    event_xy: (i16, i16),
    state: u16,
    mode: u8,
) -> [u8; 32] {
    let mut bytes = key_button_motion_event(
        order, kind, detail, sequence, time, root, event, child, root_xy, event_xy, state,
    );
    bytes[30] = mode;
    bytes[31] = 1;
    bytes
}

pub fn focus_event(
    order: ByteOrder,
    kind: u8,
    detail: u8,
    sequence: u16,
    event: u32,
    mode: u8,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = kind;
    bytes[1] = detail;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event));
    bytes[8] = mode;
    bytes
}
