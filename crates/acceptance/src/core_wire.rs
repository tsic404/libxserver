//! Independent core request builders and reply readers for the depth-1 and
//! SHAPE acceptance cases (C-13, C-36, C-37, C-46).
//!
//! Field offsets come from the locked X11 protocol, never from libxserver's
//! generated codecs.

use crate::wirebytes::{Order, Raw};

pub const CW_BACK_PIXEL: u32 = 1 << 1;
pub const CW_BORDER_PIXEL: u32 = 1 << 3;
pub const CW_OVERRIDE_REDIRECT: u32 = 1 << 9;
pub const CW_EVENT_MASK: u32 = 1 << 11;

pub const GC_FUNCTION: u32 = 1 << 0;
pub const GC_PLANE_MASK: u32 = 1 << 1;
pub const GC_FOREGROUND: u32 = 1 << 2;
pub const GC_BACKGROUND: u32 = 1 << 3;

pub const INPUT_OUTPUT: u16 = 1;
pub const INPUT_ONLY: u16 = 2;

pub struct WindowAttributes {
    pub background_pixel: Option<u32>,
    pub border_pixel: Option<u32>,
    pub override_redirect: Option<bool>,
    pub event_mask: Option<u32>,
}

impl Default for WindowAttributes {
    fn default() -> Self {
        Self {
            background_pixel: None,
            border_pixel: None,
            override_redirect: None,
            event_mask: None,
        }
    }
}

fn attribute_mask_and_values(order: Order, attributes: &WindowAttributes) -> (u32, Vec<u32>) {
    let mut mask = 0u32;
    let mut values = Vec::new();
    if let Some(value) = attributes.background_pixel {
        mask |= CW_BACK_PIXEL;
        values.push(value);
    }
    if let Some(value) = attributes.border_pixel {
        mask |= CW_BORDER_PIXEL;
        values.push(value);
    }
    if let Some(value) = attributes.override_redirect {
        mask |= CW_OVERRIDE_REDIRECT;
        values.push(u32::from(value));
    }
    if let Some(value) = attributes.event_mask {
        mask |= CW_EVENT_MASK;
        values.push(value);
    }
    let _ = order;
    (mask, values)
}

pub fn create_window(
    order: Order,
    wid: u32,
    parent: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    border_width: u16,
    class: u16,
    attributes: &WindowAttributes,
) -> Vec<u8> {
    let (mask, values) = attribute_mask_and_values(order, attributes);
    let mut raw = Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 8 + values.len() as u16)
        .u32(order, wid)
        .u32(order, parent)
        .i16(order, x)
        .i16(order, y)
        .u16(order, width)
        .u16(order, height)
        .u16(order, border_width)
        .u16(order, class)
        .u32(order, 0)
        .u32(order, mask);
    for value in values {
        raw = raw.u32(order, value);
    }
    raw.done()
}

pub fn change_window_attributes(
    order: Order,
    window: u32,
    attributes: &WindowAttributes,
) -> Vec<u8> {
    let (mask, values) = attribute_mask_and_values(order, attributes);
    let mut raw = Raw::new()
        .u8(2)
        .u8(0)
        .u16(order, 3 + values.len() as u16)
        .u32(order, window)
        .u32(order, mask);
    for value in values {
        raw = raw.u32(order, value);
    }
    raw.done()
}

pub fn map_window(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(8)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

pub fn destroy_window(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(4)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

pub fn create_pixmap(
    order: Order,
    depth: u8,
    pixmap: u32,
    drawable: u32,
    width: u16,
    height: u16,
) -> Vec<u8> {
    Raw::new()
        .u8(53)
        .u8(depth)
        .u16(order, 4)
        .u32(order, pixmap)
        .u32(order, drawable)
        .u16(order, width)
        .u16(order, height)
        .done()
}

pub fn free_pixmap(order: Order, pixmap: u32) -> Vec<u8> {
    Raw::new()
        .u8(54)
        .u8(0)
        .u16(order, 2)
        .u32(order, pixmap)
        .done()
}

pub fn create_gc(order: Order, gc: u32, drawable: u32, mask: u32, values: &[u32]) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(55)
        .u8(0)
        .u16(order, 4 + values.len() as u16)
        .u32(order, gc)
        .u32(order, drawable)
        .u32(order, mask);
    for value in values {
        raw = raw.u32(order, *value);
    }
    raw.done()
}

pub fn change_gc(order: Order, gc: u32, mask: u32, values: &[u32]) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(56)
        .u8(0)
        .u16(order, 3 + values.len() as u16)
        .u32(order, gc)
        .u32(order, mask);
    for value in values {
        raw = raw.u32(order, *value);
    }
    raw.done()
}

