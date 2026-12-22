//! Independent XI2 request and record builders for AC-174 (TC-281).
//!
//! Every field is written with its documented offset and the standard
//! library's byte-order conversions; the libxserver codecs are the subject
//! under test, never the oracle.

use crate::wirebytes::{Order, Raw};

pub const MINOR_GET_EXTENSION_VERSION: u8 = 1;
pub const MINOR_QUERY_POINTER: u8 = 40;
pub const MINOR_CHANGE_CURSOR: u8 = 42;
pub const MINOR_GET_CLIENT_POINTER: u8 = 45;
pub const MINOR_SELECT_EVENTS: u8 = 46;
pub const MINOR_QUERY_VERSION: u8 = 47;
pub const MINOR_QUERY_DEVICE: u8 = 48;
pub const MINOR_GRAB_DEVICE: u8 = 51;
pub const MINOR_UNGRAB_DEVICE: u8 = 52;
pub const MINOR_ALLOW_EVENTS: u8 = 53;
pub const MINOR_PASSIVE_GRAB_DEVICE: u8 = 54;
pub const MINOR_PASSIVE_UNGRAB_DEVICE: u8 = 55;
pub const MINOR_GET_PROPERTY: u8 = 59;
pub const MINOR_GET_SELECTED_EVENTS: u8 = 60;

/// `XIAllDevices`.
pub const ALL_DEVICES: u16 = 0;
/// `XIAllMasterDevices`.
pub const ALL_MASTER_DEVICES: u16 = 1;
pub const MASTER_POINTER: u16 = 2;
pub const MASTER_KEYBOARD: u16 = 3;

pub const EVTYPE_KEY_PRESS: u16 = 2;
pub const EVTYPE_KEY_RELEASE: u16 = 3;
pub const EVTYPE_BUTTON_PRESS: u16 = 4;
pub const EVTYPE_BUTTON_RELEASE: u16 = 5;
pub const EVTYPE_MOTION: u16 = 6;
pub const EVTYPE_ENTER: u16 = 7;
pub const EVTYPE_LEAVE: u16 = 8;
pub const EVTYPE_FOCUS_IN: u16 = 9;
pub const EVTYPE_FOCUS_OUT: u16 = 10;
pub const EVTYPE_TOUCH_BEGIN: u16 = 18;
pub const EVTYPE_TOUCH_UPDATE: u16 = 19;
pub const EVTYPE_TOUCH_END: u16 = 20;
pub const EVTYPE_TOUCH_OWNERSHIP: u16 = 21;

/// One `EVENTMASK` entry for `XISelectEvents`.
#[derive(Clone, Debug)]
pub struct Mask {
    pub deviceid: u16,
    pub words: Vec<u32>,
}

impl Mask {
    /// A mask with the listed event types set.
    pub fn of(deviceid: u16, evtypes: &[u16]) -> Self {
        let mut words: Vec<u32> = Vec::new();
        for evtype in evtypes {
            let index = *evtype as usize / 32;
            if words.len() <= index {
                words.resize(index + 1, 0);
            }
            words[index] |= 1 << (*evtype as usize % 32);
        }
        Self { deviceid, words }
    }

    /// The zero-length mask that clears a subscription (C-175).
    pub fn clear(deviceid: u16) -> Self {
        Self {
            deviceid,
            words: Vec::new(),
        }
    }
}

pub fn get_extension_version(order: Order, major: u8, name: &[u8]) -> Vec<u8> {
    let padded = (4 - name.len() % 4) % 4;
    let units = (8 + name.len() + padded) / 4;
    Raw::new()
        .u8(major)
        .u8(MINOR_GET_EXTENSION_VERSION)
        .u16(order, units as u16)
        .u16(order, name.len() as u16)
        .pad(2)
        .raw(name)
        .pad(padded)
        .done()
}

pub fn query_version(order: Order, major: u8, major_version: u16, minor_version: u16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(MINOR_QUERY_VERSION)
        .u16(order, 2)
        .u16(order, major_version)
        .u16(order, minor_version)
        .done()
}

pub fn query_device(order: Order, major: u8, deviceid: u16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(MINOR_QUERY_DEVICE)
        .u16(order, 2)
        .u16(order, deviceid)
        .pad(2)
        .done()
}

