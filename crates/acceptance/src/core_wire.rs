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
pub const CW_SAVE_UNDER: u32 = 1 << 10;
pub const CW_EVENT_MASK: u32 = 1 << 11;
pub const CW_COLORMAP: u32 = 1 << 13;
pub const CW_CURSOR: u32 = 1 << 14;

pub const ERROR_ATOM: u8 = 5;
pub const ERROR_ALLOC: u8 = 11;
pub const ERROR_MATCH: u8 = 8;
pub const ERROR_DRAWABLE: u8 = 9;
pub const ERROR_COLORMAP: u8 = 12;
pub const ERROR_GCONTEXT: u8 = 13;
pub const ERROR_IMPLEMENTATION: u8 = 17;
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
pub const GC_FILL_STYLE: u32 = 1 << 8;
pub const GC_TILE: u32 = 1 << 10;
pub const GC_SUBWINDOW_MODE: u32 = 1 << 15;
pub const GC_GRAPHICS_EXPOSURES: u32 = 1 << 16;

pub const INPUT_OUTPUT: u16 = 1;
pub const INPUT_ONLY: u16 = 2;

pub struct WindowAttributes {
    pub background_pixmap: Option<u32>,
    pub background_pixel: Option<u32>,
    pub border_pixel: Option<u32>,
    pub bit_gravity: Option<u32>,
    pub override_redirect: Option<bool>,
    pub save_under: Option<bool>,
    pub event_mask: Option<u32>,
    pub colormap: Option<u32>,
    pub cursor: Option<u32>,
}

