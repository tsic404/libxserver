//! Independent core request builders and reply readers for the depth-1 and
//! SHAPE acceptance cases (C-13, C-36, C-37, C-46).
//!
//! Field offsets come from the locked X11 protocol, never from libxserver's
//! generated codecs.

use crate::wirebytes::{Order, Raw};

pub const CW_BACK_PIXMAP: u32 = 1 << 0;
pub const CW_BACK_PIXEL: u32 = 1 << 1;
pub const CW_BORDER_PIXEL: u32 = 1 << 3;
pub const CW_BIT_GRAVITY: u32 = 1 << 4;
pub const CW_OVERRIDE_REDIRECT: u32 = 1 << 9;
pub const CW_EVENT_MASK: u32 = 1 << 11;
pub const CW_COLORMAP: u32 = 1 << 13;

pub const ERROR_ATOM: u8 = 5;
pub const ERROR_ALLOC: u8 = 11;
pub const ERROR_MATCH: u8 = 8;
pub const ERROR_DRAWABLE: u8 = 9;
pub const ERROR_COLORMAP: u8 = 12;
pub const ERROR_GCONTEXT: u8 = 13;
pub const ERROR_REQUEST: u8 = 1;
pub const ERROR_LENGTH: u8 = 16;
pub const ERROR_VALUE: u8 = 2;
pub const ERROR_WINDOW: u8 = 3;

pub const EVENT_MASK_EXPOSURE: u32 = 1 << 15;
pub const EVENT_MASK_STRUCTURE_NOTIFY: u32 = 1 << 17;
pub const EVENT_MASK_PROPERTY_CHANGE: u32 = 1 << 22;
pub const EVENT_MASK_SUBSTRUCTURE_NOTIFY: u32 = 1 << 19;

pub const PROPERTY_NEW_VALUE: u8 = 0;
pub const PROPERTY_DELETE: u8 = 1;

pub const GC_FUNCTION: u32 = 1 << 0;
pub const GC_PLANE_MASK: u32 = 1 << 1;
pub const GC_FOREGROUND: u32 = 1 << 2;
pub const GC_BACKGROUND: u32 = 1 << 3;

pub const INPUT_OUTPUT: u16 = 1;
pub const INPUT_ONLY: u16 = 2;

pub struct WindowAttributes {
    pub background_pixmap: Option<u32>,
    pub background_pixel: Option<u32>,
    pub border_pixel: Option<u32>,
    pub bit_gravity: Option<u32>,
    pub override_redirect: Option<bool>,
    pub event_mask: Option<u32>,
    pub colormap: Option<u32>,
}

impl Default for WindowAttributes {
    fn default() -> Self {
        Self {
            background_pixmap: None,
            background_pixel: None,
            border_pixel: None,
            bit_gravity: None,
            override_redirect: None,
            event_mask: None,
            colormap: None,
        }
    }
}

