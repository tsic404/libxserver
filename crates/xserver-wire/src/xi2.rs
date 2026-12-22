//! XInput 2.0 single-seat records (C-173–C-178).
//!
//! The flat request generator rejects the variably sized device-class lists
//! and reply `switch` of `XISelectEvents`, `XIQueryDevice` and `XIGetProperty`,
//! so those records are hand-encoded here from the locked `xinput.xml`, the
//! same convention `present.rs` uses for the Generic Event bodies.  XI2 events
//! reuse the producer's Generic Event envelope: type 35, the discovered
//! `XInputExtension` major, the recipient sequence, and a length counted in
//! four-byte units beyond the first 32 bytes (C-176).

use crate::{ByteOrder, Cursor, WireError, WireResult, Writer};

pub const GENERIC_EVENT_TYPE: u8 = 35;
const MIN_EVENT_BYTES: usize = 32;

pub const EVTYPE_DEVICE_CHANGED: u16 = 1;
pub const EVTYPE_KEY_PRESS: u16 = 2;
pub const EVTYPE_KEY_RELEASE: u16 = 3;
pub const EVTYPE_BUTTON_PRESS: u16 = 4;
pub const EVTYPE_BUTTON_RELEASE: u16 = 5;
pub const EVTYPE_MOTION: u16 = 6;
pub const EVTYPE_ENTER: u16 = 7;
pub const EVTYPE_LEAVE: u16 = 8;
pub const EVTYPE_FOCUS_IN: u16 = 9;
pub const EVTYPE_FOCUS_OUT: u16 = 10;
pub const EVTYPE_HIERARCHY: u16 = 11;
pub const EVTYPE_PROPERTY: u16 = 12;
pub const EVTYPE_TOUCH_BEGIN: u16 = 18;
pub const EVTYPE_TOUCH_UPDATE: u16 = 19;
pub const EVTYPE_TOUCH_END: u16 = 20;
pub const EVTYPE_TOUCH_OWNERSHIP: u16 = 21;

/// `XISelectEvents` request minor (C-173).
pub const MINOR_SELECT_EVENTS: u16 = 46;
/// `XIQueryDevice` request minor (C-173).
pub const MINOR_QUERY_DEVICE: u16 = 48;
/// `XIAllowEvents` and passive grab request minors (`xi2_modern`).
pub const MINOR_ALLOW_EVENTS: u16 = 53;
pub const MINOR_PASSIVE_GRAB_DEVICE: u16 = 54;
pub const MINOR_PASSIVE_UNGRAB_DEVICE: u16 = 55;
/// `XIGetProperty` request minor (C-173).
pub const MINOR_GET_PROPERTY: u16 = 59;
/// `XIGetSelectedEvents` request minor (`xi2_modern`).
pub const MINOR_GET_SELECTED_EVENTS: u16 = 60;

/// One `EVENTMASK` in an `XISelectEvents` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XiEventMask {
    pub deviceid: u16,
    pub mask: Vec<u32>,
}

