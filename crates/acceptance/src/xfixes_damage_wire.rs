//! Independent XFIXES 2.0 and DAMAGE 1.1 request builders and reply readers.
//!
//! Field layouts come from the locked upstream `xfixes.xml` and `damage.xml`;
//! the builders never call the libxserver codecs.

use crate::shape_wire::{rect, Rect};
use crate::wirebytes::{Order, Raw};

pub const XFIXES_MINOR_QUERY_VERSION: u8 = 0;
pub const XFIXES_MINOR_CREATE_REGION: u8 = 5;
pub const XFIXES_MINOR_DESTROY_REGION: u8 = 10;
pub const XFIXES_MINOR_COPY_REGION: u8 = 12;
pub const XFIXES_MINOR_UNION_REGION: u8 = 13;
pub const XFIXES_MINOR_INTERSECT_REGION: u8 = 14;
pub const XFIXES_MINOR_SUBTRACT_REGION: u8 = 15;
pub const XFIXES_MINOR_TRANSLATE_REGION: u8 = 17;
pub const XFIXES_MINOR_REGION_EXTENTS: u8 = 18;
pub const XFIXES_MINOR_FETCH_REGION: u8 = 19;
pub const XFIXES_MINOR_SET_GC_CLIP_REGION: u8 = 20;

pub const DAMAGE_MINOR_QUERY_VERSION: u8 = 0;
pub const DAMAGE_MINOR_CREATE: u8 = 1;
pub const DAMAGE_MINOR_DESTROY: u8 = 2;
pub const DAMAGE_MINOR_SUBTRACT: u8 = 3;
pub const DAMAGE_MINOR_ADD: u8 = 4;

pub const LEVEL_RAW_RECTANGLES: u8 = 0;
pub const LEVEL_DELTA_RECTANGLES: u8 = 1;
pub const LEVEL_BOUNDING_BOX: u8 = 2;
pub const LEVEL_NON_EMPTY: u8 = 3;

pub const XFIXES_MINOR_SELECT_SELECTION_INPUT: u8 = 2;

pub const SELECTION_SET_OWNER: u8 = 0;
pub const SELECTION_WINDOW_DESTROY: u8 = 1;
pub const SELECTION_CLIENT_CLOSE: u8 = 2;
pub const SELECTION_EVENT_ALL: u32 = 0b111;
pub const SELECTION_MASK_SET_OWNER: u32 = 1;
pub const SELECTION_MASK_WINDOW_DESTROY: u32 = 2;
pub const SELECTION_MASK_CLIENT_CLOSE: u32 = 4;

/// `SelectSelectionInput`: one window, one selection and the event mask.
pub fn select_selection_input(
    order: Order,
    major: u8,
    window: u32,
    selection: u32,
    event_mask: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_SELECT_SELECTION_INPUT)
        .u16(order, 4)
        .u32(order, window)
        .u32(order, selection)
        .u32(order, event_mask)
        .done()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionEvent {
    pub subtype: u8,
    pub sequence: u16,
    pub window: u32,
    pub owner: u32,
    pub selection: u32,
    pub timestamp: u32,
    pub selection_timestamp: u32,
}

pub fn parse_selection_event(order: Order, bytes: &[u8]) -> SelectionEvent {
    assert_eq!(bytes.len(), 32, "XFIXES SelectionNotify size");
    SelectionEvent {
        subtype: bytes[1],
        sequence: order.u16(&bytes[2..4]),
        window: order.u32(&bytes[4..8]),
        owner: order.u32(&bytes[8..12]),
        selection: order.u32(&bytes[12..16]),
        timestamp: order.u32(&bytes[16..20]),
        selection_timestamp: order.u32(&bytes[20..24]),
    }
}

pub const MORE_BIT: u8 = 0x80;

pub fn query_version(
    order: Order,
    major: u8,
    minor: u8,
    version: u32,
    version_minor: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(minor)
        .u16(order, 3)
        .u32(order, version)
        .u32(order, version_minor)
        .done()
}

pub fn create_region(order: Order, major: u8, region: u32, rectangles: &[Rect]) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_CREATE_REGION)
        .u16(order, 2 + 2 * rectangles.len() as u16)
        .u32(order, region);
    for item in rectangles {
        raw = raw
            .i16(order, item.x)
            .i16(order, item.y)
            .u16(order, item.width)
            .u16(order, item.height);
    }
    raw.done()
}

pub fn destroy_region(order: Order, major: u8, region: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_DESTROY_REGION)
        .u16(order, 2)
        .u32(order, region)
        .done()
}

pub fn copy_region(order: Order, major: u8, source: u32, destination: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_COPY_REGION)
        .u16(order, 3)
        .u32(order, source)
        .u32(order, destination)
        .done()
}

pub fn union_region(
    order: Order,
    major: u8,
    first_source: u32,
    second_source: u32,
    destination: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_UNION_REGION)
        .u16(order, 4)
        .u32(order, first_source)
        .u32(order, second_source)
        .u32(order, destination)
        .done()
}

pub fn intersect_region(
    order: Order,
    major: u8,
    first_source: u32,
    second_source: u32,
    destination: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_INTERSECT_REGION)
        .u16(order, 4)
        .u32(order, first_source)
        .u32(order, second_source)
        .u32(order, destination)
        .done()
}

