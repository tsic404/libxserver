//! XKEYBOARD 1.0 read subset: one static keyboard, committed state reads,
//! selected `StateNotify` delivery and the core keyboard identity (C-85-C-99).
//!
//! The keyboard identity is fixed: device 3 is the sole seat, its single group
//! is read-only, its symbols and real modifiers follow C-89-C-92, and
//! `GetDeviceInfo` reports that identity without button or feedback records
//! (C-170).  Write requests are outside the admitted set and therefore answer
//! `BadRequest` without touching the session.

use xserver_wire::generated::core::{
    ERROR_ACCESS, ERROR_ATOM, ERROR_LENGTH, ERROR_MATCH, ERROR_REQUEST, ERROR_VALUE,
};
use xserver_wire::generated::extension::{
    decode_get_controls_request, decode_get_indicator_state_request,
    decode_get_named_indicator_request, decode_get_state_request, decode_per_client_flags_request,
    decode_use_extension_request, encode_get_controls_reply, encode_get_indicator_state_reply,
    encode_get_named_indicator_reply, encode_get_state_reply, encode_per_client_flags_reply,
    encode_use_extension_reply, GetControlsReply, GetIndicatorStateReply, GetNamedIndicatorReply,
    GetStateReply, PerClientFlagsReply, UseExtensionReply,
};
use xserver_wire::{ByteOrder, Cursor, WireError};

use crate::host_input::HostInputKeymapData;
use crate::input::button_mask;
use crate::server::{ClientId, Server};

/// `UseCoreKbd` device selector (C-88).
const CORE_KEYBOARD: u16 = 0x0100;
/// Every reply and event names the fixed keyboard as device 3 (C-88).
pub(crate) const DEVICE_ID: u8 = 3;
/// The name `GetDeviceInfo` reports for the sole keyboard (C-170).
const KEYBOARD_NAME: &[u8] = b"libxserver keyboard";
/// Lowest and highest X keycode the static map describes (C-89).
pub(crate) const MIN_KEYCODE: u8 = 8;
pub(crate) const MAX_KEYCODE: u8 = 255;

/// The twelve admitted request minors (C-86).
const REQUEST_MINORS: [u8; 12] = [0, 1, 4, 6, 8, 10, 12, 13, 15, 17, 21, 24];

/// `MapPart` bits (C-92).
const MAP_KEY_TYPES: u16 = 1 << 0;
const MAP_KEY_SYMS: u16 = 1 << 1;
const MAP_MODIFIER_MAP: u16 = 1 << 2;
const MAP_EXPLICIT_COMPONENTS: u16 = 1 << 3;
const MAP_KEY_ACTIONS: u16 = 1 << 4;
const MAP_KEY_BEHAVIORS: u16 = 1 << 5;
const MAP_VIRTUAL_MODS: u16 = 1 << 6;
const MAP_VIRTUAL_MOD_MAP: u16 = 1 << 7;
const MAP_PARTS: u16 = 0xFF;

/// `StatePart` bits (C-94, C-99).
const STATE_MODIFIER_STATE: u16 = 1 << 0;
const STATE_MODIFIER_BASE: u16 = 1 << 1;
const STATE_COMPAT_STATE: u16 = 1 << 8;
const STATE_GRAB_MODS: u16 = 1 << 9;
const STATE_COMPAT_GRAB_MODS: u16 = 1 << 10;
const STATE_LOOKUP_MODS: u16 = 1 << 11;
const STATE_COMPAT_LOOKUP_MODS: u16 = 1 << 12;
const STATE_POINTER_BUTTONS: u16 = 1 << 13;
const STATE_PARTS: u16 = 0x3FFF;
const STATE_MODIFIER_LATCH: u16 = 1 << 2;
const STATE_MODIFIER_LOCK: u16 = 1 << 3;
const STATE_GROUP_STATE: u16 = 1 << 4;
const STATE_GROUP_LATCH: u16 = 1 << 6;
const STATE_GROUP_LOCK: u16 = 1 << 7;
/// Every modifier-bearing state field mirrors the depressed mask (C-94), so
/// one modifier change reports all of them as changed.
const CHANGED_MODIFIERS: u16 = STATE_MODIFIER_STATE
    | STATE_MODIFIER_BASE
    | STATE_COMPAT_STATE
    | STATE_GRAB_MODS
    | STATE_COMPAT_GRAB_MODS
    | STATE_LOOKUP_MODS
    | STATE_COMPAT_LOOKUP_MODS;

/// `EventType` bits (C-98).
const AFFECT_NEW_KEYBOARD: u16 = 1 << 0;
const AFFECT_MAP: u16 = 1 << 1;
const AFFECT_STATE: u16 = 1 << 2;
const AFFECT_CONTROLS: u16 = 1 << 3;
const AFFECT_INDICATOR_STATE: u16 = 1 << 4;
const AFFECT_INDICATOR_MAP: u16 = 1 << 5;
const AFFECT_NAMES: u16 = 1 << 6;
const AFFECT_COMPAT_MAP: u16 = 1 << 7;
const AFFECT_BELL: u16 = 1 << 8;
const AFFECT_ACTION_MESSAGE: u16 = 1 << 9;
const AFFECT_ACCESS_X: u16 = 1 << 10;
const AFFECT_EXTENSION_DEVICE: u16 = 1 << 11;
const AFFECT_EVENT_TYPES: u16 = 0x0FFF;

/// `NameDetail` bits (C-93).
const NAME_KEY_TYPE_NAMES: u32 = 1 << 6;
const NAME_KT_LEVEL_NAMES: u32 = 1 << 7;
const NAME_KEY_NAMES: u32 = 1 << 9;
const NAME_GROUP_NAMES: u32 = 1 << 12;
const NAME_DETAILS: u32 = 0x3FFF;
const AVAILABLE_NAMES: u32 =
    NAME_KEY_TYPE_NAMES | NAME_KT_LEVEL_NAMES | NAME_GROUP_NAMES | NAME_KEY_NAMES;

/// Level names per fixed type in C-92 order; each row matches that type's
/// `numLevels` (C-93).
const LEVEL_NAMES: [&[&[u8]]; 4] = [
    &[b"Any"],
    &[b"Base", b"Shift"],
    &[b"Base", b"Caps"],
    &[b"Base", b"Number"],
];

/// `PerClientFlag` bits (C-97).
const PCF_DETECTABLE_AUTOREPEAT: u32 = 1 << 0;
const PCF_DEFINED: u32 = 0x1F;
const PCF_SUPPORTED: u32 = PCF_DETECTABLE_AUTOREPEAT;
/// `BoolCtrl` bits (C-97).
const BOOL_CTRL_DEFINED: u32 = 0x1FFF;

/// `LedClass` values C-96 accepts or rejects.
const LED_CLASS_KBD_FEEDBACK: u16 = 0;
const LED_CLASS_LED_FEEDBACK: u16 = 4;
const LED_CLASS_DEFAULT: u16 = 0x0300;
const LED_ID_DEFAULT: u16 = 0x0000;
const LED_ID_DEFAULT_SPEC: u16 = 0x0400;

/// Per-connection XKB session (C-87, C-98).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct XkbClientState {
    /// A successful 1.0 exchange unlocked the other admitted requests.
    pub(crate) negotiated: bool,
    /// Selected `StateNotify` detail bits.
    pub(crate) state_details: u16,
    /// Selected `MapNotify` details; the fixed keyboard never emits it.
    pub(crate) map_details: u16,
    /// Selected `NamesNotify` detail bits.
    pub(crate) names_details: u32,
    pub(crate) detectable_autorepeat: bool,
}

/// The committed modifier, button and group state C-94 reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct XkbSnapshot {
    pub(crate) mods: u8,
    pub(crate) buttons: u16,
    pub(crate) group: u8,
    pub(crate) latched_group: u8,
    pub(crate) locked_group: u8,
    pub(crate) latched_mods: u8,
    pub(crate) locked_mods: u8,
}

/// One canonical key type in wire order (C-92).
struct KeyType {
    mods_mask: u8,
    num_levels: u8,
    entries: &'static [KeyTypeEntry],
    /// Preserved modifiers per map entry, when the canonical type has any.
    preserve: Option<&'static [(u8, u8, u16)]>,
}

/// `KB_KTMAPENTRY`: active flag, required modifiers, resulting level and the
/// real component of the required mask.
struct KeyTypeEntry {
    active: u8,
    mods_mask: u8,
    level: u8,
    real_mods: u8,
}

