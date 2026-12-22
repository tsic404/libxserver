//! DRI3 1.2/1.4 request and reply codecs (C-X03-WIRE).
//!
//! The layouts come from the locked `dri3.xml`; descriptors travel outside
//! the byte stream as `SCM_RIGHTS`, keyed by the request's first byte.  A
//! reply's `nfd` data byte states how many descriptors accompany it.

use crate::{ByteOrder, Cursor, WireError, WireResult, Writer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3QueryVersionRequest {
    pub major_version: u32,
    pub minor_version: u32,
}

pub fn decode_dri3_query_version_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3QueryVersionRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(0, true)?;
    cursor.require_units(3)?;
    let major_version = cursor.read_u32()?;
    let minor_version = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(Dri3QueryVersionRequest {
        major_version,
        minor_version,
    })
}

pub fn encode_dri3_query_version_reply(
    order: ByteOrder,
    sequence: u16,
    major_version: u32,
    minor_version: u32,
) -> WireResult<Vec<u8>> {
    let mut writer = Writer::reply(order, 0, sequence, 32)?;
    writer.write_u32(major_version)?;
    writer.write_u32(minor_version)?;
    Ok(writer.finish())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3OpenRequest {
    pub drawable: u32,
    pub provider: u32,
}

pub fn decode_dri3_open_request(order: ByteOrder, frame: &[u8]) -> WireResult<Dri3OpenRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(1, true)?;
    cursor.require_units(3)?;
    let drawable = cursor.read_u32()?;
    let provider = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(Dri3OpenRequest { drawable, provider })
}