impl Default for WindowAttributes {
    fn default() -> Self {
        Self {
            background_pixmap: None,
            background_pixel: None,
            border_pixel: None,
            bit_gravity: None,
            override_redirect: None,
            save_under: None,
            event_mask: None,
            colormap: None,
            cursor: None,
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
    if let Some(value) = attributes.save_under {
        mask |= CW_SAVE_UNDER;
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
    if let Some(value) = attributes.cursor {
        mask |= CW_CURSOR;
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

pub fn fill_poly(
    order: Order,
    drawable: u32,
    gc: u32,
    shape: u8,
    coordinate_mode: u8,
    points: &[(i16, i16)],
) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(69)
        .u8(0)
        .u16(order, 4 + points.len() as u16)
        .u32(order, drawable)
        .u32(order, gc)
        .u8(shape)
        .u8(coordinate_mode)
        .pad(2);
    for (x, y) in points {
        raw = raw.i16(order, *x).i16(order, *y);
    }
    raw.done()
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

/// `GetInputFocus` (43): the reported focus pair, without changing it.
pub fn get_input_focus(order: Order) -> Vec<u8> {
    Raw::new().u8(43).u8(0).u16(order, 1).done()
}

/// `SetInputFocus` (42) naming a live window and a revert policy.
pub fn set_input_focus(order: Order, revert_to: u8, window: u32, time: u32) -> Vec<u8> {
    Raw::new()
        .u8(42)
        .u8(revert_to)
        .u16(order, 3)
        .u32(order, window)
        .u32(order, time)
        .done()
}

/// `(revert_to, focus)` from a `GetInputFocus` reply.
pub fn parse_input_focus(order: Order, reply: &[u8]) -> (u8, u32) {
    assert_eq!(reply[0], 1, "GetInputFocus reply type");
    assert_eq!(order.u32(&reply[4..8]), 0, "GetInputFocus reply length");
    (reply[1], order.u32(&reply[8..12]))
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

/// `SetSelectionOwner` (22): record, replace or clear one selection owner.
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

/// `ConvertSelection` (24): ask the owner for one typed payload.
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

pub const SELECTION_CLEAR_EVENT: u8 = 29;
pub const SELECTION_REQUEST_EVENT: u8 = 30;
pub const SELECTION_NOTIFY_EVENT: u8 = 31;

/// `SelectionClear` (29) is decoded from the frozen X11 layout further below
/// (`time`@4, `owner`@8, `selection`@12), shared with the XFIXES cases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionRequest {
    pub synthetic: bool,
    pub sequence: u16,
    pub time: u32,
    pub owner: u32,
    pub requestor: u32,
    pub selection: u32,
    pub target: u32,
    pub property: u32,
}

pub fn parse_selection_request(order: Order, event: &[u8]) -> SelectionRequest {
    assert_eq!(event.len(), 32, "SelectionRequest size");
    assert_eq!(
        event[0] & 0x7F,
        SELECTION_REQUEST_EVENT,
        "SelectionRequest type"
    );
    SelectionRequest {
        synthetic: event[0] & 0x80 != 0,
        sequence: order.u16(&event[2..4]),
        time: order.u32(&event[4..8]),
        owner: order.u32(&event[8..12]),
        requestor: order.u32(&event[12..16]),
        selection: order.u32(&event[16..20]),
        target: order.u32(&event[20..24]),
        property: order.u32(&event[24..28]),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionNotify {
    pub synthetic: bool,
    pub sequence: u16,
    pub time: u32,
    pub requestor: u32,
    pub selection: u32,
    pub target: u32,
    pub property: u32,
}

pub fn parse_selection_notify(order: Order, event: &[u8]) -> SelectionNotify {
    assert_eq!(event.len(), 32, "SelectionNotify size");
    assert_eq!(
        event[0] & 0x7F,
        SELECTION_NOTIFY_EVENT,
        "SelectionNotify type"
    );
    SelectionNotify {
        synthetic: event[0] & 0x80 != 0,
        sequence: order.u16(&event[2..4]),
        time: order.u32(&event[4..8]),
        requestor: order.u32(&event[8..12]),
        selection: order.u32(&event[12..16]),
        target: order.u32(&event[16..20]),
        property: order.u32(&event[20..24]),
    }
}

/// The `SelectionNotify` an owner sends to complete a conversion.
pub fn selection_notify(
    order: Order,
    time: u32,
    requestor: u32,
    selection: u32,
    target: u32,
    property: u32,
) -> [u8; 32] {
    let mut event = [0u8; 32];
    event[0] = SELECTION_NOTIFY_EVENT;
    event[4..8].copy_from_slice(&order.put_u32(time));
    event[8..12].copy_from_slice(&order.put_u32(requestor));
    event[12..16].copy_from_slice(&order.put_u32(selection));
    event[16..20].copy_from_slice(&order.put_u32(target));
    event[20..24].copy_from_slice(&order.put_u32(property));
    event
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
pub struct SelectionClear {
    pub time: u32,
    pub owner: u32,
    pub selection: u32,
}

pub fn parse_selection_clear(order: Order, event: &[u8]) -> SelectionClear {
    assert_eq!(event[0], 29, "expected SelectionClear");
    SelectionClear {
        time: order.u32(&event[4..8]),
        owner: order.u32(&event[8..12]),
        selection: order.u32(&event[12..16]),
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

pub fn unmap_window(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(10)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

// --------------------------------------------- GTK3 probe core closure

pub fn get_atom_name(order: Order, atom: u32) -> Vec<u8> {
    Raw::new()
        .u8(17)
        .u8(0)
        .u16(order, 2)
        .u32(order, atom)
        .done()
}

pub fn parse_atom_name(order: Order, reply: &[u8]) -> Vec<u8> {
    assert_eq!(reply[0], 1, "GetAtomName reply type");
    let length = order.u16(&reply[8..10]) as usize;
    assert_eq!(
        order.u32(&reply[4..8]) as usize,
        length.div_ceil(4),
        "GetAtomName reply length field"
    );
    assert_eq!(
        reply.len(),
        32 + length.div_ceil(4) * 4,
        "GetAtomName reply byte length"
    );
    let name = reply[32..32 + length].to_vec();
    for pad in &reply[32 + length..] {
        assert_eq!(*pad, 0, "GetAtomName padding is not zero");
    }
    name
}

pub fn send_event(
    order: Order,
    propagate: u8,
    destination: u32,
    event_mask: u32,
    event: &[u8; 32],
) -> Vec<u8> {
    Raw::new()
        .u8(25)
        .u8(propagate)
        .u16(order, 11)
        .u32(order, destination)
        .u32(order, event_mask)
        .raw(event)
        .done()
}

/// `SendEvent` with a caller-chosen event body, so a complete and nonzero
/// frame can carry fewer or more than 32 event bytes.  The length check runs
/// before any layout rule (C-144).
pub fn send_event_frame(
    order: Order,
    propagate: u8,
    destination: u32,
    event_mask: u32,
    event: &[u8],
) -> Vec<u8> {
    let padded = event.len().div_ceil(4) * 4;
    let units = ((12 + padded) / 4) as u16;
    Raw::new()
        .u8(25)
        .u8(propagate)
        .u16(order, units)
        .u32(order, destination)
        .u32(order, event_mask)
        .raw(event)
        .fill(0, padded - event.len())
        .done()
}

pub fn client_message_8(order: Order, window: u32, message_type: u32, data: &[u8; 20]) -> [u8; 32] {
    let mut event = [0u8; 32];
    event[0] = 33;
    event[1] = 8;
    event[4..8].copy_from_slice(&order.put_u32(window));
    event[8..12].copy_from_slice(&order.put_u32(message_type));
    event[12..32].copy_from_slice(data);
    event
}

pub fn client_message_16(
    order: Order,
    window: u32,
    message_type: u32,
    data: &[u16; 10],
) -> [u8; 32] {
    let mut event = [0u8; 32];
    event[0] = 33;
    event[1] = 16;
    event[4..8].copy_from_slice(&order.put_u32(window));
    event[8..12].copy_from_slice(&order.put_u32(message_type));
    for (index, value) in data.iter().enumerate() {
        let offset = 12 + index * 2;
        event[offset..offset + 2].copy_from_slice(&order.put_u16(*value));
    }
    event
}

pub fn client_message_32(
    order: Order,
    window: u32,
    message_type: u32,
    data: &[u32; 5],
) -> [u8; 32] {
    let mut event = [0u8; 32];
    event[0] = 33;
    event[1] = 32;
    event[4..8].copy_from_slice(&order.put_u32(window));
    event[8..12].copy_from_slice(&order.put_u32(message_type));
    for (index, value) in data.iter().enumerate() {
        let offset = 12 + index * 4;
        event[offset..offset + 4].copy_from_slice(&order.put_u32(*value));
    }
    event
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientMessage {
    pub synthetic: bool,
    pub format: u8,
    pub sequence: u16,
    pub window: u32,
    pub message_type: u32,
    pub data8: [u8; 20],
    pub data16: [u16; 10],
    pub data32: [u32; 5],
}

pub fn parse_client_message(order: Order, event: &[u8]) -> ClientMessage {
    assert_eq!(event[0] & 0x7F, 33, "expected ClientMessage");
    let mut message = ClientMessage {
        synthetic: event[0] & 0x80 != 0,
        format: event[1],
        sequence: order.u16(&event[2..4]),
        window: order.u32(&event[4..8]),
        message_type: order.u32(&event[8..12]),
        data8: [0; 20],
        data16: [0; 10],
        data32: [0; 5],
    };
    message.data8.copy_from_slice(&event[12..32]);
    for index in 0..10 {
        message.data16[index] = order.u16(&event[12 + index * 2..14 + index * 2]);
    }
    for index in 0..5 {
        message.data32[index] = order.u32(&event[12 + index * 4..16 + index * 4]);
    }
    message
}

pub fn translate_coordinates(order: Order, src: u32, dst: u32, x: i16, y: i16) -> Vec<u8> {
    Raw::new()
        .u8(40)
        .u8(0)
        .u16(order, 4)
        .u32(order, src)
        .u32(order, dst)
        .i16(order, x)
        .i16(order, y)
        .done()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Translated {
    pub same_screen: bool,
    pub child: u32,
    pub dst_x: i16,
    pub dst_y: i16,
}

pub fn parse_translate_coordinates(order: Order, reply: &[u8]) -> Translated {
    assert_eq!(reply[0], 1, "TranslateCoordinates reply type");
    assert_eq!(reply.len(), 32, "TranslateCoordinates reply length");
    assert_eq!(
        order.u32(&reply[4..8]),
        0,
        "TranslateCoordinates extra units"
    );
    Translated {
        same_screen: reply[1] != 0,
        child: order.u32(&reply[8..12]),
        dst_x: order.u16(&reply[12..14]) as i16,
        dst_y: order.u16(&reply[14..16]) as i16,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn copy_area(
    order: Order,
    src: u32,
    dst: u32,
    gc: u32,
    src_x: i16,
    src_y: i16,
    dst_x: i16,
    dst_y: i16,
    width: u16,
    height: u16,
) -> Vec<u8> {
    Raw::new()
        .u8(62)
        .u8(0)
        .u16(order, 7)
        .u32(order, src)
        .u32(order, dst)
        .u32(order, gc)
        .i16(order, src_x)
        .i16(order, src_y)
        .i16(order, dst_x)
        .i16(order, dst_y)
        .u16(order, width)
        .u16(order, height)
        .done()
}

pub fn create_colormap(order: Order, alloc: u8, mid: u32, window: u32, visual: u32) -> Vec<u8> {
    Raw::new()
        .u8(78)
        .u8(alloc)
        .u16(order, 4)
        .u32(order, mid)
        .u32(order, window)
        .u32(order, visual)
        .done()
}

pub fn free_colormap(order: Order, cmap: u32) -> Vec<u8> {
    Raw::new()
        .u8(79)
        .u8(0)
        .u16(order, 2)
        .u32(order, cmap)
        .done()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColormapNotice {
    pub sequence: u16,
    pub window: u32,
    pub colormap: u32,
    pub new_value: bool,
    pub state: u8,
}

pub fn parse_colormap_notify(order: Order, event: &[u8]) -> ColormapNotice {
    assert_eq!(event[0], 32, "expected ColormapNotify");
    ColormapNotice {
        sequence: order.u16(&event[2..4]),
        window: order.u32(&event[4..8]),
        colormap: order.u32(&event[8..12]),
        new_value: event[12] != 0,
        state: event[13],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphicsExposure {
    pub sequence: u16,
    pub drawable: u32,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub minor: u16,
    pub major: u8,
    pub count: u16,
}

pub fn parse_graphics_exposure(order: Order, event: &[u8]) -> GraphicsExposure {
    assert_eq!(event[0], 13, "expected GraphicsExposure");
    GraphicsExposure {
        sequence: order.u16(&event[2..4]),
        drawable: order.u32(&event[4..8]),
        x: order.u16(&event[8..10]) as i16,
        y: order.u16(&event[10..12]) as i16,
        width: order.u16(&event[12..14]),
        height: order.u16(&event[14..16]),
        minor: order.u16(&event[16..18]),
        count: order.u16(&event[18..20]),
        major: event[20],
    }
}

pub fn parse_no_exposure(order: Order, event: &[u8]) -> (u16, u32, u8) {
    assert_eq!(event[0], 14, "expected NoExposure");
    (order.u16(&event[2..4]), order.u32(&event[4..8]), event[10])
}

/// `ConfigureWindow` with optional Sibling/StackMode only.
pub fn configure_window_stack(
    order: Order,
    window: u32,
    sibling: Option<u32>,
    stack_mode: Option<u32>,
) -> Vec<u8> {
    let mut mask = 0u32;
    let mut values = Vec::new();
    if let Some(value) = sibling {
        mask |= 1 << 5;
        values.push(value);
    }
    if let Some(value) = stack_mode {
        mask |= 1 << 6;
        values.push(value);
    }
    let units = 3 + values.len() as u16;
    let mut raw = Raw::new()
        .u8(12)
        .u8(0)
        .u16(order, units)
        .u32(order, window)
        .u16(order, mask as u16)
        .pad(2);
    for value in values {
        raw = raw.u32(order, value);
    }
    raw.done()
}
