//! XInput 2.0 for the nested seat (C-173–C-178).
//!
//! The profile selects this extension explicitly; nothing here is reachable on
//! a core-only or `xi2`-clear instance.  Every event leaves through the shared
//! Generic Event envelope, keyed by the producer's discovered major opcode, and
//! the single seat keeps the fixed master pointer (2) and keyboard (3) pair.

use std::collections::{BTreeMap, BTreeSet};

use xserver_wire::generated::core::{
    ERROR_ACCESS, ERROR_ALLOC, ERROR_CURSOR, ERROR_LENGTH, ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
};
use xserver_wire::generated::extension::{
    decode_get_extension_version_request, decode_xichange_cursor_request,
    decode_xiget_client_pointer_request, decode_xigrab_device_request,
    decode_xiquery_pointer_request, decode_xiquery_version_request, decode_xiungrab_device_request,
    encode_get_extension_version_reply, encode_xiget_client_pointer_reply,
    encode_xigrab_device_reply, encode_xiquery_pointer_reply, encode_xiquery_version_reply,
    GetExtensionVersionReply, GroupInfo, ModifierInfo, XIGetClientPointerReply, XIGrabDeviceReply,
    XIQueryPointerReply, XIQueryVersionReply,
};
use xserver_wire::xi2::{
    decode_xiallow_events_request, decode_xiget_property_request,
    decode_xipassive_grab_device_request, decode_xipassive_ungrab_device_request,
    decode_xiquery_device_request, decode_xiselect_events_request, encode_crossing_event,
    encode_device_event, encode_empty_property_reply, encode_xipassive_grab_device_reply,
    encode_xiquery_device_reply, CrossingEvent, DeviceEvent, XiClass, XiDeviceInfo,
};
use xserver_wire::{ByteOrder, WireErrorKind};

use crate::input::InputRecord;
use crate::server::{ClientId, Server};

/// The fixed master pointer (C-177).
pub(crate) const MASTER_POINTER: u16 = 2;
/// The fixed master keyboard; the C-88 keyboard identity (C-177).
pub(crate) const MASTER_KEYBOARD: u16 = 3;
/// `XIAllDevices` selector.
const ALL_DEVICES: u16 = 0;
/// `XIAllMasterDevices` selector.
const ALL_MASTER_DEVICES: u16 = 1;

/// Error offsets from the descriptor's `first_error` (C-174).
const XI_BAD_DEVICE: u8 = 0;
const XI_BAD_MODE: u8 = 2;

const EVTYPE_TOUCH_BEGIN: u16 = 18;
const EVTYPE_TOUCH_END: u16 = 20;
/// A selector that names one device; the `XIAll*` selectors are queries, not
/// devices, so they cannot hold a grab or name a cursor device (C-178).

/// Every admitted `XIChangeCursor` selector names the fixed master pointer, so
/// one override is shared per `(window, actual master)` across connections.
fn xi2_cursor_device(_selector: u16) -> u16 {
    MASTER_POINTER
}

/// XI2 event type numbers this subset produces (C-176).
pub(crate) const KEY_PRESS: u16 = 2;
pub(crate) const KEY_RELEASE: u16 = 3;
pub(crate) const BUTTON_PRESS: u16 = 4;
pub(crate) const BUTTON_RELEASE: u16 = 5;
pub(crate) const MOTION: u16 = 6;
pub(crate) const ENTER: u16 = 7;
pub(crate) const LEAVE: u16 = 8;
pub(crate) const FOCUS_IN: u16 = 9;
pub(crate) const FOCUS_OUT: u16 = 10;

/// `Hierarchy` event bit; only `XIAllDevices` may select it (C-175).
const MASK_HIERARCHY: u32 = 1 << 11;

/// One live XI2 subscription set: `(window, device selector) -> mask words`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Xi2ClientState {
    /// Last `XIQueryVersion` offer, kept per connection.
    pub(crate) version: Option<(u16, u16)>,
    pub(crate) selections: BTreeMap<(u32, u16), Vec<u32>>,
}

impl Xi2ClientState {
    /// The client's effective mask for `device` on `window`: the union of the
    /// `XIAllDevices`, `XIAllMasterDevices` (masters only) and per-device
    /// subscriptions (C-175, C-X05-ROUTE).
    fn mask_for(&self, window: u32, device: u16) -> Vec<u32> {
        let mut union: Vec<u32> = Vec::new();
        let mut merge = |words: &Vec<u32>| {
            if union.len() < words.len() {
                union.resize(words.len(), 0);
            }
            for (index, word) in words.iter().enumerate() {
                union[index] |= *word;
            }
        };
        if let Some(words) = self.selections.get(&(window, ALL_DEVICES)) {
            merge(words);
        }
        if matches!(device, MASTER_POINTER | MASTER_KEYBOARD) {
            if let Some(words) = self.selections.get(&(window, ALL_MASTER_DEVICES)) {
                merge(words);
            }
        }
        if let Some(words) = self.selections.get(&(window, device)) {
            merge(words);
        }
        union
    }

    /// Whether the subscription set selects `evtype` for `device` on `window`.
    pub(crate) fn selects(&self, window: u32, device: u16, evtype: u16) -> bool {
        let mask = self.mask_for(window, device);
        let word = evtype as usize / 32;
        let bit = evtype as usize % 32;
        mask.get(word)
            .map(|value| value & (1 << bit) != 0)
            .unwrap_or(false)
    }

    /// Touch events match only the source slave and `XIAllDevices`, never
    /// `XIAllMasterDevices` or a concrete master.
    pub(crate) fn selects_touch(&self, window: u32, device: u16, evtype: u16) -> bool {
        let mut union: Vec<u32> = Vec::new();
        let mut merge = |words: &Vec<u32>| {
            if union.len() < words.len() {
                union.resize(words.len(), 0);
            }
            for (index, word) in words.iter().enumerate() {
                union[index] |= *word;
            }
        };
        if let Some(words) = self.selections.get(&(window, ALL_DEVICES)) {
            merge(words);
        }
        if let Some(words) = self.selections.get(&(window, device)) {
            merge(words);
        }
        let word = evtype as usize / 32;
        let bit = evtype as usize % 32;
        union
            .get(word)
            .map(|value| value & (1 << bit) != 0)
            .unwrap_or(false)
    }
}

/// One admitted device grab; a grab names exactly one concrete device, so a
/// keyboard grab never takes pointer records and vice versa (C-178).
#[derive(Clone, Debug)]
pub(crate) struct Xi2Grab {
    pub(crate) owner: ClientId,
    pub(crate) window: u32,
    /// The one concrete device this grab holds (C-178).
    pub(crate) device: u16,
    pub(crate) mask: Vec<u32>,
    pub(crate) generation: u64,
    pub(crate) owner_events: bool,
    /// Host-input grab modes: 0 synchronous, 1 asynchronous, 2 touch.
    pub(crate) mode: u8,
    pub(crate) paired_mode: u8,
    pub(crate) grab_time: u64,
    /// `(press evtype, detail)` that activated a passive grab.
    pub(crate) passive_trigger: Option<(u16, u32)>,
    /// Host source that activated this passive grab (for source-scoped revoke).
    pub(crate) trigger_source: Option<u16>,
    /// Original delivery frozen by a sync grab; replay only this one.
    pub(crate) freeze_event: Option<Xi2FreezeEvent>,
    /// Async thaw or one-event sync allowance for this grab's own device.
    pub(crate) thawed: bool,
    /// Async thaw for this grab's paired-device contribution.
    pub(crate) paired_thawed: bool,
    pub(crate) allow_one: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Xi2FreezeEvent {
    pub(crate) press_id: Option<u64>,
    pub(crate) evtype: u16,
    pub(crate) detail: u32,
    pub(crate) device: u16,
    pub(crate) sourceid: u16,
    pub(crate) host_input_source: Option<u16>,
    /// Window that received the original report (target or grab window).
    pub(crate) window: u32,
    pub(crate) window_identity: u64,
    /// Original trigger target and the active grab's own window.
    pub(crate) target: u32,
    pub(crate) target_identity: u64,
    pub(crate) grab_window: u32,
    pub(crate) grab_window_identity: u64,
    pub(crate) time: u32,
    /// Original report-time core state and pixel coordinates used on replay.
    pub(crate) state: u16,
    pub(crate) pixel_x: i32,
    pub(crate) pixel_y: i32,
    /// Exact XIDeviceEvent payload that caused the freeze.
    pub(crate) event: DeviceEvent,
}

impl Xi2Grab {
    pub(crate) fn selects(&self, evtype: u16) -> bool {
        let word = evtype as usize / 32;
        let bit = evtype as usize % 32;
        self.mask
            .get(word)
            .map(|value| value & (1 << bit) != 0)
            .unwrap_or(false)
    }
}

/// One admitted host-input passive XI2 grab.
#[derive(Clone, Debug)]
pub(crate) struct Xi2PassiveGrab {
    pub(crate) owner: ClientId,
    pub(crate) window: u32,
    pub(crate) device: u16,
    pub(crate) detail: u32,
    pub(crate) mask: Vec<u32>,
    pub(crate) modifiers: Vec<u32>,
    pub(crate) grab_type: u8,
    pub(crate) mode: u8,
    pub(crate) paired_mode: u8,
    pub(crate) owner_events: bool,
    pub(crate) generation: u64,
}

/// Where one record for `device` goes while a grab is live (C-178).
enum Xi2GrabRoute {
    /// No grab holds `device`, so ordinary subscription routing applies.
    Subscribers,
    /// The grab selects the record: only its owner receives it, on the grab
    /// window.
    Owner {
        owner: ClientId,
        window: u32,
        grab_window: u32,
        generation: u64,
    },
    /// The grab holds `device` but does not select this record, so it is
    /// discarded instead of falling through to the subscriptions.
    Discard,
}

impl Server {
    pub(crate) fn xi2_major(&self) -> u8 {
        self.registry
            .find_name(b"XInputExtension")
            .map(|extension| extension.major_opcode)
            .unwrap_or(0)
    }

