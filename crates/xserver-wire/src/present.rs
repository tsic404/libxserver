//! Present Generic Event records (C-102).
//!
//! The fields and their order come from the locked upstream `present.xml`;
//! the four records are the `xge="true"` events that the flat request
//! generator does not emit.  A Generic Event carries the ordinary 10-byte
//! head (type, extension, sequence, length, subtype) followed by the record
//! body, and its length counts four-byte units beyond the first 32 bytes
//! (C-102).  The bodies are padded to four bytes; unused bytes are zero.

use crate::{ByteOrder, WireResult};

pub const GENERIC_EVENT_TYPE: u8 = 35;

pub const SUBTYPE_CONFIGURE: u16 = 0;
pub const SUBTYPE_COMPLETE: u16 = 1;
pub const SUBTYPE_IDLE: u16 = 2;
pub const SUBTYPE_REDIRECT: u16 = 3;

/// Bytes of ConfigureNotify and CompleteNotify (C-102 length 2).
pub const CONFIGURE_BYTES: usize = 40;
pub const COMPLETE_BYTES: usize = 40;
/// Bytes of IdleNotify (C-102 length 0).
pub const IDLE_BYTES: usize = 32;
/// Fixed bytes of RedirectNotify before its `Notify` tail (C-102 length 18).
pub const REDIRECT_BYTES: usize = 104;
/// Bytes per RedirectNotify `Notify` entry (C-102: two units per entry).
pub const NOTIFY_BYTES: usize = 8;