const SHIFT: u8 = 1 << 0;
const LOCK: u8 = 1 << 1;
const MOD2: u8 = 1 << 4;

/// Types 0-3 are `ONE_LEVEL`, `TWO_LEVEL`, `ALPHABETIC` and `KEYPAD`, with the
/// canonical entries: `ALPHABETIC` maps Shift to level two and preserves Lock
/// on its Lock entry so caps capitalizes level one, and `KEYPAD` uses the Mod2
/// real modifier its NumLock key is bound to in C-89 because the static model
/// has no virtual modifiers.
static KEY_TYPES: [KeyType; 4] = [
    KeyType {
        mods_mask: 0,
        num_levels: 1,
        entries: &[],
        preserve: None,
    },
    KeyType {
        mods_mask: SHIFT,
        num_levels: 2,
        entries: &[KeyTypeEntry {
            active: 1,
            mods_mask: SHIFT,
            level: 1,
            real_mods: SHIFT,
        }],
        preserve: None,
    },
    KeyType {
        mods_mask: SHIFT | LOCK,
        num_levels: 2,
        entries: &[
            KeyTypeEntry {
                active: 1,
                mods_mask: SHIFT,
                level: 1,
                real_mods: SHIFT,
            },
            KeyTypeEntry {
                active: 1,
                mods_mask: LOCK,
                level: 0,
                real_mods: LOCK,
            },
        ],
        preserve: Some(&[(0, 0, 0), (LOCK, LOCK, 0)]),
    },
    KeyType {
        mods_mask: SHIFT | MOD2,
        num_levels: 2,
        entries: &[
            KeyTypeEntry {
                active: 1,
                mods_mask: SHIFT,
                level: 1,
                real_mods: SHIFT,
            },
            KeyTypeEntry {
                active: 1,
                mods_mask: MOD2,
                level: 1,
                real_mods: MOD2,
            },
        ],
        preserve: None,
    },
];

const ONE_LEVEL: u8 = 0;
const TWO_LEVEL: u8 = 1;
const ALPHABETIC: u8 = 2;

const KEY_ESCAPE: u32 = 0xFF1B;
const KEY_BACKSPACE: u32 = 0xFF08;
const KEY_TAB: u32 = 0xFF09;
const KEY_RETURN: u32 = 0xFF0D;
const KEY_SPACE: u32 = 0x0020;
const KEY_SHIFT_L: u32 = 0xFFE1;
const KEY_SHIFT_R: u32 = 0xFFE2;
const KEY_CAPS_LOCK: u32 = 0xFFE5;
const KEY_CONTROL_L: u32 = 0xFFE3;
const KEY_CONTROL_R: u32 = 0xFFE4;
const KEY_ALT_L: u32 = 0xFFE9;
const KEY_ALT_R: u32 = 0xFFEA;
const KEY_NUM_LOCK: u32 = 0xFF7F;
const KEY_SCROLL_LOCK: u32 = 0xFF14;
const KEY_SUPER_L: u32 = 0xFFEB;
const KEY_SUPER_R: u32 = 0xFFEC;
const KEY_KP_HOME: u32 = 0xFF95;

/// Symbols and type for one mapped key (C-90, C-91).
pub(crate) fn key_symbols(keycode: u8) -> Option<(&'static [u32], u8)> {
    const QWERTY: [u32; 10] = [
        b'q' as u32,
        b'w' as u32,
        b'e' as u32,
        b'r' as u32,
        b't' as u32,
        b'y' as u32,
        b'u' as u32,
        b'i' as u32,
        b'o' as u32,
        b'p' as u32,
    ];
    const HOME: [u32; 9] = [
        b'a' as u32,
        b's' as u32,
        b'd' as u32,
        b'f' as u32,
        b'g' as u32,
        b'h' as u32,
        b'j' as u32,
        b'k' as u32,
        b'l' as u32,
    ];
    const BOTTOM: [u32; 7] = [
        b'z' as u32,
        b'x' as u32,
        b'c' as u32,
        b'v' as u32,
        b'b' as u32,
        b'n' as u32,
        b'm' as u32,
    ];
    const DIGITS: [u32; 10] = [
        b'1' as u32,
        b'2' as u32,
        b'3' as u32,
        b'4' as u32,
        b'5' as u32,
        b'6' as u32,
        b'7' as u32,
        b'8' as u32,
        b'9' as u32,
        b'0' as u32,
    ];
    const SHIFTED_DIGITS: [u32; 10] = [
        b'!' as u32,
        b'@' as u32,
        b'#' as u32,
        b'$' as u32,
        b'%' as u32,
        b'^' as u32,
        b'&' as u32,
        b'*' as u32,
        b'(' as u32,
        b')' as u32,
    ];
    /// `A` lies 0x20 below `a` in the Latin-1 keysym range.
    const UPPER_OFFSET: u32 = 0x20;

    static ALPHA_QWERTY: [[u32; 2]; 10] = [
        [QWERTY[0], QWERTY[0] - UPPER_OFFSET],
        [QWERTY[1], QWERTY[1] - UPPER_OFFSET],
        [QWERTY[2], QWERTY[2] - UPPER_OFFSET],
        [QWERTY[3], QWERTY[3] - UPPER_OFFSET],
        [QWERTY[4], QWERTY[4] - UPPER_OFFSET],
        [QWERTY[5], QWERTY[5] - UPPER_OFFSET],
        [QWERTY[6], QWERTY[6] - UPPER_OFFSET],
        [QWERTY[7], QWERTY[7] - UPPER_OFFSET],
        [QWERTY[8], QWERTY[8] - UPPER_OFFSET],
        [QWERTY[9], QWERTY[9] - UPPER_OFFSET],
    ];
    static ALPHA_HOME: [[u32; 2]; 9] = [
        [HOME[0], HOME[0] - UPPER_OFFSET],
        [HOME[1], HOME[1] - UPPER_OFFSET],
        [HOME[2], HOME[2] - UPPER_OFFSET],
        [HOME[3], HOME[3] - UPPER_OFFSET],
        [HOME[4], HOME[4] - UPPER_OFFSET],
        [HOME[5], HOME[5] - UPPER_OFFSET],
        [HOME[6], HOME[6] - UPPER_OFFSET],
        [HOME[7], HOME[7] - UPPER_OFFSET],
        [HOME[8], HOME[8] - UPPER_OFFSET],
    ];
    static ALPHA_BOTTOM: [[u32; 2]; 7] = [
        [BOTTOM[0], BOTTOM[0] - UPPER_OFFSET],
        [BOTTOM[1], BOTTOM[1] - UPPER_OFFSET],
        [BOTTOM[2], BOTTOM[2] - UPPER_OFFSET],
        [BOTTOM[3], BOTTOM[3] - UPPER_OFFSET],
        [BOTTOM[4], BOTTOM[4] - UPPER_OFFSET],
        [BOTTOM[5], BOTTOM[5] - UPPER_OFFSET],
        [BOTTOM[6], BOTTOM[6] - UPPER_OFFSET],
    ];
    static DIGIT_ROWS: [[u32; 2]; 10] = [
        [DIGITS[0], SHIFTED_DIGITS[0]],
        [DIGITS[1], SHIFTED_DIGITS[1]],
        [DIGITS[2], SHIFTED_DIGITS[2]],
        [DIGITS[3], SHIFTED_DIGITS[3]],
        [DIGITS[4], SHIFTED_DIGITS[4]],
        [DIGITS[5], SHIFTED_DIGITS[5]],
        [DIGITS[6], SHIFTED_DIGITS[6]],
        [DIGITS[7], SHIFTED_DIGITS[7]],
        [DIGITS[8], SHIFTED_DIGITS[8]],
        [DIGITS[9], SHIFTED_DIGITS[9]],
    ];
    static ONE_LEVEL_KEYS: [[u32; 1]; 17] = [
        [KEY_ESCAPE],
        [KEY_BACKSPACE],
        [KEY_TAB],
        [KEY_RETURN],
        [KEY_SPACE],
        [KEY_SHIFT_L],
        [KEY_SHIFT_R],
        [KEY_CAPS_LOCK],
        [KEY_CONTROL_L],
        [KEY_CONTROL_R],
        [KEY_ALT_L],
        [KEY_ALT_R],
        [KEY_NUM_LOCK],
        [KEY_SCROLL_LOCK],
        [KEY_SUPER_L],
        [KEY_SUPER_R],
        [KEY_KP_HOME],
    ];

    match keycode {
        24..=33 => Some((&ALPHA_QWERTY[(keycode - 24) as usize][..], ALPHABETIC)),
        38..=46 => Some((&ALPHA_HOME[(keycode - 38) as usize][..], ALPHABETIC)),
        52..=58 => Some((&ALPHA_BOTTOM[(keycode - 52) as usize][..], ALPHABETIC)),
        10..=19 => Some((&DIGIT_ROWS[(keycode - 10) as usize][..], TWO_LEVEL)),
        9 => Some((&ONE_LEVEL_KEYS[0][..], ONE_LEVEL)),
        22 => Some((&ONE_LEVEL_KEYS[1][..], ONE_LEVEL)),
        23 => Some((&ONE_LEVEL_KEYS[2][..], ONE_LEVEL)),
        36 => Some((&ONE_LEVEL_KEYS[3][..], ONE_LEVEL)),
        65 => Some((&ONE_LEVEL_KEYS[4][..], ONE_LEVEL)),
        50 => Some((&ONE_LEVEL_KEYS[5][..], ONE_LEVEL)),
        62 => Some((&ONE_LEVEL_KEYS[6][..], ONE_LEVEL)),
        66 => Some((&ONE_LEVEL_KEYS[7][..], ONE_LEVEL)),
        37 => Some((&ONE_LEVEL_KEYS[8][..], ONE_LEVEL)),
        105 => Some((&ONE_LEVEL_KEYS[9][..], ONE_LEVEL)),
        64 => Some((&ONE_LEVEL_KEYS[10][..], ONE_LEVEL)),
        113 => Some((&ONE_LEVEL_KEYS[11][..], ONE_LEVEL)),
        77 => Some((&ONE_LEVEL_KEYS[12][..], ONE_LEVEL)),
        78 => Some((&ONE_LEVEL_KEYS[13][..], ONE_LEVEL)),
        133 => Some((&ONE_LEVEL_KEYS[14][..], ONE_LEVEL)),
        134 => Some((&ONE_LEVEL_KEYS[15][..], ONE_LEVEL)),
        79 => Some((&ONE_LEVEL_KEYS[16][..], ONE_LEVEL)),
        _ => None,
    }
}