impl XiEventMask {
    /// Whether this mask selects the event type numbered `evtype`.
    pub fn selects(&self, evtype: u16) -> bool {
        let word = evtype as usize / 32;
        let bit = evtype as usize % 32;
        self.mask
            .get(word)
            .map(|value| value & (1 << bit) != 0)
            .unwrap_or(false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XiSelectEventsRequest {
    pub window: u32,
    pub masks: Vec<XiEventMask>,
}

/// Decode one `XISelectEvents` frame.  `num_mask` zero is `BadValue`, and a
/// frame that does not match its declared length is `BadLength` (C-33).
pub fn decode_xiselect_events_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<XiSelectEventsRequest> {
    let mut cursor = Cursor::new(frame, order);
    let header = cursor.request_header(MINOR_SELECT_EVENTS as u8, true)?;
    cursor.require_frame_matches_header(header.units)?;
    let window = cursor.read_u32()?;
    let num_mask = cursor.read_u16()?;
    cursor.skip(2)?;
    if num_mask == 0 {
        return Err(WireError::bad_value("XISelectEvents num_mask", 0));
    }
    let mut masks = Vec::with_capacity(num_mask as usize);
    for _ in 0..num_mask {
        let deviceid = cursor.read_u16()?;
        let mask_len = cursor.read_u16()? as usize;
        let mut mask = Vec::with_capacity(mask_len);
        for _ in 0..mask_len {
            mask.push(cursor.read_u32()?);
        }
        masks.push(XiEventMask { deviceid, mask });
    }
    cursor.expect_end()?;
    Ok(XiSelectEventsRequest { window, masks })
}

/// `XIQueryDevice` names one device selector (C-177).
pub fn decode_xiquery_device_request(order: ByteOrder, frame: &[u8]) -> WireResult<u16> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(MINOR_QUERY_DEVICE as u8, true)?;
    cursor.require_units(2)?;
    let deviceid = cursor.read_u16()?;
    cursor.skip(2)?;
    cursor.expect_end()?;
    Ok(deviceid)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XiGetPropertyRequest {
    pub deviceid: u16,
    pub delete: bool,
    pub property: u32,
    pub type_atom: u32,
    pub offset: u32,
    pub len: u32,
}

pub fn decode_xiget_property_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<XiGetPropertyRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(MINOR_GET_PROPERTY as u8, true)?;
    cursor.require_units(6)?;
    let deviceid = cursor.read_u16()?;
    let delete = cursor.read_u8()? != 0;
    cursor.skip(1)?;
    let property = cursor.read_u32()?;
    let type_atom = cursor.read_u32()?;
    let offset = cursor.read_u32()?;
    let len = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(XiGetPropertyRequest {
        deviceid,
        delete,
        property,
        type_atom,
        offset,
        len,
    })
}

/// A device with no property returns type `None`, format zero and an empty
/// value (C-177).
pub fn encode_empty_property_reply(order: ByteOrder, sequence: u16) -> WireResult<Vec<u8>> {
    let mut writer = Writer::reply(order, 0, sequence, MIN_EVENT_BYTES)?;
    writer.write_u32(0)?;
    writer.write_u32(0)?;
    writer.write_u32(0)?;
    writer.write_u8(0)?;
    writer.pad(11)?;
    Ok(writer.finish())
}

/// One XI2 device class in `XIQueryDevice` wire order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XiClass {
    /// `KeyClass`: the C-88 keyboard identity's keycode list.
    Key { sourceid: u16, keys: Vec<u32> },
    /// `ButtonClass`: the seat's buttons and their state words.
    Button {
        sourceid: u16,
        num_buttons: u16,
        state: Vec<u32>,
    },
    /// `ValuatorClass`: one axis with FP3232 range and value.
    Valuator {
        sourceid: u16,
        number: u16,
        label: u32,
        min: i32,
        max: i32,
        value: i32,
        resolution: u32,
        mode: u8,
    },
    /// `ScrollClass`: one scroll axis with its increment and type.
    Scroll {
        sourceid: u16,
        number: u16,
        scroll_type: u16,
        flags: u32,
        increment: i32,
    },
    /// `TouchClass`: direct touch capability and slot count.
    Touch {
        sourceid: u16,
        mode: u8,
        num_touches: u8,
    },
}

impl XiClass {
    /// Declared length in four-byte units, `len` in the wire header.
    fn units(&self) -> usize {
        match self {
            Self::Key { keys, .. } => 2 + keys.len(),
            Self::Button {
                num_buttons, state, ..
            } => 2 + state.len() + *num_buttons as usize,
            Self::Valuator { .. } => 11,
            Self::Scroll { .. } => 6,
            Self::Touch { .. } => 2,
        }
    }