const HEAD_BYTES: usize = 10;
const MIN_EVENT_BYTES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ConfigureNotify {
    pub event: u32,
    pub window: u32,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub off_x: i16,
    pub off_y: i16,
    pub pixmap_width: u16,
    pub pixmap_height: u16,
    pub pixmap_flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct CompleteNotify {
    pub kind: u8,
    pub mode: u8,
    pub event: u32,
    pub window: u32,
    pub serial: u32,
    pub ust: u64,
    pub msc: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct IdleNotify {
    pub event: u32,
    pub window: u32,
    pub serial: u32,
    pub pixmap: u32,
    pub idle_fence: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Notify {
    pub window: u32,
    pub serial: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedirectNotify {
    pub update_window: bool,
    pub event: u32,
    pub event_window: u32,
    pub window: u32,
    pub pixmap: u32,
    pub serial: u32,
    pub valid_region: u32,
    pub update_region: u32,
    pub valid_rect: (i16, i16, u16, u16),
    pub update_rect: (i16, i16, u16, u16),
    pub x_off: i16,
    pub y_off: i16,
    pub target_crtc: u32,
    pub wait_fence: u32,
    pub idle_fence: u32,
    pub options: u32,
    pub target_msc: u64,
    pub divisor: u64,
    pub remainder: u64,
    pub notifies: Vec<Notify>,
}

/// One decoded Present event with its envelope fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresentEvent {
    Configure(ConfigureNotify),
    Complete(CompleteNotify),
    Idle(IdleNotify),
    Redirect(RedirectNotify),
}

impl PresentEvent {
    pub fn subtype(&self) -> u16 {
        match self {
            Self::Configure(_) => SUBTYPE_CONFIGURE,
            Self::Complete(_) => SUBTYPE_COMPLETE,
            Self::Idle(_) => SUBTYPE_IDLE,
            Self::Redirect(_) => SUBTYPE_REDIRECT,
        }
    }
}

fn event_len(subtype: u16, body_units: u32) -> Option<usize> {
    match subtype {
        SUBTYPE_CONFIGURE => Some(CONFIGURE_BYTES),
        SUBTYPE_COMPLETE => Some(COMPLETE_BYTES),
        SUBTYPE_IDLE => Some(IDLE_BYTES),
        SUBTYPE_REDIRECT => {
            let bytes = MIN_EVENT_BYTES + body_units as usize * 4;
            (bytes >= REDIRECT_BYTES && (bytes - REDIRECT_BYTES) % NOTIFY_BYTES == 0)
                .then_some(bytes)
        }
        _ => None,
    }
}

/// Validate and decode one Present Generic Event addressed to `order`.
///
/// A foreign extension opcode, an unknown subtype, a truncated record, or a
/// partial `Notify` entry is not a Present event (C-102, AC-102).
pub fn decode_event(order: ByteOrder, present_major: u8, frame: &[u8]) -> WireResult<PresentEvent> {
    if frame.len() < MIN_EVENT_BYTES {
        return Err(crate::WireError::bad_length(
            "present event shorter than 32 bytes",
            frame.len() as u32,
        ));
    }
    if frame[0] != GENERIC_EVENT_TYPE {
        return Err(crate::WireError::bad_request("not a generic event"));
    }
    if frame[1] != present_major {
        return Err(crate::WireError::bad_request(
            "generic event is not from Present",
        ));
    }
    let units = order.u32([frame[4], frame[5], frame[6], frame[7]]);
    let expected = event_len(order.u16([frame[8], frame[9]]), units);
    let Some(expected) = expected else {
        return Err(crate::WireError::bad_request("unknown Present subtype"));
    };
    if frame.len() != expected {
        return Err(crate::WireError::bad_length(
            "Present event length",
            frame.len() as u32,
        ));
    }
    match order.u16([frame[8], frame[9]]) {
        SUBTYPE_CONFIGURE => Ok(PresentEvent::Configure(ConfigureNotify {
            event: order.u32([frame[12], frame[13], frame[14], frame[15]]),
            window: order.u32([frame[16], frame[17], frame[18], frame[19]]),
            x: order.u16([frame[20], frame[21]]) as i16,
            y: order.u16([frame[22], frame[23]]) as i16,
            width: order.u16([frame[24], frame[25]]),
            height: order.u16([frame[26], frame[27]]),
            off_x: order.u16([frame[28], frame[29]]) as i16,
            off_y: order.u16([frame[30], frame[31]]) as i16,
            pixmap_width: order.u16([frame[32], frame[33]]),
            pixmap_height: order.u16([frame[34], frame[35]]),
            pixmap_flags: order.u32([frame[36], frame[37], frame[38], frame[39]]),
        })),
        SUBTYPE_COMPLETE => Ok(PresentEvent::Complete(CompleteNotify {
            kind: frame[HEAD_BYTES],
            mode: frame[HEAD_BYTES + 1],
            event: order.u32([frame[12], frame[13], frame[14], frame[15]]),
            window: order.u32([frame[16], frame[17], frame[18], frame[19]]),
            serial: order.u32([frame[20], frame[21], frame[22], frame[23]]),
            ust: order.u64([
                frame[24], frame[25], frame[26], frame[27], frame[28], frame[29], frame[30],
                frame[31],
            ]),
            msc: order.u64([
                frame[32], frame[33], frame[34], frame[35], frame[36], frame[37], frame[38],
                frame[39],
            ]),
        })),
        SUBTYPE_IDLE => Ok(PresentEvent::Idle(IdleNotify {
            event: order.u32([frame[12], frame[13], frame[14], frame[15]]),
            window: order.u32([frame[16], frame[17], frame[18], frame[19]]),
            serial: order.u32([frame[20], frame[21], frame[22], frame[23]]),
            pixmap: order.u32([frame[24], frame[25], frame[26], frame[27]]),
            idle_fence: order.u32([frame[28], frame[29], frame[30], frame[31]]),
        })),
        _ => {
            let mut notifies = Vec::with_capacity((frame.len() - REDIRECT_BYTES) / NOTIFY_BYTES);
            let mut offset = REDIRECT_BYTES;
            while offset < frame.len() {
                notifies.push(Notify {
                    window: order.u32([
                        frame[offset],
                        frame[offset + 1],
                        frame[offset + 2],
                        frame[offset + 3],
                    ]),
                    serial: order.u32([
                        frame[offset + 4],
                        frame[offset + 5],
                        frame[offset + 6],
                        frame[offset + 7],
                    ]),
                });
                offset += NOTIFY_BYTES;
            }
            Ok(PresentEvent::Redirect(RedirectNotify {
                update_window: frame[HEAD_BYTES] != 0,
                event: order.u32([frame[12], frame[13], frame[14], frame[15]]),
                event_window: order.u32([frame[16], frame[17], frame[18], frame[19]]),
                window: order.u32([frame[20], frame[21], frame[22], frame[23]]),
                pixmap: order.u32([frame[24], frame[25], frame[26], frame[27]]),
                serial: order.u32([frame[28], frame[29], frame[30], frame[31]]),
                valid_region: order.u32([frame[32], frame[33], frame[34], frame[35]]),
                update_region: order.u32([frame[36], frame[37], frame[38], frame[39]]),
                valid_rect: rect(order, &frame[40..48]),
                update_rect: rect(order, &frame[48..56]),
                x_off: order.u16([frame[56], frame[57]]) as i16,
                y_off: order.u16([frame[58], frame[59]]) as i16,
                target_crtc: order.u32([frame[60], frame[61], frame[62], frame[63]]),
                wait_fence: order.u32([frame[64], frame[65], frame[66], frame[67]]),
                idle_fence: order.u32([frame[68], frame[69], frame[70], frame[71]]),
                options: order.u32([frame[72], frame[73], frame[74], frame[75]]),
                target_msc: order.u64([
                    frame[80], frame[81], frame[82], frame[83], frame[84], frame[85], frame[86],
                    frame[87],
                ]),
                divisor: order.u64([
                    frame[88], frame[89], frame[90], frame[91], frame[92], frame[93], frame[94],
                    frame[95],
                ]),
                remainder: order.u64([
                    frame[96], frame[97], frame[98], frame[99], frame[100], frame[101], frame[102],
                    frame[103],
                ]),
                notifies,
            }))
        }
    }
}

fn rect(order: ByteOrder, bytes: &[u8]) -> (i16, i16, u16, u16) {
    (
        order.u16([bytes[0], bytes[1]]) as i16,
        order.u16([bytes[2], bytes[3]]) as i16,
        order.u16([bytes[4], bytes[5]]),
        order.u16([bytes[6], bytes[7]]),
    )
}

/// `PixmapSynced` (minor 5) request, added with Present 1.4.  The fixed
/// prefix is 88 bytes (22 units); every trailing `Notify` entry is two
/// units.  Only the server's 1.4 profile admits the request, while its
/// timeline operands are validated against the instance's live sync objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PixmapSyncedRequest {
    pub window: u32,
    pub pixmap: u32,
    pub serial: u32,
    pub valid: u32,
    pub update: u32,
    pub x_off: i16,
    pub y_off: i16,
    pub target_crtc: u32,
    pub acquire_syncobj: u32,
    pub release_syncobj: u32,
    pub acquire_point: u64,
    pub release_point: u64,
    pub options: u32,
    pub target_msc: u64,
    pub divisor: u64,
    pub remainder: u64,
    pub notifies: Vec<Notify>,
}

pub fn decode_pixmap_synced_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<PixmapSyncedRequest> {
    let mut cursor = crate::Cursor::new(frame, order);
    let header = cursor.request_header(5, true)?;
    cursor.require_frame_matches_header(header.units)?;
    if frame.len() < 88 {
        return Err(crate::WireError::bad_length(
            "PixmapSynced prefix",
            frame.len() as u32,
        ));
    }
    let window = cursor.read_u32()?;
    let pixmap = cursor.read_u32()?;
    let serial = cursor.read_u32()?;
    let valid = cursor.read_u32()?;
    let update = cursor.read_u32()?;
    let x_off = cursor.read_i16()?;
    let y_off = cursor.read_i16()?;
    let target_crtc = cursor.read_u32()?;
    let acquire_syncobj = cursor.read_u32()?;
    let release_syncobj = cursor.read_u32()?;
    let acquire_point = cursor.read_u64()?;
    let release_point = cursor.read_u64()?;
    let options = cursor.read_u32()?;
    cursor.skip(4)?;
    let target_msc = cursor.read_u64()?;
    let divisor = cursor.read_u64()?;
    let remainder = cursor.read_u64()?;
    if !cursor.remaining().is_multiple_of(8) {
        return Err(crate::WireError::bad_length(
            "PixmapSynced notifies",
            cursor.remaining() as u32,
        ));
    }
    let count = cursor.remaining() / 8;
    let mut notifies = Vec::with_capacity(count);
    for _ in 0..count {
        let window = cursor.read_u32()?;
        let serial = cursor.read_u32()?;
        notifies.push(Notify { window, serial });
    }
    cursor.expect_end()?;
    Ok(PixmapSyncedRequest {
        window,
        pixmap,
        serial,
        valid,
        update,
        x_off,
        y_off,
        target_crtc,
        acquire_syncobj,
        release_syncobj,
        acquire_point,
        release_point,
        options,
        target_msc,
        divisor,
        remainder,
        notifies,
    })
}

#[cfg(test)]
mod synced_tests {
    use super::*;

    #[test]
    fn pixmap_synced_aligns_points_and_appends_notifies() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let mut frame = vec![0u8; 96];
            frame[1] = 5;
            frame[2..4].copy_from_slice(&order.put_u16(24));
            frame[4..8].copy_from_slice(&order.put_u32(100));
            frame[8..12].copy_from_slice(&order.put_u32(200));
            frame[12..16].copy_from_slice(&order.put_u32(7));
            frame[16..20].copy_from_slice(&order.put_u32(1));
            frame[20..24].copy_from_slice(&order.put_u32(2));
            frame[24..26].copy_from_slice(&order.put_u16(3));
            frame[26..28].copy_from_slice(&order.put_u16(4));
            frame[28..32].copy_from_slice(&order.put_u32(0));
            frame[32..36].copy_from_slice(&order.put_u32(30));
            frame[36..40].copy_from_slice(&order.put_u32(31));
            frame[40..48].copy_from_slice(&order.put_u64(5));
            frame[48..56].copy_from_slice(&order.put_u64(9));
            frame[56..60].copy_from_slice(&order.put_u32(2));
            frame[64..72].copy_from_slice(&order.put_u64(1000));
            frame[72..80].copy_from_slice(&order.put_u64(0));
            frame[80..88].copy_from_slice(&order.put_u64(0));
            frame[88..92].copy_from_slice(&order.put_u32(55));
            frame[92..96].copy_from_slice(&order.put_u32(66));
            let decoded = decode_pixmap_synced_request(order, &frame).expect("decode");
            assert_eq!(decoded.window, 100);
            assert_eq!(decoded.pixmap, 200);
            assert_eq!(decoded.acquire_syncobj, 30);
            assert_eq!(decoded.release_syncobj, 31);
            assert_eq!(decoded.acquire_point, 5);
            assert_eq!(decoded.release_point, 9);
            assert_eq!(decoded.target_msc, 1000);
            assert_eq!(
                decoded.notifies,
                vec![Notify {
                    window: 55,
                    serial: 66
                }]
            );
        }
    }
}