/// The two core levels for `keycode` (C-180): C-90-C-91 symbols in level
/// order.  A key without symbols, or a type with fewer levels, reports
/// `NoSymbol` in the absent slots.
pub(crate) fn core_keysyms(keycode: u8) -> [u32; 2] {
    let mut levels = [0u32; 2];
    if let Some((symbols, _)) = key_symbols(keycode) {
        for (slot, symbol) in levels.iter_mut().zip(symbols) {
            *slot = *symbol;
        }
    }
    levels
}

impl Server {
    fn xkb_error_code(&self) -> u8 {
        self.registry
            .find_name(b"XKEYBOARD")
            .and_then(|extension| extension.error_base)
            .unwrap_or(128)
    }

    fn bad_device(&mut self, id: ClientId, sequence: u16, spec: u16, opcode: u8, minor: u16) {
        let code = self.xkb_error_code();
        self.send_error(id, code, sequence, spec as u32, opcode, minor);
    }

    /// Admit the two selectors that name the sole keyboard (C-88).
    fn accept_xkb_device(
        &mut self,
        id: ClientId,
        sequence: u16,
        spec: u16,
        opcode: u8,
        minor: u16,
    ) -> bool {
        if spec == CORE_KEYBOARD || spec == DEVICE_ID as u16 {
            return true;
        }
        self.bad_device(id, sequence, spec, opcode, minor);
        false
    }

    pub(crate) fn xkb_snapshot(&self) -> XkbSnapshot {
        let mut mods = 0u8;
        for keycode in &self.host.seat.keys {
            mods |= self.host_input_modifier_mask(*keycode) as u8;
        }
        let mut buttons = 0u16;
        for button in &self.host.seat.buttons {
            buttons |= button_mask(*button);
        }
        let (group, latched_group, locked_group) = if self.host_input_enabled() {
            let groups = u16::from(self.host_input.keymap.num_groups.max(1));
            let effective = (u16::from(self.host_input.locked_group)
                + u16::from(self.host_input.latched_group))
                % groups;
            (
                effective as u8,
                self.host_input.latched_group,
                self.host_input.locked_group,
            )
        } else {
            (0, 0, 0)
        };
        XkbSnapshot {
            mods,
            buttons,
            group,
            latched_group,
            locked_group,
            latched_mods: 0,
            locked_mods: 0,
        }
    }

    /// Emit one `StateNotify` to every selection that watches a changed field
    /// (C-99).  The snapshot is seat state, not a recipient's core events.
    pub(crate) fn xkb_notify_state(&mut self, previous: XkbSnapshot, event_type: u8, keycode: u8) {
        let current = self.xkb_snapshot();
        let mut changed = 0u16;
        if current.mods != previous.mods {
            changed |= CHANGED_MODIFIERS;
        }
        if current.buttons != previous.buttons {
            changed |= STATE_POINTER_BUTTONS;
        }
        if current.latched_mods != previous.latched_mods {
            changed |= STATE_MODIFIER_LATCH;
        }
        if current.locked_mods != previous.locked_mods {
            changed |= STATE_MODIFIER_LOCK;
        }
        if current.group != previous.group {
            changed |= STATE_GROUP_STATE;
        }
        if current.latched_group != previous.latched_group {
            changed |= STATE_GROUP_LATCH;
        }
        if current.locked_group != previous.locked_group {
            changed |= STATE_GROUP_LOCK;
        }
        if changed == 0 {
            return;
        }
        let Some(event_base) = self
            .registry
            .find_name(b"XKEYBOARD")
            .and_then(|extension| extension.event_base)
        else {
            return;
        };
        let targets: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| client.xkb.state_details & changed != 0)
            .map(|(id, _)| *id)
            .collect();

