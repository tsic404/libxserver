//! X05 host input records, device authorization, scroll, touch and keymap
//! state (C-X05-*).  The wire-side request/event subset stays in `xinput` and
//! `xkb`; this module owns the host-authorized state those views consume.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use xserver_wire::xi2::{
    encode_device_changed_event, encode_hierarchy_event, DeviceChangedEvent, HierarchyInfo, XiClass,
};

use crate::host::Status;
use crate::input::InputRecord;
use crate::pairing::{PressControl, PressLocation, TrackedPress};
use crate::server::{ClientId, ClientState, Server};
use crate::xinput::{MASTER_KEYBOARD, MASTER_POINTER};

pub const HOST_INPUT_KIND_MOTION: u32 = 1;
pub const HOST_INPUT_KIND_BUTTON_PRESS: u32 = 2;
pub const HOST_INPUT_KIND_BUTTON_RELEASE: u32 = 3;
pub const HOST_INPUT_KIND_KEY_PRESS: u32 = 4;
pub const HOST_INPUT_KIND_KEY_RELEASE: u32 = 5;
pub const HOST_INPUT_KIND_SCROLL: u32 = 6;
pub const HOST_INPUT_KIND_TOUCH_BEGIN: u32 = 7;
pub const HOST_INPUT_KIND_TOUCH_UPDATE: u32 = 8;
pub const HOST_INPUT_KIND_TOUCH_END: u32 = 9;
pub const HOST_INPUT_KIND_GRANT_DEVICE: u32 = 10;
pub const HOST_INPUT_KIND_REVOKE_DEVICE: u32 = 11;
pub const HOST_INPUT_KIND_SET_GROUP: u32 = 12;

pub const HOST_INPUT_SCROLL_UNIT: i64 = 1i64 << 32;
pub const HOST_INPUT_SCROLL_MAX: i64 = 16i64 << 32;
pub const HOST_INPUT_MAX_DEVICES: usize = 32;
pub const HOST_INPUT_MAX_TOUCHES_PER_DEVICE: usize = 32;
pub const HOST_INPUT_MAX_TOUCHES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostInputDeviceKind {
    Pointer { vertical: bool, horizontal: bool },
    Keyboard,
    Touch,
}

impl HostInputDeviceKind {
    pub(crate) fn attachment(self) -> u16 {
        match self {
            Self::Keyboard => MASTER_KEYBOARD,
            Self::Pointer { .. } | Self::Touch => MASTER_POINTER,
        }
    }