pub fn free_gc(order: Order, gc: u32) -> Vec<u8> {
    Raw::new().u8(60).u8(0).u16(order, 2).u32(order, gc).done()
}

pub fn poly_fill_rectangles(
    order: Order,
    drawable: u32,
    gc: u32,
    rectangles: &[(i16, i16, u16, u16)],
) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(70)
        .u8(0)
        .u16(order, 3 + 2 * rectangles.len() as u16)
        .u32(order, drawable)
        .u32(order, gc);
    for (x, y, width, height) in rectangles {
        raw = raw
            .i16(order, *x)
            .i16(order, *y)
            .u16(order, *width)
            .u16(order, *height);
    }
    raw.done()
}

pub fn poly_fill_arcs(order: Order, drawable: u32, gc: u32, arcs: &[ArcSpec]) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(71)
        .u8(0)
        .u16(order, 3 + 3 * arcs.len() as u16)
        .u32(order, drawable)
        .u32(order, gc);
    for arc in arcs {
        raw = raw
            .i16(order, arc.x)
            .i16(order, arc.y)
            .u16(order, arc.width)
            .u16(order, arc.height)
            .i16(order, arc.angle1)
            .i16(order, arc.angle2);
    }
    raw.done()
}

#[derive(Clone, Copy, Debug)]
pub struct ArcSpec {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub angle1: i16,
    pub angle2: i16,
}

pub fn get_image(
    order: Order,
    format: u8,
    drawable: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    plane_mask: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(73)
        .u8(format)
        .u16(order, 5)
        .u32(order, drawable)
        .i16(order, x)
        .i16(order, y)
        .u16(order, width)
        .u16(order, height)
        .u32(order, plane_mask)
        .done()
}

pub fn get_geometry(order: Order, drawable: u32) -> Vec<u8> {
    Raw::new()
        .u8(14)
        .u8(0)
        .u16(order, 2)
        .u32(order, drawable)
        .done()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub depth: u8,
    pub root: u32,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub border_width: u16,
}

pub fn parse_geometry(order: Order, reply: &[u8]) -> Geometry {
    assert_eq!(reply.len(), 32, "GetGeometry reply size");
    assert_eq!(reply[0], 1, "GetGeometry reply type");
    Geometry {
        depth: reply[1],
        root: order.u32(&reply[8..12]),
        x: order.u16(&reply[12..14]) as i16,
        y: order.u16(&reply[14..16]) as i16,
        width: order.u16(&reply[16..18]),
        height: order.u16(&reply[18..20]),
        border_width: order.u16(&reply[20..22]),
    }
}

pub struct Image {
    pub depth: u8,
    pub visual: u32,
    pub data: Vec<u8>,
}

pub fn parse_image(order: Order, reply: &[u8]) -> Image {
    assert_eq!(reply[0], 1, "GetImage reply type");
    Image {
        depth: reply[1],
        visual: order.u32(&reply[8..12]),
        data: reply[32..].to_vec(),
    }
}

/// One `XYBitmap` bit at `(x, y)` with the setup bitmap order (LSBFirst).
pub fn bitmap_bit(data: &[u8], width: u16, x: u16, y: u16) -> bool {
    let stride = (width as usize).div_ceil(32) * 4;
    let index = y as usize * stride + x as usize / 8;
    data[index] & (1 << (x as usize % 8)) != 0
}
