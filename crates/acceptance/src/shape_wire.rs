//! Independent SHAPE 1.1 request builders and reply readers (C-38 - C-45).
//!
//! SHAPE 1.1 wire layout: `QueryVersion`(0), `Rectangles`(1), `Mask`(2),
//! `Combine`(3), `Offset`(4), `QueryExtents`(5), `SelectInput`(6),
//! `InputSelected`(7), `GetRectangles`(8).  ShapeNotify is relative event 0.

use crate::wirebytes::{Order, Raw};

pub const KIND_BOUNDING: u8 = 0;
pub const KIND_CLIP: u8 = 1;
pub const KIND_INPUT: u8 = 2;

pub const OP_SET: u8 = 0;
pub const OP_UNION: u8 = 1;
pub const OP_INTERSECT: u8 = 2;
pub const OP_SUBTRACT: u8 = 3;
pub const OP_INVERT: u8 = 4;

pub const ORDERING_UNSORTED: u8 = 0;
pub const ORDERING_YSORTED: u8 = 1;
pub const ORDERING_YXSORTED: u8 = 2;
pub const ORDERING_YXBANDED: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
}

pub fn rect(x: i16, y: i16, width: u16, height: u16) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

pub fn query_version(order: Order, major: u8) -> Vec<u8> {
    Raw::new().u8(major).u8(0).u16(order, 1).done()
}

pub fn overlong_query_version(order: Order, major: u8) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(0)
        .u16(order, 2)
        .u32(order, 0)
        .done()
}

pub fn rectangles(
    order: Order,
    major: u8,
    operation: u8,
    kind: u8,
    ordering: u8,
    window: u32,
    x_offset: i16,
    y_offset: i16,
    rects: &[Rect],
) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(major)
        .u8(1)
        .u16(order, 4 + 2 * rects.len() as u16)
        .u8(operation)
        .u8(kind)
        .u8(ordering)
        .u8(0)
        .u32(order, window)
        .i16(order, x_offset)
        .i16(order, y_offset);
    for item in rects {
        raw = raw
            .i16(order, item.x)
            .i16(order, item.y)
            .u16(order, item.width)
            .u16(order, item.height);
    }
    raw.done()
}

pub fn mask(
    order: Order,
    major: u8,
    operation: u8,
    kind: u8,
    window: u32,
    x_offset: i16,
    y_offset: i16,
    source_bitmap: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(2)
        .u16(order, 5)
        .u8(operation)
        .u8(kind)
        .u16(order, 0)
        .u32(order, window)
        .i16(order, x_offset)
        .i16(order, y_offset)
        .u32(order, source_bitmap)
        .done()
}

#[allow(clippy::too_many_arguments)]
pub fn combine(
    order: Order,
    major: u8,
    operation: u8,
    destination_kind: u8,
    source_kind: u8,
    window: u32,
    x_offset: i16,
    y_offset: i16,
    source_window: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(3)
        .u16(order, 5)
        .u8(operation)
        .u8(destination_kind)
        .u8(source_kind)
        .u8(0)
        .u32(order, window)
        .i16(order, x_offset)
        .i16(order, y_offset)
        .u32(order, source_window)
        .done()
}

pub fn offset(
    order: Order,
    major: u8,
    kind: u8,
    window: u32,
    x_offset: i16,
    y_offset: i16,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(4)
        .u16(order, 4)
        .u8(kind)
        .pad(3)
        .u32(order, window)
        .i16(order, x_offset)
        .i16(order, y_offset)
        .done()
}

pub fn query_extents(order: Order, major: u8, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(5)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

pub fn select_input(order: Order, major: u8, window: u32, enable: u8) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(6)
        .u16(order, 3)
        .u32(order, window)
        .u8(enable)
        .pad(3)
        .done()
}

pub fn input_selected(order: Order, major: u8, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(7)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

pub fn get_rectangles(order: Order, major: u8, window: u32, kind: u8) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(8)
        .u16(order, 3)
        .u32(order, window)
        .u8(kind)
        .pad(3)
        .done()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}

pub fn parse_version(order: Order, reply: &[u8]) -> Version {
    assert_eq!(reply.len(), 32, "QueryVersion reply size");
    assert_eq!(reply[0], 1, "QueryVersion reply type");
    Version {
        major: order.u16(&reply[8..10]),
        minor: order.u16(&reply[10..12]),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extents {
    pub bounding_shaped: bool,
    pub clip_shaped: bool,
    pub bounding: Rect,
    pub clip: Rect,
}

pub fn parse_extents(order: Order, reply: &[u8]) -> Extents {
    assert_eq!(reply.len(), 32, "QueryExtents reply size");
    assert_eq!(reply[0], 1, "QueryExtents reply type");
    Extents {
        bounding_shaped: reply[8] != 0,
        clip_shaped: reply[9] != 0,
        bounding: rect(
            order.u16(&reply[12..14]) as i16,
            order.u16(&reply[14..16]) as i16,
            order.u16(&reply[16..18]),
            order.u16(&reply[18..20]),
        ),
        clip: rect(
            order.u16(&reply[20..22]) as i16,
            order.u16(&reply[22..24]) as i16,
            order.u16(&reply[24..26]),
            order.u16(&reply[26..28]),
        ),
    }
}

pub fn parse_input_selected(reply: &[u8]) -> bool {
    assert_eq!(reply.len(), 32, "InputSelected reply size");
    assert_eq!(reply[0], 1, "InputSelected reply type");
    reply[1] != 0
}

pub fn parse_get_rectangles(order: Order, reply: &[u8]) -> (u8, Vec<Rect>) {
    assert_eq!(reply[0], 1, "GetRectangles reply type");
    let ordering = reply[1];
    let count = order.u32(&reply[8..12]) as usize;
    let mut rectangles = Vec::with_capacity(count);
    for index in 0..count {
        let offset = 32 + index * 8;
        rectangles.push(rect(
            order.u16(&reply[offset..offset + 2]) as i16,
            order.u16(&reply[offset + 2..offset + 4]) as i16,
            order.u16(&reply[offset + 4..offset + 6]),
            order.u16(&reply[offset + 6..offset + 8]),
        ));
    }
    (ordering, rectangles)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeEvent {
    pub kind: u8,
    pub sequence: u16,
    pub window: u32,
    pub extents: Rect,
    pub time: u32,
    pub shaped: bool,
}

pub fn parse_shape_event(order: Order, bytes: &[u8]) -> ShapeEvent {
    assert_eq!(bytes.len(), 32, "ShapeNotify size");
    ShapeEvent {
        kind: bytes[1],
        sequence: order.u16(&bytes[2..4]),
        window: order.u32(&bytes[4..8]),
        extents: rect(
            order.u16(&bytes[8..10]) as i16,
            order.u16(&bytes[10..12]) as i16,
            order.u16(&bytes[12..14]),
            order.u16(&bytes[14..16]),
        ),
        time: order.u32(&bytes[16..20]),
        shaped: bytes[20] != 0,
    }
}

/// Total horizontal coverage of a band of rectangles at `y`.
pub fn covered_intervals(rectangles: &[Rect], y: i16) -> Vec<(i32, i32)> {
    let mut spans: Vec<(i32, i32)> = rectangles
        .iter()
        .filter(|rect| y >= rect.y && y < rect.y + rect.height as i16)
        .map(|rect| (rect.x as i32, rect.x as i32 + rect.width as i32))
        .collect();
    spans.sort_unstable();
    let mut merged: Vec<(i32, i32)> = Vec::new();
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}