    fn write(&self, order: ByteOrder, out: &mut Vec<u8>) {
        let units = self.units() as u16;
        match self {
            Self::Key { sourceid, keys } => {
                push_u16(order, out, 0);
                push_u16(order, out, units);
                push_u16(order, out, *sourceid);
                push_u16(order, out, keys.len() as u16);
                for key in keys {
                    push_u32(order, out, *key);
                }
            }
            Self::Button {
                sourceid,
                num_buttons,
                state,
            } => {
                push_u16(order, out, 1);
                push_u16(order, out, units);
                push_u16(order, out, *sourceid);
                push_u16(order, out, *num_buttons);
                for word in state {
                    push_u32(order, out, *word);
                }
                for _ in 0..*num_buttons {
                    // Button labels are not part of the subset; `None` is a
                    // defined atom the client already understands (C-177).
                    push_u32(order, out, 0);
                }
            }
            Self::Valuator {
                sourceid,
                number,
                label,
                min,
                max,
                value,
                resolution,
                mode,
            } => {
                push_u16(order, out, 2);
                push_u16(order, out, units);
                push_u16(order, out, *sourceid);
                push_u16(order, out, *number);
                push_u32(order, out, *label);
                push_fp3232(order, out, fp3232(*min));
                push_fp3232(order, out, fp3232(*max));
                push_fp3232(order, out, fp3232(*value));
                push_u32(order, out, *resolution);
                out.push(*mode);
                out.extend_from_slice(&[0, 0, 0]);
            }
            Self::Scroll {
                sourceid,
                number,
                scroll_type,
                flags,
                increment,
            } => {
                push_u16(order, out, 3);
                push_u16(order, out, units);
                push_u16(order, out, *sourceid);
                push_u16(order, out, *number);
                push_u16(order, out, *scroll_type);
                push_u16(order, out, 0);
                push_u32(order, out, *flags);
                push_fp3232(order, out, fp3232(*increment));
            }
            Self::Touch {
                sourceid,
                mode,
                num_touches,
            } => {
                push_u16(order, out, 8);
                push_u16(order, out, units);
                push_u16(order, out, *sourceid);
                out.push(*mode);
                out.push(*num_touches);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XiDeviceInfo {
    pub deviceid: u16,
    /// `DeviceType`: 1 master pointer, 2 master keyboard.
    pub device_use: u16,
    pub attachment: u16,
    pub enabled: bool,
    pub name: Vec<u8>,
    pub classes: Vec<XiClass>,
}

fn device_info_bytes(order: ByteOrder, info: &XiDeviceInfo) -> Vec<u8> {
    let mut out = Vec::new();
    push_u16(order, &mut out, info.deviceid);
    push_u16(order, &mut out, info.device_use);
    push_u16(order, &mut out, info.attachment);
    push_u16(order, &mut out, info.classes.len() as u16);
    push_u16(order, &mut out, info.name.len() as u16);
    out.push(u8::from(info.enabled));
    out.push(0);
    out.extend_from_slice(&info.name);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    for class in &info.classes {
        class.write(order, &mut out);
    }
    out
}

/// `XIQueryDevice` reply: `num_infos`, 22 pad bytes, then the device records
/// (C-177).
pub fn encode_xiquery_device_reply(
    order: ByteOrder,
    sequence: u16,
    infos: &[XiDeviceInfo],
) -> WireResult<Vec<u8>> {
    let mut body = Vec::new();
    for info in infos {
        body.extend_from_slice(&device_info_bytes(order, info));
    }
    if !(body.len()).is_multiple_of(4) {
        return Err(WireError::bad_length(
            "XIQueryDevice body",
            body.len() as u32,
        ));
    }
    let total = MIN_EVENT_BYTES + body.len();
    let mut writer = Writer::reply(order, 0, sequence, total)?;
    writer.write_u16(infos.len() as u16)?;
    writer.pad(22)?;
    writer.write_bytes(&body)?;
    Ok(writer.finish())
}

/// One `XIDeviceEvent` in recipient order (C-176).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceEvent {
    pub evtype: u16,
    pub deviceid: u16,
    pub sourceid: u16,
    pub time: u32,
    pub detail: u32,
    pub root: u32,
    pub event: u32,
    pub child: u32,
    /// FP1616 root coordinates.
    pub root_x: i32,
    pub root_y: i32,
    /// FP1616 coordinates relative to `event`.
    pub event_x: i32,
    pub event_y: i32,
    /// Base XKB modifier state.
    pub mods: u32,
    pub mod_latched: u32,
    pub mod_locked: u32,
    pub mod_effective: u32,
    pub group_base: u8,
    pub group_latched: u8,
    pub group_locked: u8,
    pub group_effective: u8,
    /// XGE flags (`PointerEmulated`, `TouchPendingEnd`, `TouchEmulatingPointer`).
    pub flags: u32,
    /// `ButtonClass` state words before the event.
    pub buttons: Vec<u32>,
    /// Explicit valuator mask; empty derives one bit per axis.
    pub valuator_bits: Vec<u32>,
    /// FP3232 axis values; one mask bit per entry.
    pub axes: Vec<i64>,
}

fn valuator_mask(axes: usize) -> Vec<u32> {
    let words = axes.div_ceil(32);
    let mut mask = vec![0u32; words];
    for index in 0..axes {
        mask[index / 32] |= 1 << (index % 32);
    }
    mask
}

pub fn encode_device_event(
    order: ByteOrder,
    major: u8,
    sequence: u16,
    value: &DeviceEvent,
) -> Vec<u8> {
    let mask = if value.valuator_bits.is_empty() {
        valuator_mask(value.axes.len())
    } else {
        value.valuator_bits.clone()
    };
    let total = 80 + value.buttons.len() * 4 + mask.len() * 4 + value.axes.len() * 8;
    let mut bytes = event_head(order, total, major, sequence, value.evtype);
    put_u16(order, &mut bytes, 10, value.deviceid);
    put_u32(order, &mut bytes, 12, value.time);
    put_u32(order, &mut bytes, 16, value.detail);
    put_u32(order, &mut bytes, 20, value.root);
    put_u32(order, &mut bytes, 24, value.event);
    put_u32(order, &mut bytes, 28, value.child);
    put_u32(order, &mut bytes, 32, value.root_x as u32);
    put_u32(order, &mut bytes, 36, value.root_y as u32);
    put_u32(order, &mut bytes, 40, value.event_x as u32);
    put_u32(order, &mut bytes, 44, value.event_y as u32);
    put_u16(order, &mut bytes, 48, value.buttons.len() as u16);
    put_u16(order, &mut bytes, 50, mask.len() as u16);
    put_u16(order, &mut bytes, 52, value.sourceid);
    put_u32(order, &mut bytes, 56, value.flags);
    put_u32(order, &mut bytes, 60, value.mods);
    put_u32(order, &mut bytes, 64, value.mod_latched);
    put_u32(order, &mut bytes, 68, value.mod_locked);
    put_u32(order, &mut bytes, 72, value.mod_effective);
    bytes[76] = value.group_base;
    bytes[77] = value.group_latched;
    bytes[78] = value.group_locked;
    bytes[79] = value.group_effective;
    let mut offset = 80;
    for word in &value.buttons {
        put_u32(order, &mut bytes, offset, *word);
        offset += 4;
    }
    for word in &mask {
        put_u32(order, &mut bytes, offset, *word);
        offset += 4;
    }
    for axis in &value.axes {
        let integral = (*axis >> 32) as i32 as u32;
        let frac = *axis as u32;
        bytes[offset..offset + 4].copy_from_slice(&order.put_u32(integral));
        bytes[offset + 4..offset + 8].copy_from_slice(&order.put_u32(frac));
        offset += 8;
    }
    bytes
}

/// One `DeviceChanged` record (reason 1: slave switch, 2: device change).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceChangedEvent {
    pub deviceid: u16,
    pub time: u32,
    pub sourceid: u16,
    pub reason: u8,
    pub classes: Vec<XiClass>,
}

pub fn encode_device_changed_event(
    order: ByteOrder,
    major: u8,
    sequence: u16,
    value: &DeviceChangedEvent,
) -> Vec<u8> {
    let body: usize = value.classes.iter().map(|class| class.units() * 4).sum();
    let total = 32 + body;
    let mut bytes = event_head(order, total, major, sequence, EVTYPE_DEVICE_CHANGED);
    put_u16(order, &mut bytes, 10, value.deviceid);
    put_u32(order, &mut bytes, 12, value.time);
    put_u16(order, &mut bytes, 16, value.classes.len() as u16);
    put_u16(order, &mut bytes, 18, value.sourceid);
    bytes[20] = value.reason;
    let mut out = Vec::with_capacity(body);
    for class in &value.classes {
        class.write(order, &mut out);
    }
    bytes[32..].copy_from_slice(&out);
    bytes
}

/// One `Hierarchy` event row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HierarchyInfo {
    pub deviceid: u16,
    pub attachment: u16,
    pub device_type: u8,
    pub enabled: bool,
    pub flags: u32,
}

pub fn encode_hierarchy_event(
    order: ByteOrder,
    major: u8,
    sequence: u16,
    flags: u32,
    infos: &[HierarchyInfo],
) -> Vec<u8> {
    let total = 32 + infos.len() * 12;
    let mut bytes = event_head(order, total, major, sequence, EVTYPE_HIERARCHY);
    put_u32(order, &mut bytes, 16, flags);
    put_u16(order, &mut bytes, 20, infos.len() as u16);
    let mut offset = 32;
    for info in infos {
        put_u16(order, &mut bytes, offset, info.deviceid);
        put_u16(order, &mut bytes, offset + 2, info.attachment);
        bytes[offset + 4] = info.device_type;
        bytes[offset + 5] = u8::from(info.enabled);
        put_u32(order, &mut bytes, offset + 8, info.flags);
        offset += 12;
    }
    bytes
}

/// One `TouchOwnership` record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TouchOwnershipEvent {
    pub deviceid: u16,
    pub sourceid: u16,
    pub time: u32,
    pub touchid: u32,
    pub root: u32,
    pub event: u32,
    pub child: u32,
    pub flags: u32,
}

pub fn encode_touch_ownership_event(
    order: ByteOrder,
    major: u8,
    sequence: u16,
    value: &TouchOwnershipEvent,
) -> Vec<u8> {
    let mut bytes = event_head(order, 48, major, sequence, EVTYPE_TOUCH_OWNERSHIP);
    put_u16(order, &mut bytes, 10, value.deviceid);
    put_u32(order, &mut bytes, 12, value.time);
    put_u32(order, &mut bytes, 16, value.touchid);
    put_u32(order, &mut bytes, 20, value.root);
    put_u32(order, &mut bytes, 24, value.event);
    put_u32(order, &mut bytes, 28, value.child);
    put_u16(order, &mut bytes, 32, value.sourceid);
    put_u32(order, &mut bytes, 36, value.flags);
    bytes
}

/// One XI2 crossing or focus record (C-176).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrossingEvent {
    pub evtype: u16,
    pub deviceid: u16,
    pub sourceid: u16,
    pub time: u32,
    pub mode: u8,
    pub detail: u8,
    pub root: u32,
    pub event: u32,
    pub child: u32,
    pub root_x: i32,
    pub root_y: i32,
    pub event_x: i32,
    pub event_y: i32,
    pub same_screen: bool,
    pub focus: bool,
    pub mods: u32,
    pub buttons: Vec<u32>,
}