        let time = self.host.seat.time_ms;
        for target in targets {
            self.send_event(target, None, |order, sequence| {
                state_notify(
                    order, sequence, event_base, time, &current, changed, keycode, event_type,
                )
            });
        }
    }

    pub(crate) fn handle_xkb(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        // Minor 5 exists only while the combined `xkb` + `xtest` profile is
        // selected and its descriptor declares it (C-186).
        let latch_lock_state = minor == 5 && self.xkb_offers_latch_lock_state();
        if !latch_lock_state
            && !REQUEST_MINORS
                .iter()
                .any(|value| u16::from(*value) == minor)
        {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
            return;
        }
        let negotiated = self
            .clients
            .get(&id)
            .map(|client| client.xkb.negotiated)
            .unwrap_or(false);
        if minor != 0 && !negotiated {
            self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, minor);
            return;
        }
        match minor {
            0 => self.xkb_use_extension(id, order, sequence, opcode, minor, frame),
            1 => self.xkb_select_events(id, order, sequence, opcode, minor, frame),
            4 => self.xkb_get_state(id, order, sequence, opcode, minor, frame),
            6 => self.xkb_get_controls(id, order, sequence, opcode, minor, frame),
            8 => self.xkb_get_map(id, order, sequence, opcode, minor, frame),
            10 => self.xkb_get_compat_map(id, order, sequence, opcode, minor, frame),
            12 => self.xkb_get_indicator_state(id, order, sequence, opcode, minor, frame),
            13 => self.xkb_get_indicator_map(id, order, sequence, opcode, minor, frame),
            15 => self.xkb_get_named_indicator(id, order, sequence, opcode, minor, frame),
            17 => self.xkb_get_names(id, order, sequence, opcode, minor, frame),
            24 => self.xkb_get_device_info(id, order, sequence, opcode, minor, frame),
            5 => self.xkb_latch_lock_state(id, order, sequence, opcode, minor, frame),
            _ => self.xkb_per_client_flags(id, order, sequence, opcode, minor, frame),
        }
    }

    /// Only the combined `xkb` + `xtest` selection declares minor 5 (C-186).
    fn xkb_offers_latch_lock_state(&self) -> bool {
        self.registry
            .find_name(b"XKEYBOARD")
            .map(|extension| extension.descriptor.request_minors.contains(&5))
            .unwrap_or(false)
    }

    /// `LatchLockState` (C-186): a void no-op for the fixed group 0.  The
    /// profile admits it so XTEST tooling can satisfy its group lock; any
    /// operand outside that one form is rejected without touching the map.
    fn xkb_latch_lock_state(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        if frame.len() != 16 {
            self.send_error(
                id,
                ERROR_LENGTH,
                sequence,
                order.u16([frame[2], frame[3]]) as u32,
                opcode,
                minor,
            );
            return;
        }
        let device = order.u16([frame[4], frame[5]]);
        if !self.accept_xkb_device(id, sequence, device, opcode, minor) {
            return;
        }
        // `modLocks` and `groupLatch` name disabled changes, so their bytes
        // are ignored.
        let affect_mod_locks = frame[6];
        let lock_group = frame[8];
        let group_lock = frame[9];
        let affect_mod_latches = frame[10];
        let latch_group = frame[13];
        if self.host_input_enabled() {
            let noop = affect_mod_locks == 0
                && affect_mod_latches == 0
                && lock_group == 0
                && latch_group == 0;
            if noop {
                return;
            }
            let fixed_group = lock_group == 1
                && group_lock == 0
                && affect_mod_locks == 0
                && affect_mod_latches == 0
                && latch_group == 0;
            let already_zero =
                self.host_input.locked_group == 0 && self.host_input.latched_group == 0;
            if fixed_group && already_zero {
                return;
            }
            self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, minor);
            return;
        }
        let offending = if lock_group != 1 {
            Some(u32::from(lock_group))
        } else if group_lock != 0 {
            Some(u32::from(group_lock))
        } else if affect_mod_locks != 0 {
            Some(u32::from(affect_mod_locks))
        } else if affect_mod_latches != 0 {
            Some(u32::from(affect_mod_latches))
        } else if latch_group != 0 {
            Some(u32::from(latch_group))
        } else {
            None
        };
        if let Some(value) = offending {
            self.send_error(id, ERROR_VALUE, sequence, value, opcode, minor);
        }
    }

    fn xkb_use_extension(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_use_extension_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        // Only a 1.x exchange succeeds; a failed one leaves the session as it
        // was, and repeating a successful one does not reset it (C-87).
        let supported = request.wantedMajor == 1;
        if supported {
            if let Some(client) = self.clients.get_mut(&id) {
                client.xkb.negotiated = true;
            }
        }
        let reply = UseExtensionReply {
            supported: u8::from(supported),
            serverMajor: 1,
            serverMinor: 0,
        };
        match encode_use_extension_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn xkb_get_state(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_state_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, request.deviceSpec, opcode, minor) {
            return;
        }
        let snapshot = self.xkb_snapshot();
        let reply = GetStateReply {
            deviceID: DEVICE_ID,
            mods: snapshot.mods,
            baseMods: snapshot.mods,
            latchedMods: snapshot.latched_mods,
            lockedMods: snapshot.locked_mods,
            group: snapshot.group,
            lockedGroup: snapshot.locked_group,
            baseGroup: 0,
            latchedGroup: i16::from(snapshot.latched_group),
            compatState: snapshot.mods,
            grabMods: snapshot.mods,
            compatGrabMods: snapshot.mods,
            lookupMods: snapshot.mods,
            compatLookupMods: snapshot.mods,
            ptrBtnState: snapshot.buttons,
        };
        match encode_get_state_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn xkb_get_controls(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_controls_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, request.deviceSpec, opcode, minor) {
            return;
        }
        // One group, wrap into range, no enabled control and no repeating key
        // (C-95).  `mouseKeysDfltBtn` is the one non-zero default.
        let reply = GetControlsReply {
            deviceID: DEVICE_ID,
            mouseKeysDfltBtn: 1,
            numGroups: if self.host_input_enabled() {
                self.host_input.keymap.num_groups
            } else {
                1
            },
            groupsWrap: 0,
            perKeyRepeat: vec![0; 32],
            ..GetControlsReply::default()
        };
        match encode_get_controls_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn xkb_get_indicator_state(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_indicator_state_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, request.deviceSpec, opcode, minor) {
            return;
        }
        let reply = GetIndicatorStateReply {
            deviceID: DEVICE_ID,
            state: 0,
        };
        match encode_get_indicator_state_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn xkb_get_named_indicator(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_named_indicator_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, request.deviceSpec, opcode, minor) {
            return;
        }
        match request.ledClass {
            LED_CLASS_LED_FEEDBACK => {
                // The keyboard LED feedback has no indicators (C-96).
                self.send_error(
                    id,
                    ERROR_MATCH,
                    sequence,
                    request.ledClass as u32,
                    opcode,
                    minor,
                );
                return;
            }
            LED_CLASS_KBD_FEEDBACK | LED_CLASS_DEFAULT => {}
            other => {
                self.send_error(id, ERROR_VALUE, sequence, other as u32, opcode, minor);
                return;
            }
        }
        if request.ledID != LED_ID_DEFAULT && request.ledID != LED_ID_DEFAULT_SPEC {
            self.send_error(
                id,
                ERROR_MATCH,
                sequence,
                request.ledID as u32,
                opcode,
                minor,
            );
            return;
        }
        if request.indicator == 0 || !self.atoms.is_defined(request.indicator) {
            self.send_error(id, ERROR_ATOM, sequence, request.indicator, opcode, minor);
            return;
        }
        // A valid name reports an absent indicator without claiming host LEDs.
        let reply = GetNamedIndicatorReply {
            deviceID: DEVICE_ID,
            indicator: request.indicator,
            found: 0,
            on: 0,
            realIndicator: 0,
            ndx: 0xFF,
            supported: 1,
            ..GetNamedIndicatorReply::default()
        };
        match encode_get_named_indicator_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    /// Report the C-88 identity for the sole keyboard (C-170): `GetDeviceInfo`
    /// is admitted only with an empty feature mask and returns no button
    /// actions or feedback records.
    fn xkb_get_device_info(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_device_info_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_xkb_request_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, request.device_spec, opcode, minor) {
            return;
        }
        // Any feature mask asks for records this identity read does not carry,
        // so it stays out with the offending mask (C-170).
        if request.wanted != 0 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                u32::from(request.wanted),
                opcode,
                minor,
            );
            return;
        }
        if request.all_buttons > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                u32::from(request.all_buttons),
                opcode,
                minor,
            );
            return;
        }
        // present, supported, unsupported, nDeviceLedFBs, the returned button
        // fields, totalBtns, hasOwnState, the default feedback IDs and devType
        // stay zero: the keyboard has no buttons or LED feedback (C-170).
        let mut out = reply_prefix(order, DEVICE_ID, sequence, 34);
        out[16] = request.first_button;
        out[17] = request.n_buttons;
        out[32..34].copy_from_slice(&order.put_u16(KEYBOARD_NAME.len() as u16));
        out.extend_from_slice(KEYBOARD_NAME);
        pad_to_4(&mut out);
        finish_reply(&mut out, order);
        self.queue(id, out);
    }

    fn xkb_per_client_flags(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_per_client_flags_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, request.deviceSpec, opcode, minor) {
            return;
        }
        if request.change & !PCF_DEFINED != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.change, opcode, minor);
            return;
        }
        if request.value & !PCF_DEFINED != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.value, opcode, minor);
            return;
        }
        if request.value & !request.change != 0 {
            self.send_error(id, ERROR_MATCH, sequence, request.value, opcode, minor);
            return;
        }
        for mask in [
            request.ctrlsToChange,
            request.autoCtrls,
            request.autoCtrlsValues,
        ] {
            if mask & !BOOL_CTRL_DEFINED != 0 {
                self.send_error(id, ERROR_VALUE, sequence, mask, opcode, minor);
                return;
            }
        }
        if request.autoCtrls & !request.ctrlsToChange != 0 {
            self.send_error(id, ERROR_MATCH, sequence, request.autoCtrls, opcode, minor);
            return;
        }
        if request.autoCtrlsValues & !request.autoCtrls != 0 {
            self.send_error(
                id,
                ERROR_MATCH,
                sequence,
                request.autoCtrlsValues,
                opcode,
                minor,
            );
            return;
        }
        // Only DetectableAutoRepeat exists; the other defined flags stay clear
        // and the automatic-control fields never take effect (C-97).
        let current = self
            .clients
            .get(&id)
            .map(|client| client.xkb.detectable_autorepeat)
            .unwrap_or(false);
        let next = if request.change & PCF_DETECTABLE_AUTOREPEAT != 0 {
            request.value & PCF_DETECTABLE_AUTOREPEAT != 0
        } else {
            current
        };
        if let Some(client) = self.clients.get_mut(&id) {
            client.xkb.detectable_autorepeat = next;
        }
        let reply = PerClientFlagsReply {
            deviceID: DEVICE_ID,
            supported: PCF_SUPPORTED,
            value: u32::from(next) * PCF_DETECTABLE_AUTOREPEAT,
            autoCtrls: 0,
            autoCtrlsValues: 0,
        };
        match encode_per_client_flags_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }
}

