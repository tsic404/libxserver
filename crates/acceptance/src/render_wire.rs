//! Independent RENDER 0.11 wire layout.  Requests and replies are built and
//! parsed with fixed field offsets, never with libxserver codecs.

use crate::wirebytes::{Order, Raw};

pub const FORMAT_A1: u32 = 1;
pub const FORMAT_A8: u32 = 2;
pub const FORMAT_XRGB24: u32 = 3;
pub const FORMAT_ARGB32: u32 = 4;

pub const OP_CLEAR: u8 = 0;
pub const OP_SRC: u8 = 1;
pub const OP_DST: u8 = 2;
pub const OP_OVER: u8 = 3;
pub const OP_IN: u8 = 5;
pub const OP_OUT_REVERSE: u8 = 8;
pub const OP_ADD: u8 = 12;
pub const OP_SATURATE: u8 = 13;

pub const CP_REPEAT: u32 = 1 << 0;
pub const CP_ALPHA_MAP: u32 = 1 << 1;
pub const CP_ALPHA_XORIGIN: u32 = 1 << 2;
pub const CP_ALPHA_YORIGIN: u32 = 1 << 3;
pub const CP_CLIP_XORIGIN: u32 = 1 << 4;
pub const CP_CLIP_YORIGIN: u32 = 1 << 5;
pub const CP_CLIP_MASK: u32 = 1 << 6;
pub const CP_GRAPHICS_EXPOSURE: u32 = 1 << 7;
pub const CP_SUBWINDOW_MODE: u32 = 1 << 8;
pub const CP_POLY_EDGE: u32 = 1 << 9;
pub const CP_POLY_MODE: u32 = 1 << 10;
pub const CP_DITHER: u32 = 1 << 11;
pub const CP_COMPONENT_ALPHA: u32 = 1 << 12;

pub const REPEAT_NONE: u32 = 0;
pub const REPEAT_NORMAL: u32 = 1;
pub const REPEAT_PAD: u32 = 2;
pub const REPEAT_REFLECT: u32 = 3;

#[derive(Clone, Copy, Debug, Default)]
pub struct Color {
    pub red: u16,
    pub green: u16,
    pub blue: u16,
    pub alpha: u16,
}

/// One wire attribute slot: mask bit and its value.
#[derive(Clone, Copy, Debug)]
pub struct Attribute {
    pub bit: u32,
    pub value: u32,
}

/// `QueryVersion` (0): two CARD32 fields.
pub fn query_version(order: Order, major: u8, client_major: u32, client_minor: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(0)
        .u16(order, 3)
        .u32(order, client_major)
        .u32(order, client_minor)
        .done()
}

pub fn query_pict_formats(order: Order, major: u8) -> Vec<u8> {
    Raw::new().u8(major).u8(1).u16(order, 1).done()
}

pub fn create_picture(
    order: Order,
    major: u8,
    picture: u32,
    drawable: u32,
    format: u32,
    mask: u32,
    attributes: &[Attribute],
) -> Vec<u8> {
    let mut values = Raw::new();
    let mut sorted = attributes.to_vec();
    sorted.sort_by_key(|attribute| attribute.bit);
    for attribute in sorted {
        values = values.u32(order, attribute.value);
    }
    Raw::new()
        .u8(major)
        .u8(4)
        .u16(order, 5 + attributes.len() as u16)
        .u32(order, picture)
        .u32(order, drawable)
        .u32(order, format)
        .u32(order, mask)
        .raw(&values.done())
        .done()
}

pub fn change_picture(
    order: Order,
    major: u8,
    picture: u32,
    mask: u32,
    attributes: &[Attribute],
) -> Vec<u8> {
    let mut values = Raw::new();
    let mut sorted = attributes.to_vec();
    sorted.sort_by_key(|attribute| attribute.bit);
    for attribute in sorted {
        values = values.u32(order, attribute.value);
    }
    Raw::new()
        .u8(major)
        .u8(5)
        .u16(order, 3 + attributes.len() as u16)
        .u32(order, picture)
        .u32(order, mask)
        .raw(&values.done())
        .done()
}

pub fn set_picture_clip_rectangles(
    order: Order,
    major: u8,
    picture: u32,
    origin_x: i16,
    origin_y: i16,
    rects: &[(i16, i16, u16, u16)],
) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(major)
        .u8(6)
        .u16(order, 3 + 2 * rects.len() as u16)
        .u32(order, picture)
        .i16(order, origin_x)
        .i16(order, origin_y);
    for (x, y, width, height) in rects {
        raw = raw
            .i16(order, *x)
            .i16(order, *y)
            .u16(order, *width)
            .u16(order, *height);
    }
    raw.done()
}