pub fn encode_crossing_event(
    order: ByteOrder,
    major: u8,
    sequence: u16,
    value: &CrossingEvent,
) -> Vec<u8> {
    let total = 72 + value.buttons.len() * 4;
    let mut bytes = event_head(order, total, major, sequence, value.evtype);
    put_u16(order, &mut bytes, 10, value.deviceid);
    put_u32(order, &mut bytes, 12, value.time);
    put_u16(order, &mut bytes, 16, value.sourceid);
    bytes[18] = value.mode;
    bytes[19] = value.detail;
    put_u32(order, &mut bytes, 20, value.root);
    put_u32(order, &mut bytes, 24, value.event);
    put_u32(order, &mut bytes, 28, value.child);
    put_u32(order, &mut bytes, 32, value.root_x as u32);
    put_u32(order, &mut bytes, 36, value.root_y as u32);
    put_u32(order, &mut bytes, 40, value.event_x as u32);
    put_u32(order, &mut bytes, 44, value.event_y as u32);
    bytes[48] = u8::from(value.same_screen);
    bytes[49] = u8::from(value.focus);
    put_u16(order, &mut bytes, 50, value.buttons.len() as u16);
    put_u32(order, &mut bytes, 52, value.mods);
    put_u32(order, &mut bytes, 56, 0);
    put_u32(order, &mut bytes, 60, 0);
    put_u32(order, &mut bytes, 64, value.mods);
    let mut offset = 72;
    for word in &value.buttons {
        put_u32(order, &mut bytes, offset, *word);
        offset += 4;
    }
    bytes
}

