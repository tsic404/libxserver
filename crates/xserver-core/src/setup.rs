//! Connection setup request parsing and setup envelopes (C-4).
//!
//! Setup is a specialized envelope (C-3): its length is derived from the two
//! authentication fields, not from the four-byte request length field, and it
//! never advances the request sequence.

use xserver_wire::{ByteOrder, WireError, WireResult};

pub const ROOT_WINDOW: u32 = 0x0000_0025;
pub const ROOT_VISUAL: u32 = 0x0000_0021;
pub const ROOT_COLORMAP: u32 = 0x0000_0020;
/// The depth-32 TrueColor ARGB `InputOutput` Window Visual (X04): 8-bit
/// channels with `alphaMask=0xff`, reported only on an `render_argb`
/// instance.  Root windows keep the depth-24 `ROOT_VISUAL`.
pub const ARGB_VISUAL: u32 = 0x0000_0022;

/// Channel masks of `ARGB_VISUAL` (X04).
pub const ARGB_VISUAL_RED_MASK: u32 = 0x00FF_0000;
pub const ARGB_VISUAL_GREEN_MASK: u32 = 0x0000_FF00;
pub const ARGB_VISUAL_BLUE_MASK: u32 = 0x0000_00FF;
pub const ARGB_VISUAL_ALPHA_MASK: u32 = 0xFF00_0000;

const SETUP_HEADER_BYTES: usize = 12;

#[derive(Clone, Copy, Debug)]
pub struct SetupRequest<'a> {
    pub order: ByteOrder,
    pub major: u16,
    pub minor: u16,
    pub auth_name: &'a [u8],
    pub auth_data: &'a [u8],
}

pub fn parse(frame: &[u8]) -> WireResult<SetupRequest<'_>> {
    if frame.len() < SETUP_HEADER_BYTES {
        return Err(WireError::bad_length(
            "setup shorter than header",
            frame.len() as u32,
        ));
    }
    let order = match frame[0] {
        b'l' => ByteOrder::Little,
        b'B' => ByteOrder::Big,
        _ => return Err(WireError::bad_request("setup byte-order byte")),
    };
    let major = order.u16([frame[2], frame[3]]);
    let minor = order.u16([frame[4], frame[5]]);
    let name_len = order.u16([frame[6], frame[7]]) as usize;
    let data_len = order.u16([frame[8], frame[9]]) as usize;
    let name_start = SETUP_HEADER_BYTES;
    let data_start = name_start + name_len.div_ceil(4) * 4;
    let total = data_start + data_len.div_ceil(4) * 4;
    if frame.len() != total {
        return Err(WireError::bad_length(
            "setup frame length",
            frame.len() as u32,
        ));
    }
    Ok(SetupRequest {
        order,
        major,
        minor,
        auth_name: &frame[name_start..name_start + name_len],
        auth_data: &frame[data_start..data_start + data_len],
    })
}

/// Setup failure envelope: type 0 plus a padded reason string. It is not a
/// request reply and carries no sequence.
pub fn failure(order: ByteOrder, reason: &[u8]) -> Vec<u8> {
    let reason_len = reason.len().min(u8::MAX as usize);
    let padded = reason_len.div_ceil(4) * 4;
    let mut bytes = vec![0u8; 8 + padded];
    bytes[0] = 0;
    bytes[1] = reason_len as u8;
    bytes[2..4].copy_from_slice(&order.put_u16(11));
    bytes[4..6].copy_from_slice(&order.put_u16(0));
    bytes[6..8].copy_from_slice(&order.put_u16((padded / 4) as u16));
    bytes[8..8 + reason_len].copy_from_slice(&reason[..reason_len]);
    bytes
}