fn event(order: ByteOrder, total: usize, major: u8, sequence: u16, subtype: u16) -> Vec<u8> {
    let mut bytes = vec![0u8; total];
    bytes[0] = GENERIC_EVENT_TYPE;
    bytes[1] = major;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    let units = ((total - MIN_EVENT_BYTES) / 4) as u32;
    bytes[4..8].copy_from_slice(&order.put_u32(units));
    bytes[8..10].copy_from_slice(&order.put_u16(subtype));
    bytes
}

fn put_u16(order: ByteOrder, bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&order.put_u16(value));
}

fn put_u32(order: ByteOrder, bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&order.put_u32(value));
}

fn put_u64(order: ByteOrder, bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&order.put_u64(value));
}

pub fn encode_configure(
    order: ByteOrder,
    sequence: u16,
    major: u8,
    value: &ConfigureNotify,
) -> Vec<u8> {
    let mut bytes = event(order, CONFIGURE_BYTES, major, sequence, SUBTYPE_CONFIGURE);
    // Byte 10-11 is the pad closing the generic header.
    put_u32(order, &mut bytes, 12, value.event);
    put_u32(order, &mut bytes, 16, value.window);
    put_u16(order, &mut bytes, 20, value.x as u16);
    put_u16(order, &mut bytes, 22, value.y as u16);
    put_u16(order, &mut bytes, 24, value.width);
    put_u16(order, &mut bytes, 26, value.height);
    put_u16(order, &mut bytes, 28, value.off_x as u16);
    put_u16(order, &mut bytes, 30, value.off_y as u16);
    put_u16(order, &mut bytes, 32, value.pixmap_width);
    put_u16(order, &mut bytes, 34, value.pixmap_height);
    put_u32(order, &mut bytes, 36, value.pixmap_flags);
    bytes
}