/// `Open`, `FDFromFence` and the other single-fd replies: the envelope's
/// data byte is `nfd` and the descriptor travels as `SCM_RIGHTS`.
pub fn encode_dri3_single_fd_reply(order: ByteOrder, sequence: u16) -> Vec<u8> {
    let mut bytes = vec![0u8; 32];
    bytes[0] = 1;
    bytes[1] = 1;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3PixmapFromBufferRequest {
    pub pixmap: u32,
    pub drawable: u32,
    pub size: u32,
    pub width: u16,
    pub height: u16,
    pub stride: u16,
    pub depth: u8,
    pub bpp: u8,
}

pub fn decode_dri3_pixmap_from_buffer_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3PixmapFromBufferRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(2, true)?;
    cursor.require_units(6)?;
    let pixmap = cursor.read_u32()?;
    let drawable = cursor.read_u32()?;
    let size = cursor.read_u32()?;
    let width = cursor.read_u16()?;
    let height = cursor.read_u16()?;
    let stride = cursor.read_u16()?;
    let depth = cursor.read_u8()?;
    let bpp = cursor.read_u8()?;
    cursor.expect_end()?;
    Ok(Dri3PixmapFromBufferRequest {
        pixmap,
        drawable,
        size,
        width,
        height,
        stride,
        depth,
        bpp,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3BufferFromPixmapRequest {
    pub pixmap: u32,
}

pub fn decode_dri3_buffer_from_pixmap_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3BufferFromPixmapRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(3, true)?;
    cursor.require_units(2)?;
    let pixmap = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(Dri3BufferFromPixmapRequest { pixmap })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3BufferFromPixmapReply {
    pub size: u32,
    pub width: u16,
    pub height: u16,
    pub stride: u16,
    pub depth: u8,
    pub bpp: u8,
}

pub fn encode_dri3_buffer_from_pixmap_reply(
    order: ByteOrder,
    sequence: u16,
    value: &Dri3BufferFromPixmapReply,
) -> WireResult<Vec<u8>> {
    let mut writer = Writer::reply(order, 1, sequence, 32)?;
    writer.write_u32(value.size)?;
    writer.write_u16(value.width)?;
    writer.write_u16(value.height)?;
    writer.write_u16(value.stride)?;
    writer.write_u8(value.depth)?;
    writer.write_u8(value.bpp)?;
    writer.pad(12)?;
    Ok(writer.finish())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3FenceFromFdRequest {
    pub drawable: u32,
    pub fence: u32,
    pub initially_triggered: bool,
}

pub fn decode_dri3_fence_from_fd_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3FenceFromFdRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(4, true)?;
    cursor.require_units(4)?;
    let drawable = cursor.read_u32()?;
    let fence = cursor.read_u32()?;
    let initially_triggered = match cursor.read_u8()? {
        0 => false,
        1 => true,
        value => return Err(WireError::bad_value("FenceFromFD bool", u32::from(value))),
    };
    cursor.skip(3)?;
    cursor.expect_end()?;
    Ok(Dri3FenceFromFdRequest {
        drawable,
        fence,
        initially_triggered,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3FdFromFenceRequest {
    pub drawable: u32,
    pub fence: u32,
}

pub fn decode_dri3_fd_from_fence_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3FdFromFenceRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(5, true)?;
    cursor.require_units(3)?;
    let drawable = cursor.read_u32()?;
    let fence = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(Dri3FdFromFenceRequest { drawable, fence })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3GetSupportedModifiersRequest {
    pub window: u32,
    pub depth: u8,
    pub bpp: u8,
}

pub fn decode_dri3_get_supported_modifiers_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3GetSupportedModifiersRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(6, true)?;
    cursor.require_units(3)?;
    let window = cursor.read_u32()?;
    let depth = cursor.read_u8()?;
    let bpp = cursor.read_u8()?;
    cursor.skip(2)?;
    cursor.expect_end()?;
    Ok(Dri3GetSupportedModifiersRequest { window, depth, bpp })
}

pub fn encode_dri3_get_supported_modifiers_reply(
    order: ByteOrder,
    sequence: u16,
    window_modifiers: &[u64],
    screen_modifiers: &[u64],
) -> WireResult<Vec<u8>> {
    let count = window_modifiers
        .len()
        .checked_add(screen_modifiers.len())
        .ok_or_else(|| WireError::bad_length("modifier count overflow", u32::MAX))?;
    let total = 32usize
        .checked_add(
            count
                .checked_mul(8)
                .ok_or_else(|| WireError::bad_length("modifier bytes", u32::MAX))?,
        )
        .ok_or_else(|| WireError::bad_length("modifier reply", u32::MAX))?;
    if total > u32::MAX as usize {
        return Err(WireError::bad_length("modifier reply", u32::MAX));
    }
    let mut writer = Writer::reply(order, 0, sequence, total)?;
    writer.write_u32(window_modifiers.len() as u32)?;
    writer.write_u32(screen_modifiers.len() as u32)?;
    writer.pad(16)?;
    for modifier in window_modifiers {
        writer.write_u64(*modifier)?;
    }
    for modifier in screen_modifiers {
        writer.write_u64(*modifier)?;
    }
    Ok(writer.finish())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3PixmapFromBuffersRequest {
    pub pixmap: u32,
    pub window: u32,
    pub num_buffers: u8,
    pub width: u16,
    pub height: u16,
    pub strides: [u32; 4],
    pub offsets: [u32; 4],
    pub depth: u8,
    pub bpp: u8,
    pub modifier: u64,
}

pub fn decode_dri3_pixmap_from_buffers_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3PixmapFromBuffersRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(7, true)?;
    cursor.require_units(16)?;
    let pixmap = cursor.read_u32()?;
    let window = cursor.read_u32()?;
    let num_buffers = cursor.read_u8()?;
    cursor.skip(3)?;
    let width = cursor.read_u16()?;
    let height = cursor.read_u16()?;
    let mut strides = [0u32; 4];
    let mut offsets = [0u32; 4];
    for index in 0..4 {
        strides[index] = cursor.read_u32()?;
        offsets[index] = cursor.read_u32()?;
    }
    let depth = cursor.read_u8()?;
    let bpp = cursor.read_u8()?;
    cursor.skip(2)?;
    let modifier = cursor.read_u64()?;
    cursor.expect_end()?;
    Ok(Dri3PixmapFromBuffersRequest {
        pixmap,
        window,
        num_buffers,
        width,
        height,
        strides,
        offsets,
        depth,
        bpp,
        modifier,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3BuffersFromPixmapRequest {
    pub pixmap: u32,
}

pub fn decode_dri3_buffers_from_pixmap_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3BuffersFromPixmapRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(8, true)?;
    cursor.require_units(2)?;
    let pixmap = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(Dri3BuffersFromPixmapRequest { pixmap })
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Dri3BuffersFromPixmapReply {
    pub width: u16,
    pub height: u16,
    pub modifier: u64,
    pub depth: u8,
    pub bpp: u8,
    pub strides: Vec<u32>,
    pub offsets: Vec<u32>,
}

pub fn encode_dri3_buffers_from_pixmap_reply(
    order: ByteOrder,
    sequence: u16,
    value: &Dri3BuffersFromPixmapReply,
) -> WireResult<Vec<u8>> {
    let nfd = value.strides.len();
    if nfd == 0 || nfd > 4 || value.offsets.len() != nfd {
        return Err(WireError::bad_length(
            "BuffersFromPixmap fd count",
            nfd as u32,
        ));
    }
    let total = 32usize
        .checked_add(nfd * 8)
        .ok_or_else(|| WireError::bad_length("BuffersFromPixmap reply", u32::MAX))?;
    let mut writer = Writer::reply(order, nfd as u8, sequence, total)?;
    writer.write_u16(value.width)?;
    writer.write_u16(value.height)?;
    writer.pad(4)?;
    writer.write_u64(value.modifier)?;
    writer.write_u8(value.depth)?;
    writer.write_u8(value.bpp)?;
    writer.pad(6)?;
    for stride in &value.strides {
        writer.write_u32(*stride)?;
    }
    for offset in &value.offsets {
        writer.write_u32(*offset)?;
    }
    Ok(writer.finish())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3SetDrmDeviceInUseRequest {
    pub window: u32,
    pub drm_major: u32,
    pub drm_minor: u32,
}

pub fn decode_dri3_set_drm_device_in_use_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3SetDrmDeviceInUseRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(9, true)?;
    cursor.require_units(4)?;
    let window = cursor.read_u32()?;
    let drm_major = cursor.read_u32()?;
    let drm_minor = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(Dri3SetDrmDeviceInUseRequest {
        window,
        drm_major,
        drm_minor,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3ImportSyncobjRequest {
    pub syncobj: u32,
    pub drawable: u32,
}

pub fn decode_dri3_import_syncobj_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3ImportSyncobjRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(10, true)?;
    cursor.require_units(3)?;
    let syncobj = cursor.read_u32()?;
    let drawable = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(Dri3ImportSyncobjRequest { syncobj, drawable })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Dri3FreeSyncobjRequest {
    pub syncobj: u32,
}

pub fn decode_dri3_free_syncobj_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Dri3FreeSyncobjRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(11, true)?;
    cursor.require_units(2)?;
    let syncobj = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(Dri3FreeSyncobjRequest { syncobj })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(order: ByteOrder, minor: u8, units: usize, body: &[u8]) -> Vec<u8> {
        let mut frame = vec![0u8; units * 4];
        frame[1] = minor;
        frame[2..4].copy_from_slice(&order.put_u16(units as u16));
        frame[4..4 + body.len()].copy_from_slice(body);
        frame
    }

    #[test]
    fn buffers_from_pixmap_reply_aligns_modifier_and_lists() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let reply = encode_dri3_buffers_from_pixmap_reply(
                order,
                7,
                &Dri3BuffersFromPixmapReply {
                    width: 320,
                    height: 200,
                    modifier: 0x0102_0304_0506_0708,
                    depth: 24,
                    bpp: 32,
                    strides: vec![1280],
                    offsets: vec![0],
                },
            )
            .expect("reply");
            assert_eq!(reply.len(), 40);
            assert_eq!(reply[1], 1, "nfd is the reply data byte");
            assert_eq!(order.u16([reply[8], reply[9]]), 320);
            assert_eq!(order.u16([reply[10], reply[11]]), 200);
            assert_eq!(
                order.u64([
                    reply[16], reply[17], reply[18], reply[19], reply[20], reply[21], reply[22],
                    reply[23]
                ]),
                0x0102_0304_0506_0708
            );
            assert_eq!(reply[24], 24);
            assert_eq!(reply[25], 32);
            assert_eq!(
                order.u32([reply[32], reply[33], reply[34], reply[35]]),
                1280
            );
            assert_eq!(order.u32([reply[36], reply[37], reply[38], reply[39]]), 0);
        }
    }

    #[test]
    fn pixmap_from_buffers_decodes_planes_in_both_orders() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let mut body = Vec::new();
            body.extend_from_slice(&order.put_u32(10));
            body.extend_from_slice(&order.put_u32(20));
            body.push(2);
            body.extend_from_slice(&[0, 0, 0]);
            body.extend_from_slice(&order.put_u16(64));
            body.extend_from_slice(&order.put_u16(48));
            let strides = [256u32, 64, 0, 0];
            let offsets = [0u32, 12288, 0, 0];
            for index in 0..4 {
                body.extend_from_slice(&order.put_u32(strides[index]));
                body.extend_from_slice(&order.put_u32(offsets[index]));
            }
            body.push(24);
            body.push(32);
            body.extend_from_slice(&[0, 0]);
            body.extend_from_slice(&order.put_u64(0));
            let frame = request(order, 7, 16, &body);
            let decoded = decode_dri3_pixmap_from_buffers_request(order, &frame).expect("decode");
            assert_eq!(decoded.pixmap, 10);
            assert_eq!(decoded.window, 20);
            assert_eq!(decoded.num_buffers, 2);
            assert_eq!(decoded.width, 64);
            assert_eq!(decoded.height, 48);
            assert_eq!(decoded.strides, [256, 64, 0, 0]);
            assert_eq!(decoded.offsets, [0, 12288, 0, 0]);
        }
    }

    #[test]
    fn get_supported_modifiers_reply_has_both_lists_in_order() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let reply =
                encode_dri3_get_supported_modifiers_reply(order, 3, &[0, 7], &[0, 7]).unwrap();
            assert_eq!(reply.len(), 64);
            assert_eq!(order.u32([reply[8], reply[9], reply[10], reply[11]]), 2);
            assert_eq!(order.u32([reply[12], reply[13], reply[14], reply[15]]), 2);
            assert_eq!(order.u64(reply[32..40].try_into().unwrap()), 0);
            assert_eq!(order.u64(reply[40..48].try_into().unwrap()), 7);
            assert_eq!(order.u64(reply[48..56].try_into().unwrap()), 0);
            assert_eq!(order.u64(reply[56..64].try_into().unwrap()), 7);
        }
    }
}