/// FP3232 with a zero fraction, used for device ranges and axis values.
pub fn fp3232(value: i32) -> i64 {
    (value as i64) << 32
}

fn event_head(order: ByteOrder, total: usize, major: u8, sequence: u16, evtype: u16) -> Vec<u8> {
    let mut bytes = vec![0u8; total];
    bytes[0] = GENERIC_EVENT_TYPE;
    bytes[1] = major;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    let units = ((total - MIN_EVENT_BYTES) / 4) as u32;
    bytes[4..8].copy_from_slice(&order.put_u32(units));
    bytes[8..10].copy_from_slice(&order.put_u16(evtype));
    bytes
}

fn push_u16(order: ByteOrder, out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&order.put_u16(value));
}

fn push_u32(order: ByteOrder, out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&order.put_u32(value));
}

fn push_fp3232(order: ByteOrder, out: &mut Vec<u8>, value: i64) {
    let integral = (value >> 32) as i32 as u32;
    let frac = value as u32;
    push_u32(order, out, integral);
    push_u32(order, out, frac);
}

fn put_u16(order: ByteOrder, bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&order.put_u16(value));
}

fn put_u32(order: ByteOrder, bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&order.put_u32(value));
}

/// `XIAllowEvents` request fields (`xi2_modern`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XiAllowEventsRequest {
    pub time: u32,
    pub deviceid: u16,
    pub event_mode: u8,
    pub touchid: u32,
    pub grab_window: u32,
}