pub fn get_client_pointer(order: Order, major: u8, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(MINOR_GET_CLIENT_POINTER)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

pub fn query_pointer(order: Order, major: u8, window: u32, deviceid: u16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(MINOR_QUERY_POINTER)
        .u16(order, 3)
        .u32(order, window)
        .u16(order, deviceid)
        .pad(2)
        .done()
}

pub fn change_cursor(order: Order, major: u8, window: u32, cursor: u32, deviceid: u16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(MINOR_CHANGE_CURSOR)
        .u16(order, 4)
        .u32(order, window)
        .u32(order, cursor)
        .u16(order, deviceid)
        .pad(2)
        .done()
}

pub fn select_events(order: Order, major: u8, window: u32, masks: &[Mask]) -> Vec<u8> {
    let body: usize = masks.iter().map(|mask| 4 + mask.words.len() * 4).sum();
    let units = (12 + body) / 4;
    let mut raw = Raw::new()
        .u8(major)
        .u8(MINOR_SELECT_EVENTS)
        .u16(order, units as u16)
        .u32(order, window)
        .u16(order, masks.len() as u16)
        .pad(2);
    for mask in masks {
        raw = raw
            .u16(order, mask.deviceid)
            .u16(order, mask.words.len() as u16);
        for word in &mask.words {
            raw = raw.u32(order, *word);
        }
    }
    raw.done()
}

pub fn grab_device(
    order: Order,
    major: u8,
    window: u32,
    deviceid: u16,
    owner_events: bool,
    masks: &[u32],
) -> Vec<u8> {
    grab_device_with_modes(order, major, window, deviceid, owner_events, 1, 1, masks)
}

pub fn grab_device_with_modes(
    order: Order,
    major: u8,
    window: u32,
    deviceid: u16,
    owner_events: bool,
    mode: u8,
    paired_mode: u8,
    masks: &[u32],
) -> Vec<u8> {
    grab_device_with_modes_at_time(
        order,
        major,
        window,
        deviceid,
        owner_events,
        mode,
        paired_mode,
        0,
        masks,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn grab_device_with_modes_at_time(
    order: Order,
    major: u8,
    window: u32,
    deviceid: u16,
    owner_events: bool,
    mode: u8,
    paired_mode: u8,
    time: u32,
    masks: &[u32],
) -> Vec<u8> {
    // Header 4 + window/time/cursor 12 + device/modes/owner/pad 6 +
    // mask_len 2 = 24 bytes before the mask words.
    let units = (24 + masks.len() * 4) / 4;
    let mut raw = Raw::new()
        .u8(major)
        .u8(MINOR_GRAB_DEVICE)
        .u16(order, units as u16)
        .u32(order, window)
        .u32(order, time)
        .u32(order, 0)
        .u16(order, deviceid)
        .u8(mode)
        .u8(paired_mode)
        .u8(u8::from(owner_events))
        .pad(1)
        .u16(order, masks.len() as u16);
    for word in masks {
        raw = raw.u32(order, *word);
    }
    raw.done()
}

pub fn ungrab_device(order: Order, major: u8, deviceid: u16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(MINOR_UNGRAB_DEVICE)
        .u16(order, 3)
        .u32(order, 0)
        .u16(order, deviceid)
        .pad(2)
        .done()
}

pub fn get_property(order: Order, major: u8, deviceid: u16, property: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(MINOR_GET_PROPERTY)
        .u16(order, 6)
        .u16(order, deviceid)
        .u8(0)
        .pad(1)
        .u32(order, property)
        .u32(order, 0)
        .u32(order, 0)
        .u32(order, 0)
        .done()
}

/// `XIAllowEvents` request (`xi2_modern`).
pub fn allow_events(
    order: Order,
    major: u8,
    time: u32,
    deviceid: u16,
    event_mode: u8,
    touchid: u32,
    grab_window: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(MINOR_ALLOW_EVENTS)
        .u16(order, 5)
        .u32(order, time)
        .u16(order, deviceid)
        .u8(event_mode)
        .pad(1)
        .u32(order, touchid)
        .u32(order, grab_window)
        .done()
}

/// `XIPassiveGrabDevice` request (`xi2_modern`).
#[allow(clippy::too_many_arguments)]
pub fn passive_grab_device(
    order: Order,
    major: u8,
    time: u32,
    grab_window: u32,
    cursor: u32,
    detail: u32,
    deviceid: u16,
    grab_type: u8,
    grab_mode: u8,
    paired_mode: u8,
    owner_events: bool,
    mask: &[u32],
    modifiers: &[u32],
) -> Vec<u8> {
    let units = 8 + mask.len() + modifiers.len();
    let mut raw = Raw::new()
        .u8(major)
        .u8(MINOR_PASSIVE_GRAB_DEVICE)
        .u16(order, units as u16)
        .u32(order, time)
        .u32(order, grab_window)
        .u32(order, cursor)
        .u32(order, detail)
        .u16(order, deviceid)
        .u16(order, modifiers.len() as u16)
        .u16(order, mask.len() as u16)
        .u8(grab_type)
        .u8(grab_mode)
        .u8(paired_mode)
        .u8(u8::from(owner_events))
        .pad(2);
    for word in mask {
        raw = raw.u32(order, *word);
    }
    for modifier in modifiers {
        raw = raw.u32(order, *modifier);
    }
    raw.done()
}

/// `XIPassiveUngrabDevice` request (`xi2_modern`).
pub fn passive_ungrab_device(
    order: Order,
    major: u8,
    grab_window: u32,
    detail: u32,
    deviceid: u16,
    grab_type: u8,
    modifiers: &[u32],
) -> Vec<u8> {
    let units = 5 + modifiers.len();
    let mut raw = Raw::new()
        .u8(major)
        .u8(MINOR_PASSIVE_UNGRAB_DEVICE)
        .u16(order, units as u16)
        .u32(order, grab_window)
        .u32(order, detail)
        .u16(order, deviceid)
        .u16(order, modifiers.len() as u16)
        .u8(grab_type)
        .pad(3);
    for modifier in modifiers {
        raw = raw.u32(order, *modifier);
    }
    raw.done()
}

/// `XIGetSelectedEvents` request (`xi2_modern`).
pub fn get_selected_events(order: Order, major: u8, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(MINOR_GET_SELECTED_EVENTS)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

/// A request with a well-formed length but no admitted minor (C-173).
pub fn unadmitted_minor(order: Order, major: u8, minor: u8) -> Vec<u8> {
    Raw::new().u8(major).u8(minor).u16(order, 1).done()
}

/// One decoded `XIQueryDevice` device record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub deviceid: u16,
    pub device_use: u16,
    pub attachment: u16,
    pub enabled: u8,
    pub name: String,
    /// `(class type, declared length in four-byte units)`.
    pub classes: Vec<(u16, u16)>,
}

pub struct DeviceReply {
    pub num_infos: u16,
    pub infos: Vec<DeviceInfo>,
}

/// Parse an `XIQueryDevice` reply with independent offsets (C-177).
pub fn parse_query_device(order: Order, bytes: &[u8]) -> Result<DeviceReply, String> {
    if bytes.len() < 32 || bytes[0] != 1 {
        return Err(format!("not a reply: {} bytes", bytes.len()));
    }
    let extra = order.u32(&bytes[4..8]) as usize;
    if bytes.len() != 32 + extra * 4 {
        return Err(format!("reply length {} vs {extra} units", bytes.len()));
    }
    let num_infos = order.u16(&bytes[8..10]);
    let mut offset = 32;
    let mut infos = Vec::new();
    for _ in 0..num_infos {
        if offset + 12 > bytes.len() {
            return Err("truncated device info".into());
        }
        let deviceid = order.u16(&bytes[offset..offset + 2]);
        let device_use = order.u16(&bytes[offset + 2..offset + 4]);
        let attachment = order.u16(&bytes[offset + 4..offset + 6]);
        let num_classes = order.u16(&bytes[offset + 6..offset + 8]);
        let name_len = order.u16(&bytes[offset + 8..offset + 10]) as usize;
        let enabled = bytes[offset + 10];
        offset += 12;
        if offset + name_len > bytes.len() {
            return Err("truncated device name".into());
        }
        let name = String::from_utf8_lossy(&bytes[offset..offset + name_len]).into_owned();
        offset += (name_len + 3) & !3;
        let mut classes = Vec::new();
        for _ in 0..num_classes {
            if offset + 8 > bytes.len() {
                return Err("truncated device class".into());
            }
            let class_type = order.u16(&bytes[offset..offset + 2]);
            let len = order.u16(&bytes[offset + 2..offset + 4]);
            classes.push((class_type, len));
            offset += len as usize * 4;
        }
        infos.push(DeviceInfo {
            deviceid,
            device_use,
            attachment,
            enabled,
            name,
            classes,
        });
    }
    if offset != bytes.len() {
        return Err(format!(
            "device reply left {} trailing bytes",
            bytes.len() - offset
        ));
    }
    Ok(DeviceReply { num_infos, infos })
}

/// One decoded XI2 Generic Event record (C-176).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub evtype: u16,
    pub extension: u8,
    pub sequence: u16,
    pub units: u32,
    pub deviceid: u16,
    pub sourceid: u16,
    pub time: u32,
    pub detail: u32,
    pub event: u32,
    pub root: u32,
    pub mode: u8,
    pub notify_detail: u8,
    pub buttons_len: u16,
    pub valuators_len: u16,
    pub order: Order,
    pub raw: Vec<u8>,
}

impl Record {
    pub fn is_device(&self) -> bool {
        matches!(
            self.evtype,
            EVTYPE_KEY_PRESS
                | EVTYPE_KEY_RELEASE
                | EVTYPE_BUTTON_PRESS
                | EVTYPE_BUTTON_RELEASE
                | EVTYPE_MOTION
        )
    }

    pub fn is_crossing(&self) -> bool {
        matches!(
            self.evtype,
            EVTYPE_ENTER | EVTYPE_LEAVE | EVTYPE_FOCUS_IN | EVTYPE_FOCUS_OUT
        )
    }

    /// The crossing record's `same_screen` flag (C-176).
    pub fn same_screen(&self) -> bool {
        self.raw[48] != 0
    }

    /// The crossing record's `focus` flag (C-176).
    pub fn focus(&self) -> bool {
        self.raw[49] != 0
    }

    /// FP1616 event coordinates as integers.
    pub fn event_xy(&self) -> (i32, i32) {
        (
            self.order.u32(&self.raw[40..44]) as i32 >> 16,
            self.order.u32(&self.raw[44..48]) as i32 >> 16,
        )
    }

    /// FP1616 root coordinates as integers.
    pub fn root_xy(&self) -> (i32, i32) {
        (
            self.order.u32(&self.raw[32..36]) as i32 >> 16,
            self.order.u32(&self.raw[36..40]) as i32 >> 16,
        )
    }
}

/// Decode one XI2 record addressed to `order`.
pub fn parse_record(order: Order, bytes: &[u8]) -> Result<Record, String> {
    if bytes.len() < 32 {
        return Err(format!("record shorter than 32 bytes: {}", bytes.len()));
    }
    if bytes[0] != 35 {
        return Err(format!("record type {} is not Generic Event", bytes[0]));
    }
    let units = order.u32(&bytes[4..8]);
    if bytes.len() != 32 + units as usize * 4 {
        return Err(format!("record length {} vs {units} units", bytes.len()));
    }
    let evtype = order.u16(&bytes[8..10]);
    let deviceid = order.u16(&bytes[10..12]);
    let time = order.u32(&bytes[12..16]);
    let is_device = matches!(
        evtype,
        EVTYPE_KEY_PRESS
            | EVTYPE_KEY_RELEASE
            | EVTYPE_BUTTON_PRESS
            | EVTYPE_BUTTON_RELEASE
            | EVTYPE_MOTION
            | EVTYPE_TOUCH_BEGIN
            | EVTYPE_TOUCH_UPDATE
            | EVTYPE_TOUCH_END
    );
    let (sourceid, detail, event, root, mode, notify_detail, buttons_len, valuators_len) =
        if is_device {
            (
                order.u16(&bytes[52..54]),
                order.u32(&bytes[16..20]),
                order.u32(&bytes[24..28]),
                order.u32(&bytes[20..24]),
                0,
                0,
                order.u16(&bytes[48..50]),
                order.u16(&bytes[50..52]),
            )
        } else {
            (
                order.u16(&bytes[16..18]),
                0,
                order.u32(&bytes[24..28]),
                order.u32(&bytes[20..24]),
                bytes[18],
                bytes[19],
                order.u16(&bytes[50..52]),
                0,
            )
        };
    Ok(Record {
        evtype,
        extension: bytes[1],
        sequence: order.u16(&bytes[2..4]),
        units,
        deviceid,
        sourceid,
        time,
        detail,
        event,
        root,
        mode,
        notify_detail,
        buttons_len,
        valuators_len,
        order,
        raw: bytes.to_vec(),
    })
}