pub fn free_picture(order: Order, major: u8, picture: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(7)
        .u16(order, 2)
        .u32(order, picture)
        .done()
}

pub fn composite(
    order: Order,
    major: u8,
    op: u8,
    src: u32,
    mask: u32,
    dst: u32,
    src_x: i16,
    src_y: i16,
    mask_x: i16,
    mask_y: i16,
    dst_x: i16,
    dst_y: i16,
    width: u16,
    height: u16,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(8)
        .u16(order, 9)
        .u8(op)
        .pad(3)
        .u32(order, src)
        .u32(order, mask)
        .u32(order, dst)
        .i16(order, src_x)
        .i16(order, src_y)
        .i16(order, mask_x)
        .i16(order, mask_y)
        .i16(order, dst_x)
        .i16(order, dst_y)
        .u16(order, width)
        .u16(order, height)
        .done()
}

/// One trapezoid record: top, bottom and the left/right lines in 16.16.
#[derive(Clone, Copy, Debug)]
pub struct Trap {
    pub top: i32,
    pub bottom: i32,
    pub left: (i32, i32, i32, i32),
    pub right: (i32, i32, i32, i32),
}

pub fn trapezoids(
    order: Order,
    major: u8,
    op: u8,
    src: u32,
    dst: u32,
    mask_format: u32,
    src_x: i16,
    src_y: i16,
    traps: &[Trap],
) -> Vec<u8> {
    let units = 6 + 10 * traps.len() as u16;
    let mut raw = Raw::new()
        .u8(major)
        .u8(10)
        .u16(order, units)
        .u8(op)
        .pad(3)
        .u32(order, src)
        .u32(order, dst)
        .u32(order, mask_format)
        .i16(order, src_x)
        .i16(order, src_y);
    for trap in traps {
        raw = raw
            .u32(order, trap.top as u32)
            .u32(order, trap.bottom as u32);
        for (x, y) in [
            (trap.left.0, trap.left.1),
            (trap.left.2, trap.left.3),
            (trap.right.0, trap.right.1),
            (trap.right.2, trap.right.3),
        ] {
            raw = raw.u32(order, x as u32).u32(order, y as u32);
        }
    }
    raw.done()
}

pub fn fill_rectangles(
    order: Order,
    major: u8,
    op: u8,
    dst: u32,
    color: Color,
    rects: &[(i16, i16, u16, u16)],
) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(major)
        .u8(26)
        .u16(order, 5 + 2 * rects.len() as u16)
        .u8(op)
        .pad(3)
        .u32(order, dst)
        .u16(order, color.red)
        .u16(order, color.green)
        .u16(order, color.blue)
        .u16(order, color.alpha);
    for (x, y, width, height) in rects {
        raw = raw
            .i16(order, *x)
            .i16(order, *y)
            .u16(order, *width)
            .u16(order, *height);
    }
    raw.done()
}

pub fn create_solid_fill(order: Order, major: u8, picture: u32, color: Color) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(33)
        .u16(order, 4)
        .u32(order, picture)
        .u16(order, color.red)
        .u16(order, color.green)
        .u16(order, color.blue)
        .u16(order, color.alpha)
        .done()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
}