    fn xi2_error(&self, offset: u8) -> u8 {
        self.registry
            .find_name(b"XInputExtension")
            .and_then(|extension| extension.error_base)
            .map(|base| base + offset)
            .unwrap_or(128)
    }

    /// Exact XI2 route for the active grab, shared with pairing validation.
    pub(crate) fn xi2_route_targets(
        &self,
        device: u16,
        evtype: u16,
        target: u32,
    ) -> BTreeSet<(ClientId, u32)> {
        match self.xi2_grab_route(device, evtype, target) {
            Xi2GrabRoute::Owner { owner, window, .. } => [(owner, window)].into_iter().collect(),
            Xi2GrabRoute::Discard | Xi2GrabRoute::Subscribers => BTreeSet::new(),
        }
    }

    /// Finish the active passive XI2 grab for `device` when its triggering
    /// control goes up.
    pub(crate) fn xi2_end_passive_control_up(&mut self, device: u16, pointer: bool, code: u8) {
        let before = self.xi2_grabs.len();
        self.xi2_grabs.retain(|grab_device, grab| {
            if *grab_device != device {
                return true;
            }
            let Some((press, trigger)) = grab.passive_trigger else {
                return true;
            };
            let ends = match press {
                BUTTON_PRESS => pointer && trigger == u32::from(code),
                KEY_PRESS => !pointer && trigger == u32::from(code),
                _ => false,
            };
            !ends
        });
        if self.xi2_grabs.len() != before {
            self.recompute_xi2_freeze();
        }
    }

    fn xi2_passive_grab_limit(&self) -> usize {
        let base = if self.max_windows > 0 {
            self.max_windows
        } else {
            self.max_clients.max(16)
        };
        base.saturating_mul(4).max(64)
    }

    pub(crate) fn handle_xinput(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let modern = self.profiles & crate::profile::PROFILE_XI2_MODERN != 0;
        match minor {
            1 => self.xi2_get_extension_version(id, order, sequence, opcode, frame),
            40 => self.xi2_query_pointer(id, order, sequence, opcode, frame),
            42 => self.xi2_change_cursor(id, order, sequence, opcode, frame),
            45 => self.xi2_get_client_pointer(id, order, sequence, opcode, frame),
            46 => self.xi2_select_events(id, order, sequence, opcode, frame),
            47 => self.xi2_query_version(id, order, sequence, opcode, frame),
            48 => self.xi2_query_device(id, order, sequence, opcode, frame),
            51 => self.xi2_grab_device(id, order, sequence, opcode, frame),
            52 => self.xi2_ungrab_device(id, order, sequence, opcode, frame),
            53 if modern => self.xi2_allow_events(id, order, sequence, opcode, frame),
            54 if modern => self.xi2_passive_grab_device(id, order, sequence, opcode, frame),
            55 if modern => self.xi2_passive_ungrab_device(id, order, sequence, opcode, frame),
            59 => self.xi2_get_property(id, order, sequence, opcode, frame),
            // Any other well-framed minor is BadRequest (C-173).
            other => self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, other),
        }
    }