pub fn subtract_region(
    order: Order,
    major: u8,
    first_source: u32,
    second_source: u32,
    destination: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_SUBTRACT_REGION)
        .u16(order, 4)
        .u32(order, first_source)
        .u32(order, second_source)
        .u32(order, destination)
        .done()
}

pub fn translate_region(order: Order, major: u8, region: u32, dx: i16, dy: i16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_TRANSLATE_REGION)
        .u16(order, 3)
        .u32(order, region)
        .i16(order, dx)
        .i16(order, dy)
        .done()
}

pub fn region_extents(order: Order, major: u8, source: u32, destination: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_REGION_EXTENTS)
        .u16(order, 3)
        .u32(order, source)
        .u32(order, destination)
        .done()
}

pub fn fetch_region(order: Order, major: u8, region: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_FETCH_REGION)
        .u16(order, 2)
        .u32(order, region)
        .done()
}

pub fn set_gc_clip_region(
    order: Order,
    major: u8,
    gc: u32,
    region: u32,
    x_origin: i16,
    y_origin: i16,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(XFIXES_MINOR_SET_GC_CLIP_REGION)
        .u16(order, 4)
        .u32(order, gc)
        .u32(order, region)
        .i16(order, x_origin)
        .i16(order, y_origin)
        .done()
}

pub fn damage_query_version(order: Order, major: u8, version: u32, version_minor: u32) -> Vec<u8> {
    query_version(
        order,
        major,
        DAMAGE_MINOR_QUERY_VERSION,
        version,
        version_minor,
    )
}

pub fn damage_create(order: Order, major: u8, damage: u32, drawable: u32, level: u8) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(DAMAGE_MINOR_CREATE)
        .u16(order, 4)
        .u32(order, damage)
        .u32(order, drawable)
        .u8(level)
        .pad(3)
        .done()
}

pub fn damage_destroy(order: Order, major: u8, damage: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(DAMAGE_MINOR_DESTROY)
        .u16(order, 2)
        .u32(order, damage)
        .done()
}

pub fn damage_subtract(order: Order, major: u8, damage: u32, repair: u32, parts: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(DAMAGE_MINOR_SUBTRACT)
        .u16(order, 4)
        .u32(order, damage)
        .u32(order, repair)
        .u32(order, parts)
        .done()
}

pub fn damage_add(order: Order, major: u8, drawable: u32, region: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(DAMAGE_MINOR_ADD)
        .u16(order, 3)
        .u32(order, drawable)
        .u32(order, region)
        .done()
}

pub fn parse_version32(order: Order, reply: &[u8]) -> (u32, u32) {
    assert_eq!(reply.len(), 32, "version reply size");
    assert_eq!(reply[0], 1, "version reply type");
    assert_eq!(
        order.u32(&reply[4..8]),
        0,
        "version reply carries no extra units"
    );
    (order.u32(&reply[8..12]), order.u32(&reply[12..16]))
}

/// `FetchRegion` reply: extents, then two four-byte units per rectangle.
pub fn parse_fetch_region(order: Order, reply: &[u8]) -> (Rect, Vec<Rect>) {
    assert_eq!(reply[0], 1, "FetchRegion reply type");
    assert_eq!(reply[1], 0, "FetchRegion reply pad byte");
    let units = order.u32(&reply[4..8]) as usize;
    assert_eq!(reply.len(), 32 + units * 4, "FetchRegion reply length");
    let extents = rect(
        order.u16(&reply[8..10]) as i16,
        order.u16(&reply[10..12]) as i16,
        order.u16(&reply[12..14]),
        order.u16(&reply[14..16]),
    );
    let count = units / 2;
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
    (extents, rectangles)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageEvent {
    pub level: u8,
    pub more: bool,
    pub sequence: u16,
    pub drawable: u32,
    pub damage: u32,
    pub timestamp: u32,
    pub area: Rect,
    pub geometry: Rect,
}

pub fn parse_damage_event(order: Order, bytes: &[u8]) -> DamageEvent {
    assert_eq!(bytes.len(), 32, "DamageNotify size");
    let level = bytes[1];
    DamageEvent {
        level: level & !MORE_BIT,
        more: level & MORE_BIT != 0,
        sequence: order.u16(&bytes[2..4]),
        drawable: order.u32(&bytes[4..8]),
        damage: order.u32(&bytes[8..12]),
        timestamp: order.u32(&bytes[12..16]),
        area: rect(
            order.u16(&bytes[16..18]) as i16,
            order.u16(&bytes[18..20]) as i16,
            order.u16(&bytes[20..22]),
            order.u16(&bytes[22..24]),
        ),
        geometry: rect(
            order.u16(&bytes[24..26]) as i16,
            order.u16(&bytes[26..28]) as i16,
            order.u16(&bytes[28..30]),
            order.u16(&bytes[30..32]),
        ),
    }
}

/// One `DamageNotify`, expected as part of a multi-event report.
pub fn parse_damage_report(order: Order, events: &[Vec<u8>]) -> Vec<DamageEvent> {
    events
        .iter()
        .map(|event| parse_damage_event(order, event))
        .collect()
}