pub fn parse_version(order: Order, reply: &[u8]) -> Version {
    assert_eq!(reply.len(), 32, "QueryVersion reply length");
    assert_eq!(reply[0], 1, "reply type");
    Version {
        major: order.u32(&reply[8..12]),
        minor: order.u32(&reply[12..16]),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectFormat {
    pub red_shift: u16,
    pub red_mask: u16,
    pub green_shift: u16,
    pub green_mask: u16,
    pub blue_shift: u16,
    pub blue_mask: u16,
    pub alpha_shift: u16,
    pub alpha_mask: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictFormatInfo {
    pub id: u32,
    pub kind: u8,
    pub depth: u8,
    pub direct: DirectFormat,
    pub colormap: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictScreen {
    pub fallback: u32,
    /// depth, visuals `(visual, format)`
    pub depths: Vec<(u8, Vec<(u32, u32)>)>,
}

#[derive(Clone, Debug)]
pub struct PictFormats {
    pub formats: Vec<PictFormatInfo>,
    pub screens: Vec<PictScreen>,
    pub subpixels: Vec<u32>,
}

pub fn parse_pict_formats(order: Order, reply: &[u8]) -> PictFormats {
    assert_eq!(reply[0], 1, "PictFormats reply type");
    let num_formats = order.u32(&reply[8..12]) as usize;
    let num_screens = order.u32(&reply[12..16]) as usize;
    let num_subpixel = order.u32(&reply[24..28]) as usize;
    let mut cursor = 32;
    let mut formats = Vec::with_capacity(num_formats);
    for _ in 0..num_formats {
        let direct = |offset: usize| order.u16(&reply[offset..offset + 2]);
        formats.push(PictFormatInfo {
            id: order.u32(&reply[cursor..cursor + 4]),
            kind: reply[cursor + 4],
            depth: reply[cursor + 5],
            direct: DirectFormat {
                red_shift: direct(cursor + 8),
                red_mask: direct(cursor + 10),
                green_shift: direct(cursor + 12),
                green_mask: direct(cursor + 14),
                blue_shift: direct(cursor + 16),
                blue_mask: direct(cursor + 18),
                alpha_shift: direct(cursor + 20),
                alpha_mask: direct(cursor + 22),
            },
            colormap: order.u32(&reply[cursor + 24..cursor + 28]),
        });
        cursor += 28;
    }
    let mut screens = Vec::with_capacity(num_screens);
    for _ in 0..num_screens {
        let num_depths = order.u32(&reply[cursor..cursor + 4]) as usize;
        let fallback = order.u32(&reply[cursor + 4..cursor + 8]);
        cursor += 8;
        let mut depths = Vec::with_capacity(num_depths);
        for _ in 0..num_depths {
            let depth = reply[cursor];
            let visuals = order.u16(&reply[cursor + 2..cursor + 4]) as usize;
            cursor += 8;
            let mut list = Vec::with_capacity(visuals);
            for _ in 0..visuals {
                list.push((
                    order.u32(&reply[cursor..cursor + 4]),
                    order.u32(&reply[cursor + 4..cursor + 8]),
                ));
                cursor += 8;
            }
            depths.push((depth, list));
        }
        screens.push(PictScreen { fallback, depths });
    }
    let mut subpixels = Vec::with_capacity(num_subpixel);
    for _ in 0..num_subpixel {
        subpixels.push(order.u32(&reply[cursor..cursor + 4]));
        cursor += 4;
    }
    assert_eq!(cursor, reply.len(), "PictFormats reply fully consumed");
    PictFormats {
        formats,
        screens,
        subpixels,
    }
}

/// One depth-24/32 `ZPixmap` pixel (four bytes, LSBFirst image order).
pub fn zpixmap_pixel(image: &crate::core_wire::Image, width: u16, x: u16, y: u16) -> u32 {
    let index = y as usize * width as usize * 4 + x as usize * 4;
    u32::from_le_bytes([
        image.data[index],
        image.data[index + 1],
        image.data[index + 2],
        image.data[index + 3],
    ])
}

/// One depth-8 `ZPixmap` byte with 32-bit row padding.
pub fn zpixmap_byte(image: &crate::core_wire::Image, width: u16, x: u16, y: u16) -> u8 {
    let stride = (width as usize).div_ceil(4) * 4;
    image.data[y as usize * stride + x as usize]
}

pub fn rgb(pixel: u32) -> (u8, u8, u8) {
    (
        ((pixel >> 16) & 0xFF) as u8,
        ((pixel >> 8) & 0xFF) as u8,
        (pixel & 0xFF) as u8,
    )
}

pub fn argb(pixel: u32) -> (u8, u8, u8, u8) {
    let (red, green, blue) = rgb(pixel);
    (red, green, blue, ((pixel >> 24) & 0xFF) as u8)
}

/// `SetPictureTransform` (28): one `PICTURE` and nine row-major 16.16 fields.
pub fn set_picture_transform(order: Order, major: u8, picture: u32, matrix: [i32; 9]) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(major)
        .u8(28)
        .u16(order, 11)
        .u32(order, picture);
    for value in matrix {
        raw = raw.u32(order, value as u32);
    }
    raw.done()
}

/// `CreateLinearGradient` (34): a `PICTURE`, two `POINTFIX` endpoints, then
/// the parallel stop-position and `COLOR` arrays.
pub fn create_linear_gradient(
    order: Order,
    major: u8,
    picture: u32,
    p1: (i32, i32),
    p2: (i32, i32),
    stops: &[(i32, Color)],
) -> Vec<u8> {
    let units = 7 + 3 * stops.len() as u16;
    let mut raw = Raw::new()
        .u8(major)
        .u8(34)
        .u16(order, units)
        .u32(order, picture)
        .u32(order, p1.0 as u32)
        .u32(order, p1.1 as u32)
        .u32(order, p2.0 as u32)
        .u32(order, p2.1 as u32)
        .u32(order, stops.len() as u32);
    for (position, _) in stops {
        raw = raw.u32(order, *position as u32);
    }
    for (_, color) in stops {
        raw = raw
            .u16(order, color.red)
            .u16(order, color.green)
            .u16(order, color.blue)
            .u16(order, color.alpha);
    }
    raw.done()
}