pub fn encode_complete(
    order: ByteOrder,
    sequence: u16,
    major: u8,
    value: &CompleteNotify,
) -> Vec<u8> {
    let mut bytes = event(order, COMPLETE_BYTES, major, sequence, SUBTYPE_COMPLETE);
    bytes[HEAD_BYTES] = value.kind;
    bytes[HEAD_BYTES + 1] = value.mode;
    put_u32(order, &mut bytes, 12, value.event);
    put_u32(order, &mut bytes, 16, value.window);
    put_u32(order, &mut bytes, 20, value.serial);
    put_u64(order, &mut bytes, 24, value.ust);
    put_u64(order, &mut bytes, 32, value.msc);
    bytes
}

pub fn encode_idle(order: ByteOrder, sequence: u16, major: u8, value: &IdleNotify) -> Vec<u8> {
    let mut bytes = event(order, IDLE_BYTES, major, sequence, SUBTYPE_IDLE);
    put_u32(order, &mut bytes, 12, value.event);
    put_u32(order, &mut bytes, 16, value.window);
    put_u32(order, &mut bytes, 20, value.serial);
    put_u32(order, &mut bytes, 24, value.pixmap);
    put_u32(order, &mut bytes, 28, value.idle_fence);
    bytes
}

pub fn encode_redirect(
    order: ByteOrder,
    sequence: u16,
    major: u8,
    value: &RedirectNotify,
) -> Vec<u8> {
    let total = REDIRECT_BYTES + value.notifies.len() * NOTIFY_BYTES;
    let mut bytes = event(order, total, major, sequence, SUBTYPE_REDIRECT);
    bytes[HEAD_BYTES] = u8::from(value.update_window);
    put_u32(order, &mut bytes, 12, value.event);
    put_u32(order, &mut bytes, 16, value.event_window);
    put_u32(order, &mut bytes, 20, value.window);
    put_u32(order, &mut bytes, 24, value.pixmap);
    put_u32(order, &mut bytes, 28, value.serial);
    put_u32(order, &mut bytes, 32, value.valid_region);
    put_u32(order, &mut bytes, 36, value.update_region);
    put_rect(order, &mut bytes, 40, value.valid_rect);
    put_rect(order, &mut bytes, 48, value.update_rect);
    put_u16(order, &mut bytes, 56, value.x_off as u16);
    put_u16(order, &mut bytes, 58, value.y_off as u16);
    put_u32(order, &mut bytes, 60, value.target_crtc);
    put_u32(order, &mut bytes, 64, value.wait_fence);
    put_u32(order, &mut bytes, 68, value.idle_fence);
    put_u32(order, &mut bytes, 72, value.options);
    put_u64(order, &mut bytes, 80, value.target_msc);
    put_u64(order, &mut bytes, 88, value.divisor);
    put_u64(order, &mut bytes, 96, value.remainder);
    for (index, entry) in value.notifies.iter().enumerate() {
        let offset = REDIRECT_BYTES + index * NOTIFY_BYTES;
        put_u32(order, &mut bytes, offset, entry.window);
        put_u32(order, &mut bytes, offset + 4, entry.serial);
    }
    bytes
}

fn put_rect(order: ByteOrder, bytes: &mut [u8], offset: usize, rect: (i16, i16, u16, u16)) {
    put_u16(order, bytes, offset, rect.0 as u16);
    put_u16(order, bytes, offset + 2, rect.1 as u16);
    put_u16(order, bytes, offset + 4, rect.2);
    put_u16(order, bytes, offset + 6, rect.3);
}
