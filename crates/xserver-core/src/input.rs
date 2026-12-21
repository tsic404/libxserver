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
    pub event_mask: u32,
    /// Installed by a passive `GrabButton`.
    pub passive: bool,
    /// Installed by first normal delivery of a `ButtonPress`.
    pub implicit: bool,
    /// Wire `GrabMode`: 0 is synchronous, 1 asynchronous.
    pub pointer_mode: u8,
    pub keyboard_mode: u8,
    pub generation: u64,
    /// Activation time used by `AllowEvents` timestamp checks.
    pub grab_time: u64,
    /// Async thaw of this grab's pointer freeze; scoped to this grab.
    pub pointer_thawed: bool,
    pub keyboard_thawed: bool,
    /// Event whose delivery froze the pointer; `ReplayPointer` may only
    /// reprocess that event, never a queued record or an explicit grab.
    pub pointer_freeze_event: Option<InputRecord>,
    pub keyboard_freeze_event: Option<InputRecord>,
}

#[derive(Clone, Copy, Debug)]
pub struct KeyboardGrab {
    pub owner: u64,
    pub window: u32,
    pub owner_events: bool,
    pub passive: bool,
    pub pointer_mode: u8,
    pub keyboard_mode: u8,
    /// Passive key that activated this grab and ends it on release.
    pub trigger_key: Option<u8>,
    pub generation: u64,
    pub grab_time: u64,
    pub pointer_thawed: bool,
    pub keyboard_thawed: bool,
    /// Event whose delivery froze the device; `ReplayKeyboard` may only
    /// reprocess that event.
    pub keyboard_freeze_event: Option<InputRecord>,
}