fn attribute_mask_and_values(order: Order, attributes: &WindowAttributes) -> (u32, Vec<u32>) {
    let mut mask = 0u32;
    let mut values = Vec::new();
    if let Some(value) = attributes.background_pixmap {
        mask |= CW_BACK_PIXMAP;
        values.push(value);
    }
    if let Some(value) = attributes.background_pixel {
        mask |= CW_BACK_PIXEL;
        values.push(value);
    }
    if let Some(value) = attributes.border_pixel {
        mask |= CW_BORDER_PIXEL;
        values.push(value);
    }
    if let Some(value) = attributes.bit_gravity {
        mask |= CW_BIT_GRAVITY;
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
    if let Some(value) = attributes.colormap {
        mask |= CW_COLORMAP;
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

pub fn get_window_attributes(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(3)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowAttributeReply {
    pub backing_store: u8,
    pub visual: u32,
    pub class: u16,
    pub bit_gravity: u8,
    pub win_gravity: u8,
    pub backing_planes: u32,
    pub backing_pixel: u32,
    pub save_under: u8,
    pub map_is_installed: u8,
    pub map_state: u8,
    pub override_redirect: u8,
    pub colormap: u32,
    pub all_event_masks: u32,
    pub your_event_mask: u32,
    pub do_not_propagate_mask: u16,
}

pub fn parse_window_attributes(order: Order, reply: &[u8]) -> WindowAttributeReply {
    assert_eq!(reply.len(), 44, "GetWindowAttributes reply size");
    assert_eq!(reply[0], 1, "GetWindowAttributes reply type");
    assert_eq!(order.u32(&reply[4..8]), 3, "GetWindowAttributes length");
    WindowAttributeReply {
        backing_store: reply[1],
        visual: order.u32(&reply[8..12]),
        class: order.u16(&reply[12..14]),
        bit_gravity: reply[14],
        win_gravity: reply[15],
        backing_planes: order.u32(&reply[16..20]),
        backing_pixel: order.u32(&reply[20..24]),
        save_under: reply[24],
        map_is_installed: reply[25],
        map_state: reply[26],
        override_redirect: reply[27],
        colormap: order.u32(&reply[28..32]),
        all_event_masks: order.u32(&reply[32..36]),
        your_event_mask: order.u32(&reply[36..40]),
        do_not_propagate_mask: order.u16(&reply[40..42]),
    }
}

pub fn delete_property(order: Order, window: u32, property: u32) -> Vec<u8> {
    Raw::new()
        .u8(19)
        .u8(0)
        .u16(order, 3)
        .u32(order, window)
        .u32(order, property)
        .done()
}

pub fn get_selection_owner(order: Order, selection: u32) -> Vec<u8> {
    Raw::new()
        .u8(23)
        .u8(0)
        .u16(order, 2)
        .u32(order, selection)
        .done()
}

pub fn parse_selection_owner(order: Order, reply: &[u8]) -> u32 {
    assert_eq!(reply.len(), 32, "GetSelectionOwner reply size");
    assert_eq!(reply[0], 1, "GetSelectionOwner reply type");
    assert_eq!(order.u32(&reply[4..8]), 0, "GetSelectionOwner length");
    order.u32(&reply[8..12])
}

pub fn grab_server(order: Order) -> Vec<u8> {
    Raw::new().u8(36).u8(0).u16(order, 1).done()
}

pub fn ungrab_server(order: Order) -> Vec<u8> {
    Raw::new().u8(37).u8(0).u16(order, 1).done()
}

/// `SetSelectionOwner`, deliberately outside the served subset: valid operands
/// must still answer `BadRequest` (C-140).
pub fn set_selection_owner(order: Order, owner: u32, selection: u32, time: u32) -> Vec<u8> {
    Raw::new()
        .u8(22)
        .u8(0)
        .u16(order, 4)
        .u32(order, owner)
        .u32(order, selection)
        .u32(order, time)
        .done()
}

/// `ConvertSelection`, deliberately outside the served subset (C-140).
#[allow(clippy::too_many_arguments)]
pub fn convert_selection(
    order: Order,
    requestor: u32,
    selection: u32,
    target: u32,
    property: u32,
    time: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(24)
        .u8(0)
        .u16(order, 6)
        .u32(order, requestor)
        .u32(order, selection)
        .u32(order, target)
        .u32(order, property)
        .u32(order, time)
        .done()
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

// ------------------------------------------------- startup core (AC-50..AC-55)

pub fn intern_atom(order: Order, only_if_exists: bool, name: &[u8]) -> Vec<u8> {
    intern_atom_flag(order, u8::from(only_if_exists), name)
}

pub fn intern_atom_flag(order: Order, only_if_exists: u8, name: &[u8]) -> Vec<u8> {
    let pad = (4 - name.len() % 4) % 4;
    let units = (8 + name.len() + pad) / 4;
    Raw::new()
        .u8(16)
        .u8(only_if_exists)
        .u16(order, units as u16)
        .u16(order, name.len() as u16)
        .u16(order, 0)
        .raw(name)
        .pad(pad)
        .done()
}

pub fn parse_intern_atom_reply(order: Order, reply: &[u8]) -> u32 {
    assert_eq!(reply.len(), 32, "InternAtom reply size");
    assert_eq!(reply[0], 1, "InternAtom reply type");
    order.u32(&reply[8..12])
}

/// `ChangeProperty` with an explicit `data_len`; callers pass a mismatched
/// value to exercise `BadLength`.
pub fn change_property_len(
    order: Order,
    mode: u8,
    window: u32,
    property: u32,
    type_: u32,
    format: u8,
    data_len: u32,
    data: &[u8],
) -> Vec<u8> {
    let pad = (4 - data.len() % 4) % 4;
    let units = (24 + data.len() + pad) / 4;
    Raw::new()
        .u8(18)
        .u8(mode)
        .u16(order, units as u16)
        .u32(order, window)
        .u32(order, property)
        .u32(order, type_)
        .u8(format)
        .pad(3)
        .u32(order, data_len)
        .raw(data)
        .pad(pad)
        .done()
}

pub fn change_property(
    order: Order,
    mode: u8,
    window: u32,
    property: u32,
    type_: u32,
    format: u8,
    data: &[u8],
) -> Vec<u8> {
    let data_len = data.len() as u32 / (format as u32 / 8);
    change_property_len(order, mode, window, property, type_, format, data_len, data)
}

pub fn get_property(
    order: Order,
    delete: bool,
    window: u32,
    property: u32,
    type_: u32,
    long_offset: u32,
    long_length: u32,
) -> Vec<u8> {
    get_property_flag(
        order,
        u8::from(delete),
        window,
        property,
        type_,
        long_offset,
        long_length,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn get_property_flag(
    order: Order,
    delete: u8,
    window: u32,
    property: u32,
    type_: u32,
    long_offset: u32,
    long_length: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(20)
        .u8(delete)
        .u16(order, 6)
        .u32(order, window)
        .u32(order, property)
        .u32(order, type_)
        .u32(order, long_offset)
        .u32(order, long_length)
        .done()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyReply {
    pub format: u8,
    pub type_atom: u32,
    pub bytes_after: u32,
    pub value_len: u32,
    pub value: Vec<u8>,
}

pub fn parse_get_property_reply(order: Order, reply: &[u8]) -> PropertyReply {
    assert_eq!(reply[0], 1, "GetProperty reply type");
    assert_eq!(
        order.u32(&reply[4..8]) as usize,
        (reply.len() - 32) / 4,
        "GetProperty reply length field"
    );
    let format = reply[1];
    let value_len = order.u32(&reply[16..20]);
    let element = match format {
        8 => 1,
        16 => 2,
        32 => 4,
        _ => 0,
    };
    let logical = value_len as usize * element;
    assert_eq!(
        reply.len(),
        32 + logical.div_ceil(4) * 4,
        "GetProperty reply payload disagrees with value_len"
    );
    assert!(
        reply[32 + logical..].iter().all(|byte| *byte == 0),
        "GetProperty reply padding is not zero"
    );
    PropertyReply {
        format,
        type_atom: order.u32(&reply[8..12]),
        bytes_after: order.u32(&reply[12..16]),
        value_len,
        value: reply[32..32 + logical].to_vec(),
    }
}

pub fn clear_area(
    order: Order,
    exposures: bool,
    window: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> Vec<u8> {
    clear_area_flag(order, u8::from(exposures), window, x, y, width, height)
}

#[allow(clippy::too_many_arguments)]
pub fn clear_area_flag(
    order: Order,
    exposures: u8,
    window: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> Vec<u8> {
    Raw::new()
        .u8(61)
        .u8(exposures)
        .u16(order, 4)
        .u32(order, window)
        .i16(order, x)
        .i16(order, y)
        .u16(order, width)
        .u16(order, height)
        .done()
}

pub fn map_subwindows(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(9)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

pub fn put_image(
    order: Order,
    format: u8,
    drawable: u32,
    gc: u32,
    width: u16,
    height: u16,
    dst_x: i16,
    dst_y: i16,
    left_pad: u8,
    depth: u8,
    data: &[u8],
) -> Vec<u8> {
    let pad = (4 - data.len() % 4) % 4;
    let units = (24 + data.len() + pad) / 4;
    Raw::new()
        .u8(72)
        .u8(format)
        .u16(order, units as u16)
        .u32(order, drawable)
        .u32(order, gc)
        .u16(order, width)
        .u16(order, height)
        .i16(order, dst_x)
        .i16(order, dst_y)
        .u8(left_pad)
        .u8(depth)
        .pad(2)
        .raw(data)
        .pad(pad)
        .done()
}

pub fn query_colors(order: Order, cmap: u32, pixels: &[u32]) -> Vec<u8> {
    let units = (8 + 4 * pixels.len()) / 4;
    let mut raw = Raw::new()
        .u8(91)
        .u8(0)
        .u16(order, units as u16)
        .u32(order, cmap);
    for pixel in pixels {
        raw = raw.u32(order, *pixel);
    }
    raw.done()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorRecord {
    pub red: u16,
    pub green: u16,
    pub blue: u16,
}

pub fn parse_query_colors_reply(order: Order, reply: &[u8]) -> Vec<ColorRecord> {
    assert_eq!(reply[0], 1, "QueryColors reply type");
    let count = order.u16(&reply[8..10]) as usize;
    assert_eq!(
        reply.len(),
        32 + count * 8,
        "QueryColors reply length disagrees with colors_len"
    );
    assert_eq!(
        order.u32(&reply[4..8]) as usize,
        2 * count,
        "QueryColors reply length field"
    );
    reply[32..]
        .chunks_exact(8)
        .map(|record| ColorRecord {
            red: order.u16(&record[0..2]),
            green: order.u16(&record[2..4]),
            blue: order.u16(&record[4..6]),
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PropertyNotice {
    pub window: u32,
    pub atom: u32,
    pub time: u32,
    pub state: u8,
}

pub fn parse_property_notify(order: Order, event: &[u8]) -> PropertyNotice {
    assert_eq!(event[0], 28, "expected PropertyNotify");
    PropertyNotice {
        window: order.u32(&event[4..8]),
        atom: order.u32(&event[8..12]),
        time: order.u32(&event[12..16]),
        state: event[16],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expose {
    pub window: u32,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub count: u16,
}

pub fn parse_expose(order: Order, event: &[u8]) -> Expose {
    assert_eq!(event[0], 12, "expected Expose");
    Expose {
        window: order.u32(&event[4..8]),
        x: order.u16(&event[8..10]) as i16,
        y: order.u16(&event[10..12]) as i16,
        width: order.u16(&event[12..14]),
        height: order.u16(&event[14..16]),
        count: order.u16(&event[16..18]),
    }
}