    pub(crate) fn device_use(self) -> u16 {
        match self {
            Self::Pointer { .. } | Self::Touch => 3,
            Self::Keyboard => 4,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct HostInputDevice {
    pub(crate) kind: HostInputDeviceKind,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct HostInputScrollAxis {
    pub(crate) value: i64,
    pub(crate) remainder: i64,
}
/// Bounded derived-scroll progress kept outside the input FIFO.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HostInputScrollProgress {
    pub(crate) device: u16,
    pub(crate) button: u8,
    pub(crate) time: u32,
    pub(crate) host_time_ms: u64,
    pub(crate) next_press: bool,
    pub(crate) remaining_ticks: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct HostInputTouchCandidate {
    pub(crate) client: ClientId,
    pub(crate) window: u32,
    pub(crate) owns_events: bool,
    pub(crate) accepted: bool,
    pub(crate) begun: bool,
    pub(crate) ended: bool,
    pub(crate) retired: bool,
    /// Grab generation that captured this candidate; None for a subscriber.
    pub(crate) grab_generation: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct HostInputTouchSequence {
    pub(crate) device: u16,
    pub(crate) touchid: u32,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) time: u32,
    pub(crate) candidates: Vec<HostInputTouchCandidate>,
    pub(crate) owner: usize,
    pub(crate) physical_open: bool,
    pub(crate) updates_sent: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostInputKeyGroupData {
    pub kind: u8,
    pub symbols: [u32; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostInputKeyData {
    pub real_mods: u8,
    pub groups: [HostInputKeyGroupData; 4],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostInputKeymapData {
    pub revision: u64,
    pub num_groups: u8,
    pub group_names: [[u8; 32]; 4],
    pub keys: [HostInputKeyData; 248],
}

impl HostInputKeymapData {
    pub fn fixed() -> Self {
        let mut group_names = [[0u8; 32]; 4];
        group_names[0][..12].copy_from_slice(b"English (US)");
        let keys = std::array::from_fn(|index| {
            let keycode = (index + 8) as u8;
            let mut groups = [HostInputKeyGroupData::default(); 4];
            if let Some((symbols, kind)) = crate::xkb::key_symbols(keycode) {
                groups[0].kind = kind;
                for (slot, symbol) in groups[0].symbols.iter_mut().zip(symbols) {
                    *slot = *symbol;
                }
            }
            HostInputKeyData {
                real_mods: crate::input::modifier_mask(keycode) as u8,
                groups,
            }
        });
        Self {
            revision: 0,
            num_groups: 1,
            group_names,
            keys,
        }
    }

    pub(crate) fn group_name(&self, group: u8) -> &[u8] {
        let bytes = &self.group_names[group as usize];
        let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(0);
        &bytes[..end]
    }

    pub(crate) fn key(&self, keycode: u8) -> Option<&HostInputKeyData> {
        keycode
            .checked_sub(8)
            .map(|index| &self.keys[index as usize])
    }

    pub(crate) fn mapped(&self, keycode: u8) -> bool {
        self.key(keycode).is_some_and(|key| {
            key.groups[..self.num_groups as usize]
                .iter()
                .any(|group| group.symbols.iter().any(|symbol| *symbol != 0))
        })
    }

    pub(crate) fn real_mods(&self, keycode: u8) -> u8 {
        self.key(keycode).map(|key| key.real_mods).unwrap_or(0)
    }

    pub(crate) fn level_symbols(&self, keycode: u8, group: u8) -> [u32; 2] {
        let Some(key) = self.key(keycode) else {
            return [0; 2];
        };
        let Some(entry) = key.groups.get(group as usize) else {
            return [0; 2];
        };
        if entry.kind == 0 {
            [entry.symbols[0], 0]
        } else {
            [entry.symbols[0], entry.symbols[1]]
        }
    }
}

#[derive(Debug)]
pub(crate) struct HostInputState {
    pub(crate) keymap: HostInputKeymapData,
    pub(crate) locked_group: u8,
    pub(crate) latched_group: u8,
    pub(crate) max_granted: u32,
    pub(crate) devices: BTreeMap<u16, HostInputDevice>,
    pub(crate) scroll: BTreeMap<(u16, u8), HostInputScrollAxis>,
    pub(crate) input_touches: BTreeMap<(u16, u32), bool>,
    pub(crate) touches: BTreeMap<(u16, u32), HostInputTouchSequence>,
    pub(crate) max_begin: u32,
    pub(crate) master_pointer_source: Option<u16>,
    pub(crate) master_keyboard_source: Option<u16>,
    pub(crate) held_source: BTreeMap<(bool, u8), u16>,
    pub(crate) scroll_emulated: BTreeSet<(u16, u8)>,
    pub(crate) scroll_pending: VecDeque<HostInputScrollProgress>,
}

impl Default for HostInputState {
    fn default() -> Self {
        Self {
            keymap: HostInputKeymapData::fixed(),
            locked_group: 0,
            latched_group: 0,
            max_granted: 3,
            devices: BTreeMap::new(),
            scroll: BTreeMap::new(),
            input_touches: BTreeMap::new(),
            touches: BTreeMap::new(),
            max_begin: 0,
            master_pointer_source: None,
            master_keyboard_source: None,
            held_source: BTreeMap::new(),
            scroll_emulated: BTreeSet::new(),
            scroll_pending: VecDeque::new(),
        }
    }
}

impl Server {
    pub fn host_input_enabled(&self) -> bool {
        self.profiles & crate::profile::PROFILE_XI2_MODERN != 0
    }

    pub(crate) fn host_input_modifier_mask(&self, keycode: u8) -> u16 {
        if self.host_input_enabled() {
            u16::from(self.host_input.keymap.real_mods(keycode))
        } else {
            crate::input::modifier_mask(keycode)
        }
    }

    #[cfg(test)]
    pub(crate) fn host_input_group_state(&self) -> (u8, u8, u8) {
        if !self.host_input_enabled() {
            return (0, 0, 0);
        }
        let groups = self.host_input.keymap.num_groups.max(1);
        let effective = (u16::from(self.host_input.locked_group)
            + u16::from(self.host_input.latched_group))
            % u16::from(groups);
        (
            0,
            self.host_input.latched_group,
            self.host_input.locked_group,
        )
            .pipe_effective(effective as u8)
    }

    pub(crate) fn host_input_state_mask(&self) -> u16 {
        let mut mask = 0u16;
        for button in &self.host.seat.buttons {
            mask |= crate::input::button_mask(*button);
        }
        for keycode in &self.host.seat.keys {
            mask |= self.host_input_modifier_mask(*keycode);
        }
        mask
    }

    pub(crate) fn host_input_device_kind(&self, device: u16) -> Option<HostInputDeviceKind> {
        match device {
            MASTER_POINTER => Some(HostInputDeviceKind::Pointer {
                vertical: true,
                horizontal: true,
            }),
            MASTER_KEYBOARD => Some(HostInputDeviceKind::Keyboard),
            _ => self
                .host_input
                .devices
                .get(&device)
                .map(|device| device.kind),
        }
    }

    pub(crate) fn host_input_device_ids(&self, selector: u16) -> Option<Vec<u16>> {
        match selector {
            0 => {
                let mut ids = vec![MASTER_POINTER, MASTER_KEYBOARD];
                ids.extend(self.host_input.devices.keys().copied());
                Some(ids)
            }
            1 => Some(vec![MASTER_POINTER, MASTER_KEYBOARD]),
            MASTER_POINTER | MASTER_KEYBOARD => Some(vec![selector]),
            id if self.host_input.devices.contains_key(&id) => Some(vec![id]),
            _ => None,
        }
    }

    pub(crate) fn host_input_authorized(&self, device: u16) -> bool {
        self.host_input.devices.contains_key(&device)
    }

    /// Validate and queue one host X05 record.  The record prefix has already
    /// been checked by the ABI layer; all other fields are validated here in
    /// contract order before any state changes.
    pub fn submit_host_input(
        &mut self,
        kind: u32,
        device_id: u32,
        time_ms: u64,
        root_x: i32,
        root_y: i32,
        detail: u32,
        reserved: u32,
        delta: i64,
        press_id: Option<u64>,
    ) -> Result<Option<u64>, Status> {
        if !self.host_input_enabled() {
            return Err(Status::Invalid);
        }
        if self.host.fatal {
            return Err(Status::Fatal);
        }
        if self.host.stopped {
            return Err(Status::Invalid);
        }
        if !(1..=HOST_INPUT_KIND_SET_GROUP).contains(&kind) {
            return Err(Status::Invalid);
        }
        if reserved != 0 {
            return Err(Status::Invalid);
        }
        if device_id == 0 || device_id == 1 || device_id > u32::from(u16::MAX) {
            return Err(Status::Invalid);
        }
        let device = device_id as u16;
        let uses_xy = matches!(
            kind,
            HOST_INPUT_KIND_MOTION
                | HOST_INPUT_KIND_BUTTON_PRESS
                | HOST_INPUT_KIND_BUTTON_RELEASE
                | HOST_INPUT_KIND_TOUCH_BEGIN
                | HOST_INPUT_KIND_TOUCH_UPDATE
                | HOST_INPUT_KIND_TOUCH_END
        );
        if !uses_xy && (root_x != 0 || root_y != 0) {
            return Err(Status::Invalid);
        }
        if kind != HOST_INPUT_KIND_SCROLL && delta != 0 {
            return Err(Status::Invalid);
        }
        match kind {
            HOST_INPUT_KIND_MOTION => {
                if detail != 0 {
                    return Err(Status::Invalid);
                }
            }
            HOST_INPUT_KIND_BUTTON_PRESS | HOST_INPUT_KIND_BUTTON_RELEASE => {
                if !(1..=255).contains(&detail) {
                    return Err(Status::Invalid);
                }
            }
            HOST_INPUT_KIND_KEY_PRESS | HOST_INPUT_KIND_KEY_RELEASE => {
                if !(8..=255).contains(&detail) || root_x != 0 || root_y != 0 {
                    return Err(Status::Invalid);
                }
            }
            HOST_INPUT_KIND_SCROLL => {
                if !matches!(detail, 2 | 3) {
                    return Err(Status::Invalid);
                }
                if delta == 0 || delta.unsigned_abs() > HOST_INPUT_SCROLL_MAX as u64 {
                    return Err(Status::Invalid);
                }
            }
            HOST_INPUT_KIND_TOUCH_BEGIN
            | HOST_INPUT_KIND_TOUCH_UPDATE
            | HOST_INPUT_KIND_TOUCH_END => {
                if detail == 0 {
                    return Err(Status::Invalid);
                }
            }
            HOST_INPUT_KIND_GRANT_DEVICE => {
                if !(4..=u32::from(u16::MAX)).contains(&device_id) {
                    return Err(Status::Invalid);
                }
                let valid =
                    matches!(detail, 2 | 4) || (detail & 1 != 0 && detail & !(1 | 8 | 16) == 0);
                if !valid || delta != 0 {
                    return Err(Status::Invalid);
                }
            }
            HOST_INPUT_KIND_REVOKE_DEVICE => {
                if detail != 0 || delta != 0 {
                    return Err(Status::Invalid);
                }
            }
            HOST_INPUT_KIND_SET_GROUP => {
                if device != MASTER_KEYBOARD || detail & !0x1FF != 0 || delta != 0 {
                    return Err(Status::Invalid);
                }
            }
            _ => return Err(Status::Invalid),
        }
        if let Some(_) = press_id {
            if !matches!(
                kind,
                HOST_INPUT_KIND_BUTTON_PRESS | HOST_INPUT_KIND_KEY_PRESS
            ) || !self.input_pairing
                || matches!(device, MASTER_POINTER | MASTER_KEYBOARD)
            {
                return Err(Status::Invalid);
            }
        }
        if self.host.seat.cancel_pending
            || self.host.seat.activate_pending
            || (!self.host.seat.active && kind != HOST_INPUT_KIND_REVOKE_DEVICE)
        {
            return Err(Status::Busy);
        }
        if self.display.enabled
            && !self.has_active_display_output()
            && !matches!(
                kind,
                HOST_INPUT_KIND_GRANT_DEVICE | HOST_INPUT_KIND_REVOKE_DEVICE
            )
        {
            return Err(Status::Busy);
        }
        if kind == HOST_INPUT_KIND_REVOKE_DEVICE {
            return self.revoke_host_device(device, time_ms);
        }
        if kind == HOST_INPUT_KIND_GRANT_DEVICE {
            return self.grant_host_device(device, detail, time_ms);
        }
        if kind == HOST_INPUT_KIND_SET_GROUP {
            let group = (detail & 0xFF) as u8;
            if u16::from(group) >= u16::from(self.host_input.keymap.num_groups) {
                return Err(Status::Invalid);
            }
            if self.host_input_queue_full() {
                return Err(Status::Limit);
            }
            let record = InputRecord::HostInputSetGroup {
                group,
                latch: detail & 0x100 != 0,
                time: time_ms as u32,
                host_time_ms: time_ms,
            };
            self.host.seat.queue.push_back(record);
            self.wake();
            return Ok(None);
        }
        let (family, _capabilities) = match kind {
            HOST_INPUT_KIND_MOTION
            | HOST_INPUT_KIND_BUTTON_PRESS
            | HOST_INPUT_KIND_BUTTON_RELEASE
            | HOST_INPUT_KIND_SCROLL => (true, true),
            HOST_INPUT_KIND_KEY_PRESS | HOST_INPUT_KIND_KEY_RELEASE => (false, true),
            HOST_INPUT_KIND_TOUCH_BEGIN
            | HOST_INPUT_KIND_TOUCH_UPDATE
            | HOST_INPUT_KIND_TOUCH_END => (false, false),
            _ => return Err(Status::Invalid),
        };
        let Some(kind_info) = self.host_input_device_kind(device) else {
            return Err(Status::NotFound);
        };
        let capability_ok = if kind == HOST_INPUT_KIND_TOUCH_BEGIN
            || kind == HOST_INPUT_KIND_TOUCH_UPDATE
            || kind == HOST_INPUT_KIND_TOUCH_END
        {
            matches!(kind_info, HostInputDeviceKind::Touch)
        } else if family {
            match kind_info {
                HostInputDeviceKind::Pointer {
                    vertical,
                    horizontal,
                } => {
                    if kind == HOST_INPUT_KIND_SCROLL {
                        if detail == 2 {
                            vertical
                        } else {
                            horizontal
                        }
                    } else {
                        true
                    }
                }
                _ => false,
            }
        } else {
            matches!(kind_info, HostInputDeviceKind::Keyboard)
        };
        if !capability_ok {
            return Err(Status::Invalid);
        }
        if matches!(device, MASTER_POINTER | MASTER_KEYBOARD) {
            let master_ok = (device == MASTER_POINTER
                && matches!(
                    kind,
                    HOST_INPUT_KIND_MOTION
                        | HOST_INPUT_KIND_BUTTON_PRESS
                        | HOST_INPUT_KIND_BUTTON_RELEASE
                ))
                || (device == MASTER_KEYBOARD
                    && matches!(
                        kind,
                        HOST_INPUT_KIND_KEY_PRESS | HOST_INPUT_KIND_KEY_RELEASE
                    ));
            if !master_ok {
                return Err(Status::Invalid);
            }
        } else if !self.host_input_authorized(device) {
            return Err(Status::NotFound);
        }
        if let Some(_) = press_id {
            let press_ok = (kind == HOST_INPUT_KIND_BUTTON_PRESS && family)
                || (kind == HOST_INPUT_KIND_KEY_PRESS && !family);
            if !press_ok {
                return Err(Status::Invalid);
            }
        }
        if kind == HOST_INPUT_KIND_SCROLL
            && !self.host_input_scroll_fits(device, detail as u8, delta, None)
        {
            return Err(Status::Limit);
        }
        if kind == HOST_INPUT_KIND_BUTTON_PRESS {
            if let Some(axis) = self.host_input_native_axis(device, detail as u8) {
                let change = host_input_button_scroll_delta(detail as u8, axis);
                if !self.host_input_scroll_fits(device, axis, change, Some(detail as u8)) {
                    return Err(Status::Limit);
                }
            }
        }
        if kind == HOST_INPUT_KIND_TOUCH_BEGIN {
            if self.host_input.max_begin == u32::MAX {
                return Err(Status::Limit);
            }
            if detail <= self.host_input.max_begin {
                return Err(Status::Invalid);
            }
        }
        if matches!(
            kind,
            HOST_INPUT_KIND_TOUCH_UPDATE | HOST_INPUT_KIND_TOUCH_END
        ) {
            match self.host_input.input_touches.get(&(device, detail)) {
                Some(true) => {}
                _ => return Err(Status::NotFound),
            }
        }
        if self.host_input_queue_full() {
            return Err(Status::Limit);
        }
        if kind == HOST_INPUT_KIND_TOUCH_BEGIN {
            let device_count = self
                .host_input
                .input_touches
                .keys()
                .filter(|(other, _)| *other == device)
                .count();
            if device_count >= HOST_INPUT_MAX_TOUCHES_PER_DEVICE
                || self.host_input.input_touches.len() >= HOST_INPUT_MAX_TOUCHES
            {
                return Err(Status::Limit);
            }
        }
        let time = time_ms as u32;
        // Coordinates stay raw until dispatch commits the record, so the
        // current root at commit (not at queue admission) bounds the hit test
        // and wire pixel values.
        let (x, y) = if uses_xy { (root_x, root_y) } else { (0, 0) };
        let tracked_id = if press_id.is_some() {
            match crate::pairing::try_next_press_id() {
                Some(id) => Some(id),
                None => return Err(Status::Limit),
            }
        } else {
            None
        };
        let mut output_id = None;
        let record = match kind {
            HOST_INPUT_KIND_MOTION => {
                if device == MASTER_POINTER {
                    InputRecord::Motion {
                        x,
                        y,
                        time,
                        host_time_ms: time_ms,
                    }
                } else {
                    InputRecord::HostInputMotion {
                        device,
                        x,
                        y,
                        time,
                        host_time_ms: time_ms,
                    }
                }
            }
            HOST_INPUT_KIND_BUTTON_PRESS | HOST_INPUT_KIND_BUTTON_RELEASE => {
                let button = detail as u8;
                if device == MASTER_POINTER {
                    match kind {
                        HOST_INPUT_KIND_BUTTON_PRESS => InputRecord::ButtonPress {
                            button,
                            x,
                            y,
                            time,
                            host_time_ms: time_ms,
                        },
                        _ => InputRecord::ButtonRelease {
                            button,
                            x,
                            y,
                            time,
                            host_time_ms: time_ms,
                        },
                    }
                } else if kind == HOST_INPUT_KIND_BUTTON_PRESS {
                    let tracked = press_id.and_then(|_| tracked_id);
                    if let Some(id) = tracked {
                        self.insert_host_press(id, true, device, button);
                    }
                    output_id = tracked;
                    InputRecord::HostInputButtonPress {
                        device,
                        button,
                        x,
                        y,
                        time,
                        host_time_ms: time_ms,
                        press_id: tracked,
                    }
                } else {
                    InputRecord::HostButtonRelease {
                        device,
                        button,
                        x,
                        y,
                        time,
                        host_time_ms: time_ms,
                    }
                }
            }
            HOST_INPUT_KIND_KEY_PRESS | HOST_INPUT_KIND_KEY_RELEASE => {
                let keycode = detail as u8;
                if device == MASTER_KEYBOARD {
                    match kind {
                        HOST_INPUT_KIND_KEY_PRESS => InputRecord::KeyPress {
                            keycode,
                            x: self.host.seat.pointer_x,
                            y: self.host.seat.pointer_y,
                            time,
                            host_time_ms: time_ms,
                        },
                        _ => InputRecord::KeyRelease {
                            keycode,
                            x: self.host.seat.pointer_x,
                            y: self.host.seat.pointer_y,
                            time,
                            host_time_ms: time_ms,
                        },
                    }
                } else if kind == HOST_INPUT_KIND_KEY_PRESS {
                    let tracked = press_id.and_then(|_| tracked_id);
                    if let Some(id) = tracked {
                        self.insert_host_press(id, false, device, keycode);
                    }
                    output_id = tracked;
                    InputRecord::HostInputKeyPress {
                        device,
                        keycode,
                        time,
                        host_time_ms: time_ms,
                        press_id: tracked,
                    }
                } else {
                    InputRecord::HostInputKeyRelease {
                        device,
                        keycode,
                        time,
                        host_time_ms: time_ms,
                    }
                }
            }
            HOST_INPUT_KIND_SCROLL => InputRecord::HostInputScroll {
                device,
                axis: detail as u8,
                delta,
                time,
                host_time_ms: time_ms,
            },
            HOST_INPUT_KIND_TOUCH_BEGIN
            | HOST_INPUT_KIND_TOUCH_UPDATE
            | HOST_INPUT_KIND_TOUCH_END => InputRecord::HostInputTouch {
                device,
                touchid: detail,
                kind: kind as u8,
                x,
                y,
                time,
                host_time_ms: time_ms,
            },
            _ => return Err(Status::Invalid),
        };
        if kind == HOST_INPUT_KIND_TOUCH_BEGIN {
            self.host_input.max_begin = detail;
            self.host_input.input_touches.insert((device, detail), true);
        } else if kind == HOST_INPUT_KIND_TOUCH_END {
            self.host_input
                .input_touches
                .insert((device, detail), false);
        }
        self.host.seat.queue.push_back(record);
        self.wake();
        Ok(output_id)
    }

    pub(crate) fn host_input_queue_full(&self) -> bool {
        self.host.seat.queue.len()
            + self.host.seat.frozen.len()
            + self.host_input.scroll_pending.len()
            >= self.host.limits.max_queued_input
    }

    fn insert_host_press(&mut self, press_id: u64, pointer: bool, device: u16, code: u8) {
        let control = if pointer {
            PressControl::button(device, code)
        } else {
            PressControl::key(device, code)
        };
        self.pressing.presses.insert(
            press_id,
            TrackedPress {
                period: self.host.seat.period,
                control,
                location: PressLocation::Queued,
                replayed: false,
                recipients: Vec::new(),
                source: Some(device),
            },
        );
    }

    fn host_input_clamp(&self, x: i32, y: i32) -> (i32, i32) {
        (
            x.clamp(0, i32::from(self.root_width.saturating_sub(1))),
            y.clamp(0, i32::from(self.root_height.saturating_sub(1))),
        )
    }

    fn host_input_native_axis(&self, device: u16, button: u8) -> Option<u8> {
        match self.host_input_device_kind(device)? {
            HostInputDeviceKind::Pointer {
                vertical,
                horizontal,
            } => match button {
                4 | 5 if vertical => Some(2),
                6 | 7 if horizontal => Some(3),
                _ => None,
            },
            _ => None,
        }
    }

    fn host_input_scroll_fits(
        &self,
        device: u16,
        axis: u8,
        delta: i64,
        native_button: Option<u8>,
    ) -> bool {
        let current = self
            .host_input
            .scroll
            .get(&(device, axis))
            .map(|axis| axis.value)
            .unwrap_or(0);
        let (mut positive, mut negative) = (0i128, 0i128);
        // Replay pending records in dispatch order.  Each held button carries
        // its owning source and whether a per-press finish can still clear it;
        // a synchronous device revoke can also drop a slave's hold.  A release
        // clears held only when it comes from that owning source; a release
        // from another source is a no-op.
        let mut down: BTreeMap<u8, (u16, bool)> = self
            .host
            .seat
            .buttons
            .iter()
            .map(|button| {
                let source = self
                    .host_input_held_source(true, *button)
                    .unwrap_or(MASTER_POINTER);
                (
                    *button,
                    (source, self.host_input_button_down_cancellable(*button)),
                )
            })
            .collect();
        // A pending derived tail settles before same-device frozen records,
        // while unrelated devices may still dispatch ahead of it.
        let pending_scroll_devices: BTreeSet<u16> = self
            .host_input
            .scroll_pending
            .iter()
            .map(|progress| progress.device)
            .collect();
        for record in self.host.seat.frozen.iter().copied() {
            if host_input_record_device(record)
                .is_some_and(|other| pending_scroll_devices.contains(&other))
            {
                continue;
            }
            host_input_scroll_replay_record(
                record,
                device,
                axis,
                &mut down,
                &mut positive,
                &mut negative,
            );
        }
        // Every pending derived tail ends with its button released, so the
        // button cannot stay held once the tail settles.
        for progress in &self.host_input.scroll_pending {
            if self
                .host_input
                .scroll_emulated
                .contains(&(progress.device, progress.button))
                && matches!(down.get(&progress.button), Some((source, _)) if *source == progress.device)
            {
                down.remove(&progress.button);
            }
        }
        for record in self.host.seat.frozen.iter().copied() {
            if !host_input_record_device(record)
                .is_some_and(|other| pending_scroll_devices.contains(&other))
            {
                continue;
            }
            host_input_scroll_replay_record(
                record,
                device,
                axis,
                &mut down,
                &mut positive,
                &mut negative,
            );
        }
        for record in self.host.seat.queue.iter().copied() {
            host_input_scroll_replay_record(
                record,
                device,
                axis,
                &mut down,
                &mut positive,
                &mut negative,
            );
        }
        let candidate_counts = match native_button {
            Some(button) => down
                .get(&button)
                // Revoking the candidate's own device drops the queued press
                // together with the held control, so only another revocable
                // holder can let the candidate fire.
                .map(|(source, cancellable)| {
                    *cancellable || (*source != device && host_input_source_revocable(*source))
                })
                .unwrap_or(true),
            None => true,
        };
        let value = i128::from(current);
        if candidate_counts {
            host_input_add_scroll_delta(&mut positive, &mut negative, delta);
        }
        value + positive <= i128::from(i64::MAX) && value + negative >= i128::from(i64::MIN)
    }

    fn host_input_button_down_cancellable(&self, button: u8) -> bool {
        self.pressing.controls.iter().any(|(control, press_id)| {
            control.is_pointer()
                && control.code() == button
                && self
                    .pressing
                    .presses
                    .get(press_id)
                    .is_some_and(|press| press.location == PressLocation::Down)
        })
    }

    pub fn set_host_input_keymap(&mut self, keymap: HostInputKeymapData) -> Status {
        if !self.host_input_enabled() {
            return Status::Invalid;
        }
        if self.host.fatal {
            return Status::Fatal;
        }
        if self.host.stopped {
            return Status::Invalid;
        }
        if !valid_host_input_keymap(&keymap) || keymap.revision <= self.host_input.keymap.revision {
            return Status::Invalid;
        }
        if self.host.seat.activate_pending || self.host.seat.cancel_pending {
            return Status::Busy;
        }
        if self.host.seat.active
            && (!self.host.seat.queue.is_empty()
                || !self.host.seat.frozen.is_empty()
                || !self.host.seat.keys.is_empty())
        {
            return Status::Busy;
        }
        let previous = self.xkb_snapshot();
        let previous_keymap = self.host_input.keymap.clone();
        // Intern every enabled group name atomically before committing.
        let group_names: Vec<&[u8]> = (0..keymap.num_groups)
            .map(|group| keymap.group_name(group))
            .collect();
        let Ok(names) = self.atoms.intern_many_atomic(&group_names) else {
            return Status::Limit;
        };
        self.host_input.keymap = keymap;
        self.host_input.locked_group = 0;
        self.host_input.latched_group = 0;
        self.host_input_notify_keymap_changed(previous, &previous_keymap, &names);
        Status::Ok
    }

    /// Test harness hook, not part of the C ABI: leave room for exactly one
    /// new Atom so a keymap replacement that needs two names reaches the
    /// exhausted-table rollback path.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn test_leave_one_atom(&mut self) {
        self.atoms.leave_one_atom_for_test();
    }

    /// Test harness accessor: the committed host keymap snapshot.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn test_host_input_keymap(&self) -> &HostInputKeymapData {
        &self.host_input.keymap
    }

    /// Test harness accessor: existing Atom ID for `name` without interning.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn test_atom_id(&self, name: &[u8]) -> Option<u32> {
        self.atoms.id(name)
    }
}

fn host_input_button_scroll_delta(button: u8, axis: u8) -> i64 {
    match (button, axis) {
        (4, 2) | (6, 3) => -HOST_INPUT_SCROLL_UNIT,
        (5, 2) | (7, 3) => HOST_INPUT_SCROLL_UNIT,
        _ => 0,
    }
}

fn host_input_add_scroll_delta(positive: &mut i128, negative: &mut i128, delta: i64) {
    if delta >= 0 {
        *positive += i128::from(delta);
    } else {
        *negative += i128::from(delta);
    }
}

/// A granted slave can be revoked synchronously before a queued record is
/// dispatched, so its held control may disappear without a queued release.
fn host_input_source_revocable(source: u16) -> bool {
    !matches!(source, MASTER_POINTER | MASTER_KEYBOARD)
}

fn host_input_scroll_replay_record(
    record: InputRecord,
    device: u16,
    axis: u8,
    down: &mut BTreeMap<u8, (u16, bool)>,
    positive: &mut i128,
    negative: &mut i128,
) {
    match record {
        InputRecord::HostInputScroll {
            device: other,
            axis: other_axis,
            delta,
            ..
        } if other == device && other_axis == axis => {
            host_input_add_scroll_delta(positive, negative, delta);
        }
        InputRecord::HostInputButtonPress {
            device: other,
            button,
            press_id,
            ..
        } => {
            let counts = match down.get(&button) {
                Some((source, cancellable)) => {
                    *cancellable || (*source != other && host_input_source_revocable(*source))
                }
                None => true,
            };
            if !counts {
                return;
            }
            if other == device && (4..=7).contains(&button) {
                let change = host_input_button_scroll_delta(button, axis);
                host_input_add_scroll_delta(positive, negative, change);
            }
            if !matches!(down.get(&button), Some((_, true))) {
                down.insert(button, (other, press_id.is_some()));
            }
        }
        InputRecord::HostButtonRelease {
            device: other,
            button,
            ..
        } => {
            if matches!(down.get(&button), Some((source, _)) if *source == other) {
                down.remove(&button);
            }
        }
        InputRecord::ButtonPress { button, .. } => {
            if !down.contains_key(&button) {
                down.insert(button, (MASTER_POINTER, false));
            }
        }
        InputRecord::TrackedButtonPress { button, .. } => {
            if !down.contains_key(&button) {
                down.insert(button, (MASTER_POINTER, true));
            }
        }
        InputRecord::ButtonRelease { button, .. } => {
            if matches!(down.get(&button), Some((source, _)) if *source == MASTER_POINTER) {
                down.remove(&button);
            }
        }
        _ => {}
    }
}

fn valid_host_input_keymap(keymap: &HostInputKeymapData) -> bool {
    if keymap.revision == 0 || !(1..=4).contains(&keymap.num_groups) {
        return false;
    }
    let mut seen = BTreeSet::new();
    for group in 0..4usize {
        if group < keymap.num_groups as usize {
            let name = &keymap.group_names[group];
            let Some(end) = name.iter().position(|byte| *byte == 0) else {
                return false;
            };
            if end == 0 || end > 31 || !name[end..].iter().all(|byte| *byte == 0) {
                return false;
            }
            if !name[..end].iter().all(|byte| (0x20..=0x7e).contains(byte))
                || !seen.insert(name[..end].to_vec())
            {
                return false;
            }
        } else if keymap.group_names[group].iter().any(|byte| *byte != 0) {
            return false;
        }
    }
    for key in &keymap.keys {
        for (group, entry) in key.groups.iter().enumerate() {
            if group >= keymap.num_groups as usize {
                if *entry != HostInputKeyGroupData::default() {
                    return false;
                }
                continue;
            }
            let width = match entry.kind {
                0 => 1,
                1..=3 => 2,
                _ => return false,
            };
            if entry.symbols[width..].iter().any(|symbol| *symbol != 0) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
trait GroupPipe {
    fn pipe_effective(self, effective: u8) -> (u8, u8, u8);
}

#[cfg(test)]
impl GroupPipe for (u8, u8, u8) {
    fn pipe_effective(self, effective: u8) -> (u8, u8, u8) {
        let _ = self.0;
        (self.1, self.2, effective)
    }
}

impl Server {
    pub(crate) fn host_input_held_source(&self, pointer: bool, code: u8) -> Option<u16> {
        self.host_input.held_source.get(&(pointer, code)).copied()
    }

    /// Track which authorized source owns a committed master control.
    pub(crate) fn host_input_record_held(&mut self, pointer: bool, code: u8, device: u16) {
        self.host_input
            .held_source
            .entry((pointer, code))
            .or_insert(device);
    }

    pub(crate) fn host_input_clear_held(&mut self, pointer: bool, code: u8) {
        self.host_input.held_source.remove(&(pointer, code));
    }

    pub(crate) fn host_input_device_client_active(&self, client: ClientId) -> bool {
        self.clients
            .get(&client)
            .map(|record| record.state == ClientState::Active)
            .unwrap_or(false)
    }
}

impl Server {
    pub(crate) fn host_input_device_classes(&mut self, device: u16) -> Vec<XiClass> {
        let label_x = self.atoms.intern(b"Rel X", false).unwrap_or(0);
        let label_y = self.atoms.intern(b"Rel Y", false).unwrap_or(0);
        let label_v = self.atoms.intern(b"Rel Vert Scroll", false).unwrap_or(0);
        let label_h = self.atoms.intern(b"Rel Horiz Scroll", false).unwrap_or(0);
        let label_ax = self.atoms.intern(b"Abs X", false).unwrap_or(0);
        let label_ay = self.atoms.intern(b"Abs Y", false).unwrap_or(0);
        let source_label = if device == MASTER_POINTER {
            self.host_input.master_pointer_source
        } else if device == MASTER_KEYBOARD {
            self.host_input.master_keyboard_source
        } else {
            None
        };
        let source = source_label.filter(|source| self.host_input.devices.contains_key(source));
        let kind = source
            .and_then(|source| {
                self.host_input
                    .devices
                    .get(&source)
                    .map(|device| device.kind)
            })
            .or_else(|| self.host_input_device_kind(device));
        let class_source = source.unwrap_or(device);
        let Some(kind) = kind else {
            return Vec::new();
        };
        match kind {
            HostInputDeviceKind::Pointer {
                vertical,
                horizontal,
            } => {
                let mut classes = vec![
                    XiClass::Button {
                        sourceid: class_source,
                        num_buttons: 5,
                        state: vec![0],
                    },
                    XiClass::Valuator {
                        sourceid: class_source,
                        number: 0,
                        label: label_x,
                        min: -1,
                        max: -1,
                        value: 0,
                        resolution: 0,
                        mode: 0,
                    },
                    XiClass::Valuator {
                        sourceid: class_source,
                        number: 1,
                        label: label_y,
                        min: -1,
                        max: -1,
                        value: 0,
                        resolution: 0,
                        mode: 0,
                    },
                ];
                let (vertical, horizontal) = if device == MASTER_POINTER && source.is_none() {
                    (true, true)
                } else {
                    (vertical, horizontal)
                };
                if vertical {
                    classes.push(XiClass::Valuator {
                        sourceid: class_source,
                        number: 2,
                        label: label_v,
                        min: -1,
                        max: -1,
                        value: 0,
                        resolution: 0,
                        mode: 0,
                    });
                    classes.push(XiClass::Scroll {
                        sourceid: class_source,
                        number: 2,
                        scroll_type: 1,
                        flags: 2,
                        increment: 1,
                    });
                }
                if horizontal {
                    classes.push(XiClass::Valuator {
                        sourceid: class_source,
                        number: 3,
                        label: label_h,
                        min: -1,
                        max: -1,
                        value: 0,
                        resolution: 0,
                        mode: 0,
                    });
                    classes.push(XiClass::Scroll {
                        sourceid: class_source,
                        number: 3,
                        scroll_type: 2,
                        flags: 2,
                        increment: 1,
                    });
                }
                if device == MASTER_POINTER && source.is_none() {
                    classes.push(XiClass::Touch {
                        sourceid: class_source,
                        mode: 1,
                        num_touches: 5,
                    });
                }
                classes
            }
            HostInputDeviceKind::Keyboard => vec![XiClass::Key {
                sourceid: class_source,
                keys: (8..=255u32).collect(),
            }],
            HostInputDeviceKind::Touch => vec![
                XiClass::Valuator {
                    sourceid: class_source,
                    number: 0,
                    label: label_ax,
                    min: 0,
                    max: i32::from(self.root_width).saturating_sub(1),
                    value: 0,
                    resolution: 0,
                    mode: 1,
                },
                XiClass::Valuator {
                    sourceid: class_source,
                    number: 1,
                    label: label_ay,
                    min: 0,
                    max: i32::from(self.root_height).saturating_sub(1),
                    value: 0,
                    resolution: 0,
                    mode: 1,
                },
                XiClass::Touch {
                    sourceid: class_source,
                    mode: 1,
                    num_touches: 32,
                },
            ],
        }
    }

    pub(crate) fn host_input_emit_device_changed(&mut self, master: u16, reason: u8) {
        let major = self.xi2_major();
        if major == 0 {
            return;
        }
        let source = if master == MASTER_POINTER {
            self.host_input.master_pointer_source.unwrap_or(master)
        } else {
            self.host_input.master_keyboard_source.unwrap_or(master)
        };
        let classes = self.host_input_device_classes(master);
        let time = self.host.seat.time_ms;
        let targets: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| {
                client.state == ClientState::Active && client.xi2.selects(self.root, master, 1)
            })
            .map(|(id, _)| *id)
            .collect();
        for target in targets {
            let classes = classes.clone();
            self.send_xi2_record(target, |order, sequence| {
                encode_device_changed_event(
                    order,
                    major,
                    sequence,
                    &DeviceChangedEvent {
                        deviceid: master,
                        time,
                        sourceid: source,
                        reason,
                        classes,
                    },
                )
            });
        }
    }

    pub(crate) fn host_input_emit_hierarchy(&mut self, flags: u32, infos: &[HierarchyInfo]) {
        let major = self.xi2_major();
        if major == 0 {
            return;
        }
        let targets: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| {
                client.state == ClientState::Active && client.xi2.selects(self.root, 0, 11)
            })
            .map(|(id, _)| *id)
            .collect();
        for target in targets {
            let infos = infos.to_vec();
            self.send_xi2_record(target, |order, sequence| {
                encode_hierarchy_event(order, major, sequence, flags, &infos)
            });
        }
    }

    fn grant_host_device(
        &mut self,
        device: u16,
        detail: u32,
        _time_ms: u64,
    ) -> Result<Option<u64>, Status> {
        if u32::from(device) <= self.host_input.max_granted {
            return Err(Status::Invalid);
        }
        if self.host_input.max_granted >= u32::from(u16::MAX) {
            return Err(Status::Limit);
        }
        if self.host_input.devices.len() >= HOST_INPUT_MAX_DEVICES {
            return Err(Status::Limit);
        }
        let kind = match detail {
            2 => HostInputDeviceKind::Keyboard,
            4 => HostInputDeviceKind::Touch,
            value if value & 1 != 0 => HostInputDeviceKind::Pointer {
                vertical: value & 8 != 0,
                horizontal: value & 16 != 0,
            },
            _ => return Err(Status::Invalid),
        };
        self.host_input.max_granted = u32::from(device);
        self.host_input
            .devices
            .insert(device, HostInputDevice { kind });
        let info = HierarchyInfo {
            deviceid: device,
            attachment: kind.attachment(),
            device_type: kind.device_use() as u8,
            enabled: true,
            flags: 84,
        };
        self.host_input_emit_hierarchy(84, &[info]);
        Ok(None)
    }

    fn revoke_host_device(&mut self, device: u16, time_ms: u64) -> Result<Option<u64>, Status> {
        let Some(info) = self.host_input.devices.get(&device).copied() else {
            return Err(Status::NotFound);
        };
        let time = time_ms as u32;
        self.host.seat.set_host_time(time_ms);
        let previous = self.xkb_snapshot();
        self.host_input_end_device_touches(device, time);
        self.host
            .seat
            .queue
            .retain(|record| host_input_record_device(*record) != Some(device));
        self.host
            .seat
            .frozen
            .retain(|record| host_input_record_device(*record) != Some(device));
        self.host_input
            .scroll_pending
            .retain(|progress| progress.device != device);
        let removed: Vec<u64> = self
            .pressing
            .presses
            .iter()
            .filter(|(_, press)| press.source == Some(device))
            .map(|(id, _)| *id)
            .collect();
        for id in &removed {
            self.pressing.presses.remove(id);
        }
        self.pressing.controls.retain(|_, id| !removed.contains(id));
        self.host_input_release_device_held(device);
        self.xkb_notify_state(previous, 0, 0);
        self.host_input
            .input_touches
            .retain(|(other, _), _| *other != device);
        self.host_input
            .touches
            .retain(|(other, _), _| *other != device);
        self.host_input
            .scroll
            .retain(|(other, _), _| *other != device);
        self.clear_xi2_grab_for_source(device);
        self.xi2_passive_grabs.retain(|grab| grab.device != device);
        self.host_input.devices.remove(&device);
        let mut changed = Vec::new();
        if self.host_input.master_pointer_source == Some(device) {
            self.host_input.master_pointer_source = None;
            changed.push(MASTER_POINTER);
        }
        if self.host_input.master_keyboard_source == Some(device) {
            self.host_input.master_keyboard_source = None;
            changed.push(MASTER_KEYBOARD);
        }
        for master in changed {
            self.host_input_emit_device_changed(master, 2);
        }
        let row = HierarchyInfo {
            deviceid: device,
            attachment: info.kind.attachment(),
            device_type: info.kind.device_use() as u8,
            enabled: false,
            flags: 168,
        };
        self.host_input_emit_hierarchy(168, &[row]);
        let _ = time_ms;
        Ok(None)
    }

    fn host_input_notify_keymap_changed(
        &mut self,
        previous: crate::xkb::XkbSnapshot,
        old: &HostInputKeymapData,
        _names: &[u32],
    ) {
        let new = &self.host_input.keymap;
        let symbols_changed = old
            .keys
            .iter()
            .zip(new.keys.iter())
            .any(|(old, new)| old.groups != new.groups);
        let mods_changed = old
            .keys
            .iter()
            .zip(new.keys.iter())
            .any(|(old, new)| old.real_mods != new.real_mods);
        let names_changed = old.num_groups != new.num_groups
            || old
                .group_names
                .iter()
                .zip(new.group_names.iter())
                .any(|(old, new)| old != new);
        let map_changed = (if symbols_changed { 1u16 << 1 } else { 0 })
            | (if mods_changed { 1u16 << 2 } else { 0 });
        let group_mask = ((1u16 << new.num_groups.min(4)) - 1) as u8;
        let time = self.host.seat.time_ms;
        let xkb_event_base = self
            .registry
            .find_name(b"XKEYBOARD")
            .and_then(|extension| extension.event_base);
        let targets: Vec<(ClientId, u16, u32)> = self
            .clients
            .iter()
            .filter(|(_, client)| client.state == ClientState::Active)
            .map(|(id, client)| (*id, client.xkb.map_details, client.xkb.names_details))
            .collect();
        if symbols_changed || mods_changed || names_changed {
            for (target, _, _) in &targets {
                self.send_event(*target, None, |order, sequence| {
                    let mut bytes = [0u8; 32];
                    bytes[0] = 34;
                    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
                    bytes[4] = 1;
                    bytes[5] = 8;
                    bytes[6] = 248;
                    bytes
                });
            }
        }
        if let Some(event_base) = xkb_event_base {
            for (target, details, _) in &targets {
                let changed = details & map_changed;
                if changed == 0 {
                    continue;
                }
                let target = *target;
                self.send_event(target, None, |order, sequence| {
                    let mut bytes = [0u8; 32];
                    bytes[0] = event_base;
                    bytes[1] = 1;
                    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
                    bytes[4..8].copy_from_slice(&order.put_u32(time));
                    bytes[8] = 3;
                    bytes[10..12].copy_from_slice(&order.put_u16(changed));
                    bytes[12] = 8;
                    bytes[13] = 255;
                    bytes[16] = 8;
                    bytes[17] = 248;
                    bytes[24] = 8;
                    bytes[25] = 248;
                    bytes
                });
            }
            if names_changed {
                for (target, _, details) in &targets {
                    if details & (1 << 12) == 0 {
                        continue;
                    }
                    let target = *target;
                    self.send_event(target, None, |order, sequence| {
                        let mut bytes = [0u8; 32];
                        bytes[0] = event_base;
                        bytes[1] = 6;
                        bytes[2..4].copy_from_slice(&order.put_u16(sequence));
                        bytes[4..8].copy_from_slice(&order.put_u32(time));
                        bytes[8] = 3;
                        bytes[10..12].copy_from_slice(&order.put_u16(1 << 12));
                        bytes[19] = group_mask;
                        bytes[22] = 8;
                        bytes[23] = 248;
                        bytes
                    });
                }
            }
        }
        self.xkb_notify_state(previous, 0, 0);
    }
}

pub(crate) fn host_input_record_device(record: InputRecord) -> Option<u16> {
    match record {
        InputRecord::HostInputMotion { device, .. }
        | InputRecord::HostInputButtonPress { device, .. }
        | InputRecord::HostButtonRelease { device, .. }
        | InputRecord::HostInputKeyPress { device, .. }
        | InputRecord::HostInputKeyRelease { device, .. }
        | InputRecord::HostInputScroll { device, .. }
        | InputRecord::HostInputScrollButton { device, .. }
        | InputRecord::HostInputTouch { device, .. } => Some(device),
        InputRecord::HostInputSetGroup { .. } => Some(MASTER_KEYBOARD),
        _ => None,
    }
}

impl Server {
    fn host_input_ensure_master_source(&mut self, pointer: bool, slave: u16) {
        if pointer {
            if self.host_input.master_pointer_source != Some(slave) {
                self.host_input.master_pointer_source = Some(slave);
                self.host_input_emit_device_changed(MASTER_POINTER, 1);
            }
        } else if self.host_input.master_keyboard_source != Some(slave) {
            self.host_input.master_keyboard_source = Some(slave);
            self.host_input_emit_device_changed(MASTER_KEYBOARD, 1);
        }
    }

    pub(crate) fn host_input_ensure_builtin_source(&mut self, pointer: bool) {
        if pointer {
            if self.host_input.master_pointer_source.is_some() {
                self.host_input.master_pointer_source = None;
                self.host_input_emit_device_changed(MASTER_POINTER, 2);
            }
        } else if self.host_input.master_keyboard_source.is_some() {
            self.host_input.master_keyboard_source = None;
            self.host_input_emit_device_changed(MASTER_KEYBOARD, 2);
        }
    }

    pub(crate) fn apply_host_input_record(&mut self, record: InputRecord) {
        match record {
            InputRecord::HostInputSetGroup { group, latch, .. } => {
                let count = u16::from(self.host_input.keymap.num_groups.max(1));
                if latch {
                    let offset = (u16::from(group) + count
                        - u16::from(self.host_input.locked_group))
                        % count;
                    self.host_input.latched_group = offset as u8;
                } else {
                    self.host_input.locked_group = group;
                    self.host_input.latched_group = 0;
                }
            }
            InputRecord::HostInputMotion { device, x, y, .. } => {
                if !self.host_input_authorized(device) {
                    return;
                }
                let (x, y) = self.host_input_clamp(x, y);
                self.host_input_ensure_master_source(true, device);
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                let window = self.pointer_target();
                self.emit_xi2_device_full(
                    crate::xinput::MOTION,
                    0,
                    device,
                    device,
                    Some(device),
                    window,
                    vec![0, 0],
                    Vec::new(),
                    None,
                );
                if self.host_input_slave_grabbed(device) {
                    return;
                }
                let delivered = self.emit_xi2_device_full(
                    crate::xinput::MOTION,
                    0,
                    MASTER_POINTER,
                    device,
                    Some(device),
                    window,
                    vec![0, 0],
                    Vec::new(),
                    None,
                );
                if !delivered {
                    self.emit_host_core_pointer(6, 0, crate::input::POINTER_MOTION_MASK);
                }
            }
            InputRecord::HostInputButtonPress {
                device,
                button,
                x,
                y,
                press_id,
                ..
            } => {
                let kind = self.host_input_device_kind(device);
                let native_axis = self.host_input_native_axis(device, button);
                if !self.host_input_authorized(device)
                    || !matches!(kind, Some(HostInputDeviceKind::Pointer { .. }))
                {
                    return;
                }
                let (x, y) = self.host_input_clamp(x, y);
                self.host_input_ensure_master_source(true, device);
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                let already = self.host_input_held_source(true, button).is_some()
                    || self.host.seat.buttons.contains(&button);
                if already {
                    if let Some(id) = press_id {
                        self.pressing.presses.remove(&id);
                    }
                    return;
                }
                if let Some(id) = press_id {
                    if let Some(press) = self.pressing.presses.get_mut(&id) {
                        press.location = PressLocation::Down;
                    }
                    self.pressing
                        .controls
                        .insert(PressControl::button(device, button), id);
                }
                let window = self.pointer_target();
                self.emit_xi2_device_full(
                    crate::xinput::BUTTON_PRESS,
                    u32::from(button),
                    device,
                    device,
                    Some(device),
                    window,
                    Vec::new(),
                    Vec::new(),
                    press_id,
                );
                let slave_only = self.host_input_slave_grabbed(device);
                if !slave_only {
                    let delivered = self.emit_xi2_device_full(
                        crate::xinput::BUTTON_PRESS,
                        u32::from(button),
                        MASTER_POINTER,
                        device,
                        Some(device),
                        window,
                        Vec::new(),
                        Vec::new(),
                        press_id,
                    );
                    if !delivered {
                        let core =
                            self.emit_host_core_pointer(4, button, crate::input::BUTTON_PRESS_MASK);
                        let grab = self.host.seat.pointer_grab.map(|grab| grab.generation);
                        if let Some(id) = press_id {
                            for (client, recipient_window) in core {
                                self.record_press_recipient(
                                    id,
                                    client,
                                    recipient_window,
                                    crate::pairing::PressFamily::Core,
                                    MASTER_POINTER,
                                    device,
                                    Some(device),
                                    grab,
                                );
                            }
                        }
                    }
                    self.host.seat.buttons.insert(button);
                }
                self.host_input_record_held(true, button, device);
                if let Some(axis) = native_axis {
                    let delta = host_input_button_scroll_delta(button, axis);
                    if delta != 0 {
                        let entry = self.host_input.scroll.entry((device, axis)).or_default();
                        entry.value = entry.value.saturating_add(delta);
                        let value = entry.value;
                        let bits = vec![1u32 << u32::from(axis)];
                        let window = self.pointer_target();
                        let _ = self.emit_xi2_device_full_flags(
                            crate::xinput::MOTION,
                            0,
                            device,
                            device,
                            Some(device),
                            window,
                            vec![value],
                            bits.clone(),
                            1 << 16,
                            None,
                        );
                        if !slave_only {
                            let _ = self.emit_xi2_device_full_flags(
                                crate::xinput::MOTION,
                                0,
                                MASTER_POINTER,
                                device,
                                Some(device),
                                window,
                                vec![value],
                                bits,
                                1 << 16,
                                None,
                            );
                        }
                    }
                }
            }
            InputRecord::HostButtonRelease {
                device,
                button,
                x,
                y,
                ..
            } => {
                if !self.host_input_authorized(device) {
                    return;
                }
                let (x, y) = self.host_input_clamp(x, y);
                self.host_input_ensure_master_source(true, device);
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                if self.host_input_held_source(true, button) != Some(device) {
                    return;
                }
                let window = self.pointer_target();
                let master_committed = self.host.seat.buttons.contains(&button);
                self.emit_xi2_device_full(
                    crate::xinput::BUTTON_RELEASE,
                    u32::from(button),
                    device,
                    device,
                    Some(device),
                    window,
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                if master_committed {
                    let delivered = self.emit_xi2_device_full(
                        crate::xinput::BUTTON_RELEASE,
                        u32::from(button),
                        MASTER_POINTER,
                        device,
                        Some(device),
                        window,
                        Vec::new(),
                        Vec::new(),
                        None,
                    );
                    if !delivered {
                        self.emit_host_core_pointer(5, button, crate::input::BUTTON_RELEASE_MASK);
                    }
                    self.host.seat.buttons.remove(&button);
                    self.host_end_core_pointer_grab_if_released();
                }
                self.host_input_clear_held(true, button);
                self.close_press_on_control_release(PressControl::button(device, button));
            }
            InputRecord::HostInputKeyPress {
                device,
                keycode,
                press_id,
                ..
            } => {
                if !self.host_input_authorized(device)
                    || !matches!(
                        self.host_input_device_kind(device),
                        Some(HostInputDeviceKind::Keyboard)
                    )
                {
                    return;
                }
                self.host_input_ensure_master_source(false, device);
                let already = self.host_input_held_source(false, keycode).is_some()
                    || self.host.seat.keys.contains(&keycode);
                if already {
                    if let Some(id) = press_id {
                        self.pressing.presses.remove(&id);
                    }
                    return;
                }
                let state = self.host_input_state_mask();
                if let Some(id) = press_id {
                    if let Some(press) = self.pressing.presses.get_mut(&id) {
                        press.location = PressLocation::Down;
                    }
                    self.pressing
                        .controls
                        .insert(PressControl::key(device, keycode), id);
                }
                let window = self.key_target();
                self.emit_xi2_device_full(
                    crate::xinput::KEY_PRESS,
                    u32::from(keycode),
                    device,
                    device,
                    Some(device),
                    window,
                    Vec::new(),
                    Vec::new(),
                    press_id,
                );
                let slave_only = self.host_input_slave_grabbed(device);
                if !slave_only {
                    let delivered = self.emit_xi2_device_full(
                        crate::xinput::KEY_PRESS,
                        u32::from(keycode),
                        MASTER_KEYBOARD,
                        device,
                        Some(device),
                        window,
                        Vec::new(),
                        Vec::new(),
                        press_id,
                    );
                    if !delivered {
                        let core = self.emit_host_core_key(keycode, true, state);
                        let grab = self.host.seat.keyboard_grab.map(|grab| grab.generation);
                        if let Some(id) = press_id {
                            for (client, recipient_window) in core {
                                self.record_press_recipient(
                                    id,
                                    client,
                                    recipient_window,
                                    crate::pairing::PressFamily::Core,
                                    MASTER_KEYBOARD,
                                    device,
                                    Some(device),
                                    grab,
                                );
                            }
                        }
                    }
                    self.host.seat.keys.insert(keycode);
                }
                self.host_input_record_held(false, keycode, device);
                if keycode != 0 {
                    let mapped = self.host_input.keymap.mapped(keycode);
                    if mapped && self.host_input.latched_group != 0 {
                        // Non-modifier first down consumes the latched group.
                        if self.host_input.keymap.real_mods(keycode) == 0 {
                            self.host_input.latched_group = 0;
                        }
                    }
                }
            }
            InputRecord::HostInputKeyRelease {
                device, keycode, ..
            } => {
                if !self.host_input_authorized(device) {
                    return;
                }
                self.host_input_ensure_master_source(false, device);
                if self.host_input_held_source(false, keycode) != Some(device) {
                    return;
                }
                let state = self.host_input_state_mask();
                let master_committed = self.host.seat.keys.contains(&keycode);
                let window = self.key_target();
                self.emit_xi2_device_full(
                    crate::xinput::KEY_RELEASE,
                    u32::from(keycode),
                    device,
                    device,
                    Some(device),
                    window,
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                if master_committed {
                    let delivered = self.emit_xi2_device_full(
                        crate::xinput::KEY_RELEASE,
                        u32::from(keycode),
                        MASTER_KEYBOARD,
                        device,
                        Some(device),
                        window,
                        Vec::new(),
                        Vec::new(),
                        None,
                    );
                    if !delivered {
                        self.emit_host_core_key(keycode, false, state);
                    }
                    self.host.seat.keys.remove(&keycode);
                    self.host_end_core_keyboard_grab_if_released();
                }
                self.host_input_clear_held(false, keycode);
                self.close_press_on_control_release(PressControl::key(device, keycode));
            }
            InputRecord::HostInputScroll {
                device,
                axis,
                delta,
                ..
            } => {
                if !self.host_input_authorized(device) {
                    return;
                }
                self.host_input_ensure_master_source(true, device);
                let entry = self.host_input.scroll.entry((device, axis)).or_default();
                let total = i128::from(entry.remainder) + i128::from(delta);
                let ticks = (total / i128::from(HOST_INPUT_SCROLL_UNIT)) as i64;
                entry.remainder = (total % i128::from(HOST_INPUT_SCROLL_UNIT)) as i64;
                let value = entry.value.saturating_add(delta);
                entry.value = value;
                let bits = vec![1u32 << u32::from(axis)];
                let window = self.pointer_target();
                self.emit_xi2_device_full(
                    crate::xinput::MOTION,
                    0,
                    device,
                    device,
                    Some(device),
                    window,
                    vec![value],
                    bits.clone(),
                    None,
                );
                if !self.host_input_slave_grabbed(device) {
                    let _ = self.emit_xi2_device_full(
                        crate::xinput::MOTION,
                        0,
                        MASTER_POINTER,
                        device,
                        Some(device),
                        window,
                        vec![value],
                        bits,
                        None,
                    );
                }
                self.host_input_emit_scroll_ticks(device, axis, ticks);
            }
            InputRecord::HostInputTouch {
                device,
                touchid,
                kind,
                x,
                y,
                time,
                ..
            } => {
                if !self.host_input_authorized(device) {
                    return;
                }
                let (x, y) = self.host_input_clamp(x, y);
                match kind {
                    k if k == HOST_INPUT_KIND_TOUCH_BEGIN as u8 => {
                        let hit = self.hit_test_at(x, y);
                        let mut path = Vec::new();
                        let mut current = Some(hit);
                        while let Some(window) = current {
                            path.push(window);
                            if window == self.root {
                                break;
                            }
                            current = self.windows.get(&window).map(|r| r.parent);
                        }
                        let mut candidates = Vec::new();
                        let mods = u32::from(self.xkb_snapshot().mods) & 0xFF;
                        let any_modifier = 1u32 << 31;
                        let active_grab = self.xi2_grab_for(device).filter(|grab| {
                            grab.selects(xserver_wire::xi2::EVTYPE_TOUCH_BEGIN)
                                && self.windows.contains_key(&grab.window)
                                && self.xi2_touch_admitted(grab.owner)
                        });
                        if let Some(grab) = active_grab {
                            let owns = self
                                .clients
                                .get(&grab.owner)
                                .map(|client| {
                                    client.xi2.selects_touch(
                                        grab.window,
                                        device,
                                        xserver_wire::xi2::EVTYPE_TOUCH_OWNERSHIP,
                                    )
                                })
                                .unwrap_or(false);
                            candidates.push(HostInputTouchCandidate {
                                client: grab.owner,
                                window: grab.window,
                                owns_events: owns,
                                accepted: false,
                                begun: false,
                                ended: false,
                                retired: false,
                                grab_generation: Some(grab.generation),
                            });
                        }
                        let has_active = !candidates.is_empty();
                        for window in path.iter().rev().copied() {
                            if !self.window_viewable(window) {
                                continue;
                            }
                            for grab in &self.xi2_passive_grabs {
                                if grab.device != device
                                    || grab.grab_type != 4
                                    || grab.window != window
                                    || !(grab.detail == 0 || grab.detail == touchid)
                                {
                                    continue;
                                }
                                let owner = self.clients.get(&grab.owner);
                                if !owner
                                    .map(|client| client.state == ClientState::Active)
                                    .unwrap_or(false)
                                {
                                    continue;
                                }
                                if !self.xi2_touch_admitted(grab.owner) {
                                    continue;
                                }
                                if !grab.modifiers.iter().any(|modifier| {
                                    modifier & !any_modifier == mods || modifier & any_modifier != 0
                                }) {
                                    continue;
                                }
                                let owns = owner
                                    .map(|client| {
                                        client.xi2.selects_touch(
                                            grab.window,
                                            device,
                                            xserver_wire::xi2::EVTYPE_TOUCH_OWNERSHIP,
                                        )
                                    })
                                    .unwrap_or(false);
                                if candidates.iter().any(|candidate| {
                                    candidate.client == grab.owner
                                        && candidate.window == grab.window
                                }) {
                                    continue;
                                }
                                candidates.push(HostInputTouchCandidate {
                                    client: grab.owner,
                                    window: grab.window,
                                    owns_events: owns,
                                    accepted: false,
                                    begun: false,
                                    ended: false,
                                    retired: false,
                                    grab_generation: Some(grab.generation),
                                });
                            }
                        }
                        let has_grab = has_active || !candidates.is_empty();
                        'subscribers: for window in &path {
                            let mut found = false;
                            for (client, record) in &self.clients {
                                if record.state != ClientState::Active {
                                    continue;
                                }
                                if !self.xi2_touch_admitted(*client) {
                                    continue;
                                }
                                if record.xi2.selects_touch(
                                    *window,
                                    device,
                                    xserver_wire::xi2::EVTYPE_TOUCH_BEGIN,
                                ) {
                                    if candidates.iter().any(|candidate| {
                                        candidate.client == *client && candidate.window == *window
                                    }) {
                                        found = true;
                                        continue;
                                    }
                                    candidates.push(HostInputTouchCandidate {
                                        client: *client,
                                        window: *window,
                                        owns_events: record.xi2.selects_touch(
                                            *window,
                                            device,
                                            xserver_wire::xi2::EVTYPE_TOUCH_OWNERSHIP,
                                        ),
                                        accepted: !has_grab,
                                        begun: false,
                                        ended: false,
                                        retired: false,
                                        grab_generation: None,
                                    });
                                    found = true;
                                }
                            }
                            if found {
                                break 'subscribers;
                            }
                        }
                        let mut sequence = HostInputTouchSequence {
                            device,
                            touchid,
                            x,
                            y,
                            time,
                            candidates,
                            owner: 0,
                            physical_open: true,
                            updates_sent: false,
                        };
                        if !sequence.candidates.is_empty() {
                            self.host_input_send_touch(
                                &mut sequence,
                                xserver_wire::xi2::EVTYPE_TOUCH_BEGIN,
                                0,
                            );
                            self.host_input_send_touch_ownership(&sequence, 0);
                            for index in 1..sequence.candidates.len() {
                                if sequence.candidates[index].owns_events {
                                    self.host_input_send_touch_at(
                                        &mut sequence,
                                        index,
                                        xserver_wire::xi2::EVTYPE_TOUCH_BEGIN,
                                        0,
                                    );
                                }
                            }
                        }
                        self.host_input.touches.insert((device, touchid), sequence);
                    }
                    k if k == HOST_INPUT_KIND_TOUCH_UPDATE as u8 => {
                        if let Some(mut sequence) =
                            self.host_input.touches.remove(&(device, touchid))
                        {
                            sequence.x = x;
                            sequence.y = y;
                            sequence.time = time;
                            if !sequence.candidates.is_empty() {
                                self.host_input_send_touch(
                                    &mut sequence,
                                    xserver_wire::xi2::EVTYPE_TOUCH_UPDATE,
                                    0,
                                );
                                let owner = sequence.owner;
                                for index in 0..sequence.candidates.len() {
                                    if index != owner
                                        && sequence.candidates[index].owns_events
                                        && !sequence.candidates[index].ended
                                    {
                                        self.host_input_send_touch_at(
                                            &mut sequence,
                                            index,
                                            xserver_wire::xi2::EVTYPE_TOUCH_UPDATE,
                                            0,
                                        );
                                    }
                                }
                            }
                            self.host_input.touches.insert((device, touchid), sequence);
                        }
                    }
                    k if k == HOST_INPUT_KIND_TOUCH_END as u8 => {
                        if let Some(mut sequence) =
                            self.host_input.touches.remove(&(device, touchid))
                        {
                            sequence.x = x;
                            sequence.y = y;
                            sequence.time = time;
                            if self.host_input_end_touch_sequence(&mut sequence) {
                                self.host_input.touches.insert((device, touchid), sequence);
                            } else {
                                self.host_input.input_touches.remove(&(device, touchid));
                            }
                        }
                    }
                    _ => {}
                }
            }
            InputRecord::HostInputScrollButton {
                device,
                button,
                press,
                ..
            } => {
                if self.host_input_authorized(device) {
                    self.host_input_apply_scroll_button_step(device, button, press);
                }
            }
            _ => {}
        }
    }

    fn host_input_end_touch_sequence(&mut self, sequence: &mut HostInputTouchSequence) -> bool {
        sequence.physical_open = false;
        let owner = sequence.owner;
        if owner < sequence.candidates.len()
            && sequence.candidates[owner].begun
            && !sequence.candidates[owner].ended
        {
            self.host_input_send_touch(sequence, xserver_wire::xi2::EVTYPE_TOUCH_END, 0);
        }
        for index in 0..sequence.candidates.len() {
            if index == owner {
                continue;
            }
            if sequence.candidates[index].begun && !sequence.candidates[index].ended {
                self.host_input_send_touch_at(
                    sequence,
                    index,
                    xserver_wire::xi2::EVTYPE_TOUCH_UPDATE,
                    1 << 16,
                );
            }
        }
        sequence.candidates.iter().any(|candidate| !candidate.ended)
    }

    /// Settle touch records discarded by an active-to-active mapping change.
    /// Touch numbers stay monotonic; a dropped BEGIN frees its slot, and a
    /// dropped END terminates an already-started view with the last committed
    /// coordinates and the dropped END's time.
    pub(crate) fn host_input_settle_dropped_touches(
        &mut self,
        begins: &BTreeSet<(u16, u32)>,
        ends: &[(u16, u32, u32)],
    ) {
        for key in begins {
            self.host_input.input_touches.remove(key);
        }
        for (device, touchid, time) in ends {
            let key = (*device, *touchid);
            if let Some(mut sequence) = self.host_input.touches.remove(&key) {
                sequence.time = *time;
                if self.host_input_end_touch_sequence(&mut sequence) {
                    self.host_input.touches.insert(key, sequence);
                } else {
                    self.host_input.input_touches.remove(&key);
                }
            } else {
                self.host_input.input_touches.remove(&key);
            }
        }
    }

    /// Build release records for committed controls whose pending release is
    /// among the records an active-to-active mapping change discards.  A
    /// scroll-derived press whose continuation is discarded is always settled.
    pub(crate) fn host_input_mapping_settlements(
        &self,
        dropped: &[InputRecord],
    ) -> Vec<InputRecord> {
        let mut records: BTreeMap<(bool, u8, u16), InputRecord> = BTreeMap::new();
        let x = self.host.seat.pointer_x;
        let y = self.host.seat.pointer_y;
        let time = self.host.seat.time_ms;
        let host_time_ms = self.host.seat.host_time_ms;
        for record in dropped {
            match *record {
                InputRecord::HostButtonRelease { device, button, .. } => {
                    if self.host_input_held_source(true, button) == Some(device) {
                        records.entry((true, button, device)).or_insert(
                            InputRecord::HostButtonRelease {
                                device,
                                button,
                                x,
                                y,
                                time,
                                host_time_ms,
                            },
                        );
                    }
                }
                InputRecord::HostInputKeyRelease {
                    device, keycode, ..
                } => {
                    if self.host_input_held_source(false, keycode) == Some(device) {
                        records.entry((false, keycode, device)).or_insert(
                            InputRecord::HostInputKeyRelease {
                                device,
                                keycode,
                                time,
                                host_time_ms,
                            },
                        );
                    }
                }
                InputRecord::ButtonRelease { button, .. } => {
                    let held = if self.host_input_enabled() {
                        self.host_input_held_source(true, button) == Some(MASTER_POINTER)
                    } else {
                        self.host.seat.buttons.contains(&button)
                    };
                    if held {
                        records.entry((true, button, MASTER_POINTER)).or_insert(
                            InputRecord::ButtonRelease {
                                button,
                                x,
                                y,
                                time,
                                host_time_ms,
                            },
                        );
                    }
                }
                InputRecord::KeyRelease { keycode, .. } => {
                    let held = if self.host_input_enabled() {
                        self.host_input_held_source(false, keycode) == Some(MASTER_KEYBOARD)
                    } else {
                        self.host.seat.keys.contains(&keycode)
                    };
                    if held {
                        records.entry((false, keycode, MASTER_KEYBOARD)).or_insert(
                            InputRecord::KeyRelease {
                                keycode,
                                x,
                                y,
                                time,
                                host_time_ms,
                            },
                        );
                    }
                }
                _ => {}
            }
        }
        for (device, button) in &self.host_input.scroll_emulated {
            records.insert(
                (true, *button, *device),
                InputRecord::HostInputScrollButton {
                    device: *device,
                    button: *button,
                    press: false,
                    time,
                    host_time_ms,
                },
            );
        }
        records.into_values().collect()
    }

    fn host_input_send_touch(
        &mut self,
        sequence: &mut HostInputTouchSequence,
        evtype: u16,
        flags: u32,
    ) {
        let major = self.xi2_major();
        if major == 0 {
            return;
        }
        let root = self.root;
        let time = sequence.time;
        let x = sequence.x;
        let y = sequence.y;
        let touchid = sequence.touchid;
        let device = sequence.device;
        let snapshot = self.xkb_snapshot();
        let mods = u32::from(snapshot.mods);
        let mut buttons = vec![0u32];
        for button in &self.host.seat.buttons {
            let bit = u32::from(*button);
            if bit < 32 {
                buttons[0] |= 1 << bit;
            }
        }
        let index = sequence.owner;
        let Some(candidate) = sequence.candidates.get_mut(index) else {
            return;
        };
        if candidate.ended || !self.host_input_device_client_active(candidate.client) {
            return;
        }
        let window = candidate.window;
        let Some(origin) = self.window_root_origin(window) else {
            return;
        };
        let client = candidate.client;
        if evtype == xserver_wire::xi2::EVTYPE_TOUCH_BEGIN {
            candidate.begun = true;
        }
        if evtype == xserver_wire::xi2::EVTYPE_TOUCH_UPDATE {
            sequence.updates_sent = true;
        }
        if evtype == xserver_wire::xi2::EVTYPE_TOUCH_END {
            candidate.ended = true;
        }
        let value = xserver_wire::xi2::DeviceEvent {
            evtype,
            deviceid: device,
            sourceid: device,
            time,
            detail: touchid,
            root,
            event: window,
            child: 0,
            root_x: crate::xinput::fp1616(x),
            root_y: crate::xinput::fp1616(y),
            event_x: crate::xinput::fp1616(x - origin.0),
            event_y: crate::xinput::fp1616(y - origin.1),
            mods,
            mod_latched: 0,
            mod_locked: 0,
            mod_effective: mods,
            group_base: 0,
            group_latched: snapshot.latched_group,
            group_locked: snapshot.locked_group,
            group_effective: snapshot.group,
            flags,
            buttons,
            valuator_bits: vec![3],
            axes: vec![i64::from(x) << 32, i64::from(y) << 32],
        };
        self.send_xi2_record(client, |order, sequence| {
            xserver_wire::xi2::encode_device_event(order, major, sequence, &value)
        });
    }

    fn host_input_end_device_touches(&mut self, device: u16, time: u32) {
        let keys: Vec<(u16, u32)> = self
            .host_input
            .touches
            .keys()
            .filter(|(other, _)| *other == device)
            .copied()
            .collect();
        for key in keys {
            let Some(mut sequence) = self.host_input.touches.remove(&key) else {
                continue;
            };
            sequence.time = time;
            for index in 0..sequence.candidates.len() {
                let begun = sequence.candidates[index].begun && !sequence.candidates[index].ended;
                if !begun {
                    continue;
                }
                let candidate = sequence.candidates[index].clone();
                let major = self.xi2_major();
                if major == 0 {
                    break;
                }
                if !self.host_input_device_client_active(candidate.client) {
                    continue;
                }
                let Some(origin) = self.window_root_origin(candidate.window) else {
                    continue;
                };
                let root = self.root;
                let snapshot = self.xkb_snapshot();
                let mods = u32::from(snapshot.mods);
                let x = sequence.x;
                let y = sequence.y;
                let value = xserver_wire::xi2::DeviceEvent {
                    evtype: xserver_wire::xi2::EVTYPE_TOUCH_END,
                    deviceid: device,
                    sourceid: device,
                    time,
                    detail: sequence.touchid,
                    root,
                    event: candidate.window,
                    child: 0,
                    root_x: crate::xinput::fp1616(x),
                    root_y: crate::xinput::fp1616(y),
                    event_x: crate::xinput::fp1616(x - origin.0),
                    event_y: crate::xinput::fp1616(y - origin.1),
                    mods,
                    mod_latched: 0,
                    mod_locked: 0,
                    mod_effective: mods,
                    group_base: 0,
                    group_latched: snapshot.latched_group,
                    group_locked: snapshot.locked_group,
                    group_effective: snapshot.group,
                    flags: 0,
                    buttons: vec![0],
                    valuator_bits: vec![3],
                    axes: vec![i64::from(x) << 32, i64::from(y) << 32],
                };
                self.send_xi2_record(candidate.client, |order, sequence| {
                    xserver_wire::xi2::encode_device_event(order, major, sequence, &value)
                });
                sequence.candidates[index].ended = true;
            }
        }
    }
}

impl Server {
    fn host_input_scroll_progress_record(progress: HostInputScrollProgress) -> InputRecord {
        InputRecord::HostInputScrollButton {
            device: progress.device,
            button: progress.button,
            press: progress.next_press,
            time: progress.time,
            host_time_ms: progress.host_time_ms,
        }
    }

    fn host_input_scroll_progress_runnable(&self, progress: HostInputScrollProgress) -> bool {
        !self.host_record_is_frozen(Self::host_input_scroll_progress_record(progress))
    }

    pub(crate) fn host_input_runnable_scroll_devices(&self) -> BTreeSet<u16> {
        self.host_input
            .scroll_pending
            .iter()
            .filter(|progress| self.host_input_scroll_progress_runnable(**progress))
            .map(|progress| progress.device)
            .collect()
    }

    pub(crate) fn host_input_pending_scroll_runnable(&self) -> bool {
        self.host_input
            .scroll_pending
            .iter()
            .any(|progress| self.host_input_scroll_progress_runnable(*progress))
    }

    pub(crate) fn host_input_take_scroll_record(&mut self) -> Option<InputRecord> {
        let index = self
            .host_input
            .scroll_pending
            .iter()
            .position(|progress| self.host_input_scroll_progress_runnable(*progress))?;
        let mut progress = *self.host_input.scroll_pending.get(index)?;
        let record = Self::host_input_scroll_progress_record(progress);
        if progress.next_press {
            progress.next_press = false;
        } else {
            progress.remaining_ticks = progress.remaining_ticks.saturating_sub(1);
            if progress.remaining_ticks == 0 {
                self.host_input.scroll_pending.remove(index);
                return Some(record);
            } else {
                progress.next_press = true;
            }
        }
        self.host_input.scroll_pending[index] = progress;
        Some(record)
    }

    pub(crate) fn host_input_slave_grabbed(&self, device: u16) -> bool {
        !matches!(device, MASTER_POINTER | MASTER_KEYBOARD) && self.xi2_grabs.contains_key(&device)
    }

    fn host_input_emit_scroll_ticks(&mut self, device: u16, axis: u8, ticks: i64) {
        if ticks == 0 {
            return;
        }
        let button = match (axis, ticks > 0) {
            (2, true) => 5,
            (2, false) => 4,
            (3, true) => 7,
            (3, false) => 6,
            _ => return,
        };
        if self.host.seat.buttons.contains(&button)
            || self.host_input_held_source(true, button).is_some()
        {
            return;
        }
        let time = self.host.seat.time_ms;
        let host_time_ms = self.host.seat.host_time_ms;
        let mut remaining = ticks.unsigned_abs();
        let mut next_press = true;
        let mut steps = 0u32;
        while remaining > 0 {
            let scroll_record = InputRecord::HostInputScrollButton {
                device,
                button,
                press: next_press,
                time,
                host_time_ms,
            };
            if self.host_record_is_frozen(scroll_record) || steps >= 16 {
                self.host_input
                    .scroll_pending
                    .push_back(HostInputScrollProgress {
                        device,
                        button,
                        time,
                        host_time_ms,
                        next_press,
                        remaining_ticks: remaining,
                    });
                return;
            }
            self.host_input_apply_scroll_button_step(device, button, next_press);
            steps += 1;
            if next_press {
                next_press = false;
            } else {
                next_press = true;
                remaining -= 1;
            }
        }
    }

    fn host_input_apply_scroll_button_step(&mut self, device: u16, button: u8, press: bool) {
        if press {
            if self.host.seat.buttons.contains(&button)
                || self.host_input.scroll_emulated.contains(&(device, button))
            {
                return;
            }
            let include_master = !self.host_input_slave_grabbed(device);
            self.host_input_emit_emulated_button(device, button, true, include_master);
            if include_master {
                self.host.seat.buttons.insert(button);
            }
            self.host_input.scroll_emulated.insert((device, button));
            self.host_input_record_held(true, button, device);
        } else {
            if !self.host_input.scroll_emulated.contains(&(device, button)) {
                return;
            }
            let include_master = self.host.seat.buttons.contains(&button);
            self.host_input_emit_emulated_button(device, button, false, include_master);
            self.host_input.scroll_emulated.remove(&(device, button));
            if include_master {
                self.host.seat.buttons.remove(&button);
                self.host_end_core_pointer_grab_if_released();
            }
            self.host_input_clear_held(true, button);
        }
    }

    fn host_input_emit_emulated_button(
        &mut self,
        device: u16,
        button: u8,
        press: bool,
        include_master: bool,
    ) {
        let evtype = if press {
            crate::xinput::BUTTON_PRESS
        } else {
            crate::xinput::BUTTON_RELEASE
        };
        let window = self.pointer_target();
        let _ = self.emit_xi2_device_full_flags(
            evtype,
            u32::from(button),
            device,
            device,
            Some(device),
            window,
            Vec::new(),
            Vec::new(),
            1 << 16,
            None,
        );
        if !include_master {
            return;
        }
        let delivered = self.emit_xi2_device_full_flags(
            evtype,
            u32::from(button),
            MASTER_POINTER,
            device,
            Some(device),
            window,
            Vec::new(),
            Vec::new(),
            1 << 16,
            None,
        );
        if !delivered {
            let kind = if press { 4 } else { 5 };
            let mask = if press {
                crate::input::BUTTON_PRESS_MASK
            } else {
                crate::input::BUTTON_RELEASE_MASK
            };
            self.emit_host_core_pointer(kind, button, mask);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostInputTouchError {
    BadValue,
    BadAccess,
}

impl Server {
    fn host_input_send_touch_at(
        &mut self,
        sequence: &mut HostInputTouchSequence,
        index: usize,
        evtype: u16,
        flags: u32,
    ) {
        let previous = sequence.owner;
        sequence.owner = index;
        self.host_input_send_touch(sequence, evtype, flags);
        sequence.owner = previous;
    }

    fn host_input_send_touch_ownership(&mut self, sequence: &HostInputTouchSequence, index: usize) {
        let Some(candidate) = sequence.candidates.get(index) else {
            return;
        };
        let selected = self
            .clients
            .get(&candidate.client)
            .map(|client| {
                client.state == ClientState::Active
                    && client.xi2.selects_touch(
                        candidate.window,
                        sequence.device,
                        xserver_wire::xi2::EVTYPE_TOUCH_OWNERSHIP,
                    )
            })
            .unwrap_or(false);
        if !selected || candidate.ended {
            return;
        }
        let Some(origin) = self.window_root_origin(candidate.window) else {
            return;
        };
        let major = self.xi2_major();
        if major == 0 {
            return;
        }
        let value = xserver_wire::xi2::TouchOwnershipEvent {
            deviceid: sequence.device,
            sourceid: sequence.device,
            time: sequence.time,
            touchid: sequence.touchid,
            root: self.root,
            event: candidate.window,
            child: 0,
            flags: 0,
        };
        let _ = origin;
        self.send_xi2_record(candidate.client, |order, sequence_number| {
            xserver_wire::xi2::encode_touch_ownership_event(order, major, sequence_number, &value)
        });
    }
    fn host_input_touch_retire(
        &mut self,
        sequence: &mut HostInputTouchSequence,
        index: usize,
        send_end: bool,
    ) {
        if sequence.candidates[index].retired {
            return;
        }
        sequence.candidates[index].retired = true;
        if send_end && sequence.candidates[index].begun && !sequence.candidates[index].ended {
            self.host_input_send_touch_at(sequence, index, xserver_wire::xi2::EVTYPE_TOUCH_END, 0);
        }
        sequence.candidates[index].ended = true;
    }

    fn host_input_touch_accept_candidate(
        &mut self,
        sequence: &mut HostInputTouchSequence,
        index: usize,
    ) {
        for other in 0..sequence.candidates.len() {
            if other != index {
                self.host_input_touch_retire(sequence, other, true);
            }
        }
        sequence.owner = index;
        sequence.candidates[index].accepted = true;
        sequence.candidates[index].owns_events = true;
        if !sequence.candidates[index].begun {
            self.host_input_send_touch_at(
                sequence,
                index,
                xserver_wire::xi2::EVTYPE_TOUCH_BEGIN,
                0,
            );
            if sequence.updates_sent {
                self.host_input_send_touch_at(
                    sequence,
                    index,
                    xserver_wire::xi2::EVTYPE_TOUCH_UPDATE,
                    0,
                );
            }
        }
        self.host_input_send_touch_ownership(sequence, index);
        if !sequence.physical_open && !sequence.candidates[index].ended {
            self.host_input_send_touch_at(sequence, index, xserver_wire::xi2::EVTYPE_TOUCH_END, 0);
        }
    }

    fn host_input_touch_next_valid(
        &self,
        sequence: &HostInputTouchSequence,
        after: Option<usize>,
    ) -> Option<usize> {
        let range = match after {
            Some(index) => index + 1..sequence.candidates.len(),
            None => 0..sequence.candidates.len(),
        };
        range.into_iter().find(|other| {
            let candidate = &sequence.candidates[*other];
            !candidate.ended
                && !candidate.retired
                && self.host_input_device_client_active(candidate.client)
                && self.window_viewable(candidate.window)
        })
    }

    fn host_input_touch_transfer(&mut self, sequence: &mut HostInputTouchSequence, next: usize) {
        if sequence.candidates[next].accepted {
            self.host_input_touch_accept_candidate(sequence, next);
            return;
        }
        sequence.owner = next;
        if !sequence.candidates[next].begun {
            self.host_input_send_touch_at(sequence, next, xserver_wire::xi2::EVTYPE_TOUCH_BEGIN, 0);
            if sequence.updates_sent {
                self.host_input_send_touch_at(
                    sequence,
                    next,
                    xserver_wire::xi2::EVTYPE_TOUCH_UPDATE,
                    0,
                );
            }
        }
        self.host_input_send_touch_ownership(sequence, next);
        if !sequence.physical_open && !sequence.candidates[next].ended {
            self.host_input_send_touch_at(sequence, next, xserver_wire::xi2::EVTYPE_TOUCH_END, 0);
        }
    }

    pub(crate) fn host_input_touch_allow(
        &mut self,
        client: ClientId,
        device: u16,
        touchid: u32,
        mode: u8,
        time: u32,
        grab_window: u32,
    ) -> Result<(), HostInputTouchError> {
        if time != 0 {
            return Err(HostInputTouchError::BadValue);
        }
        if !matches!(
            self.host_input_device_kind(device),
            Some(HostInputDeviceKind::Touch)
        ) {
            return Err(HostInputTouchError::BadValue);
        }
        let key = (device, touchid);
        let Some(mut sequence) = self.host_input.touches.remove(&key) else {
            return Err(HostInputTouchError::BadValue);
        };
        let Some(index) = sequence.candidates.iter().position(|candidate| {
            !candidate.retired && candidate.client == client && candidate.window == grab_window
        }) else {
            self.host_input.touches.insert(key, sequence);
            return Err(HostInputTouchError::BadAccess);
        };
        if mode == 6 {
            if index != sequence.owner {
                sequence.candidates[index].accepted = true;
                self.host_input.touches.insert(key, sequence);
                return Ok(());
            }
            self.host_input_touch_accept_candidate(&mut sequence, index);
        } else if mode == 7 {
            if sequence.owner != index {
                self.host_input.touches.insert(key, sequence);
                return Err(HostInputTouchError::BadAccess);
            }
            self.host_input_touch_retire(&mut sequence, index, true);
            let next = self.host_input_touch_next_valid(&sequence, Some(index));
            if let Some(next) = next {
                self.host_input_touch_transfer(&mut sequence, next);
            } else {
                for other in 0..sequence.candidates.len() {
                    if other != index && !sequence.candidates[other].ended {
                        self.host_input_touch_retire(&mut sequence, other, false);
                    }
                }
                self.host_input.input_touches.remove(&key);
                return Ok(());
            }
        }
        if !sequence.physical_open && sequence.candidates.iter().all(|candidate| candidate.ended) {
            self.host_input.input_touches.remove(&key);
            return Ok(());
        }
        self.host_input.touches.insert(key, sequence);
        Ok(())
    }

    pub(crate) fn host_input_candidates_lost(
        &mut self,
        client: Option<ClientId>,
        window: Option<u32>,
    ) {
        let mut windows = BTreeSet::new();
        if let Some(window) = window {
            windows.insert(window);
        }
        self.host_input_candidates_lost_windows(
            client,
            if window.is_some() {
                Some(&windows)
            } else {
                None
            },
        );
    }

    pub(crate) fn host_input_candidates_lost_windows(
        &mut self,
        client: Option<ClientId>,
        windows: Option<&BTreeSet<u32>>,
    ) {
        let keys: Vec<(u16, u32)> = self.host_input.touches.keys().copied().collect();
        for key in keys {
            let Some(mut sequence) = self.host_input.touches.remove(&key) else {
                continue;
            };
            let owner_lost = sequence.owner < sequence.candidates.len() && {
                let owner = &sequence.candidates[sequence.owner];
                client.map(|id| owner.client == id).unwrap_or(false)
                    || windows
                        .map(|set| set.contains(&owner.window))
                        .unwrap_or(false)
                    || !self.host_input_device_client_active(owner.client)
                    || !self.window_viewable(owner.window)
            };
            let owner_index = sequence.owner;
            for index in 0..sequence.candidates.len() {
                let lost = client
                    .map(|id| sequence.candidates[index].client == id)
                    .unwrap_or(false)
                    || windows
                        .map(|set| set.contains(&sequence.candidates[index].window))
                        .unwrap_or(false)
                    || !self.host_input_device_client_active(sequence.candidates[index].client)
                    || !self.window_viewable(sequence.candidates[index].window);
                if !lost {
                    continue;
                }
                self.host_input_touch_retire(&mut sequence, index, true);
            }
            if owner_lost {
                if let Some(next) = self.host_input_touch_next_valid(&sequence, Some(owner_index)) {
                    self.host_input_touch_transfer(&mut sequence, next);
                }
            }
            if sequence.candidates.iter().all(|candidate| candidate.ended) {
                self.host_input.input_touches.remove(&key);
            } else {
                self.host_input.touches.insert(key, sequence);
            }
        }
    }

    pub(crate) fn host_input_touch_grab_invalidated(&mut self, invalid: &[(u16, u64)]) {
        if invalid.is_empty() {
            return;
        }
        let keys: Vec<(u16, u32)> = self.host_input.touches.keys().copied().collect();
        for key in keys {
            let Some(mut sequence) = self.host_input.touches.remove(&key) else {
                continue;
            };
            let device = key.0;
            let is_invalid = |candidate: &HostInputTouchCandidate| {
                candidate.grab_generation.map_or(false, |generation| {
                    invalid.iter().any(|(other_device, other)| {
                        *other_device == device && *other == generation
                    })
                })
            };
            let owner_index = sequence.owner;
            let owner_lost = sequence
                .candidates
                .get(owner_index)
                .map(is_invalid)
                .unwrap_or(false);
            let mut removed = false;
            for index in 0..sequence.candidates.len() {
                if !is_invalid(&sequence.candidates[index]) {
                    continue;
                }
                removed = true;
                self.host_input_touch_retire(&mut sequence, index, true);
            }
            if !removed {
                self.host_input.touches.insert(key, sequence);
                continue;
            }
            if owner_lost {
                if let Some(next) = self.host_input_touch_next_valid(&sequence, Some(owner_index)) {
                    self.host_input_touch_transfer(&mut sequence, next);
                } else {
                    for other in 0..sequence.candidates.len() {
                        if !sequence.candidates[other].ended {
                            self.host_input_touch_retire(&mut sequence, other, false);
                        }
                    }
                    self.host_input.input_touches.remove(&key);
                    continue;
                }
            }
            if sequence.candidates.iter().all(|candidate| candidate.ended) {
                self.host_input.input_touches.remove(&key);
            } else {
                self.host_input.touches.insert(key, sequence);
            }
        }
    }

    fn host_input_emit_device_release(
        &mut self,
        device: u16,
        pointer: bool,
        code: u8,
        include_master: bool,
    ) {
        let window = if pointer {
            self.pointer_target()
        } else {
            self.key_target()
        };
        let evtype = if pointer {
            crate::xinput::BUTTON_RELEASE
        } else {
            crate::xinput::KEY_RELEASE
        };
        let master = if pointer {
            MASTER_POINTER
        } else {
            MASTER_KEYBOARD
        };
        if device == master {
            if include_master {
                let delivered = self.emit_xi2_device_full(
                    evtype,
                    u32::from(code),
                    master,
                    device,
                    Some(device),
                    window,
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                if !delivered {
                    if pointer {
                        self.emit_host_core_pointer(5, code, crate::input::BUTTON_RELEASE_MASK);
                    } else {
                        let state = self.host_input_state_mask();
                        self.emit_host_core_key(code, false, state);
                    }
                }
            }
            return;
        }
        let _ = self.emit_xi2_device_full(
            evtype,
            u32::from(code),
            device,
            device,
            Some(device),
            window,
            Vec::new(),
            Vec::new(),
            None,
        );
        if !include_master {
            return;
        }
        let delivered = self.emit_xi2_device_full(
            evtype,
            u32::from(code),
            master,
            device,
            Some(device),
            window,
            Vec::new(),
            Vec::new(),
            None,
        );
        if !delivered {
            if pointer {
                self.emit_host_core_pointer(5, code, crate::input::BUTTON_RELEASE_MASK);
            } else {
                let state = self.host_input_state_mask();
                self.emit_host_core_key(code, false, state);
            }
        }
    }

    fn host_input_release_device_held(&mut self, device: u16) {
        let mut held: Vec<(bool, u8)> = self
            .host_input
            .held_source
            .iter()
            .filter(|(_, source)| **source == device)
            .map(|(control, _)| *control)
            .collect();
        held.sort_by_key(|(pointer, code)| (!*pointer, *code));
        for (pointer, code) in held {
            let master = if pointer {
                MASTER_POINTER
            } else {
                MASTER_KEYBOARD
            };
            let master_committed = device == master
                || if pointer {
                    self.host.seat.buttons.contains(&code)
                } else {
                    self.host.seat.keys.contains(&code)
                };
            self.host_input_emit_device_release(device, pointer, code, master_committed);
            if master_committed {
                if pointer {
                    self.host.seat.buttons.remove(&code);
                } else {
                    self.host.seat.keys.remove(&code);
                }
            }
            self.host_input_clear_held(pointer, code);
        }
        self.host_input
            .scroll_emulated
            .retain(|(d, _)| *d != device);
        self.host_end_core_pointer_grab_if_released();
        self.host_end_core_keyboard_grab_if_released();
    }

    pub(crate) fn host_input_precancel(&mut self, time: u32) {
        let mut devices: Vec<u16> = self.host_input.devices.keys().copied().collect();
        devices.sort();
        for device in &devices {
            self.host_input_end_device_touches(*device, time);
        }
        let mut held: Vec<(bool, u8, u16)> = self
            .host_input
            .held_source
            .iter()
            .map(|((pointer, code), device)| (*pointer, *code, *device))
            .collect();
        held.sort_by_key(|(pointer, code, device)| (!*pointer, *code, *device));
        for (pointer, code, device) in held {
            let master = if pointer {
                MASTER_POINTER
            } else {
                MASTER_KEYBOARD
            };
            let master_committed = device == master
                || if pointer {
                    self.host.seat.buttons.contains(&code)
                } else {
                    self.host.seat.keys.contains(&code)
                };
            self.host_input_emit_device_release(device, pointer, code, master_committed);
            if !master_committed {
                self.host_input_clear_held(pointer, code);
                continue;
            }
            if pointer {
                self.host.seat.buttons.remove(&code);
            } else {
                self.host.seat.keys.remove(&code);
            }
            self.host_input_clear_held(pointer, code);
        }
        self.host_input.scroll_emulated.clear();
        self.host_input.scroll_pending.clear();
        self.host_end_core_pointer_grab_if_released();
        self.host_end_core_keyboard_grab_if_released();
    }

    pub(crate) fn host_input_finalize_cancel(&mut self) {
        let pointer_changed = self.host_input.master_pointer_source.take().is_some();
        let keyboard_changed = self.host_input.master_keyboard_source.take().is_some();
        if pointer_changed {
            self.host_input_emit_device_changed(MASTER_POINTER, 2);
        }
        if keyboard_changed {
            self.host_input_emit_device_changed(MASTER_KEYBOARD, 2);
        }
        let infos: Vec<HierarchyInfo> = self
            .host_input
            .devices
            .iter()
            .map(|(device, device_state)| HierarchyInfo {
                deviceid: *device,
                attachment: device_state.kind.attachment(),
                device_type: device_state.kind.device_use() as u8,
                enabled: false,
                flags: 168,
            })
            .collect();
        if !infos.is_empty() {
            self.host_input_emit_hierarchy(168, &infos);
        }
        self.host_input.devices.clear();
        self.host_input.scroll.clear();
        self.host_input.input_touches.clear();
        self.host_input.touches.clear();
        self.host_input.held_source.clear();
        self.host_input.scroll_emulated.clear();
        self.host_input.scroll_pending.clear();
        self.host_input.locked_group = 0;
        self.host_input.latched_group = 0;
    }
}

impl Server {
    pub(crate) fn host_input_activation_reset(&mut self) {
        self.host_input.devices.clear();
        self.host_input.scroll.clear();
        self.host_input.input_touches.clear();
        self.host_input.touches.clear();
        self.host_input.held_source.clear();
        self.host_input.scroll_emulated.clear();
        self.host_input.scroll_pending.clear();
        self.host_input.master_pointer_source = None;
        self.host_input.master_keyboard_source = None;
        self.host_input.locked_group = 0;
        self.host_input.latched_group = 0;
    }
}

#[cfg(test)]
mod tests;