/// The 32-byte `StateNotify` record (C-99).  `eventType` and `keycode` carry
/// the core cause, or both zero for a seat cancellation.
#[allow(clippy::too_many_arguments)]
fn state_notify(
    order: ByteOrder,
    sequence: u16,
    event_base: u8,
    time: u32,
    snapshot: &XkbSnapshot,
    changed: u16,
    keycode: u8,
    event_type: u8,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = event_base;
    bytes[1] = 2;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(time));
    bytes[8] = DEVICE_ID;
    bytes[9] = snapshot.mods;
    bytes[10] = snapshot.mods;
    bytes[11] = snapshot.latched_mods;
    bytes[12] = snapshot.locked_mods;
    bytes[13] = snapshot.group;
    bytes[14..16].copy_from_slice(&order.put_u16(0));
    bytes[16..18].copy_from_slice(&order.put_u16(u16::from(snapshot.latched_group)));
    bytes[18] = snapshot.locked_group;
    bytes[19] = snapshot.mods;
    bytes[20] = snapshot.mods;
    bytes[21] = snapshot.mods;
    bytes[22] = snapshot.mods;
    bytes[23] = snapshot.mods;
    bytes[24..26].copy_from_slice(&order.put_u16(snapshot.buttons));
    bytes[26..28].copy_from_slice(&order.put_u16(changed));
    bytes[28] = keycode;
    bytes[29] = event_type;
    // requestMajor (30) and requestMinor (31) are zero for host actions.
    bytes
}

/// Start one hand-encoded reply with `header` fixed bytes; the caller appends
/// the payload and patches the extra-unit count with `finish_reply`.
fn reply_prefix(order: ByteOrder, data: u8, sequence: u16, header: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; header.max(32)];
    bytes[0] = 1;
    bytes[1] = data;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes
}

fn finish_reply(bytes: &mut [u8], order: ByteOrder) {
    let extra = ((bytes.len() - 32) / 4) as u32;
    bytes[4..8].copy_from_slice(&order.put_u32(extra));
}

fn push_u8(bytes: &mut Vec<u8>, value: u8) {
    bytes.push(value);
}

fn push_u16(bytes: &mut Vec<u8>, order: ByteOrder, value: u16) {
    bytes.extend_from_slice(&order.put_u16(value));
}

fn push_u32(bytes: &mut Vec<u8>, order: ByteOrder, value: u32) {
    bytes.extend_from_slice(&order.put_u32(value));
}

fn pad_to_4(bytes: &mut Vec<u8>) {
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
}

/// A keyboard request that failed after its frame decoded.
enum XkbRequestError {
    Wire(WireError),
    Value(u32),
    Match(u32),
}

impl From<WireError> for XkbRequestError {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

/// One `GetMap` request (C-92).
struct GetMapRequest {
    device_spec: u16,
    full: u16,
    partial: u16,
    first_type: u8,
    n_types: u8,
    first_key_sym: u8,
    n_key_syms: u8,
    first_key_action: u8,
    n_key_actions: u8,
    first_key_behavior: u8,
    n_key_behaviors: u8,
    virtual_mods: u16,
    first_key_explicit: u8,
    n_key_explicit: u8,
    first_mod_map_key: u8,
    n_mod_map_keys: u8,
    first_vmod_map_key: u8,
    n_vmod_map_keys: u8,
}

fn decode_get_map_request(
    order: ByteOrder,
    frame: &[u8],
) -> Result<GetMapRequest, XkbRequestError> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(8, true)?;
    c.require_units(7)?;
    let device_spec = c.read_u16()?;
    let full = c.read_u16()?;
    let partial = c.read_u16()?;
    let first_type = c.read_u8()?;
    let n_types = c.read_u8()?;
    let first_key_sym = c.read_u8()?;
    let n_key_syms = c.read_u8()?;
    let first_key_action = c.read_u8()?;
    let n_key_actions = c.read_u8()?;
    let first_key_behavior = c.read_u8()?;
    let n_key_behaviors = c.read_u8()?;
    let virtual_mods = c.read_u16()?;
    let first_key_explicit = c.read_u8()?;
    let n_key_explicit = c.read_u8()?;
    let first_mod_map_key = c.read_u8()?;
    let n_mod_map_keys = c.read_u8()?;
    let first_vmod_map_key = c.read_u8()?;
    let n_vmod_map_keys = c.read_u8()?;
    c.skip(2)?;
    c.expect_end()?;
    Ok(GetMapRequest {
        device_spec,
        full,
        partial,
        first_type,
        n_types,
        first_key_sym,
        n_key_syms,
        first_key_action,
        n_key_actions,
        first_key_behavior,
        n_key_behaviors,
        virtual_mods,
        first_key_explicit,
        n_key_explicit,
        first_mod_map_key,
        n_mod_map_keys,
        first_vmod_map_key,
        n_vmod_map_keys,
    })
}

/// One `GetDeviceInfo` request (C-170).  The LED feedback selectors only
/// matter for feedback records, which this read never returns, so decoding
/// validates their width without keeping them.
struct GetDeviceInfoRequest {
    device_spec: u16,
    wanted: u16,
    all_buttons: u8,
    first_button: u8,
    n_buttons: u8,
}

fn decode_get_device_info_request(
    order: ByteOrder,
    frame: &[u8],
) -> Result<GetDeviceInfoRequest, XkbRequestError> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(24, true)?;
    c.require_units(4)?;
    let device_spec = c.read_u16()?;
    let wanted = c.read_u16()?;
    let all_buttons = c.read_u8()?;
    let first_button = c.read_u8()?;
    let n_buttons = c.read_u8()?;
    c.skip(1)?;
    // `ledClass` and `ledID` select feedback records, which stay out.
    c.skip(4)?;
    c.expect_end()?;
    Ok(GetDeviceInfoRequest {
        device_spec,
        wanted,
        all_buttons,
        first_button,
        n_buttons,
    })
}

/// Validate one slice request: the partial bit selects a nonempty range inside
/// the declared keycode bounds (C-92).
fn slice_range(first: u8, count: u8) -> Result<(u8, u8), XkbRequestError> {
    if count == 0
        || first < MIN_KEYCODE
        || u16::from(first) + u16::from(count) - 1 > u16::from(MAX_KEYCODE)
    {
        return Err(XkbRequestError::Value(
            u32::from(first) << 8 | u32::from(count),
        ));
    }
    Ok((first, count))
}

/// The requested slice of one component: `full` covers every legal element,
/// `partial` uses the request fields.
fn component_slice(
    full: bool,
    partial: bool,
    first: u8,
    count: u8,
) -> Result<Option<(u8, u8)>, XkbRequestError> {
    if full {
        return Ok(Some((MIN_KEYCODE, MAX_KEYCODE - MIN_KEYCODE + 1)));
    }
    if partial {
        return Ok(Some(slice_range(first, count)?));
    }
    Ok(None)
}

/// Validate one `GetMap` request and derive the reply's component slices.
struct MapPlan {
    present: u16,
    types: Option<(u8, u8)>,
    syms: Option<(u8, u8)>,
    actions: Option<(u8, u8)>,
    behaviors: Option<(u8, u8)>,
    explicit: Option<(u8, u8)>,
    modmap: Option<(u8, u8)>,
    vmodmap: Option<(u8, u8)>,
}