    fn xi2_get_extension_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_get_extension_version_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 1, error);
                return;
            }
        };
        let present = request.name == b"XInputExtension";
        let modern = self.profiles & crate::profile::PROFILE_XI2_MODERN != 0;
        let reply = GetExtensionVersionReply {
            xi_reply_type: 1,
            server_major: if present { 2 } else { 0 },
            server_minor: if present && modern { 3 } else { 0 },
            present: u8::from(present),
        };
        match encode_get_extension_version_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 1, error),
        }
    }

    fn xi2_query_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xiquery_version_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 47, error);
                return;
            }
        };
        // A major below 2 is a version this subset cannot speak (C-173).
        if request.major_version < 2 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.major_version as u32,
                opcode,
                47,
            );
            return;
        }
        let modern = self.profiles & crate::profile::PROFILE_XI2_MODERN != 0;
        let minor = if modern {
            if request.major_version == 2 {
                request.minor_version.min(3)
            } else {
                3
            }
        } else {
            0
        };
        if let Some(client) = self.clients.get_mut(&id) {
            client.xi2.version = Some((2, minor));
        }
        let reply = XIQueryVersionReply {
            major_version: 2,
            minor_version: minor,
        };
        match encode_xiquery_version_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 47, error),
        }
    }

    pub(crate) fn xi2_touch_admitted(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .and_then(|client| client.xi2.version)
            .map(|(major, minor)| major > 2 || (major == 2 && minor >= 2))
            .unwrap_or(false)
    }

    fn xi2_device_ids(&self, selector: u16) -> Option<Vec<u16>> {
        if self.host_input_enabled() {
            self.host_input_device_ids(selector)
        } else {
            match selector {
                ALL_DEVICES | ALL_MASTER_DEVICES => Some(vec![MASTER_POINTER, MASTER_KEYBOARD]),
                MASTER_POINTER | MASTER_KEYBOARD => Some(vec![selector]),
                _ => None,
            }
        }
    }

    fn xi2_concrete_device(&self, selector: u16) -> Option<u16> {
        match selector {
            MASTER_POINTER | MASTER_KEYBOARD => Some(selector),
            id if self.host_input_enabled() && self.host_input.devices.contains_key(&id) => {
                Some(id)
            }
            _ => None,
        }
    }

    fn xi2_bad_device(&mut self, id: ClientId, sequence: u16, spec: u16, opcode: u8, minor: u16) {
        let code = self.xi2_error(XI_BAD_DEVICE);
        self.send_error(id, code, sequence, spec as u32, opcode, minor);
    }

    fn xi2_query_device(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let selector = match decode_xiquery_device_request(order, frame) {
            Ok(selector) => selector,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 48, error);
                return;
            }
        };
        let Some(device_ids) = self.xi2_device_ids(selector) else {
            self.xi2_bad_device(id, sequence, selector, opcode, 48);
            return;
        };
        let mut infos = Vec::with_capacity(device_ids.len());
        if self.host_input_enabled() {
            for deviceid in device_ids {
                let info = if deviceid == MASTER_POINTER {
                    XiDeviceInfo {
                        deviceid,
                        device_use: 1,
                        attachment: MASTER_KEYBOARD,
                        enabled: true,
                        name: b"Virtual core pointer".to_vec(),
                        classes: self.host_input_device_classes(MASTER_POINTER),
                    }
                } else if deviceid == MASTER_KEYBOARD {
                    XiDeviceInfo {
                        deviceid,
                        device_use: 2,
                        attachment: MASTER_POINTER,
                        enabled: true,
                        name: b"Virtual core keyboard".to_vec(),
                        classes: self.host_input_device_classes(MASTER_KEYBOARD),
                    }
                } else {
                    let Some(kind) = self.host_input_device_kind(deviceid) else {
                        continue;
                    };
                    let name = match kind {
                        crate::host_input::HostInputDeviceKind::Pointer { .. } => {
                            format!("host pointer {deviceid}")
                        }
                        crate::host_input::HostInputDeviceKind::Keyboard => {
                            format!("host keyboard {deviceid}")
                        }
                        crate::host_input::HostInputDeviceKind::Touch => {
                            format!("host touch {deviceid}")
                        }
                    };
                    XiDeviceInfo {
                        deviceid,
                        device_use: kind.device_use() as u16,
                        attachment: kind.attachment(),
                        enabled: true,
                        name: name.into_bytes(),
                        classes: self.host_input_device_classes(deviceid),
                    }
                };
                infos.push(info);
            }
        } else {
            let axis_label_x = self.atoms.intern(b"Rel X", false).unwrap_or(0);
            let axis_label_y = self.atoms.intern(b"Rel Y", false).unwrap_or(0);
            let keycodes: Vec<u32> = (8..=255u32).collect();
            for deviceid in device_ids {
                let info = if deviceid == MASTER_POINTER {
                    XiDeviceInfo {
                        deviceid: MASTER_POINTER,
                        device_use: 1,
                        attachment: MASTER_KEYBOARD,
                        enabled: true,
                        name: b"Virtual core pointer".to_vec(),
                        classes: vec![
                            XiClass::Button {
                                sourceid: MASTER_POINTER,
                                num_buttons: 5,
                                state: vec![0],
                            },
                            XiClass::Valuator {
                                sourceid: MASTER_POINTER,
                                number: 0,
                                label: axis_label_x,
                                min: -1,
                                max: -1,
                                value: 0,
                                resolution: 0,
                                mode: 0,
                            },
                            XiClass::Valuator {
                                sourceid: MASTER_POINTER,
                                number: 1,
                                label: axis_label_y,
                                min: -1,
                                max: -1,
                                value: 0,
                                resolution: 0,
                                mode: 0,
                            },
                        ],
                    }
                } else {
                    XiDeviceInfo {
                        deviceid: MASTER_KEYBOARD,
                        device_use: 2,
                        attachment: MASTER_POINTER,
                        enabled: true,
                        name: b"Virtual core keyboard".to_vec(),
                        classes: vec![XiClass::Key {
                            sourceid: MASTER_KEYBOARD,
                            keys: keycodes.clone(),
                        }],
                    }
                };
                infos.push(info);
            }
        }
        match encode_xiquery_device_reply(order, sequence, &infos) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 48, error),
        }
    }

    fn xi2_select_events(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xiselect_events_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 46, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 46);
            return;
        }
        // Validate the whole request before any subscription changes, so a
        // rejected call leaves the previous masks untouched (C-175).
        let modern = self.profiles & crate::profile::PROFILE_XI2_MODERN != 0;
        for mask in &request.masks {
            if self.xi2_device_ids(mask.deviceid).is_none() {
                self.xi2_bad_device(id, sequence, mask.deviceid, opcode, 46);
                return;
            }
            if modern && xi2_mask_selects_raw(&mask.mask) {
                self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, 46);
                return;
            }
            if xi2_mask_selects_touch(&mask.mask) && !self.xi2_touch_admitted(id) {
                self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, 46);
                return;
            }
            let has_touch_bit = |bit: usize| {
                mask.mask
                    .get(bit / 32)
                    .map(|word| word & (1u32 << (bit % 32)) != 0)
                    .unwrap_or(false)
            };
            let begin = has_touch_bit(18);
            let update = has_touch_bit(19);
            let end = has_touch_bit(20);
            let ownership = has_touch_bit(21);
            let all_three = begin && update && end;
            if (begin || update || end || ownership) && !all_three {
                self.send_error(id, ERROR_VALUE, sequence, 0, opcode, 46);
                return;
            }
            let hierarchy = mask
                .mask
                .first()
                .map(|word| word & MASK_HIERARCHY != 0)
                .unwrap_or(false);
            if hierarchy && mask.deviceid != ALL_DEVICES {
                self.send_error(id, ERROR_VALUE, sequence, MASK_HIERARCHY, opcode, 46);
                return;
            }
        }
        if modern {
            for mask in &request.masks {
                if !xi2_mask_selects_touch(&mask.mask) {
                    continue;
                }
                let conflict = self.clients.iter().any(|(other, client)| {
                    *other != id
                        && client.state == crate::server::ClientState::Active
                        && client
                            .xi2
                            .selections
                            .iter()
                            .any(|((window, device), words)| {
                                *window == request.window
                                    && xi2_mask_selects_touch(words)
                                    && (*device == mask.deviceid
                                        || *device == ALL_DEVICES
                                        || mask.deviceid == ALL_DEVICES)
                            })
                });
                if conflict {
                    self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, 46);
                    return;
                }
            }
        }
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        for mask in request.masks {
            if mask.mask.is_empty() {
                client
                    .xi2
                    .selections
                    .remove(&(request.window, mask.deviceid));
            } else {
                client
                    .xi2
                    .selections
                    .insert((request.window, mask.deviceid), mask.mask);
            }
        }
    }

    fn xi2_get_client_pointer(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        if let Err(error) = decode_xiget_client_pointer_request(order, frame) {
            self.send_wire_error(id, order, sequence, opcode, 45, error);
            return;
        }
        let reply = XIGetClientPointerReply {
            set: 1,
            deviceid: MASTER_POINTER,
        };
        match encode_xiget_client_pointer_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 45, error),
        }
    }

    fn xi2_query_pointer(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xiquery_pointer_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 40, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 40);
            return;
        }
        match request.deviceid {
            ALL_DEVICES | ALL_MASTER_DEVICES | MASTER_POINTER => {}
            other => {
                self.xi2_bad_device(id, sequence, other, opcode, 40);
                return;
            }
        }
        let Some(origin) = self.window_root_origin(request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 40);
            return;
        };
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        let win_x = pointer.0 - origin.0;
        let win_y = pointer.1 - origin.1;
        let child = self.translate_child(request.window, win_x, win_y);
        let mut buttons = vec![0u32];
        for button in &self.host.seat.buttons {
            let bit = u32::from(*button);
            if bit < 32 {
                buttons[0] |= 1 << bit;
            }
        }
        let reply = XIQueryPointerReply {
            root: self.root,
            child,
            root_x: fp1616(pointer.0),
            root_y: fp1616(pointer.1),
            win_x: fp1616(win_x),
            win_y: fp1616(win_y),
            same_screen: 1,
            mods: ModifierInfo {
                base: self.xkb_snapshot().mods as u32,
                latched: 0,
                locked: 0,
                effective: self.xkb_snapshot().mods as u32,
            },
            group: GroupInfo::default(),
            buttons,
        };
        match encode_xiquery_pointer_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 40, error),
        }
    }

    fn xi2_change_cursor(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xichange_cursor_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 42, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 42);
            return;
        }
        match request.deviceid {
            ALL_DEVICES | ALL_MASTER_DEVICES | MASTER_POINTER => {}
            other => {
                self.xi2_bad_device(id, sequence, other, opcode, 42);
                return;
            }
        }
        // A live cursor binds like a core glyph cursor; `None` clears the
        // override for this device on this window only, and anything else is
        // BadCursor (C-178, C-206).
        let bound = match request.cursor {
            0 => None,
            other => match self.cursors.get(&other) {
                Some(resource) => Some(resource.image.clone()),
                None => {
                    self.send_error(id, ERROR_CURSOR, sequence, other, opcode, 42);
                    return;
                }
            },
        };
        let key = (request.window, xi2_cursor_device(request.deviceid));
        let replaced = match bound {
            Some(image) => self.xi2_cursors.insert(key, image),
            None => self.xi2_cursors.remove(&key),
        };
        if let Some(image) = replaced {
            self.release_cursor_image(image);
        }
    }

    fn xi2_grab_device(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xigrab_device_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 51, error);
                return;
            }
        };
        if xi2_mask_selects_touch(&request.mask) && !self.xi2_touch_admitted(id) {
            self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, 51);
            return;
        }
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 51);
            return;
        }
        // A grab names one concrete device; the `XIAll*` selectors are not
        // devices and cannot hold a grab (C-178).
        if self.xi2_concrete_device(request.deviceid).is_none() {
            self.xi2_bad_device(id, sequence, request.deviceid, opcode, 51);
            return;
        }
        if request.cursor != 0 {
            self.send_error(
                id,
                xserver_wire::generated::core::ERROR_CURSOR,
                sequence,
                request.cursor,
                opcode,
                51,
            );
            return;
        }
        if request.mode > 1 || request.paired_device_mode > 1 {
            let value = if request.mode > 1 {
                request.mode
            } else {
                request.paired_device_mode
            };
            self.send_error(id, ERROR_VALUE, sequence, u32::from(value), opcode, 51);
            return;
        }
        let core_blocked = match request.deviceid {
            MASTER_POINTER => self.host.seat.pointer_grab.is_some(),
            MASTER_KEYBOARD => self.host.seat.keyboard_grab.is_some(),
            _ => false,
        };
        let blocked_owner = core_blocked
            || self
                .xi2_grabs
                .get(&request.deviceid)
                .map(|grab| grab.owner != id)
                .unwrap_or(false);
        let current_time = i128::from(self.host.seat.host_time_ms);
        let last_grab_time = self
            .xi2_last_grab_time
            .get(&request.deviceid)
            .copied()
            .unwrap_or(0)
            .max(
                self.xi2_grabs
                    .get(&request.deviceid)
                    .map(|grab| grab.grab_time)
                    .unwrap_or(0),
            )
            .max(match request.deviceid {
                MASTER_POINTER => self
                    .host
                    .seat
                    .pointer_grab
                    .map(|grab| grab.grab_time)
                    .unwrap_or(0),
                MASTER_KEYBOARD => self
                    .host
                    .seat
                    .keyboard_grab
                    .map(|grab| grab.grab_time)
                    .unwrap_or(0),
                _ => 0,
            });
        let grab_time = if request.time == 0 {
            current_time
        } else {
            self.host.seat.host_time_from_wire(request.time)
        };
        let status = if blocked_owner {
            1
        } else if !self.window_viewable(request.window) {
            3
        } else if grab_time < i128::from(last_grab_time) || grab_time > current_time {
            2
        } else {
            let generation = self.next_grab_generation();
            self.install_xi2_grab(Xi2Grab {
                owner: id,
                window: request.window,
                device: request.deviceid,
                mask: request.mask,
                generation,
                owner_events: request.owner_events != 0,
                mode: request.mode,
                paired_mode: request.paired_device_mode,
                grab_time: grab_time as u64,
                passive_trigger: None,
                trigger_source: None,
                freeze_event: None,
                thawed: false,
                paired_thawed: false,
                allow_one: false,
            });
            0
        };
        let reply = XIGrabDeviceReply {
            status: status as u8,
        };
        match encode_xigrab_device_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 51, error),
        }
    }

    fn xi2_ungrab_device(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xiungrab_device_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 52, error);
                return;
            }
        };
        if self.xi2_concrete_device(request.deviceid).is_none() {
            self.xi2_bad_device(id, sequence, request.deviceid, opcode, 52);
            return;
        }
        // Only the grabbing connection can release the grab, and only by
        // naming the device it actually holds (C-178).
        if self
            .xi2_grabs
            .get(&request.deviceid)
            .map(|grab| grab.owner == id)
            .unwrap_or(false)
        {
            self.clear_xi2_grab_for(request.deviceid);
        }
    }

    fn install_xi2_grab(&mut self, grab: Xi2Grab) {
        let device = grab.device;
        self.xi2_last_grab_time.insert(device, grab.grab_time);
        let replaced = self.xi2_grabs.insert(device, grab);
        self.host.seat.xi2_pointer_thawed = false;
        self.host.seat.xi2_keyboard_thawed = false;
        self.recompute_xi2_freeze();
        if let Some(old) = replaced {
            self.host_input_touch_grab_invalidated(&[(device, old.generation)]);
        }
    }

    pub(crate) fn clear_xi2_grab_for(&mut self, device: u16) {
        if let Some(grab) = self.xi2_grabs.remove(&device) {
            self.recompute_xi2_freeze();
            self.host_input_touch_grab_invalidated(&[(device, grab.generation)]);
        }
    }
    /// Retire grabs owned by a source device and passive grabs that it
    /// activated, preserving unrelated explicit grabs on its master.
    pub(crate) fn clear_xi2_grab_for_source(&mut self, device: u16) {
        let mut removed = Vec::new();
        self.xi2_grabs.retain(|held, grab| {
            let keep = *held != device && grab.trigger_source != Some(device);
            if !keep {
                removed.push((*held, grab.generation));
            }
            keep
        });
        self.recompute_xi2_freeze();
        self.host_input_touch_grab_invalidated(&removed);
    }

    pub(crate) fn clear_xi2_grab_owner(&mut self, owner: ClientId) {
        let mut removed = Vec::new();
        self.xi2_grabs.retain(|held, grab| {
            let keep = grab.owner != owner;
            if !keep {
                removed.push((*held, grab.generation));
            }
            keep
        });
        self.recompute_xi2_freeze();
        self.host_input_touch_grab_invalidated(&removed);
    }

    fn recompute_xi2_freeze(&mut self) {
        let mut pointer_frozen = false;
        let mut keyboard_frozen = false;
        for grab in self.xi2_grabs.values() {
            let keyboard_device = match grab.device {
                MASTER_KEYBOARD => true,
                MASTER_POINTER => false,
                _ => matches!(
                    self.host_input_device_kind(grab.device),
                    Some(crate::host_input::HostInputDeviceKind::Keyboard)
                ),
            };
            let own_frozen = grab.mode == 0 && !grab.thawed;
            let paired_frozen = grab.paired_mode == 0 && !grab.paired_thawed;
            if keyboard_device {
                keyboard_frozen |= own_frozen;
                pointer_frozen |= paired_frozen;
            } else {
                pointer_frozen |= own_frozen;
                keyboard_frozen |= paired_frozen;
            }
        }
        self.host.seat.xi2_pointer_frozen = pointer_frozen;
        self.host.seat.xi2_keyboard_frozen = keyboard_frozen;
        if !pointer_frozen {
            self.host.seat.xi2_pointer_thawed = false;
        }
        if !keyboard_frozen {
            self.host.seat.xi2_keyboard_thawed = false;
        }
    }

    pub(crate) fn clear_xi2_grab(&mut self) {
        let removed: Vec<(u16, u64)> = std::mem::take(&mut self.xi2_grabs)
            .into_iter()
            .map(|(device, grab)| (device, grab.generation))
            .collect();
        self.host.seat.xi2_pointer_frozen = false;
        self.host.seat.xi2_keyboard_frozen = false;
        self.host.seat.xi2_pointer_thawed = false;
        self.host.seat.xi2_keyboard_thawed = false;
        self.host_input_touch_grab_invalidated(&removed);
    }

    pub(crate) fn xi2_grab_for(&self, device: u16) -> Option<&Xi2Grab> {
        self.xi2_grabs.get(&device)
    }

    pub(crate) fn xi2_replay_skips_window(&self, window: u32) -> bool {
        let Some(skip) = self.xi2_replay_skip_grab else {
            return false;
        };
        let mut cursor = Some(skip);
        while let Some(candidate) = cursor {
            if candidate == window {
                return true;
            }
            if candidate == self.root {
                break;
            }
            cursor = self.windows.get(&candidate).map(|record| record.parent);
        }
        false
    }

    fn record_freeze_targets(
        &self,
        device: u16,
        pointer: bool,
        include_master: bool,
    ) -> ([(u16, bool); 2], usize) {
        let mut targets = [(0u16, false); 2];
        targets[0] = (device, pointer);
        let mut len = 1;
        if include_master && !matches!(device, MASTER_POINTER | MASTER_KEYBOARD) {
            if let Some(kind) = self.host_input_device_kind(device) {
                targets[len] = (kind.attachment(), pointer);
                len += 1;
            }
        }
        (targets, len)
    }

    fn host_record_freeze_targets(&self, record: InputRecord) -> ([(u16, bool); 2], usize) {
        match record {
            InputRecord::Motion { .. }
            | InputRecord::ButtonPress { .. }
            | InputRecord::ButtonRelease { .. }
            | InputRecord::TrackedButtonPress { .. } => ([(MASTER_POINTER, true), (0, false)], 1),
            InputRecord::KeyPress { .. }
            | InputRecord::KeyRelease { .. }
            | InputRecord::TrackedKeyPress { .. }
            | InputRecord::HostInputSetGroup { .. } => ([(MASTER_KEYBOARD, false), (0, false)], 1),
            InputRecord::HostInputMotion { device, .. }
            | InputRecord::HostInputButtonPress { device, .. }
            | InputRecord::HostInputScroll { device, .. } => {
                let include_master = !self.host_input_slave_grabbed(device);
                self.record_freeze_targets(device, true, include_master)
            }
            InputRecord::HostButtonRelease { device, button, .. } => {
                let include_master = self.host.seat.buttons.contains(&button);
                self.record_freeze_targets(device, true, include_master)
            }
            InputRecord::HostInputScrollButton {
                device,
                button,
                press,
                ..
            } => {
                let include_master = if press {
                    !self.host_input_slave_grabbed(device)
                } else {
                    self.host.seat.buttons.contains(&button)
                };
                self.record_freeze_targets(device, true, include_master)
            }
            InputRecord::HostInputKeyPress { device, .. } => {
                let include_master = !self.host_input_slave_grabbed(device);
                self.record_freeze_targets(device, false, include_master)
            }
            InputRecord::HostInputKeyRelease {
                device, keycode, ..
            } => {
                let include_master = self.host.seat.keys.contains(&keycode);
                self.record_freeze_targets(device, false, include_master)
            }
            InputRecord::HostInputTouch { .. } => ([(0, false); 2], 0),
        }
    }

    fn xi2_grab_freezes_target(grab: &Xi2Grab, device: u16, pointer: bool) -> bool {
        if grab.device == device {
            return grab.mode == 0 && !grab.thawed;
        }
        if pointer && device == MASTER_POINTER && grab.device == MASTER_KEYBOARD {
            return grab.paired_mode == 0 && !grab.paired_thawed;
        }
        if !pointer && device == MASTER_KEYBOARD && grab.device == MASTER_POINTER {
            return grab.paired_mode == 0 && !grab.paired_thawed;
        }
        false
    }

    fn target_is_frozen(&self, device: u16, pointer: bool) -> bool {
        let seat = &self.host.seat;
        let allow_one = if pointer {
            seat.pointer_allow_one
        } else {
            seat.keyboard_allow_one
        };
        if !allow_one {
            let core_frozen = if pointer {
                seat.pointer_grab
                    .map(|grab| grab.pointer_mode == 0 && !grab.pointer_thawed)
                    .unwrap_or(false)
                    || seat
                        .keyboard_grab
                        .map(|grab| grab.pointer_mode == 0 && !grab.pointer_thawed)
                        .unwrap_or(false)
            } else {
                seat.pointer_grab
                    .map(|grab| grab.keyboard_mode == 0 && !grab.keyboard_thawed)
                    .unwrap_or(false)
                    || seat
                        .keyboard_grab
                        .map(|grab| grab.keyboard_mode == 0 && !grab.keyboard_thawed)
                        .unwrap_or(false)
            };
            if core_frozen {
                return true;
            }
        }
        self.xi2_grabs.values().any(|grab| {
            if grab.device == device {
                grab.mode == 0 && !grab.thawed && !grab.allow_one
            } else {
                Self::xi2_grab_freezes_target(grab, device, pointer)
            }
        })
    }

    pub(crate) fn host_record_is_frozen(&self, record: InputRecord) -> bool {
        let (targets, len) = self.host_record_freeze_targets(record);
        targets[..len]
            .iter()
            .any(|(device, pointer)| self.target_is_frozen(*device, *pointer))
    }

    fn matching_xi2_passive_grab(
        &self,
        device: u16,
        evtype: u16,
        detail: u32,
        target: u32,
    ) -> Option<Xi2PassiveGrab> {
        if !self.window_viewable(target) {
            return None;
        }
        let mods = match self.xi2_replay_mods {
            Some(mods) => u32::from(mods) & 0xFF,
            None => u32::from(self.xkb_snapshot().mods) & 0xFF,
        };
        let any_modifier = 1u32 << 31;
        let mut path = Vec::new();
        let mut current = Some(target);
        while let Some(window) = current {
            if !self.window_viewable(window) {
                return None;
            }
            path.push(window);
            if window == self.root {
                break;
            }
            current = self.windows.get(&window).map(|record| record.parent);
        }
        for window in path.into_iter().rev() {
            if self.xi2_replay_skips_window(window) {
                continue;
            }
            let mut fallback = None;
            for grab in &self.xi2_passive_grabs {
                if grab.device != device || grab.window != window {
                    continue;
                }
                let detail_matches = match evtype {
                    KEY_PRESS => grab.grab_type == 1 && (grab.detail == 0 || grab.detail == detail),
                    BUTTON_PRESS => {
                        grab.grab_type == 0 && (grab.detail == 0 || grab.detail == detail)
                    }
                    EVTYPE_TOUCH_BEGIN => {
                        grab.grab_type == 4 && (grab.detail == 0 || grab.detail == detail)
                    }
                    _ => false,
                };
                if !detail_matches {
                    continue;
                }
                let owner_alive = self
                    .clients
                    .get(&grab.owner)
                    .map(|client| client.state == crate::server::ClientState::Active)
                    .unwrap_or(false);
                if !owner_alive {
                    continue;
                }
                if grab
                    .modifiers
                    .iter()
                    .any(|modifier| modifier & !any_modifier == mods)
                {
                    return Some(grab.clone());
                }
                if fallback.is_none()
                    && grab
                        .modifiers
                        .iter()
                        .any(|modifier| modifier & any_modifier != 0)
                {
                    fallback = Some(grab.clone());
                }
            }
            if fallback.is_some() {
                return fallback;
            }
        }
        None
    }

    fn end_xi2_passive_on_release(&mut self, device: u16, evtype: u16, detail: u32) {
        let before = self.xi2_grabs.len();
        let mut removed = Vec::new();
        self.xi2_grabs.retain(|grab_device, grab| {
            if *grab_device != device {
                return true;
            }
            let Some((press, trigger)) = grab.passive_trigger else {
                return true;
            };
            let release = match press {
                KEY_PRESS => KEY_RELEASE,
                BUTTON_PRESS => BUTTON_RELEASE,
                EVTYPE_TOUCH_BEGIN => EVTYPE_TOUCH_END,
                _ => return true,
            };
            let remove = evtype == release && detail == trigger;
            if remove {
                removed.push((*grab_device, grab.generation));
            }
            !remove
        });
        if self.xi2_grabs.len() != before {
            self.recompute_xi2_freeze();
            self.host_input_touch_grab_invalidated(&removed);
        }
    }

    fn xi2_allow_events(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xiallow_events_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 53, error);
                return;
            }
        };
        if matches!(request.event_mode, 6 | 7) && !self.xi2_touch_admitted(id) {
            self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, 53);
            return;
        }
        if self.xi2_device_ids(request.deviceid).is_none() {
            self.xi2_bad_device(id, sequence, request.deviceid, opcode, 53);
            return;
        }
        if request.event_mode > 7 {
            let code = self.xi2_error(XI_BAD_MODE);
            self.send_error(
                id,
                code,
                sequence,
                u32::from(request.event_mode),
                opcode,
                53,
            );
            return;
        }
        if matches!(request.event_mode, 6 | 7) {
            if request.touchid == 0 {
                self.send_error(id, ERROR_VALUE, sequence, 0, opcode, 53);
                return;
            }
            match self.host_input_touch_allow(
                id,
                request.deviceid,
                request.touchid,
                request.event_mode,
                request.time,
                request.grab_window,
            ) {
                Ok(()) => {}
                Err(crate::host_input::HostInputTouchError::BadValue) => {
                    self.send_error(id, ERROR_VALUE, sequence, request.touchid, opcode, 53);
                }
                Err(crate::host_input::HostInputTouchError::BadAccess) => {
                    self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, 53);
                }
            }
            return;
        }
        if request.event_mode == 3 {
            // AsyncPairedDevice thaws the frozen paired master for every
            // contribution held by this client, leaving the requested
            // device's own freeze in place.
            let (thaw_pointer, thaw_keyboard) = match request.deviceid {
                MASTER_KEYBOARD => (true, false),
                MASTER_POINTER => (false, true),
                ALL_MASTER_DEVICES => (true, true),
                _ => return,
            };
            let mut contributes = false;
            let mut latest_grab = 0u64;
            for grab in self.xi2_grabs.values() {
                if grab.owner != id {
                    continue;
                }
                latest_grab = latest_grab.max(grab.grab_time);
                let touches_pointer = thaw_pointer
                    && ((grab.device == MASTER_POINTER && grab.mode == 0)
                        || (grab.device == MASTER_KEYBOARD && grab.paired_mode == 0));
                let touches_keyboard = thaw_keyboard
                    && ((grab.device == MASTER_KEYBOARD && grab.mode == 0)
                        || (grab.device == MASTER_POINTER && grab.paired_mode == 0));
                if touches_pointer || touches_keyboard {
                    contributes = true;
                }
            }
            let core_grabs = [
                self.host.seat.pointer_grab.map(|grab| {
                    (
                        grab.owner,
                        grab.grab_time,
                        grab.pointer_mode,
                        grab.keyboard_mode,
                    )
                }),
                self.host.seat.keyboard_grab.map(|grab| {
                    (
                        grab.owner,
                        grab.grab_time,
                        grab.pointer_mode,
                        grab.keyboard_mode,
                    )
                }),
            ];
            for (owner, grab_time, pointer_mode, keyboard_mode) in core_grabs.into_iter().flatten()
            {
                if owner != id {
                    continue;
                }
                latest_grab = latest_grab.max(grab_time);
                if (thaw_pointer && pointer_mode == 0) || (thaw_keyboard && keyboard_mode == 0) {
                    contributes = true;
                }
            }
            if !contributes {
                return;
            }
            if request.time != 0 {
                let current = i128::from(self.host.seat.host_time_ms);
                let requested = self.host.seat.host_time_from_wire(request.time);
                if requested < i128::from(latest_grab) || requested > current {
                    return;
                }
            }
            for grab in self.xi2_grabs.values_mut() {
                if grab.owner != id {
                    continue;
                }
                if thaw_pointer {
                    if grab.device == MASTER_POINTER && grab.mode == 0 {
                        grab.thawed = true;
                    }
                    if grab.device == MASTER_KEYBOARD && grab.paired_mode == 0 {
                        grab.paired_thawed = true;
                    }
                }
                if thaw_keyboard {
                    if grab.device == MASTER_KEYBOARD && grab.mode == 0 {
                        grab.thawed = true;
                    }
                    if grab.device == MASTER_POINTER && grab.paired_mode == 0 {
                        grab.paired_thawed = true;
                    }
                }
            }
            if let Some(grab) = self.host.seat.pointer_grab.as_mut() {
                if grab.owner == id {
                    if thaw_pointer && grab.pointer_mode == 0 {
                        grab.pointer_thawed = true;
                    }
                    if thaw_keyboard && grab.keyboard_mode == 0 {
                        grab.keyboard_thawed = true;
                    }
                }
            }
            if let Some(grab) = self.host.seat.keyboard_grab.as_mut() {
                if grab.owner == id {
                    if thaw_pointer && grab.pointer_mode == 0 {
                        grab.pointer_thawed = true;
                    }
                    if thaw_keyboard && grab.keyboard_mode == 0 {
                        grab.keyboard_thawed = true;
                    }
                }
            }
            self.recompute_xi2_freeze();
            return;
        }
        let grab = match request.deviceid {
            ALL_DEVICES => self.xi2_grabs.values().next().cloned(),
            ALL_MASTER_DEVICES => self
                .xi2_grabs
                .get(&MASTER_POINTER)
                .or_else(|| self.xi2_grabs.get(&MASTER_KEYBOARD))
                .cloned(),
            MASTER_POINTER | MASTER_KEYBOARD => self.xi2_grabs.get(&request.deviceid).cloned(),
            device => self.xi2_grab_for(device).cloned(),
        };
        let Some(grab) = grab else {
            return;
        };
        if grab.owner != id {
            return;
        }
        if request.time != 0 {
            let last = i128::from(grab.grab_time);
            let current = i128::from(self.host.seat.host_time_ms);
            let requested = self.host.seat.host_time_from_wire(request.time);
            if requested < last || requested > current {
                return;
            }
        }
        let kind = self.host_input_device_kind(request.deviceid);
        let touches_pointer = matches!(
            request.deviceid,
            ALL_DEVICES | ALL_MASTER_DEVICES | MASTER_POINTER
        ) || matches!(
            kind,
            Some(crate::host_input::HostInputDeviceKind::Pointer { .. })
        );
        let touches_keyboard =
            matches!(
                request.deviceid,
                ALL_DEVICES | ALL_MASTER_DEVICES | MASTER_KEYBOARD
            ) || matches!(kind, Some(crate::host_input::HostInputDeviceKind::Keyboard));
        let target_devices: Vec<u16> = match request.deviceid {
            ALL_DEVICES => self.xi2_grabs.keys().copied().collect(),
            ALL_MASTER_DEVICES => [MASTER_POINTER, MASTER_KEYBOARD]
                .into_iter()
                .filter(|device| self.xi2_grabs.contains_key(device))
                .collect(),
            device => {
                if self.xi2_grabs.contains_key(&device) {
                    vec![device]
                } else {
                    Vec::new()
                }
            }
        };
        let owned_devices: Vec<u16> = target_devices
            .into_iter()
            .filter(|device| {
                self.xi2_grabs
                    .get(device)
                    .map(|held| held.owner == id)
                    .unwrap_or(false)
            })
            .collect();
        let core_pointer_frozen = self
            .host
            .seat
            .pointer_grab
            .map(|held| held.pointer_mode == 0 && !held.pointer_thawed)
            .unwrap_or(false)
            || self
                .host
                .seat
                .keyboard_grab
                .map(|held| held.pointer_mode == 0 && !held.pointer_thawed)
                .unwrap_or(false);
        let core_keyboard_frozen = self
            .host
            .seat
            .pointer_grab
            .map(|held| held.keyboard_mode == 0 && !held.keyboard_thawed)
            .unwrap_or(false)
            || self
                .host
                .seat
                .keyboard_grab
                .map(|held| held.keyboard_mode == 0 && !held.keyboard_thawed)
                .unwrap_or(false);
        match request.event_mode {
            0 => {
                for device in &owned_devices {
                    if let Some(held) = self.xi2_grabs.get_mut(device) {
                        if held.mode == 0 {
                            held.thawed = true;
                        }
                    }
                }
            }
            1 => {
                for device in &owned_devices {
                    if let Some(held) = self.xi2_grabs.get_mut(device) {
                        if held.mode == 0 && !held.thawed {
                            held.allow_one = true;
                        }
                    }
                }
                if touches_pointer && core_pointer_frozen {
                    self.host.seat.pointer_allow_one = true;
                }
                if touches_keyboard && core_keyboard_frozen {
                    self.host.seat.keyboard_allow_one = true;
                }
            }
            2 => {
                // Replay requires a freeze caused by a reported event; an
                // explicit grab or a queued-but-undelivered press has none.
                let Some(freeze) = grab.freeze_event.clone() else {
                    return;
                };
                if grab.mode != 0 || grab.thawed {
                    return;
                }
                self.clear_xi2_grab_for(grab.device);
                if let Some(press_id) = freeze.press_id {
                    if let Some(press) = self.pressing.presses.get_mut(&press_id) {
                        press.replayed = true;
                    }
                }
                let window_valid = self
                    .windows
                    .get(&freeze.window)
                    .map(|record| {
                        record.identity == freeze.window_identity
                            && self.window_viewable(freeze.window)
                    })
                    .unwrap_or(false);
                let target_valid = self
                    .windows
                    .get(&freeze.target)
                    .map(|record| {
                        record.identity == freeze.target_identity
                            && self.window_viewable(freeze.target)
                    })
                    .unwrap_or(false);
                let grab_window_valid = self
                    .windows
                    .get(&freeze.grab_window)
                    .map(|record| {
                        record.identity == freeze.grab_window_identity
                            && self.window_viewable(freeze.grab_window)
                    })
                    .unwrap_or(false);
                let source_valid = freeze
                    .host_input_source
                    .map(|source| {
                        let source_kind = self.host_input_device_kind(source);
                        self.host_input_authorized(source)
                            && (freeze.device == source
                                || matches!(
                                    source_kind,
                                    Some(
                                        crate::host_input::HostInputDeviceKind::Pointer { .. }
                                            | crate::host_input::HostInputDeviceKind::Keyboard,
                                    )
                                ) && source_kind.map(|kind| kind.attachment())
                                    == Some(freeze.device))
                    })
                    .unwrap_or(true);
                if window_valid && target_valid && grab_window_valid && source_valid {
                    self.replay_xi2(&freeze);
                }
            }
            4 => {
                for device in &owned_devices {
                    if let Some(held) = self.xi2_grabs.get_mut(device) {
                        if held.mode == 0 {
                            held.thawed = true;
                        }
                        if held.paired_mode == 0 {
                            held.paired_thawed = true;
                        }
                    }
                }
            }
            5 => {
                for device in &owned_devices {
                    if let Some(held) = self.xi2_grabs.get_mut(device) {
                        if held.mode == 0 && !held.thawed {
                            held.allow_one = true;
                        }
                    }
                }
                if touches_pointer && core_pointer_frozen {
                    self.host.seat.pointer_allow_one = true;
                }
                if touches_keyboard && core_keyboard_frozen {
                    self.host.seat.keyboard_allow_one = true;
                }
            }
            6 | 7 => {
                if request.touchid == 0 {
                    self.send_error(id, ERROR_VALUE, sequence, 0, opcode, 53);
                    return;
                }
                match self.host_input_touch_allow(
                    id,
                    request.deviceid,
                    request.touchid,
                    request.event_mode,
                    request.time,
                    request.grab_window,
                ) {
                    Ok(()) => {}
                    Err(crate::host_input::HostInputTouchError::BadValue) => {
                        self.send_error(id, ERROR_VALUE, sequence, request.touchid, opcode, 53);
                    }
                    Err(crate::host_input::HostInputTouchError::BadAccess) => {
                        self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, 53);
                    }
                }
            }
            _ => {}
        }
        self.recompute_xi2_freeze();
    }

    fn xi2_passive_grab_device(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xipassive_grab_device_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 54, error);
                return;
            }
        };
        if (request.grab_type == 4 || xi2_mask_selects_touch(&request.mask))
            && !self.xi2_touch_admitted(id)
        {
            self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, 54);
            return;
        }
        if !self.windows.contains_key(&request.grab_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.grab_window, opcode, 54);
            return;
        }
        let Some(device) = self.xi2_concrete_device(request.deviceid) else {
            self.xi2_bad_device(id, sequence, request.deviceid, opcode, 54);
            return;
        };
        if request.cursor != 0 {
            self.send_error(
                id,
                xserver_wire::generated::core::ERROR_CURSOR,
                sequence,
                request.cursor,
                opcode,
                54,
            );
            return;
        }
        let detail_valid = match request.grab_type {
            0 => request.detail == 0 || (1..=255).contains(&request.detail),
            1 => request.detail == 0 || (8..=255).contains(&request.detail),
            4 => request.detail <= 255,
            _ => false,
        };
        if !detail_valid {
            self.send_error(id, ERROR_VALUE, sequence, request.detail, opcode, 54);
            return;
        }
        if request.grab_mode > 2 || request.paired_mode > 1 {
            let value = if request.grab_mode > 2 {
                u32::from(request.grab_mode)
            } else {
                u32::from(request.paired_mode)
            };
            self.send_error(id, ERROR_VALUE, sequence, value, opcode, 54);
            return;
        }
        if request.modifiers.is_empty() {
            self.send_error(id, ERROR_VALUE, sequence, 0, opcode, 54);
            return;
        }
        if self
            .xi2_passive_grabs
            .len()
            .saturating_add(request.modifiers.len())
            > self.xi2_passive_grab_limit()
        {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 54);
            return;
        }
        let any_modifier = 1u32 << 31;
        let mut entries = Vec::with_capacity(request.modifiers.len());
        for modifier in &request.modifiers {
            let conflict = self.xi2_passive_grabs.iter().any(|grab| {
                grab.device == device
                    && grab.grab_type == request.grab_type
                    && grab.window == request.grab_window
                    && (grab.detail == 0 || request.detail == 0 || grab.detail == request.detail)
                    && grab.modifiers.iter().any(|existing| {
                        *modifier == any_modifier
                            || existing & any_modifier != 0
                            || existing == modifier
                    })
            });
            if conflict {
                entries.push((*modifier, 1));
                continue;
            }
            let generation = self.next_grab_generation();
            self.xi2_passive_grabs.push(Xi2PassiveGrab {
                owner: id,
                window: request.grab_window,
                device,
                detail: request.detail,
                mask: request.mask.clone(),
                modifiers: vec![*modifier],
                grab_type: request.grab_type,
                mode: request.grab_mode,
                paired_mode: request.paired_mode,
                owner_events: request.owner_events,
                generation,
            });
            entries.push((*modifier, 0));
        }
        match encode_xipassive_grab_device_reply(order, sequence, &entries) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 54, error),
        }
    }

    fn xi2_passive_ungrab_device(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xipassive_ungrab_device_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 55, error);
                return;
            }
        };
        if request.grab_type == 4 && !self.xi2_touch_admitted(id) {
            self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, 55);
            return;
        }
        if !self.windows.contains_key(&request.grab_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.grab_window, opcode, 55);
            return;
        }
        let Some(device) = self.xi2_concrete_device(request.deviceid) else {
            self.xi2_bad_device(id, sequence, request.deviceid, opcode, 55);
            return;
        };
        if !matches!(request.grab_type, 0 | 1 | 4) {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                u32::from(request.grab_type),
                opcode,
                55,
            );
            return;
        }
        let any_modifier = 1u32 << 31;
        let mut removed = Vec::new();
        self.xi2_passive_grabs.retain(|grab| {
            let same = grab.owner == id
                && grab.window == request.grab_window
                && grab.device == device
                && grab.grab_type == request.grab_type
                && (request.detail == 0 || grab.detail == request.detail);
            if !same {
                return true;
            }
            let remove = if request.modifiers.is_empty() {
                true
            } else {
                request.modifiers.iter().any(|modifier| {
                    *modifier == any_modifier
                        || modifier & any_modifier != 0
                        || grab
                            .modifiers
                            .iter()
                            .any(|existing| existing == modifier || existing & any_modifier != 0)
                })
            };
            if remove {
                removed.push((grab.device, grab.generation));
            }
            !remove
        });
        self.host_input_touch_grab_invalidated(&removed);
    }

    fn xi2_get_property(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_xiget_property_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                if error.kind == WireErrorKind::BadRequest {
                    // A malformed 59 reports its own minor (C-173, C-6).
                    self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, 59);
                    return;
                }
                self.send_wire_error(id, order, sequence, opcode, 59, error);
                return;
            }
        };
        if self.xi2_device_ids(request.deviceid).is_none() {
            self.xi2_bad_device(id, sequence, request.deviceid, opcode, 59);
            return;
        }
        match encode_empty_property_reply(order, sequence) {
            Ok(bytes) => self.queue(id, bytes),
            Err(_) => self.send_error(id, ERROR_LENGTH, sequence, 0, opcode, 59),
        }
    }

    /// Where one record for `device` goes while a grab is live: only the
    /// grasping connection receives the grabbed device's selected records, and
    /// the rest of that device's records are discarded rather than reaching
    /// the ordinary subscribers (C-178).
    fn xi2_grab_route(&self, device: u16, evtype: u16, target: u32) -> Xi2GrabRoute {
        let Some(grab) = self.xi2_grab_for(device) else {
            return Xi2GrabRoute::Subscribers;
        };
        if !self.windows.contains_key(&grab.window) {
            return Xi2GrabRoute::Subscribers;
        }
        if grab.owner_events
            && self
                .clients
                .get(&grab.owner)
                .map(|client| client.xi2.selects(target, device, evtype))
                .unwrap_or(false)
        {
            return Xi2GrabRoute::Owner {
                owner: grab.owner,
                window: target,
                grab_window: grab.window,
                generation: grab.generation,
            };
        }
        if grab.selects(evtype) {
            Xi2GrabRoute::Owner {
                owner: grab.owner,
                window: grab.window,
                grab_window: grab.window,
                generation: grab.generation,
            }
        } else {
            Xi2GrabRoute::Discard
        }
    }

    /// Deliver one XI2 device record on `window` to every client whose live
    /// subscriptions select it, walking up the tree like a core event so a
    /// selection on an ancestor still receives it (C-175, C-176).
    pub(crate) fn emit_xi2_device(
        &mut self,
        evtype: u16,
        detail: u32,
        device: u16,
        window: u32,
        axes: Vec<i64>,
        press_id: Option<u64>,
    ) {
        self.emit_xi2_device_full(
            evtype,
            detail,
            device,
            device,
            None,
            window,
            axes,
            Vec::new(),
            press_id,
        );
    }

    pub(crate) fn emit_xi2_device_full(
        &mut self,
        evtype: u16,
        detail: u32,
        device: u16,
        sourceid: u16,
        host_input_source: Option<u16>,
        window: u32,
        axes: Vec<i64>,
        valuator_bits: Vec<u32>,
        press_id: Option<u64>,
    ) -> bool {
        self.emit_xi2_device_inner(
            evtype,
            detail,
            device,
            sourceid,
            host_input_source,
            window,
            axes,
            valuator_bits,
            0,
            press_id,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_xi2_device_full_flags(
        &mut self,
        evtype: u16,
        detail: u32,
        device: u16,
        sourceid: u16,
        host_input_source: Option<u16>,
        window: u32,
        axes: Vec<i64>,
        valuator_bits: Vec<u32>,
        flags: u32,
        press_id: Option<u64>,
    ) -> bool {
        self.emit_xi2_device_inner(
            evtype,
            detail,
            device,
            sourceid,
            host_input_source,
            window,
            axes,
            valuator_bits,
            flags,
            press_id,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_xi2_device_inner(
        &mut self,
        evtype: u16,
        detail: u32,
        device: u16,
        sourceid: u16,
        host_input_source: Option<u16>,
        window: u32,
        axes: Vec<i64>,
        valuator_bits: Vec<u32>,
        flags: u32,
        press_id: Option<u64>,
        template: Option<(&DeviceEvent, (i32, i32))>,
    ) -> bool {
        if self.xi2_major() == 0 {
            return false;
        }
        let target_window = window;
        let major = self.xi2_major();
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        let state = self.host_input_state_mask();
        let root = self.root;
        let snapshot = self.xkb_snapshot();
        let mods = snapshot.mods as u32;
        let time = self.host.seat.time_ms;
        let grab_time = self.host.seat.host_time_ms;
        let mut buttons = vec![0u32];
        for button in &self.host.seat.buttons {
            let bit = u32::from(*button);
            if bit < 32 {
                buttons[0] |= 1 << bit;
            }
        }
        let make_value = |window: u32, origin: (i32, i32)| -> DeviceEvent {
            if let Some((base, pixel)) = template {
                let mut value = base.clone();
                value.evtype = evtype;
                value.deviceid = device;
                value.sourceid = sourceid;
                value.detail = detail;
                value.root = root;
                value.event = window;
                value.child = 0;
                value.event_x = fp1616(pixel.0 - origin.0);
                value.event_y = fp1616(pixel.1 - origin.1);
                value
            } else {
                DeviceEvent {
                    evtype,
                    deviceid: device,
                    sourceid,
                    time,
                    detail,
                    root,
                    event: window,
                    child: 0,
                    root_x: fp1616(pointer.0),
                    root_y: fp1616(pointer.1),
                    event_x: fp1616(pointer.0 - origin.0),
                    event_y: fp1616(pointer.1 - origin.1),
                    mods,
                    mod_latched: 0,
                    mod_locked: 0,
                    mod_effective: mods,
                    group_base: 0,
                    group_latched: snapshot.latched_group,
                    group_locked: snapshot.locked_group,
                    group_effective: snapshot.group,
                    flags,
                    buttons: buttons.clone(),
                    valuator_bits: valuator_bits.clone(),
                    axes: axes.clone(),
                }
            }
        };
        let core_grab_blocks = match device {
            MASTER_POINTER => {
                matches!(evtype, BUTTON_PRESS | BUTTON_RELEASE | MOTION)
                    && self.host.seat.pointer_grab.is_some()
            }
            MASTER_KEYBOARD => {
                matches!(evtype, KEY_PRESS | KEY_RELEASE) && self.host.seat.keyboard_grab.is_some()
            }
            _ => false,
        };
        // An existing active grab decides routing before a passive grab may
        // activate (C-X05-ROUTE); a live core grab must not be bypassed by a
        // matching XI2 passive grab installed on this press.
        if self.profiles & crate::profile::PROFILE_XI2_MODERN != 0
            && self.xi2_grab_for(device).is_none()
            && !core_grab_blocks
            && matches!(evtype, KEY_PRESS | BUTTON_PRESS | EVTYPE_TOUCH_BEGIN)
        {
            if let Some(passive) = self.matching_xi2_passive_grab(device, evtype, detail, window) {
                let generation = self.next_grab_generation();
                self.install_xi2_grab(Xi2Grab {
                    owner: passive.owner,
                    window: passive.window,
                    device,
                    mask: passive.mask,
                    generation,
                    owner_events: passive.owner_events,
                    mode: passive.mode,
                    paired_mode: passive.paired_mode,
                    grab_time,
                    passive_trigger: Some((evtype, detail)),
                    trigger_source: host_input_source,
                    freeze_event: None,
                    thawed: false,
                    paired_thawed: false,
                    allow_one: false,
                });
            }
        }
        // An active grab holds one device inside C-20-C-23 seat authority: its
        // records go to the grab window when the grab's own mask selects them,
        // and are discarded when it does not (C-178).
        match self.xi2_grab_route(device, evtype, window) {
            Xi2GrabRoute::Discard => {
                self.end_xi2_passive_on_release(device, evtype, detail);
                return true;
            }
            Xi2GrabRoute::Owner {
                owner,
                window,
                grab_window,
                generation,
            } => {
                let Some(origin) = self.window_root_origin(window) else {
                    self.end_xi2_passive_on_release(device, evtype, detail);
                    return false;
                };
                let value = make_value(window, origin);
                self.send_xi2_record(owner, |order, sequence| {
                    encode_device_event(order, major, sequence, &value)
                });
                let delivered_owner = self
                    .clients
                    .get(&owner)
                    .map(|client| {
                        client.state == crate::server::ClientState::Active && !client.overflow
                    })
                    .unwrap_or(false);
                if delivered_owner {
                    let window_identity = self
                        .windows
                        .get(&window)
                        .map(|record| record.identity)
                        .unwrap_or(0);
                    let target_identity = self
                        .windows
                        .get(&target_window)
                        .map(|record| record.identity)
                        .unwrap_or(0);
                    let grab_window_identity = self
                        .windows
                        .get(&grab_window)
                        .map(|record| record.identity)
                        .unwrap_or(0);
                    let freeze = Xi2FreezeEvent {
                        press_id,
                        evtype,
                        detail,
                        device,
                        sourceid,
                        host_input_source,
                        window,
                        window_identity,
                        target: target_window,
                        target_identity,
                        grab_window,
                        grab_window_identity,
                        time,
                        state,
                        pixel_x: pointer.0,
                        pixel_y: pointer.1,
                        event: value.clone(),
                    };
                    let replaying = self.xi2_replaying;
                    if let Some(grab) = self
                        .xi2_grabs
                        .values_mut()
                        .find(|grab| grab.generation == generation)
                    {
                        // SyncDevice permits one event only when it is actually
                        // reported to the grab owner; masked or discarded input
                        // keeps the allowance for the next report.
                        let was_allow_one = grab.allow_one;
                        grab.allow_one = false;
                        let first_passive_trigger = grab.passive_trigger.is_some()
                            && matches!(evtype, KEY_PRESS | BUTTON_PRESS)
                            && grab.freeze_event.is_none();
                        if !replaying
                            && grab.mode == 0
                            && !grab.thawed
                            && (was_allow_one || first_passive_trigger)
                        {
                            grab.freeze_event = Some(freeze);
                        }
                    }
                }
                if let Some(press_id) = press_id {
                    if evtype == crate::xinput::BUTTON_PRESS || evtype == crate::xinput::KEY_PRESS {
                        let delivered = self
                            .clients
                            .get(&owner)
                            .map(|client| {
                                client.state == crate::server::ClientState::Active
                                    && !client.overflow
                            })
                            .unwrap_or(false);
                        if delivered {
                            self.record_press_recipient(
                                press_id,
                                owner,
                                window,
                                crate::pairing::PressFamily::Xi2,
                                device,
                                sourceid,
                                host_input_source,
                                Some(generation),
                            );
                        }
                    }
                }
                self.end_xi2_passive_on_release(device, evtype, detail);
                return true;
            }
            Xi2GrabRoute::Subscribers => {}
        }
        if core_grab_blocks {
            self.end_xi2_passive_on_release(device, evtype, detail);
            return false;
        }
        let mut current = Some(window);
        while let Some(candidate) = current {
            let Some(origin) = self.window_root_origin(candidate) else {
                self.end_xi2_passive_on_release(device, evtype, detail);
                return false;
            };
            let targets: Vec<ClientId> = self
                .clients
                .iter()
                .filter(|(_, client)| client.xi2.selects(candidate, device, evtype))
                .map(|(id, _)| *id)
                .collect();
            if targets.is_empty() && matches!(device, MASTER_POINTER | MASTER_KEYBOARD) {
                if let Some(mask) = core_mask_for_xi2(evtype) {
                    if !self.window_selectors(candidate, mask).is_empty() {
                        self.end_xi2_passive_on_release(device, evtype, detail);
                        return false;
                    }
                }
            }
            if !targets.is_empty() {
                let value = make_value(candidate, origin);
                for target in targets {
                    self.send_xi2_record(target, |order, sequence| {
                        encode_device_event(order, major, sequence, &value)
                    });
                    if let Some(press_id) = press_id {
                        if evtype == crate::xinput::BUTTON_PRESS
                            || evtype == crate::xinput::KEY_PRESS
                        {
                            let delivered = self
                                .clients
                                .get(&target)
                                .map(|client| {
                                    client.state == crate::server::ClientState::Active
                                        && !client.overflow
                                })
                                .unwrap_or(false);
                            if delivered {
                                self.record_press_recipient(
                                    press_id,
                                    target,
                                    candidate,
                                    crate::pairing::PressFamily::Xi2,
                                    device,
                                    sourceid,
                                    host_input_source,
                                    None,
                                );
                            }
                        }
                    }
                }
                self.end_xi2_passive_on_release(device, evtype, detail);
                return true;
            }
            if candidate == root {
                break;
            }
            current = self.windows.get(&candidate).map(|record| record.parent);
        }
        self.end_xi2_passive_on_release(device, evtype, detail);
        false
    }

    /// Deliver one XI2 crossing or focus record to `window` (C-176).
    pub(crate) fn emit_xi2_crossing(
        &mut self,
        evtype: u16,
        mode: u8,
        detail: u8,
        device: u16,
        window: u32,
        focus: bool,
    ) {
        if self.xi2_major() == 0 {
            return;
        }
        let major = self.xi2_major();
        // Crossing and focus records follow the same grab routing: the grabbing
        // connection receives them on the grab window and unselected ones are
        // discarded (C-178).
        let (window, targets) = match self.xi2_grab_route(device, evtype, window) {
            Xi2GrabRoute::Discard => return,
            Xi2GrabRoute::Owner { owner, window, .. } => (window, vec![owner]),
            Xi2GrabRoute::Subscribers => {
                let targets: Vec<ClientId> = self
                    .clients
                    .iter()
                    .filter(|(_, client)| client.xi2.selects(window, device, evtype))
                    .map(|(id, _)| *id)
                    .collect();
                (window, targets)
            }
        };
        let Some(origin) = self.window_root_origin(window) else {
            return;
        };
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        let mods = self.xkb_snapshot().mods as u32;
        let time = self.host.seat.time_ms;
        let root = self.root;
        for target in targets {
            self.send_xi2_record(target, |order, sequence| {
                let value = CrossingEvent {
                    evtype,
                    deviceid: device,
                    sourceid: device,
                    time,
                    mode,
                    detail,
                    root,
                    event: window,
                    child: 0,
                    root_x: fp1616(pointer.0),
                    root_y: fp1616(pointer.1),
                    event_x: fp1616(pointer.0 - origin.0),
                    event_y: fp1616(pointer.1 - origin.1),
                    same_screen: true,
                    focus,
                    mods,
                    buttons: Vec::new(),
                };
                encode_crossing_event(order, major, sequence, &value)
            });
        }
    }

    pub(crate) fn send_xi2_record<F>(&mut self, target: ClientId, build: F)
    where
        F: FnOnce(ByteOrder, u16) -> Vec<u8>,
    {
        let Some(client) = self.clients.get(&target) else {
            return;
        };
        if client.state != crate::server::ClientState::Active {
            return;
        }
        let Some(order) = client.order else {
            return;
        };
        let bytes = build(order, client.last_sequence);
        self.queue(target, bytes);
    }

    /// Retire a disconnected client's XI2 subscriptions and grab (C-175,
    /// C-178). Window cursor overrides belong to the window, so a surviving
    /// window keeps them until it is rebound, cleared or destroyed (C-206).
    pub(crate) fn xi2_client_gone(&mut self, id: ClientId) {
        self.host_input_candidates_lost(Some(id), None);
        self.clear_xi2_grab_owner(id);
        self.xi2_passive_grabs.retain(|grab| grab.owner != id);
    }

    /// Retire a destroyed window's XI2 subscriptions, cursor overrides and
    /// grab (C-175, C-178).
    pub(crate) fn xi2_window_destroyed(&mut self, window: u32) {
        self.host_input_candidates_lost(None, Some(window));
        let keys: Vec<(u32, u16)> = self
            .xi2_cursors
            .keys()
            .copied()
            .filter(|(bound, _)| *bound == window)
            .collect();
        for key in keys {
            if let Some(image) = self.xi2_cursors.remove(&key) {
                self.release_cursor_image(image);
            }
        }
        for client in self.clients.values_mut() {
            client.xi2.selections.retain(|(id, _), _| *id != window);
        }
        self.xi2_passive_grabs.retain(|grab| grab.window != window);
        self.xi2_grabs.retain(|_, grab| grab.window != window);
        self.recompute_xi2_freeze();
    }

    fn replay_xi2(&mut self, freeze: &Xi2FreezeEvent) {
        let previous_time = self.host.seat.time_ms;
        let previous_skip = self.xi2_replay_skip_grab;
        let previous_mods = self.xi2_replay_mods;
        self.host.seat.time_ms = freeze.time;
        self.xi2_replaying = true;
        self.xi2_replay_skip_grab = Some(freeze.grab_window);
        self.xi2_replay_mods = Some((freeze.event.mods & 0xFF) as u8);
        let delivered = self.emit_xi2_device_inner(
            freeze.evtype,
            freeze.detail,
            freeze.device,
            freeze.sourceid,
            freeze.host_input_source,
            freeze.target,
            Vec::new(),
            Vec::new(),
            freeze.event.flags,
            None,
            Some((&freeze.event, (freeze.pixel_x, freeze.pixel_y))),
        );
        if !delivered && matches!(freeze.device, MASTER_POINTER | MASTER_KEYBOARD) {
            match freeze.evtype {
                KEY_PRESS | KEY_RELEASE => {
                    self.emit_host_core_key_at(
                        freeze.detail as u8,
                        freeze.evtype == KEY_PRESS,
                        freeze.state,
                        freeze.target,
                        (freeze.pixel_x, freeze.pixel_y),
                    );
                }
                BUTTON_PRESS | BUTTON_RELEASE | MOTION => {
                    let (kind, mask) = if freeze.evtype == BUTTON_PRESS {
                        (4, crate::input::BUTTON_PRESS_MASK)
                    } else if freeze.evtype == BUTTON_RELEASE {
                        (5, crate::input::BUTTON_RELEASE_MASK)
                    } else {
                        (6, crate::input::POINTER_MOTION_MASK)
                    };
                    self.emit_host_core_pointer_at(
                        kind,
                        freeze.detail as u8,
                        mask,
                        freeze.target,
                        freeze.state,
                        (freeze.pixel_x, freeze.pixel_y),
                    );
                }
                _ => {}
            }
        }
        self.xi2_replay_skip_grab = previous_skip;
        self.xi2_replay_mods = previous_mods;
        self.xi2_replaying = false;
        self.host.seat.time_ms = previous_time;
    }
}

fn xi2_mask_selects_raw(mask: &[u32]) -> bool {
    [13usize, 14, 15, 16, 17, 22, 23, 24].iter().any(|bit| {
        mask.get(bit / 32)
            .map(|word| word & (1 << (bit % 32)) != 0)
            .unwrap_or(false)
    })
}

fn xi2_mask_selects_touch(mask: &[u32]) -> bool {
    [18usize, 19, 20, 21].iter().any(|bit| {
        mask.get(bit / 32)
            .map(|word| word & (1 << (bit % 32)) != 0)
            .unwrap_or(false)
    })
}

/// Encode a signed pixel coordinate as a saturating FP1616 value.
pub(crate) fn fp1616(value: i32) -> i32 {
    (i64::from(value) << 16).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn core_mask_for_xi2(evtype: u16) -> Option<u32> {
    match evtype {
        KEY_PRESS => Some(crate::input::KEY_PRESS_MASK),
        KEY_RELEASE => Some(crate::input::KEY_RELEASE_MASK),
        BUTTON_PRESS => Some(crate::input::BUTTON_PRESS_MASK),
        BUTTON_RELEASE => Some(crate::input::BUTTON_RELEASE_MASK),
        MOTION => Some(crate::input::POINTER_MOTION_MASK),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