pub fn decode_xiallow_events_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<XiAllowEventsRequest> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(MINOR_ALLOW_EVENTS as u8, true)?;
    c.require_units(5)?;
    let time = c.read_u32()?;
    let deviceid = c.read_u16()?;
    let event_mode = c.read_u8()?;
    c.skip(1)?;
    let touchid = c.read_u32()?;
    let grab_window = c.read_u32()?;
    c.expect_end()?;
    Ok(XiAllowEventsRequest {
        time,
        deviceid,
        event_mode,
        touchid,
        grab_window,
    })
}

/// `XIPassiveGrabDevice` request fields (`xi2_modern`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XiPassiveGrabRequest {
    pub time: u32,
    pub grab_window: u32,
    pub cursor: u32,
    pub detail: u32,
    pub deviceid: u16,
    pub mask: Vec<u32>,
    pub grab_type: u8,
    pub grab_mode: u8,
    pub paired_mode: u8,
    pub owner_events: bool,
    pub modifiers: Vec<u32>,
}

pub fn decode_xipassive_grab_device_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<XiPassiveGrabRequest> {
    let mut c = Cursor::new(frame, order);
    let header = c.request_header(MINOR_PASSIVE_GRAB_DEVICE as u8, true)?;
    c.require_frame_matches_header(header.units)?;
    let time = c.read_u32()?;
    let grab_window = c.read_u32()?;
    let cursor = c.read_u32()?;
    let detail = c.read_u32()?;
    let deviceid = c.read_u16()?;
    let num_modifiers = c.read_u16()? as usize;
    let mask_len = c.read_u16()? as usize;
    let grab_type = c.read_u8()?;
    let grab_mode = c.read_u8()?;
    let paired_mode = c.read_u8()?;
    let owner_events = c.read_u8()? != 0;
    c.skip(2)?;
    let mut mask = Vec::with_capacity(mask_len);
    for _ in 0..mask_len {
        mask.push(c.read_u32()?);
    }
    let mut modifiers = Vec::with_capacity(num_modifiers);
    for _ in 0..num_modifiers {
        modifiers.push(c.read_u32()?);
    }
    c.expect_end()?;
    if header.units as usize != 8 + mask_len + num_modifiers {
        return Err(WireError::bad_length(
            "XIPassiveGrabDevice length",
            frame.len() as u32,
        ));
    }
    Ok(XiPassiveGrabRequest {
        time,
        grab_window,
        cursor,
        detail,
        deviceid,
        mask,
        grab_type,
        grab_mode,
        paired_mode,
        owner_events,
        modifiers,
    })
}