/// One accepted host input record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRecord {
    Motion {
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    ButtonPress {
        button: u8,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    ButtonRelease {
        button: u8,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    KeyPress {
        keycode: u8,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    KeyRelease {
        keycode: u8,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    TrackedButtonPress {
        press_id: u64,
        button: u8,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    TrackedKeyPress {
        press_id: u64,
        keycode: u8,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    HostInputMotion {
        device: u16,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    HostInputButtonPress {
        device: u16,
        button: u8,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
        press_id: Option<u64>,
    },
    HostButtonRelease {
        device: u16,
        button: u8,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    HostInputKeyPress {
        device: u16,
        keycode: u8,
        time: u32,
        host_time_ms: u64,
        press_id: Option<u64>,
    },
    HostInputKeyRelease {
        device: u16,
        keycode: u8,
        time: u32,
        host_time_ms: u64,
    },
    HostInputScroll {
        device: u16,
        axis: u8,
        delta: i64,
        time: u32,
        host_time_ms: u64,
    },
    HostInputScrollButton {
        device: u16,
        button: u8,
        press: bool,
        time: u32,
        host_time_ms: u64,
    },
    HostInputTouch {
        device: u16,
        touchid: u32,
        kind: u8,
        x: i32,
        y: i32,
        time: u32,
        host_time_ms: u64,
    },
    HostInputSetGroup {
        group: u8,
        latch: bool,
        time: u32,
        host_time_ms: u64,
    },
}

impl InputRecord {
    pub fn is_pointer(self) -> bool {
        matches!(
            self,
            Self::Motion { .. }
                | Self::ButtonPress { .. }
                | Self::ButtonRelease { .. }
                | Self::TrackedButtonPress { .. }
                | Self::HostInputMotion { .. }
                | Self::HostInputButtonPress { .. }
                | Self::HostButtonRelease { .. }
                | Self::HostInputScroll { .. }
                | Self::HostInputScrollButton { .. }
        )
    }

    pub fn is_keyboard(self) -> bool {
        matches!(
            self,
            Self::KeyPress { .. }
                | Self::KeyRelease { .. }
                | Self::TrackedKeyPress { .. }
                | Self::HostInputKeyPress { .. }
                | Self::HostInputKeyRelease { .. }
                | Self::HostInputSetGroup { .. }
        )
    }

    pub fn press_id(self) -> Option<u64> {
        match self {
            Self::TrackedButtonPress { press_id, .. } | Self::TrackedKeyPress { press_id, .. } => {
                Some(press_id)
            }
            Self::HostInputButtonPress { press_id, .. }
            | Self::HostInputKeyPress { press_id, .. } => press_id,
            _ => None,
        }
    }

    pub fn time(self) -> u32 {
        match self {
            Self::Motion { time, .. }
            | Self::ButtonPress { time, .. }
            | Self::ButtonRelease { time, .. }
            | Self::KeyPress { time, .. }
            | Self::KeyRelease { time, .. }
            | Self::TrackedButtonPress { time, .. }
            | Self::TrackedKeyPress { time, .. }
            | Self::HostInputMotion { time, .. }
            | Self::HostInputButtonPress { time, .. }
            | Self::HostButtonRelease { time, .. }
            | Self::HostInputKeyPress { time, .. }
            | Self::HostInputKeyRelease { time, .. }
            | Self::HostInputScroll { time, .. }
            | Self::HostInputScrollButton { time, .. }
            | Self::HostInputTouch { time, .. }
            | Self::HostInputSetGroup { time, .. } => time,
        }
    }

    /// True host monotonic time carried by the record; `time` remains the
    /// original wire timestamp for events and replay.
    pub fn host_time_ms(self) -> u64 {
        match self {
            Self::Motion { host_time_ms, .. }
            | Self::ButtonPress { host_time_ms, .. }
            | Self::ButtonRelease { host_time_ms, .. }
            | Self::KeyPress { host_time_ms, .. }
            | Self::KeyRelease { host_time_ms, .. }
            | Self::TrackedButtonPress { host_time_ms, .. }
            | Self::TrackedKeyPress { host_time_ms, .. }
            | Self::HostInputMotion { host_time_ms, .. }
            | Self::HostInputButtonPress { host_time_ms, .. }
            | Self::HostButtonRelease { host_time_ms, .. }
            | Self::HostInputKeyPress { host_time_ms, .. }
            | Self::HostInputKeyRelease { host_time_ms, .. }
            | Self::HostInputScroll { host_time_ms, .. }
            | Self::HostInputScrollButton { host_time_ms, .. }
            | Self::HostInputTouch { host_time_ms, .. }
            | Self::HostInputSetGroup { host_time_ms, .. } => host_time_ms,
        }
    }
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
    /// Records dequeued while their device was frozen; they retain FIFO
    /// position per device and count toward the input quota.
    pub frozen: VecDeque<InputRecord>,
    /// Seat activation period; credentials bind the period they were issued in.
    pub period: u64,
    /// Device identity generation; validity is bound into press receipts.
    pub device_generation: u64,
    /// Monotonic grab generation; a new grab never reuses a generation.
    pub next_grab_gen: u64,
    /// One-event thaw granted by `SyncPointer` / `SyncKeyboard`.
    pub pointer_allow_one: bool,
    pub keyboard_allow_one: bool,
    /// Active XI2 grab freeze state and its per-lifetime async thaw.
    pub xi2_pointer_frozen: bool,
    pub xi2_keyboard_frozen: bool,
    pub xi2_pointer_thawed: bool,
    pub xi2_keyboard_thawed: bool,
    /// Root-to-leaf windows currently under the pointer.
    pub pointer_path: Vec<u32>,
    /// Host monotonic clock in milliseconds (C-X05-ABI); the wire timeline
    /// below carries its low 32 bits.
    pub host_time_ms: u64,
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
            frozen: VecDeque::new(),
            period: 0,
            device_generation: 1,
            next_grab_gen: 1,
            pointer_allow_one: false,
            keyboard_allow_one: false,
            xi2_pointer_frozen: false,
            xi2_keyboard_frozen: false,
            xi2_pointer_thawed: false,
            xi2_keyboard_thawed: false,
            pointer_path: Vec::new(),
            host_time_ms: 0,
            time_ms: 0,
        }
    }
}

impl Seat {
    /// Advance the true host clock without moving it backwards; the wire
    /// timeline follows the committed host time.
    pub(crate) fn set_host_time(&mut self, host_time_ms: u64) {
        self.host_time_ms = self.host_time_ms.max(host_time_ms);
        self.time_ms = self.host_time_ms as u32;
    }

    /// Resolve a wire `CARD32` timestamp to the nearest occurrence on the
    /// monotonic host clock. A wire time can be earlier than the last grab or
    /// cross a 32-bit wrap while the host clock keeps increasing.
    pub(crate) fn host_time_from_wire(&self, wire: u32) -> i128 {
        let current = i128::from(self.host_time_ms);
        let delta = wire.wrapping_sub(self.host_time_ms as u32) as i32;
        current + i128::from(delta)
    }

    /// Convert a wire timestamp into a stored host time, saturating below
    /// the host epoch.
    pub(crate) fn host_time_for_wire(&self, wire: u32) -> u64 {
        self.host_time_from_wire(wire).max(0) as u64
    }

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

    pub fn pointer_is_frozen(&self) -> bool {
        if self.pointer_allow_one {
            return false;
        }
        let pointer_frozen = self
            .pointer_grab
            .map(|grab| grab.pointer_mode == 0 && !grab.pointer_thawed)
            .unwrap_or(false);
        let keyboard_frozen = self
            .keyboard_grab
            .map(|grab| grab.pointer_mode == 0 && !grab.pointer_thawed)
            .unwrap_or(false);
        pointer_frozen || keyboard_frozen || (self.xi2_pointer_frozen && !self.xi2_pointer_thawed)
    }

    pub fn keyboard_is_frozen(&self) -> bool {
        if self.keyboard_allow_one {
            return false;
        }
        let pointer_frozen = self
            .pointer_grab
            .map(|grab| grab.keyboard_mode == 0 && !grab.keyboard_thawed)
            .unwrap_or(false);
        let keyboard_frozen = self
            .keyboard_grab
            .map(|grab| grab.keyboard_mode == 0 && !grab.keyboard_thawed)
            .unwrap_or(false);
        pointer_frozen || keyboard_frozen || (self.xi2_keyboard_frozen && !self.xi2_keyboard_thawed)
    }

    pub fn set_pointer_grab(&mut self, grab: Option<PointerGrab>) {
        self.pointer_grab = grab;
        self.pointer_allow_one = false;
    }

    pub fn set_keyboard_grab(&mut self, grab: Option<KeyboardGrab>) {
        self.keyboard_grab = grab;
        self.keyboard_allow_one = false;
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