/// Setup success reply advertising one TrueColor root at depth 24 plus the
/// depth-1 bitmaps every profile offers (C-4, C-36), the request cap, and this
/// client's XID allocation.  Image and bitmap orders are fixed independently
/// of the connection order.
pub fn success(
    order: ByteOrder,
    base: u32,
    mask: u32,
    width: u16,
    height: u16,
    width_mm: u16,
    height_mm: u16,
    max_request_units: u16,
    argb_visual: bool,
) -> Vec<u8> {
    const VENDOR: &[u8] = b"libxserver";
    let mut body = Vec::with_capacity(200);
    let push_u16 = |body: &mut Vec<u8>, value: u16| {
        body.extend_from_slice(&order.put_u16(value));
    };
    let push_u32 = |body: &mut Vec<u8>, value: u32| {
        body.extend_from_slice(&order.put_u32(value));
    };

    // Fixed 8-byte prefix: status, pad, protocol version, length placeholder.
    body.push(1);
    body.push(0);
    push_u16(&mut body, 11);
    push_u16(&mut body, 0);
    push_u16(&mut body, 0);

    push_u32(&mut body, 1); // release number
    push_u32(&mut body, base);
    push_u32(&mut body, mask);
    push_u32(&mut body, 0); // motion buffer size
    push_u16(&mut body, VENDOR.len() as u16);
    push_u16(&mut body, max_request_units);
    body.push(1); // roots
    body.push(5); // pixmap formats: depths 24, 1, 4, 8, 32 (C-61)
    body.push(0); // image byte order: LSBFirst
    body.push(0); // bitmap bit order: LSBFirst
    body.push(32); // bitmap scanline unit
    body.push(32); // bitmap scanline pad
    body.push(8); // min keycode
    body.push(255); // max keycode
    body.extend_from_slice(&[0; 4]);
    body.extend_from_slice(VENDOR);
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    // One FORMAT per advertised depth: depth, bits per pixel, scanline pad,
    // five pad bytes. Depth 24 keeps its format; depths 1, 4, 8 and 32 add
    // one format each with 32-bit scanline padding (C-61).
    body.extend_from_slice(&[24, 32, 32, 0, 0, 0, 0, 0]);
    body.extend_from_slice(&[1, 1, 32, 0, 0, 0, 0, 0]);
    body.extend_from_slice(&[4, 8, 32, 0, 0, 0, 0, 0]);
    body.extend_from_slice(&[8, 8, 32, 0, 0, 0, 0, 0]);
    body.extend_from_slice(&[32, 32, 32, 0, 0, 0, 0, 0]);
    // SCREEN.
    push_u32(&mut body, ROOT_WINDOW);
    push_u32(&mut body, ROOT_COLORMAP);
    push_u32(&mut body, 0x00FF_FFFF); // white pixel
    push_u32(&mut body, 0); // black pixel
    push_u32(&mut body, 0); // current input masks
    push_u16(&mut body, width);
    push_u16(&mut body, height);
    push_u16(&mut body, width_mm);
    push_u16(&mut body, height_mm);
    push_u16(&mut body, 1); // min installed maps
    push_u16(&mut body, 1); // max installed maps
    push_u32(&mut body, ROOT_VISUAL);
    body.push(0); // backing stores
    body.push(0); // save unders
    body.push(24); // root depth
    body.push(5); // allowed depths: 24 plus 1, 4, 8, 32
                  // DEPTH: depth, pad, visuals count, four pad bytes.
    body.push(24);
    body.push(0);
    push_u16(&mut body, 1);
    body.extend_from_slice(&[0; 4]);
    // VISUALTYPE: id, class TrueColor, bits per rgb, colormap entries, masks.
    push_u32(&mut body, ROOT_VISUAL);
    body.push(4);
    body.push(8);
    push_u16(&mut body, 256);
    push_u32(&mut body, 0x00FF_0000);
    push_u32(&mut body, 0x0000_FF00);
    push_u32(&mut body, 0x0000_00FF);
    body.extend_from_slice(&[0; 4]);
    // DEPTH records without visuals for the off-screen pixmap depths.
    for depth in [1u8, 4, 8] {
        body.extend_from_slice(&[depth, 0, 0, 0, 0, 0, 0, 0]);
    }
    // x11-modern-compatibility X04: depth 32 carries the ARGB Window Visual
    // only when `render_argb` is selected; otherwise it stays pixmap storage
    // with no visual.  The trailing word is the visual's alpha mask.
    if argb_visual {
        body.push(32);
        body.push(0);
        push_u16(&mut body, 1);
        body.extend_from_slice(&[0; 4]);
        push_u32(&mut body, ARGB_VISUAL);
        body.push(4);
        body.push(8);
        push_u16(&mut body, 256);
        push_u32(&mut body, ARGB_VISUAL_RED_MASK);
        push_u32(&mut body, ARGB_VISUAL_GREEN_MASK);
        push_u32(&mut body, ARGB_VISUAL_BLUE_MASK);
        push_u32(&mut body, ARGB_VISUAL_ALPHA_MASK);
    } else {
        body.extend_from_slice(&[32, 0, 0, 0, 0, 0, 0, 0]);
    }

    let units = (body.len() - 8) / 4;
    body[6..8].copy_from_slice(&order.put_u16(units as u16));
    body
}