fn plan_get_map(request: &GetMapRequest) -> Result<MapPlan, XkbRequestError> {
    if request.full & request.partial != 0 {
        return Err(XkbRequestError::Match(u32::from(
            request.full & request.partial,
        )));
    }
    if (request.full | request.partial) & !MAP_PARTS != 0 {
        return Err(XkbRequestError::Value(u32::from(
            (request.full | request.partial) & !MAP_PARTS,
        )));
    }
    // Range and virtual-modifier fields must be zero without their partial
    // bit (C-92, C-94).  Each component has its own pair, so every pair is
    // checked with the partial mask that owns it.
    if request.partial & MAP_KEY_TYPES == 0 && (request.first_type != 0 || request.n_types != 0) {
        return Err(XkbRequestError::Match(u32::from(request.first_type)));
    }
    if request.partial & MAP_KEY_SYMS == 0
        && (request.first_key_sym != 0 || request.n_key_syms != 0)
    {
        return Err(XkbRequestError::Match(u32::from(request.first_key_sym)));
    }
    if request.partial & MAP_KEY_ACTIONS == 0
        && (request.first_key_action != 0 || request.n_key_actions != 0)
    {
        return Err(XkbRequestError::Match(u32::from(request.first_key_action)));
    }
    if request.partial & MAP_KEY_BEHAVIORS == 0
        && (request.first_key_behavior != 0 || request.n_key_behaviors != 0)
    {
        return Err(XkbRequestError::Match(u32::from(
            request.first_key_behavior,
        )));
    }
    if request.partial & MAP_EXPLICIT_COMPONENTS == 0
        && (request.first_key_explicit != 0 || request.n_key_explicit != 0)
    {
        return Err(XkbRequestError::Match(u32::from(
            request.first_key_explicit,
        )));
    }
    if request.partial & MAP_MODIFIER_MAP == 0
        && (request.first_mod_map_key != 0 || request.n_mod_map_keys != 0)
    {
        return Err(XkbRequestError::Match(u32::from(request.first_mod_map_key)));
    }
    if request.partial & MAP_VIRTUAL_MOD_MAP == 0
        && (request.first_vmod_map_key != 0 || request.n_vmod_map_keys != 0)
    {
        return Err(XkbRequestError::Match(u32::from(
            request.first_vmod_map_key,
        )));
    }
    if request.partial & MAP_VIRTUAL_MODS == 0 && request.virtual_mods != 0 {
        return Err(XkbRequestError::Match(u32::from(request.virtual_mods)));
    }

    let types = if request.full & MAP_KEY_TYPES != 0 {
        Some((0, KEY_TYPES.len() as u8))
    } else if request.partial & MAP_KEY_TYPES != 0 {
        if request.n_types == 0
            || u16::from(request.first_type) + u16::from(request.n_types) > KEY_TYPES.len() as u16
        {
            return Err(XkbRequestError::Value(
                u32::from(request.first_type) << 8 | u32::from(request.n_types),
            ));
        }
        Some((request.first_type, request.n_types))
    } else {
        None
    };
    let syms = component_slice(
        request.full & MAP_KEY_SYMS != 0,
        request.partial & MAP_KEY_SYMS != 0,
        request.first_key_sym,
        request.n_key_syms,
    )?;
    let actions = component_slice(
        request.full & MAP_KEY_ACTIONS != 0,
        request.partial & MAP_KEY_ACTIONS != 0,
        request.first_key_action,
        request.n_key_actions,
    )?;
    let behaviors = component_slice(
        request.full & MAP_KEY_BEHAVIORS != 0,
        request.partial & MAP_KEY_BEHAVIORS != 0,
        request.first_key_behavior,
        request.n_key_behaviors,
    )?;
    let explicit = component_slice(
        request.full & MAP_EXPLICIT_COMPONENTS != 0,
        request.partial & MAP_EXPLICIT_COMPONENTS != 0,
        request.first_key_explicit,
        request.n_key_explicit,
    )?;
    let modmap = component_slice(
        request.full & MAP_MODIFIER_MAP != 0,
        request.partial & MAP_MODIFIER_MAP != 0,
        request.first_mod_map_key,
        request.n_mod_map_keys,
    )?;
    let vmodmap = component_slice(
        request.full & MAP_VIRTUAL_MOD_MAP != 0,
        request.partial & MAP_VIRTUAL_MOD_MAP != 0,
        request.first_vmod_map_key,
        request.n_vmod_map_keys,
    )?;
    if request.partial & MAP_VIRTUAL_MODS != 0 && request.virtual_mods != 0 {
        // The static model defines no virtual modifier (C-89, C-92).
        return Err(XkbRequestError::Value(u32::from(request.virtual_mods)));
    }
    Ok(MapPlan {
        present: request.full | request.partial,
        types,
        syms,
        actions,
        behaviors,
        explicit,
        modmap,
        vmodmap,
    })
}

impl Server {
    fn xkb_get_map(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_map_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_xkb_request_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, request.device_spec, opcode, minor) {
            return;
        }
        let plan = match plan_get_map(&request) {
            Ok(plan) => plan,
            Err(error) => {
                self.send_xkb_request_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let keymap = self.host_input_enabled().then_some(&self.host_input.keymap);
        let bytes = encode_get_map_reply(order, sequence, &plan, keymap);
        self.queue(id, bytes);
    }

    fn send_xkb_request_error(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        error: XkbRequestError,
    ) {
        match error {
            XkbRequestError::Wire(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error)
            }
            XkbRequestError::Value(bad) => {
                self.send_error(id, ERROR_VALUE, sequence, bad, opcode, minor)
            }
            XkbRequestError::Match(bad) => {
                self.send_error(id, ERROR_MATCH, sequence, bad, opcode, minor)
            }
        }
    }
}

fn encode_key_type(out: &mut Vec<u8>, order: ByteOrder, key_type: &KeyType) {
    push_u8(out, key_type.mods_mask);
    push_u8(out, key_type.mods_mask);
    push_u16(out, order, 0);
    push_u8(out, key_type.num_levels);
    push_u8(out, key_type.entries.len() as u8);
    push_u8(out, u8::from(key_type.preserve.is_some()));
    push_u8(out, 0);
    for entry in key_type.entries {
        push_u8(out, entry.active);
        push_u8(out, entry.mods_mask);
        push_u8(out, entry.level);
        push_u8(out, entry.real_mods);
        push_u16(out, order, 0);
        push_u16(out, order, 0);
    }
    if let Some(preserve) = key_type.preserve {
        for (mask, real_mods, vmods) in preserve {
            push_u8(out, *mask);
            push_u8(out, *real_mods);
            push_u16(out, order, *vmods);
        }
    }
}

