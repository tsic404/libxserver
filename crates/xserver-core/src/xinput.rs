//! XInput 2.0 for the nested seat (C-173–C-178).
//!
//! The profile selects this extension explicitly; nothing here is reachable on
//! a core-only or `xi2`-clear instance.  Every event leaves through the shared
//! Generic Event envelope, keyed by the producer's discovered major opcode, and
//! the single seat keeps the fixed master pointer (2) and keyboard (3) pair.

use std::collections::BTreeMap;

use xserver_wire::generated::core::{
    ERROR_CURSOR, ERROR_LENGTH, ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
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
    decode_xiget_property_request, decode_xiquery_device_request, decode_xiselect_events_request,
    encode_crossing_event, encode_device_event, encode_empty_property_reply,
    encode_xiquery_device_reply, CrossingEvent, DeviceEvent, XiClass, XiDeviceInfo,
};
use xserver_wire::{ByteOrder, WireErrorKind};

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

/// A selector that names one device; the `XIAll*` selectors are queries, not
/// devices, so they cannot hold a grab or name a cursor device (C-178).
fn xi2_concrete_device(selector: u16) -> Option<u16> {
    match selector {
        MASTER_POINTER | MASTER_KEYBOARD => Some(selector),
        _ => None,
    }
}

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
    /// `XIAllDevices`, `XIAllMasterDevices` and per-device subscriptions
    /// (C-175).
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
        if let Some(words) = self.selections.get(&(window, ALL_MASTER_DEVICES)) {
            merge(words);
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

/// Where one record for `device` goes while a grab is live (C-178).
enum Xi2GrabRoute {
    /// No grab holds `device`, so ordinary subscription routing applies.
    Subscribers,
    /// The grab selects the record: only its owner receives it, on the grab
    /// window.
    Owner { owner: ClientId, window: u32 },
    /// The grab holds `device` but does not select this record, so it is
    /// discarded instead of falling through to the subscriptions.
    Discard,
}

impl Server {
    fn xi2_major(&self) -> u8 {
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

    pub(crate) fn handle_xinput(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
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
        let reply = GetExtensionVersionReply {
            xi_reply_type: 1,
            server_major: if present { 2 } else { 0 },
            server_minor: 0,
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
        if let Some(client) = self.clients.get_mut(&id) {
            client.xi2.version = Some((2, 0));
        }
        let reply = XIQueryVersionReply {
            major_version: 2,
            minor_version: 0,
        };
        match encode_xiquery_version_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 47, error),
        }
    }

    fn xi2_device_ids(&self, selector: u16) -> Option<Vec<u16>> {
        match selector {
            ALL_DEVICES | ALL_MASTER_DEVICES => Some(vec![MASTER_POINTER, MASTER_KEYBOARD]),
            MASTER_POINTER | MASTER_KEYBOARD => Some(vec![selector]),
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
        let axis_label_x = self.atoms.intern(b"Rel X", false).unwrap_or(0);
        let axis_label_y = self.atoms.intern(b"Rel Y", false).unwrap_or(0);
        let keycodes: Vec<u32> = (8..=255u32).collect();
        let mut infos = Vec::with_capacity(device_ids.len());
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
        for mask in &request.masks {
            if self.xi2_device_ids(mask.deviceid).is_none() {
                self.xi2_bad_device(id, sequence, mask.deviceid, opcode, 46);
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
        let mut buttons = vec![0u32];
        for button in &self.host.seat.buttons {
            let bit = u32::from(*button);
            if bit < 32 {
                buttons[0] |= 1 << bit;
            }
        }
        let reply = XIQueryPointerReply {
            root: self.root,
            child: 0,
            root_x: pointer.0 << 16,
            root_y: pointer.1 << 16,
            win_x: (pointer.0 - origin.0) << 16,
            win_y: (pointer.1 - origin.1) << 16,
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
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 51);
            return;
        }
        // A grab names one concrete device; the `XIAll*` selectors are not
        // devices and cannot hold a grab (C-178).
        if xi2_concrete_device(request.deviceid).is_none() {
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
        let status = match &self.xi2_grab {
            Some(grab) if grab.owner != id => 1,
            _ if !self.window_viewable(request.window) => 3,
            _ => {
                self.xi2_grab = Some(Xi2Grab {
                    owner: id,
                    window: request.window,
                    device: request.deviceid,
                    mask: request.mask,
                });
                0
            }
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
        if xi2_concrete_device(request.deviceid).is_none() {
            self.xi2_bad_device(id, sequence, request.deviceid, opcode, 52);
            return;
        }
        // Only the grabbing connection can release the grab, and only by
        // naming the device it actually holds (C-178).
        if self
            .xi2_grab
            .as_ref()
            .map(|grab| grab.owner == id && grab.device == request.deviceid)
            .unwrap_or(false)
        {
            self.xi2_grab = None;
        }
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
    fn xi2_grab_route(&self, device: u16, evtype: u16) -> Xi2GrabRoute {
        let Some(grab) = self.xi2_grab.as_ref() else {
            return Xi2GrabRoute::Subscribers;
        };
        if grab.device != device || !self.windows.contains_key(&grab.window) {
            return Xi2GrabRoute::Subscribers;
        }
        if grab.selects(evtype) {
            Xi2GrabRoute::Owner {
                owner: grab.owner,
                window: grab.window,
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
    ) {
        if self.xi2_major() == 0 {
            return;
        }
        let major = self.xi2_major();
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        let root = self.root;
        let mods = self.xkb_snapshot().mods as u32;
        let time = self.host.seat.time_ms;
        let mut buttons = vec![0u32];
        for button in &self.host.seat.buttons {
            let bit = u32::from(*button);
            if bit < 32 {
                buttons[0] |= 1 << bit;
            }
        }
        // An active grab holds one device inside C-20-C-23 seat authority: its
        // records go to the grab window when the grab's own mask selects them,
        // and are discarded when it does not (C-178).
        match self.xi2_grab_route(device, evtype) {
            Xi2GrabRoute::Discard => return,
            Xi2GrabRoute::Owner { owner, window } => {
                let Some(origin) = self.window_root_origin(window) else {
                    return;
                };
                let value = DeviceEvent {
                    evtype,
                    deviceid: device,
                    sourceid: device,
                    time,
                    detail,
                    root,
                    event: window,
                    child: 0,
                    root_x: pointer.0 << 16,
                    root_y: pointer.1 << 16,
                    event_x: (pointer.0 - origin.0) << 16,
                    event_y: (pointer.1 - origin.1) << 16,
                    mods,
                    buttons,
                    axes: axes.clone(),
                };
                self.send_xi2_record(owner, |order, sequence| {
                    encode_device_event(order, major, sequence, &value)
                });
                return;
            }
            Xi2GrabRoute::Subscribers => {}
        }
        let mut current = Some(window);
        while let Some(candidate) = current {
            let Some(origin) = self.window_root_origin(candidate) else {
                return;
            };
            let targets: Vec<ClientId> = self
                .clients
                .iter()
                .filter(|(_, client)| client.xi2.selects(candidate, device, evtype))
                .map(|(id, _)| *id)
                .collect();
            if !targets.is_empty() {
                let value = DeviceEvent {
                    evtype,
                    deviceid: device,
                    sourceid: device,
                    time,
                    detail,
                    root,
                    event: candidate,
                    child: 0,
                    root_x: pointer.0 << 16,
                    root_y: pointer.1 << 16,
                    event_x: (pointer.0 - origin.0) << 16,
                    event_y: (pointer.1 - origin.1) << 16,
                    mods,
                    buttons,
                    axes: axes.clone(),
                };
                for target in targets {
                    self.send_xi2_record(target, |order, sequence| {
                        encode_device_event(order, major, sequence, &value)
                    });
                }
                return;
            }
            if candidate == root {
                break;
            }
            current = self.windows.get(&candidate).map(|record| record.parent);
        }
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
        let (window, targets) = match self.xi2_grab_route(device, evtype) {
            Xi2GrabRoute::Discard => return,
            Xi2GrabRoute::Owner { owner, window } => (window, vec![owner]),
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
                    root_x: pointer.0 << 16,
                    root_y: pointer.1 << 16,
                    event_x: (pointer.0 - origin.0) << 16,
                    event_y: (pointer.1 - origin.1) << 16,
                    same_screen: true,
                    focus,
                    mods,
                    buttons: Vec::new(),
                };
                encode_crossing_event(order, major, sequence, &value)
            });
        }
    }

    fn send_xi2_record<F>(&mut self, target: ClientId, build: F)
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
        if self
            .xi2_grab
            .as_ref()
            .map(|grab| grab.owner == id)
            .unwrap_or(false)
        {
            self.xi2_grab = None;
        }
    }

    /// Retire a destroyed window's XI2 subscriptions, cursor overrides and
    /// grab (C-175, C-178).
    pub(crate) fn xi2_window_destroyed(&mut self, window: u32) {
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
        if self
            .xi2_grab
            .as_ref()
            .map(|grab| grab.window == window)
            .unwrap_or(false)
        {
            self.xi2_grab = None;
        }
    }
}

#[cfg(test)]
mod tests;