/// `XIPassiveUngrabDevice` request fields (`xi2_modern`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XiPassiveUngrabRequest {
    pub grab_window: u32,
    pub detail: u32,
    pub deviceid: u16,
    pub grab_type: u8,
    pub modifiers: Vec<u32>,
}

pub fn decode_xipassive_ungrab_device_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<XiPassiveUngrabRequest> {
    let mut c = Cursor::new(frame, order);
    let header = c.request_header(MINOR_PASSIVE_UNGRAB_DEVICE as u8, true)?;
    c.require_frame_matches_header(header.units)?;
    let grab_window = c.read_u32()?;
    let detail = c.read_u32()?;
    let deviceid = c.read_u16()?;
    let num_modifiers = c.read_u16()? as usize;
    let grab_type = c.read_u8()?;
    c.skip(3)?;
    let mut modifiers = Vec::with_capacity(num_modifiers);
    for _ in 0..num_modifiers {
        modifiers.push(c.read_u32()?);
    }
    c.expect_end()?;
    if header.units as usize != 5 + num_modifiers {
        return Err(WireError::bad_length(
            "XIPassiveUngrabDevice length",
            frame.len() as u32,
        ));
    }
    Ok(XiPassiveUngrabRequest {
        grab_window,
        detail,
        deviceid,
        grab_type,
        modifiers,
    })
}

pub fn decode_xiget_selected_events_request(order: ByteOrder, frame: &[u8]) -> WireResult<u32> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(MINOR_GET_SELECTED_EVENTS as u8, true)?;
    c.require_units(2)?;
    let window = c.read_u32()?;
    c.expect_end()?;
    Ok(window)
}

pub fn encode_xipassive_grab_device_reply(
    order: ByteOrder,
    sequence: u16,
    entries: &[(u32, u8)],
) -> WireResult<Vec<u8>> {
    let total = 32 + entries.len() * 8;
    let mut w = Writer::reply(order, 0, sequence, total)?;
    w.write_u16(entries.len() as u16)?;
    w.pad(22)?;
    for (modifiers, status) in entries {
        w.write_u32(*modifiers)?;
        w.write_u8(*status)?;
        w.pad(3)?;
    }
    Ok(w.finish())
}

pub fn encode_xiget_selected_events_reply(
    order: ByteOrder,
    sequence: u16,
    masks: &[XiEventMask],
) -> WireResult<Vec<u8>> {
    let body: usize = masks.iter().map(|mask| 4 + mask.mask.len() * 4).sum();
    let total = 32 + body;
    let mut w = Writer::reply(order, 0, sequence, total)?;
    w.write_u16(masks.len() as u16)?;
    w.pad(22)?;
    for mask in masks {
        w.write_u16(mask.deviceid)?;
        w.write_u16(mask.mask.len() as u16)?;
        for word in &mask.mask {
            w.write_u32(*word)?;
        }
    }
    Ok(w.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fp3232_axes_keep_integral_and_fraction_in_wire_order() {
        let values = [(-1i64 << 32) | 0x8000_0000, (2i64 << 32) | 0x4000_0000];
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let event = DeviceEvent {
                evtype: 6,
                axes: values.to_vec(),
                ..DeviceEvent::default()
            };
            let bytes = encode_device_event(order, 2, 1, &event);
            for (index, value) in values.iter().enumerate() {
                let offset = 84 + index * 8;
                let integral = order.u32(bytes[offset..offset + 4].try_into().unwrap()) as i32;
                let frac = order.u32(bytes[offset + 4..offset + 8].try_into().unwrap());
                assert_eq!(integral, (*value >> 32) as i32);
                assert_eq!(frac, *value as u32);
            }
        }
    }
}
