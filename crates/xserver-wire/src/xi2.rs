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

/// `XISelectEvents` request minor (C-173).
pub const MINOR_SELECT_EVENTS: u16 = 46;
/// `XIQueryDevice` request minor (C-173).
pub const MINOR_QUERY_DEVICE: u16 = 48;
/// `XIGetProperty` request minor (C-173).
pub const MINOR_GET_PROPERTY: u16 = 59;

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
                push_i64(order, out, fp3232(*min));
                push_i64(order, out, fp3232(*max));
                push_i64(order, out, fp3232(*value));
                push_u32(order, out, *resolution);
                out.push(*mode);
                out.extend_from_slice(&[0, 0, 0]);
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
    /// Effective XKB modifier state.
    pub mods: u32,
    /// `ButtonClass` state words before the event.
    pub buttons: Vec<u32>,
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
    let mask = valuator_mask(value.axes.len());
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
    put_u32(order, &mut bytes, 56, 0);
    put_u32(order, &mut bytes, 60, value.mods);
    // Latched, locked and effective carry the same committed state; group 0
    // is the single fixed group (C-89).
    put_u32(order, &mut bytes, 64, 0);
    put_u32(order, &mut bytes, 68, 0);
    put_u32(order, &mut bytes, 72, value.mods);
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
        bytes[offset..offset + 8].copy_from_slice(&order.put_u64(*axis as u64));
        offset += 8;
    }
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

fn push_i64(order: ByteOrder, out: &mut Vec<u8>, value: i64) {
    out.extend_from_slice(&order.put_u64(value as u64));
}

fn put_u16(order: ByteOrder, bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&order.put_u16(value));
}

fn put_u32(order: ByteOrder, bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&order.put_u32(value));
}