fn encode_get_map_reply(
    order: ByteOrder,
    sequence: u16,
    plan: &MapPlan,
    host_input_keymap: Option<&HostInputKeymapData>,
) -> Vec<u8> {
    let type_slice = plan.types.unwrap_or((0, 0));
    let sym_slice = plan.syms.unwrap_or((0, 0));
    let action_slice = plan.actions.unwrap_or((0, 0));
    let behavior_slice = plan.behaviors.unwrap_or((0, 0));
    let explicit_slice = plan.explicit.unwrap_or((0, 0));
    let modmap_slice = plan.modmap.unwrap_or((0, 0));
    let vmodmap_slice = plan.vmodmap.unwrap_or((0, 0));

    let types = if plan.types.is_some() {
        &KEY_TYPES[type_slice.0 as usize..(type_slice.0 + type_slice.1) as usize]
    } else {
        &[][..]
    };
    let mut total_syms = 0u16;
    if plan.syms.is_some() {
        for keycode in sym_slice.0
            ..=u8::try_from(u16::from(sym_slice.0) + u16::from(sym_slice.1) - 1)
                .expect("validated slice")
        {
            if let Some(keymap) = host_input_keymap {
                if keymap.mapped(keycode) {
                    total_syms += u16::from(keymap.num_groups) * 2;
                }
            } else if let Some((symbols, _)) = key_symbols(keycode) {
                total_syms += symbols.len() as u16;
            }
        }
    }
    let modmap_keys: Vec<(u8, u8)> = if plan.modmap.is_some() {
        (modmap_slice.0
            ..=u8::try_from(u16::from(modmap_slice.0) + u16::from(modmap_slice.1) - 1)
                .expect("validated slice"))
            .filter_map(|keycode| {
                let mods = host_input_keymap
                    .map(|keymap| keymap.real_mods(keycode))
                    .unwrap_or_else(|| crate::input::modifier_mask(keycode) as u8);
                (mods != 0).then_some((keycode, mods))
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut out = reply_prefix(order, DEVICE_ID, sequence, 40);
    out[10] = MIN_KEYCODE;
    out[11] = MAX_KEYCODE;
    // The XKB reply keeps two unused bytes at 8..10 before the keycode
    // bounds; `present` follows them at 12..14 (locked xkb.xml layout).
    push_u16_at(&mut out, 12, order, plan.present);
    out[14] = type_slice.0;
    out[15] = type_slice.1;
    out[16] = if plan.types.is_some() {
        KEY_TYPES.len() as u8
    } else {
        0
    };
    out[17] = sym_slice.0;
    push_u16_at(&mut out, 18, order, total_syms);
    out[20] = sym_slice.1;
    out[21] = action_slice.0;
    push_u16_at(&mut out, 22, order, 0);
    out[24] = action_slice.1;
    out[25] = behavior_slice.0;
    out[26] = behavior_slice.1;
    out[27] = 0;
    out[28] = explicit_slice.0;
    out[29] = explicit_slice.1;
    out[30] = 0;
    out[31] = modmap_slice.0;
    out[32] = modmap_slice.1;
    out[33] = modmap_keys.len() as u8;
    out[34] = vmodmap_slice.0;
    out[35] = vmodmap_slice.1;
    out[36] = 0;
    push_u16_at(&mut out, 38, order, 0);

    for key_type in types {
        encode_key_type(&mut out, order, key_type);
    }
    if plan.syms.is_some() {
        for keycode in sym_slice.0
            ..=u8::try_from(u16::from(sym_slice.0) + u16::from(sym_slice.1) - 1)
                .expect("validated slice")
        {
            if let Some(keymap) = host_input_keymap {
                let Some(key) = keymap.key(keycode) else {
                    out.extend_from_slice(&[0u8; 8]);
                    continue;
                };
                let groups = usize::from(keymap.num_groups);
                let mut symbols = Vec::with_capacity(groups * 2);
                let mut types = [0u8; 4];
                for group in 0..groups {
                    let entry = key.groups[group];
                    types[group] = entry.kind;
                    symbols.push(entry.symbols[0]);
                    symbols.push(if entry.kind == 0 { 0 } else { entry.symbols[1] });
                }
                out.extend_from_slice(&types);
                out.push((2 << 4) | keymap.num_groups);
                out.push(2);
                push_u16(&mut out, order, symbols.len() as u16);
                for symbol in symbols {
                    push_u32(&mut out, order, symbol);
                }
                continue;
            }
            let Some((symbols, type_index)) = key_symbols(keycode) else {
                out.extend_from_slice(&[0u8; 8]);
                continue;
            };
            let width = KEY_TYPES[type_index as usize].num_levels;
            push_u8(&mut out, type_index);
            push_u8(&mut out, 0);
            push_u8(&mut out, 0);
            push_u8(&mut out, 0);
            push_u8(&mut out, 1);
            push_u8(&mut out, width);
            push_u16(&mut out, order, symbols.len() as u16);
            for symbol in symbols {
                push_u32(&mut out, order, *symbol);
            }
        }
    }
    if plan.actions.is_some() {
        out.extend(std::iter::repeat_n(0u8, action_slice.1 as usize));
        pad_to_4(&mut out);
    }
    if plan.modmap.is_some() {
        for (keycode, mods) in &modmap_keys {
            push_u8(&mut out, *keycode);
            push_u8(&mut out, *mods);
        }
        pad_to_4(&mut out);
    }
    finish_reply(&mut out, order);
    out
}

fn push_u16_at(out: &mut [u8], offset: usize, order: ByteOrder, value: u16) {
    out[offset..offset + 2].copy_from_slice(&order.put_u16(value));
}

impl Server {
    fn xkb_select_events(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let mut c = Cursor::new(frame, order);
        if let Err(error) = c.request_header(1, true) {
            self.send_wire_error(id, order, sequence, opcode, minor, error);
            return;
        }
        let parsed = (|| -> Result<SelectRequest, XkbRequestError> {
            if c.remaining() < 12 {
                return Err(XkbRequestError::Wire(WireError::bad_length(
                    "SelectEvents body",
                    c.remaining() as u32,
                )));
            }
            let device_spec = c.read_u16()?;
            let affect_which = c.read_u16()?;
            let clear = c.read_u16()?;
            let select_all = c.read_u16()?;
            let affect_map = c.read_u16()?;
            let map = c.read_u16()?;
            Ok(SelectRequest {
                device_spec,
                affect_which,
                clear,
                select_all,
                affect_map,
                map,
            })
        })();
        let request = match parsed {
            Ok(request) => request,
            Err(error) => {
                self.send_xkb_request_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        // Mask relationships are checked before the detail list, so a
        // selection whose masks disagree reports Match rather than a length.
        if let Err(error) = validate_selection(&request) {
            self.send_xkb_request_error(id, order, sequence, opcode, minor, error);
            return;
        }
        if !self.accept_xkb_device(id, sequence, request.device_spec, opcode, minor) {
            return;
        }
        // The detail pairs follow the fixed body in ascending event order;
        // their number and width are derived from the affected bits.
        let detail_bits = request.affect_which & !(request.clear | request.select_all);
        let details = match decode_details(order, frame, 4 + 12, detail_bits) {
            Ok(details) => details,
            Err(error) => {
                self.send_xkb_request_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        let mut state = client.xkb;
        if request.affect_which & AFFECT_MAP != 0 {
            state.map_details =
                (state.map_details & !request.affect_map) | (request.map & request.affect_map);
        }
        if request.affect_which & AFFECT_STATE != 0 {
            if request.clear & AFFECT_STATE != 0 {
                state.state_details = 0;
            } else if request.select_all & AFFECT_STATE != 0 {
                state.state_details = STATE_PARTS;
            } else if let Some((_, affects, values)) = details
                .iter()
                .find(|(event_type, _, _)| *event_type == AFFECT_STATE)
            {
                state.state_details = (state.state_details & !(*affects as u16)) | (*values as u16);
            }
        }
        if request.affect_which & AFFECT_NAMES != 0 {
            if request.clear & AFFECT_NAMES != 0 {
                state.names_details = 0;
            } else if request.select_all & AFFECT_NAMES != 0 {
                state.names_details = NAME_DETAILS;
            } else if let Some((_, affects, values)) = details
                .iter()
                .find(|(event_type, _, _)| *event_type == AFFECT_NAMES)
            {
                state.names_details = (state.names_details & !(*affects as u32)) | (*values as u32);
            }
        }
        client.xkb = state;
    }

    fn xkb_get_compat_map(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let mut c = Cursor::new(frame, order);
        let parsed = (|| -> Result<(u16, u8, u8, u16, u16), XkbRequestError> {
            let _header = c.request_header(10, true)?;
            c.require_units(3)?;
            let device_spec = c.read_u16()?;
            let groups = c.read_u8()?;
            let get_all = c.read_u8()?;
            let first_si = c.read_u16()?;
            let n_si = c.read_u16()?;
            c.expect_end()?;
            Ok((device_spec, groups, get_all, first_si, n_si))
        })();
        let (device_spec, groups, get_all, first_si, n_si) = match parsed {
            Ok(values) => values,
            Err(error) => {
                self.send_xkb_request_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, device_spec, opcode, minor) {
            return;
        }
        if groups & !0x0F != 0 {
            self.send_error(id, ERROR_VALUE, sequence, u32::from(groups), opcode, minor);
            return;
        }
        if get_all > 1 {
            self.send_error(id, ERROR_VALUE, sequence, u32::from(get_all), opcode, minor);
            return;
        }
        // No interpretations exist, so an explicit range can never be
        // satisfied (C-95); `getAllSI` ignores the range fields.
        if get_all == 0 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                u32::from(first_si) << 16 | u32::from(n_si),
                opcode,
                minor,
            );
            return;
        }
        let records = groups.count_ones() as usize;
        let mut out = reply_prefix(order, DEVICE_ID, sequence, 32);
        out[8] = groups;
        // firstSIRtrn, nSIRtrn and nTotalSI are zero.
        for _ in 0..records {
            out.extend_from_slice(&[0u8; 4]);
        }
        finish_reply(&mut out, order);
        self.queue(id, out);
    }

    fn xkb_get_indicator_map(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let mut c = Cursor::new(frame, order);
        let parsed = (|| -> Result<(u16, u32), XkbRequestError> {
            let _header = c.request_header(13, true)?;
            c.require_units(3)?;
            let device_spec = c.read_u16()?;
            c.skip(2)?;
            let which = c.read_u32()?;
            c.expect_end()?;
            Ok((device_spec, which))
        })();
        let (device_spec, which) = match parsed {
            Ok(values) => values,
            Err(error) => {
                self.send_xkb_request_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, device_spec, opcode, minor) {
            return;
        }
        let count = which.count_ones() as usize;
        let mut out = reply_prefix(order, DEVICE_ID, sequence, 32);
        push_u32_at(&mut out, 8, order, which);
        // realIndicators stays zero and nIndicators counts the selected maps.
        out[16] = count as u8;
        for _ in 0..count {
            out.extend_from_slice(&[0u8; 12]);
        }
        finish_reply(&mut out, order);
        self.queue(id, out);
    }

    fn xkb_get_names(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let mut c = Cursor::new(frame, order);
        let parsed = (|| -> Result<(u16, u32), XkbRequestError> {
            let _header = c.request_header(17, true)?;
            c.require_units(3)?;
            let device_spec = c.read_u16()?;
            c.skip(2)?;
            let which = c.read_u32()?;
            c.expect_end()?;
            Ok((device_spec, which))
        })();
        let (device_spec, which) = match parsed {
            Ok(values) => values,
            Err(error) => {
                self.send_xkb_request_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.accept_xkb_device(id, sequence, device_spec, opcode, minor) {
            return;
        }
        if which & !NAME_DETAILS != 0 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                which & !NAME_DETAILS,
                opcode,
                minor,
            );
            return;
        }
        let present = which & AVAILABLE_NAMES;
        let type_names = present & NAME_KEY_TYPE_NAMES != 0;
        let level_names = present & NAME_KT_LEVEL_NAMES != 0;
        let group_names = present & NAME_GROUP_NAMES != 0;
        let key_names = present & NAME_KEY_NAMES != 0;
        let group_count = if self.host_input_enabled() {
            self.host_input.keymap.num_groups
        } else {
            1
        };
        let key_count = if key_names {
            (MAX_KEYCODE - MIN_KEYCODE + 1) as usize
        } else {
            0
        };
        let mut payload = Vec::new();
        if type_names {
            for name in [
                b"ONE_LEVEL".as_slice(),
                b"TWO_LEVEL",
                b"ALPHABETIC",
                b"KEYPAD",
            ] {
                let atom = self.atoms.intern(name, false).unwrap_or(0);
                push_u32(&mut payload, order, atom);
            }
        }
        let mut level_total = 0u16;
        if level_names {
            // Counts come first, then one atom per type and level in C-92
            // order; the count block is already four-byte aligned.
            let mut counts = Vec::with_capacity(LEVEL_NAMES.len());
            for names in LEVEL_NAMES {
                debug_assert_eq!(names.len(), KEY_TYPES[counts.len()].num_levels as usize);
                counts.push(names.len() as u8);
            }
            payload.extend_from_slice(&counts);
            while !payload.len().is_multiple_of(4) {
                payload.push(0);
            }
            for names in LEVEL_NAMES {
                for name in names {
                    let atom = self.atoms.intern(name, false).unwrap_or(0);
                    push_u32(&mut payload, order, atom);
                    level_total += 1;
                }
            }
        }
        if group_names {
            for group in 0..group_count {
                let atom = if self.host_input_enabled() {
                    self.atoms
                        .intern(self.host_input.keymap.group_name(group), false)
                        .unwrap_or(0)
                } else {
                    self.atoms.intern(b"English (US)", false).unwrap_or(0)
                };
                push_u32(&mut payload, order, atom);
            }
        }
        if key_names {
            for keycode in MIN_KEYCODE..=MAX_KEYCODE {
                let mapped = if self.host_input_enabled() {
                    self.host_input.keymap.mapped(keycode)
                } else {
                    key_symbols(keycode).is_some()
                };
                if mapped {
                    payload.extend_from_slice(format!("K{keycode:03}").as_bytes());
                } else {
                    payload.extend_from_slice(&[0u8; 4]);
                }
            }
        }
        let mut out = reply_prefix(order, DEVICE_ID, sequence, 32);
        push_u32_at(&mut out, 8, order, present);
        out[12] = MIN_KEYCODE;
        out[13] = MAX_KEYCODE;
        out[14] = if type_names || level_names {
            KEY_TYPES.len() as u8
        } else {
            0
        };
        out[15] = if group_names { group_count } else { 0 };
        // virtualMods (16-17) stays zero.
        out[18] = if key_names { MIN_KEYCODE } else { 0 };
        out[19] = key_count as u8;
        push_u16_at(&mut out, 26, order, level_total);
        // indicators (20-23), nRadioGroups (24) and nKeyAliases (25) stay
        // zero, as do the four trailing pad bytes.
        out.extend_from_slice(&payload);
        finish_reply(&mut out, order);
        self.queue(id, out);
    }
}

fn push_u32_at(out: &mut [u8], offset: usize, order: ByteOrder, value: u32) {
    out[offset..offset + 4].copy_from_slice(&order.put_u32(value));
}

struct SelectRequest {
    device_spec: u16,
    affect_which: u16,
    clear: u16,
    select_all: u16,
    affect_map: u16,
    map: u16,
}

fn validate_selection(request: &SelectRequest) -> Result<(), XkbRequestError> {
    if request.affect_which & !AFFECT_EVENT_TYPES != 0
        || request.clear & !AFFECT_EVENT_TYPES != 0
        || request.select_all & !AFFECT_EVENT_TYPES != 0
    {
        return Err(XkbRequestError::Value(u32::from(
            request.affect_which | request.clear | request.select_all,
        )));
    }
    if request.affect_map & !MAP_PARTS != 0 || request.map & !MAP_PARTS != 0 {
        return Err(XkbRequestError::Value(u32::from(
            request.affect_map | request.map,
        )));
    }
    if request.clear & request.select_all != 0 {
        return Err(XkbRequestError::Match(u32::from(
            request.clear & request.select_all,
        )));
    }
    if (request.clear | request.select_all) & !request.affect_which != 0 {
        return Err(XkbRequestError::Match(u32::from(
            (request.clear | request.select_all) & !request.affect_which,
        )));
    }
    if request.map & !request.affect_map != 0 {
        return Err(XkbRequestError::Match(u32::from(
            request.map & !request.affect_map,
        )));
    }
    Ok(())
}

/// One legal detail pair: event bit, value type size and legal mask.
const DETAIL_TABLE: &[(u16, usize, u32)] = &[
    (AFFECT_NEW_KEYBOARD, 2, 0x07),
    (AFFECT_STATE, 2, 0x3FFF),
    (AFFECT_CONTROLS, 4, 0xF800_0000),
    (AFFECT_INDICATOR_STATE, 4, 0xFFFF_FFFF),
    (AFFECT_INDICATOR_MAP, 4, 0xFFFF_FFFF),
    (AFFECT_NAMES, 2, 0x3FFF),
    (AFFECT_COMPAT_MAP, 1, 0x03),
    (AFFECT_BELL, 1, 0xFF),
    (AFFECT_ACTION_MESSAGE, 1, 0xFF),
    (AFFECT_ACCESS_X, 2, 0x7F),
    (AFFECT_EXTENSION_DEVICE, 2, 0x1F),
];

/// Decode the trailing detail pairs for the selected bits, in ascending event
/// order (C-98).  `BadLength` covers a short or over-long frame.
fn decode_details(
    order: ByteOrder,
    frame: &[u8],
    start: usize,
    bits: u16,
) -> Result<Vec<(u16, u32, u32)>, XkbRequestError> {
    let required: usize = DETAIL_TABLE
        .iter()
        .filter(|(event_type, _, _)| bits & event_type != 0)
        .map(|(_, size, _)| size * 2)
        .sum();
    // The request is padded to a four-byte unit; any other length is a
    // malformed detail list (C-98).
    if frame.len() != (start + required).div_ceil(4) * 4 {
        return Err(XkbRequestError::Wire(WireError::bad_length(
            "SelectEvents details",
            frame.len() as u32,
        )));
    }
    let mut offset = start;
    let mut details = Vec::new();
    for (event_type, size, mask) in DETAIL_TABLE {
        if bits & event_type == 0 {
            continue;
        }
        let end = offset + size * 2;
        if end > frame.len() {
            return Err(XkbRequestError::Wire(WireError::bad_length(
                "SelectEvents details",
                frame.len() as u32,
            )));
        }
        let (affects, values) = if *size == 2 {
            (
                order.u16([frame[offset], frame[offset + 1]]) as u32,
                order.u16([frame[offset + 2], frame[offset + 3]]) as u32,
            )
        } else if *size == 4 {
            (
                order.u32([
                    frame[offset],
                    frame[offset + 1],
                    frame[offset + 2],
                    frame[offset + 3],
                ]),
                order.u32([
                    frame[offset + 4],
                    frame[offset + 5],
                    frame[offset + 6],
                    frame[offset + 7],
                ]),
            )
        } else {
            (frame[offset] as u32, frame[offset + 1] as u32)
        };
        if values & !affects != 0 {
            return Err(XkbRequestError::Match(values & !affects));
        }
        if affects & !mask != 0 || values & !mask != 0 {
            return Err(XkbRequestError::Value((affects | values) & !mask));
        }
        details.push((*event_type, affects, values));
        offset = end;
    }
    Ok(details)
}
