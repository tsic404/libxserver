//! Core drawing, clipping, bitmap upload and cursor requests
//! (C-198-C-207; AC-203-AC-210, TC-315-TC-325).
//!
//! Each expected value is the observable wire result stated by the frozen
//! design, read back through `GetImage`, `GetWindowAttributes` and the
//! extension error bases; none is derived from libxserver's codecs.

use xserver_core::profile::{
    ENABLED_PRESENT, ENABLED_RANDR, ENABLED_RENDER, ENABLED_SHAPE, ENABLED_SHM, ENABLED_XC_MISC,
    ENABLED_XFIXES_DAMAGE, ENABLED_XI2, ENABLED_XKB, ENABLED_XTEST,
};
use xserver_core::{ExtensionRegistry, RegistryError, Server, ServerConfig, ServerError};

use crate::core_wire::{self, Image};
use crate::ensure;
use crate::render_wire::{self as render};
use crate::session::{expect_error, extension_identity, server_with_extensions, Client, COOKIE};
use crate::shape_wire::{rect, Rect};
use crate::wirebytes::{Order, Raw};
use crate::xfixes_damage_wire;
use crate::xi2_wire;

const ERROR_BAD_REQUEST: u8 = 1;
const ERROR_BAD_VALUE: u8 = 2;
const ERROR_ALLOC: u8 = 11;
const ERROR_BAD_WINDOW: u8 = 3;
const ERROR_BAD_PIXMAP: u8 = 4;
const ERROR_BAD_CURSOR: u8 = 6;
const ERROR_BAD_MATCH: u8 = 8;
const ERROR_BAD_DRAWABLE: u8 = 9;
const ERROR_BAD_GCONTEXT: u8 = 13;
const ERROR_BAD_ID_CHOICE: u8 = 14;
const ERROR_BAD_LENGTH: u8 = 16;
const ERROR_BAD_IMPLEMENTATION: u8 = 17;

/// GC value masks from the locked protocol (`CreateGC`/`ChangeGC` slots).
const GC_FUNCTION: u32 = 1 << 0;
const GC_PLANE_MASK: u32 = 1 << 1;
const GC_FOREGROUND: u32 = 1 << 2;
const GC_GRAPHICS_EXPOSURES: u32 = 1 << 16;
/// `GCClipMask` is `ChangeGC` slot 19.
const GC_CLIP_MASK: u32 = 1 << 19;

// ------------------------------------------------------------------ wire

fn poly_line(
    order: Order,
    drawable: u32,
    gc: u32,
    coordinate_mode: u8,
    points: &[(i16, i16)],
) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(65)
        .u8(coordinate_mode)
        .u16(order, 3 + points.len() as u16)
        .u32(order, drawable)
        .u32(order, gc);
    for (x, y) in points {
        raw = raw.i16(order, *x).i16(order, *y);
    }
    raw.done()
}

fn poly_segment(
    order: Order,
    drawable: u32,
    gc: u32,
    segments: &[(i16, i16, i16, i16)],
) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(66)
        .u8(0)
        .u16(order, 3 + 2 * segments.len() as u16)
        .u32(order, drawable)
        .u32(order, gc);
    for (x1, y1, x2, y2) in segments {
        raw = raw
            .i16(order, *x1)
            .i16(order, *y1)
            .i16(order, *x2)
            .i16(order, *y2);
    }
    raw.done()
}

pub(crate) fn set_clip_rectangles(
    order: Order,
    ordering: u8,
    gc: u32,
    origin_x: i16,
    origin_y: i16,
    rectangles: &[(i16, i16, u16, u16)],
) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(59)
        .u8(ordering)
        .u16(order, 3 + 2 * rectangles.len() as u16)
        .u32(order, gc)
        .i16(order, origin_x)
        .i16(order, origin_y);
    for (x, y, width, height) in rectangles {
        raw = raw
            .i16(order, *x)
            .i16(order, *y)
            .u16(order, *width)
            .u16(order, *height);
    }
    raw.done()
}

fn configure_size(order: Order, window: u32, width: u16, height: u16) -> Vec<u8> {
    Raw::new()
        .u8(12)
        .u8(0)
        .u16(order, 5)
        .u32(order, window)
        .u16(order, 12)
        .pad(2)
        .u32(order, u32::from(width))
        .u32(order, u32::from(height))
        .done()
}

fn render_set_picture_filter(
    order: Order,
    major: u8,
    picture: u32,
    name: &[u8],
    values: &[u32],
) -> Vec<u8> {
    let name_pad = (4 - name.len() % 4) % 4;
    let units = 3 + (name.len() + name_pad) as u16 / 4 + values.len() as u16;
    let mut raw = Raw::new()
        .u8(major)
        .u8(30)
        .u16(order, units)
        .u32(order, picture)
        .u16(order, name.len() as u16)
        .pad(2)
        .raw(name)
        .pad(name_pad);
    for value in values {
        raw = raw.u32(order, *value);
    }
    raw.done()
}

fn render_create_cursor(order: Order, major: u8, cid: u32, source: u32, x: u16, y: u16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(27)
        .u16(order, 4)
        .u32(order, cid)
        .u32(order, source)
        .u16(order, x)
        .u16(order, y)
        .done()
}

fn xfixes_set_cursor_name(order: Order, major: u8, cursor: u32, name: &[u8]) -> Vec<u8> {
    let pad = (4 - name.len() % 4) % 4;
    Raw::new()
        .u8(major)
        .u8(23)
        .u16(order, 3 + (name.len() + pad) as u16 / 4)
        .u32(order, cursor)
        .u16(order, name.len() as u16)
        .pad(2)
        .raw(name)
        .pad(pad)
        .done()
}

/// A well-framed extension request with no operands beyond its header.
fn bare_extension_request(order: Order, opcode: u8, minor: u8, units: u16) -> Vec<u8> {
    let mut raw = Raw::new().u8(opcode).u8(minor).u16(order, units);
    let body = units as usize * 4 - 4;
    raw = raw.pad(body);
    raw.done()
}

// ------------------------------------------------------------------ helpers

fn depth_24_pixmap(
    client: &mut Client,
    server: &mut Server,
    pixmap: u32,
    width: u16,
    height: u16,
) -> Result<(), String> {
    client.send_and_pump(
        server,
        &core_wire::create_pixmap(client.order, 24, pixmap, client.root, width, height),
    );
    ensure!(
        !client.has_pending(),
        "CreatePixmap(24) answered with output"
    );
    Ok(())
}

fn depth_32_pixmap(
    client: &mut Client,
    server: &mut Server,
    pixmap: u32,
    width: u16,
    height: u16,
) -> Result<(), String> {
    client.send_and_pump(
        server,
        &core_wire::create_pixmap(client.order, 32, pixmap, client.root, width, height),
    );
    ensure!(
        !client.has_pending(),
        "CreatePixmap(32) answered with output"
    );
    Ok(())
}

fn depth_one_pixmap(
    client: &mut Client,
    server: &mut Server,
    pixmap: u32,
    width: u16,
    height: u16,
) -> Result<(), String> {
    client.send_and_pump(
        server,
        &core_wire::create_pixmap(client.order, 1, pixmap, client.root, width, height),
    );
    ensure!(
        !client.has_pending(),
        "CreatePixmap(1) answered with output"
    );
    Ok(())
}

fn gc_with(
    client: &mut Client,
    server: &mut Server,
    gc: u32,
    drawable: u32,
    function: u8,
    plane_mask: u32,
    foreground: u32,
) -> Result<(), String> {
    client.send_and_pump(
        server,
        &core_wire::create_gc(
            client.order,
            gc,
            drawable,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND | GC_GRAPHICS_EXPOSURES,
            &[function as u32, plane_mask, foreground, 0],
        ),
    );
    ensure!(!client.has_pending(), "CreateGC answered with output");
    Ok(())
}

fn child_window(
    client: &mut Client,
    server: &mut Server,
    window: u32,
    width: u16,
    height: u16,
    class: u16,
    attributes: &core_wire::WindowAttributes,
) -> Result<(), String> {
    client.send_and_pump(
        server,
        &core_wire::create_window(
            client.order,
            window,
            client.root,
            0,
            0,
            width,
            height,
            if class == core_wire::INPUT_ONLY { 0 } else { 0 },
            class,
            attributes,
        ),
    );
    ensure!(!client.has_pending(), "CreateWindow answered with output");
    Ok(())
}

fn read_pixel(client: &mut Client, server: &mut Server, drawable: u32, x: u16, y: u16) -> u32 {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(
            client.order,
            2,
            drawable,
            x as i16,
            y as i16,
            1,
            1,
            u32::MAX,
        ),
    );
    if reply[0] != 1 {
        return u32::MAX;
    }
    render::zpixmap_pixel(
        &crate::core_wire::parse_image(client.order, &reply),
        1,
        0,
        0,
    )
}

fn read_bitmap_pixel(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    width: u16,
    height: u16,
    x: u16,
    y: u16,
) -> bool {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(client.order, 0, drawable, 0, 0, width, height, u32::MAX),
    );
    if reply[0] != 1 {
        return false;
    }
    let image: Image = crate::core_wire::parse_image(client.order, &reply);
    core_wire::bitmap_bit(&image.data, width, x, y)
}

fn attributes_of(
    client: &mut Client,
    server: &mut Server,
    window: u32,
) -> core_wire::WindowAttributeReply {
    let reply = client.roundtrip(
        server,
        &core_wire::get_window_attributes(client.order, window),
    );
    core_wire::parse_window_attributes(client.order, &reply)
}

fn with_render(server: &mut Server, order: Order) -> (Client, u8, u8) {
    let mut client = Client::connect(server, order);
    let (major, _event, error) =
        extension_identity(&mut client, server, order, b"RENDER").expect("RENDER present");
    (client, major, error)
}

fn with_xfixes(server: &mut Server, order: Order) -> (Client, u8, u8) {
    let mut client = Client::connect(server, order);
    let (major, _event, error) =
        extension_identity(&mut client, server, order, b"XFIXES").expect("XFIXES present");
    (client, major, error)
}

/// Fill a depth-24/32 pixmap with one packed `ZPixmap` value.
#[allow(clippy::too_many_arguments)]
fn fill_pixmap(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    gc: u32,
    depth: u8,
    width: u16,
    height: u16,
    value: u32,
) -> Result<(), String> {
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for _ in 0..width as usize * height as usize {
        data.extend_from_slice(&value.to_le_bytes());
    }
    client.send_and_pump(
        server,
        &core_wire::put_image(
            client.order,
            2,
            drawable,
            gc,
            width,
            height,
            0,
            0,
            0,
            depth,
            &data,
        ),
    );
    ensure!(!client.has_pending(), "packed fill answered with output");
    Ok(())
}

fn read_rect(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    width: u16,
    height: u16,
) -> Vec<u32> {
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height {
        for x in 0..width {
            pixels.push(read_pixel(client, server, drawable, x, y));
        }
    }
    pixels
}

fn plain_attributes() -> core_wire::WindowAttributes {
    core_wire::WindowAttributes {
        background_pixel: Some(0x0000_AA00),
        ..Default::default()
    }
}
/// Whether one `Expose` rectangle covers a window-local pixel.
fn expose_covers(expose: &core_wire::Expose, x: i16, y: i16) -> bool {
    let left = i32::from(expose.x);
    let top = i32::from(expose.y);
    i32::from(x) >= left
        && i32::from(y) >= top
        && i32::from(x) < left + i32::from(expose.width)
        && i32::from(y) < top + i32::from(expose.height)
}

/// Drain queued `Expose` events from one connection.
fn expose_events(client: &mut Client, server: &mut Server) -> Vec<core_wire::Expose> {
    let order = client.order;
    let mut events = Vec::new();
    while client.has_pending() {
        let bytes = client.event();
        if bytes.first() == Some(&12) {
            events.push(core_wire::parse_expose(order, &bytes));
        }
    }
    events
}

/// Whether a damage report area covers one drawable-local pixel.
fn damage_area_covers(area: &Rect, x: i16, y: i16) -> bool {
    let (left, top) = (i32::from(area.x), i32::from(area.y));
    let (right, bottom) = (left + i32::from(area.width), top + i32::from(area.height));
    i32::from(x) >= left && i32::from(y) >= top && i32::from(x) < right && i32::from(y) < bottom
}

// ------------------------------------------------------------ TC-315, TC-316

/// TC-315: a joined and crossed thin path writes each pixel once and respects
/// the clip, with an empty list writing nothing.
pub fn thin_lines__join_and_cross_write_each_pixel_once() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = Server::new(ServerConfig::new(COOKIE)).expect("core profile starts");
        let mut client = Client::connect(&mut server, order);
        let drawable = client.xid(1);
        depth_24_pixmap(&mut client, &mut server, drawable, 16, 16)?;
        let gc = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            gc,
            drawable,
            6,
            0x0000_000F,
            0xFFFF_FFFF,
        )?;
        // `GXxor` against a cleared plane turns a single write into `0xF` and
        // a repeated write back into zero.
        client.send_and_pump(
            &mut server,
            &poly_line(order, drawable, gc, 0, &[(1, 1), (5, 1), (5, 5)]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} PolyLine answered with output"
        );
        for (x, y) in [(1, 1), (3, 1), (5, 1), (5, 5)] {
            let value = read_pixel(&mut client, &mut server, drawable, x, y);
            ensure!(
                value == 0x0000_000F,
                "{order:?} polyline pixel ({x}, {y}) was {value:#X}"
            );
        }
        // A closed path keeps the closing vertex written once too.
        client.send_and_pump(
            &mut server,
            &poly_line(order, drawable, gc, 0, &[(1, 8), (5, 8), (1, 12), (1, 8)]),
        );
        ensure!(!client.has_pending(), "{order:?} closed PolyLine answered");
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 1, 8) == 0x0000_000F,
            "{order:?} the closing vertex was written twice"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 5, 8) == 0x0000_000F,
            "{order:?} a closed path lost a vertex"
        );
        // A trailing duplicate of the first vertex must not write the closing
        // vertex twice: the real closing segment is the one before it.
        client.send_and_pump(
            &mut server,
            &poly_line(
                order,
                drawable,
                gc,
                0,
                &[(1, 14), (5, 14), (1, 15), (1, 14), (1, 14)],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} a trailing-duplicate closed path answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 1, 14) == 0x0000_000F,
            "{order:?} a trailing duplicate wrote the closing vertex twice"
        );
        // Independent segments repeat a shared pixel in list order.
        client.send_and_pump(
            &mut server,
            &poly_segment(order, drawable, gc, &[(1, 13, 9, 13), (5, 9, 5, 15)]),
        );
        ensure!(!client.has_pending(), "{order:?} PolySegment answered");
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 5, 13) == 0,
            "{order:?} the segment crossing was not written twice"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 9, 13) == 0x0000_000F,
            "{order:?} an unshared segment pixel was missed"
        );
        // A degenerate first segment still owns the join vertex once.
        client.send_and_pump(
            &mut server,
            &poly_line(order, drawable, gc, 0, &[(1, 6), (1, 6), (5, 6)]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} a degenerate first segment answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 1, 6) == 0x0000_000F,
            "{order:?} a degenerate first segment lost its join vertex"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 5, 6) == 0x0000_000F,
            "{order:?} a degenerate first segment lost its far vertex"
        );
        // A clipped axis-aligned path writes only inside the GC clip.
        client.send_and_pump(
            &mut server,
            &set_clip_rectangles(order, 3, gc, 0, 0, &[(10, 10, 4, 4)]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} SetClipRectangles answered"
        );
        client.send_and_pump(
            &mut server,
            &poly_segment(order, drawable, gc, &[(0, 10, 15, 10)]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} clipped PolySegment answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 0, 10) == 0,
            "{order:?} a line pixel outside the clip changed"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 11, 10) == 0x0000_000F,
            "{order:?} a line pixel inside the clip was not written"
        );
        // Fewer than two points and an empty segment list write nothing.
        client.send_and_pump(&mut server, &poly_line(order, drawable, gc, 0, &[(0, 0)]));
        client.send_and_pump(&mut server, &poly_segment(order, drawable, gc, &[]));
        ensure!(
            !client.has_pending(),
            "{order:?} an empty line list answered with output"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 0, 0) == 0,
            "{order:?} a one-point polyline wrote a pixel"
        );
    }
    Ok(())
}

/// TC-316: line operand, depth and coordinate-mode errors leave pixels and
/// connection state untouched.
pub fn thin_lines__operand_and_mode_errors_are_classified() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = Server::new(ServerConfig::new(COOKIE)).expect("core profile starts");
        let mut client = Client::connect(&mut server, order);
        let drawable = client.xid(1);
        depth_24_pixmap(&mut client, &mut server, drawable, 16, 16)?;
        let gc = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            gc,
            drawable,
            3,
            u32::MAX,
            0x0000_00BB,
        )?;
        // A baseline every rejection must leave untouched.
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, drawable, gc, &[(2, 2, 2, 2)]),
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 2, 2) == 0x0000_00BB,
            "{order:?} the baseline fill did not land"
        );
        let rejections: [(Vec<u8>, u8, u8, u16); 4] = [
            (
                poly_line(order, 0x1234_5678, gc, 0, &[(1, 1), (2, 2)]),
                ERROR_BAD_DRAWABLE,
                65,
                0,
            ),
            (
                poly_line(order, drawable, 0x1234_5678, 0, &[(1, 1), (2, 2)]),
                ERROR_BAD_GCONTEXT,
                65,
                0,
            ),
            (
                poly_line(order, drawable, gc, 2, &[(1, 1), (2, 2)]),
                ERROR_BAD_VALUE,
                65,
                0,
            ),
            (
                poly_line(order, drawable, gc, 1, &[(1, 1), (2, 2)]),
                ERROR_BAD_IMPLEMENTATION,
                65,
                0,
            ),
        ];
        for (request, expected_code, opcode, minor) in rejections {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == expected_code,
                "{order:?} code {expected_code} was {}, bad value {}",
                error.code,
                error.bad_value
            );
            ensure!(
                error.major == opcode && error.minor == minor,
                "{order:?} error range was {}, {}",
                error.major,
                error.minor
            );
            ensure!(
                read_pixel(&mut client, &mut server, drawable, 2, 2) == 0x0000_00BB,
                "{order:?} a line rejection changed the baseline pixel"
            );
        }
        // A wrong GC depth on a depth-24 drawable is a match.
        let shallow = client.xid(3);
        let bitmap = client.xid(4);
        depth_one_pixmap(&mut client, &mut server, bitmap, 8, 8)?;
        gc_with(&mut client, &mut server, shallow, bitmap, 3, 1, 0xFFFF)?;
        let error = expect_error(
            &mut client,
            &mut server,
            &poly_line(order, drawable, shallow, 0, &[(1, 1), (2, 2)]),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} a depth-1 GC on depth 24 answered {}",
            error.code
        );
        // A matching depth other than 24 is a valid form outside the subset.
        let error = expect_error(
            &mut client,
            &mut server,
            &poly_line(order, bitmap, shallow, 0, &[(1, 1), (2, 2)]),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} a depth-1 line answered {}",
            error.code
        );
        // A truncated frame is a length error.
        let truncated = Raw::new()
            .u8(66)
            .u8(0)
            .u16(order, 4)
            .u32(order, drawable)
            .u32(order, gc)
            .u32(order, 0)
            .done();
        let error = expect_error(&mut client, &mut server, &truncated);
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} a partial PolyLine answered {}",
            error.code
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 2, 2) == 0x0000_00BB,
            "{order:?} the baseline pixel changed after the line errors"
        );
        // The same connection still draws after every rejection.
        client.send_and_pump(
            &mut server,
            &poly_line(order, drawable, gc, 0, &[(0, 0), (3, 0)]),
        );
        ensure!(!client.has_pending(), "{order:?} recovery line answered");
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 0, 0) == 0x0000_00BB,
            "{order:?} the recovered line wrote no pixel"
        );
    }
    Ok(())
}

/// TC-315: a GC committed with `FillStyle=Tiled` is valid for C-147 but the
/// thin-line requests reject it without writing pixels or DAMAGE, then draw on
/// the same connection once the style is Solid again.
pub fn thin_lines__tiled_gc_is_rejected_without_writes() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_XFIXES_DAMAGE);
        let (mut client, xfixes_major, _) = with_xfixes(&mut server, order);
        let (damage_major, _, _) =
            extension_identity(&mut client, &mut server, order, b"DAMAGE").expect("DAMAGE present");
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let drawable = client.xid(1);
        depth_24_pixmap(&mut client, &mut server, drawable, 8, 8)?;
        let monitor = client.xid(3);
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::damage_create(order, damage_major, monitor, drawable, 0),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} CreateDamage answered with output"
        );
        let solid = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            solid,
            drawable,
            3,
            u32::MAX,
            0x0000_00AA,
        )?;
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, drawable, solid, &[(2, 2, 2, 2)]),
        );
        let _ = crate::damage_protocol::damage_events(&mut server, &mut client);
        let baseline = read_pixel(&mut client, &mut server, drawable, 2, 2);
        ensure!(
            baseline == 0x0000_00AA,
            "{order:?} the baseline fill landed {baseline:#X}"
        );
        // C-147 admits the style, so the GC itself is created successfully.
        let tiled = client.xid(4);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                tiled,
                drawable,
                core_wire::GC_FILL_STYLE | core_wire::GC_FOREGROUND,
                &[0x0000_00CC, 1],
            ),
        );
        ensure!(!client.has_pending(), "{order:?} a Tiled GC was refused");
        for (request, opcode, minor, y) in [
            (
                poly_line(order, drawable, tiled, 0, &[(0, 0), (7, 0)]),
                65,
                0,
                0,
            ),
            (
                poly_segment(order, drawable, tiled, &[(0, 1, 7, 1)]),
                66,
                0,
                1,
            ),
        ] {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == ERROR_BAD_IMPLEMENTATION,
                "{order:?} a line with a Tiled GC answered {}",
                error.code
            );
            ensure!(
                error.major == opcode && error.minor == minor,
                "{order:?} the line error range was {}, {}",
                error.major,
                error.minor
            );
            let events = crate::damage_protocol::damage_events(&mut server, &mut client);
            for x in [0, 4, 7] {
                let value = read_pixel(&mut client, &mut server, drawable, x, y);
                ensure!(
                    value == 0,
                    "{order:?} a rejected Tiled line wrote {value:#X} at ({x}, {y})"
                );
            }
            ensure!(
                events.is_empty(),
                "{order:?} a rejected line committed DAMAGE"
            );
        }
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 2, 2) == 0x0000_00AA,
            "{order:?} a rejected Tiled line changed the baseline pixel"
        );
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(
                order,
                tiled,
                core_wire::GC_FILL_STYLE | core_wire::GC_FOREGROUND,
                &[0x0000_00FF, 0],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the Solid rewrite answered"
        );
        client.send_and_pump(
            &mut server,
            &poly_line(order, drawable, tiled, 0, &[(0, 0), (7, 0)]),
        );
        let _ = crate::damage_protocol::damage_events(&mut server, &mut client);
        ensure!(
            !client.has_pending(),
            "{order:?} the recovered line answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 0, 0) == 0x0000_00FF,
            "{order:?} the recovered Solid line wrote no pixel"
        );
    }
    Ok(())
}

/// TC-315: an axis-aligned line commits DAMAGE over every pixel it writes,
/// including both endpoints of a diagonal.
pub fn thin_lines__axis_aligned_damage_covers_written_pixels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_XFIXES_DAMAGE);
        let (mut client, xfixes_major, _) = with_xfixes(&mut server, order);
        let (damage_major, _, _) =
            extension_identity(&mut client, &mut server, order, b"DAMAGE").expect("DAMAGE present");
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let drawable = client.xid(1);
        depth_24_pixmap(&mut client, &mut server, drawable, 16, 16)?;
        let gc = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            gc,
            drawable,
            3,
            u32::MAX,
            0x0000_00FF,
        )?;
        let monitor = client.xid(3);
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::damage_create(order, damage_major, monitor, drawable, 0),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} CreateDamage answered with output"
        );
        // Horizontal: a one-pixel row must still commit its damage extent.
        client.send_and_pump(
            &mut server,
            &poly_line(order, drawable, gc, 0, &[(2, 3), (6, 3)]),
        );
        let events = crate::damage_protocol::damage_events(&mut server, &mut client);
        ensure!(
            events
                .iter()
                .any(|event| damage_area_covers(&event.area, 2, 3)
                    && damage_area_covers(&event.area, 6, 3)),
            "{order:?} a horizontal line reported no DAMAGE covering its pixels"
        );
        // Vertical: a one-pixel column must also produce damage.
        client.send_and_pump(
            &mut server,
            &poly_line(order, drawable, gc, 0, &[(9, 1), (9, 5)]),
        );
        let events = crate::damage_protocol::damage_events(&mut server, &mut client);
        ensure!(
            events
                .iter()
                .any(|event| damage_area_covers(&event.area, 9, 1)
                    && damage_area_covers(&event.area, 9, 5)),
            "{order:?} a vertical line reported no DAMAGE covering its pixels"
        );
        // Diagonal: the maximum endpoint is a written pixel too.
        client.send_and_pump(
            &mut server,
            &poly_line(order, drawable, gc, 0, &[(0, 0), (4, 4)]),
        );
        let events = crate::damage_protocol::damage_events(&mut server, &mut client);
        ensure!(
            events
                .iter()
                .any(|event| damage_area_covers(&event.area, 0, 0)
                    && damage_area_covers(&event.area, 4, 4)),
            "{order:?} a diagonal line's DAMAGE missed an endpoint"
        );
    }
    Ok(())
}

/// TC-315: a line spanning the whole protocol coordinate range still writes
/// and damages the last drawable pixel after clipping.
pub fn thin_lines__full_span_damage_reaches_the_last_pixel() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_XFIXES_DAMAGE);
        let (mut client, xfixes_major, _) = with_xfixes(&mut server, order);
        let (damage_major, _, _) =
            extension_identity(&mut client, &mut server, order, b"DAMAGE").expect("DAMAGE present");
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let drawable = client.xid(1);
        depth_24_pixmap(&mut client, &mut server, drawable, 32768, 1)?;
        let gc = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            gc,
            drawable,
            3,
            u32::MAX,
            0x0000_00FF,
        )?;
        let monitor = client.xid(3);
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::damage_create(order, damage_major, monitor, drawable, 0),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} CreateDamage answered with output"
        );
        client.send_and_pump(
            &mut server,
            &poly_line(order, drawable, gc, 0, &[(-32768, 0), (32767, 0)]),
        );
        let events = crate::damage_protocol::damage_events(&mut server, &mut client);
        let last = read_pixel(&mut client, &mut server, drawable, 32767, 0);
        ensure!(
            last == 0x0000_00FF,
            "{order:?} the full-span line wrote {last:#X} at the last pixel"
        );
        ensure!(
            events.iter().any(|event| {
                damage_area_covers(&event.area, 0, 0) && damage_area_covers(&event.area, 32767, 0)
            }),
            "{order:?} the full-span DAMAGE missed the last pixel: {events:?}"
        );
    }
    Ok(())
}

// ------------------------------------------------------------------ TC-317

/// TC-317: rectangle clips bound `PutImage` and the destination of
/// `CopyArea`, an empty list clips everything and the reset clears it.
pub fn rectangle_clips__bound_uploads_and_copy_destinations() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_XFIXES_DAMAGE);
        let (mut client, xfixes_major, _) = with_xfixes(&mut server, order);
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        let destination = client.xid(1);
        let source = client.xid(2);
        depth_24_pixmap(&mut client, &mut server, destination, 8, 8)?;
        depth_24_pixmap(&mut client, &mut server, source, 8, 8)?;
        let gc = client.xid(3);
        gc_with(
            &mut client,
            &mut server,
            gc,
            destination,
            3,
            u32::MAX,
            0x1122_3344,
        )?;
        fill_pixmap(&mut client, &mut server, source, gc, 24, 8, 8, 0x4444_4444)?;
        // A signed origin moves the clip to drawable coordinates.
        client.send_and_pump(
            &mut server,
            &set_clip_rectangles(order, 3, gc, -1, -1, &[(2, 2, 4, 4)]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} SetClipRectangles answered"
        );
        fill_pixmap(
            &mut client,
            &mut server,
            destination,
            gc,
            24,
            8,
            8,
            0x1122_3344,
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, destination, 1, 1) == 0x0022_3344,
            "{order:?} PutImage did not write inside the clipped origin"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 0, 0) == 0,
            "{order:?} PutImage wrote outside the clip"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 5, 5) == 0,
            "{order:?} PutImage wrote the clip boundary"
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, destination, gc, 0, 0, 0, 0, 8, 8),
        );
        ensure!(!client.has_pending(), "{order:?} CopyArea answered");
        ensure!(
            read_pixel(&mut client, &mut server, destination, 1, 1) == 0x0044_4444,
            "{order:?} the clipped copy destination did not change"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 0, 0) == 0,
            "{order:?} the copy wrote outside the clip"
        );
        // An empty list suppresses all output.
        client.send_and_pump(&mut server, &set_clip_rectangles(order, 0, gc, 0, 0, &[]));
        ensure!(!client.has_pending(), "{order:?} an empty clip answered");
        fill_pixmap(
            &mut client,
            &mut server,
            destination,
            gc,
            24,
            8,
            8,
            0x5566_7788,
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, destination, 1, 1) == 0x0044_4444,
            "{order:?} an empty clip let a write through"
        );
        // `ChangeGC(GCClipMask=None)` removes the clip entirely.
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc, GC_CLIP_MASK, &[0]),
        );
        ensure!(!client.has_pending(), "{order:?} the clip reset answered");
        fill_pixmap(
            &mut client,
            &mut server,
            destination,
            gc,
            24,
            8,
            8,
            0x5566_7788,
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, destination, 0, 0) == 0x0066_7788,
            "{order:?} the clip reset still bound PutImage"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 7, 7) == 0x0066_7788,
            "{order:?} the clip reset did not cover the drawable"
        );
    }
    Ok(())
}

/// TC-317: a region clip is replaced by rectangles and cleared with `None`.
pub fn region_clips__are_replaced_by_rectangles_and_cleared() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_XFIXES_DAMAGE);
        let (mut client, xfixes_major, _) = with_xfixes(&mut server, order);
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        let destination = client.xid(1);
        depth_24_pixmap(&mut client, &mut server, destination, 8, 8)?;
        let gc = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            gc,
            destination,
            3,
            u32::MAX,
            0x1122_3344,
        )?;
        let region = client.xid(3);
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::create_region(order, xfixes_major, region, &[rect(0, 0, 4, 4)]),
        );
        ensure!(!client.has_pending(), "{order:?} CreateRegion answered");
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::set_gc_clip_region(order, xfixes_major, gc, region, 0, 0),
        );
        ensure!(!client.has_pending(), "{order:?} SetGCClipRegion answered");
        fill_pixmap(
            &mut client,
            &mut server,
            destination,
            gc,
            24,
            8,
            8,
            0x1122_3344,
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, destination, 1, 1) == 0x0022_3344,
            "{order:?} the region clip did not bound PutImage"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 5, 5) == 0,
            "{order:?} the region clip bound beyond its extent"
        );
        // A rectangle clip replaces the region clip.
        client.send_and_pump(
            &mut server,
            &set_clip_rectangles(order, 0, gc, 0, 0, &[(2, 2, 4, 4)]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the rectangle replacement answered"
        );
        fill_pixmap(
            &mut client,
            &mut server,
            destination,
            gc,
            24,
            8,
            8,
            0x2233_4455,
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, destination, 1, 1) == 0x0022_3344,
            "{order:?} the rectangle clip left the old region pixels"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 3, 3) == 0x0033_4455,
            "{order:?} the rectangle clip did not replace the region"
        );
        // A `None` reset removes the rectangle clip too.
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc, GC_CLIP_MASK, &[0]),
        );
        ensure!(!client.has_pending(), "{order:?} the reset answered");
        fill_pixmap(
            &mut client,
            &mut server,
            destination,
            gc,
            24,
            8,
            8,
            0x6677_8899,
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, destination, 5, 5) == 0x0077_8899,
            "{order:?} the reset left the rectangle clip bound"
        );
    }
    Ok(())
}

/// TC-318: every X11 ordering admits its legal lists, including a YSorted
/// band with descending x and a YXBanded band of contiguous same-y rectangles.
pub fn rectangle_clips__accepts_legal_lists_for_each_ordering() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = Server::new(ServerConfig::new(COOKIE)).expect("core profile starts");
        let mut client = Client::connect(&mut server, order);
        let drawable = client.xid(1);
        depth_24_pixmap(&mut client, &mut server, drawable, 8, 8)?;
        let gc = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            gc,
            drawable,
            3,
            u32::MAX,
            0x1122_3344,
        )?;
        let lists: [(u8, &[(i16, i16, u16, u16)]); 4] = [
            (0, &[(4, 0, 4, 4), (0, 0, 4, 4)]),
            (1, &[(4, 0, 4, 4), (0, 0, 4, 4), (0, 4, 4, 4)]),
            (2, &[(0, 0, 4, 4), (4, 0, 4, 4), (0, 4, 4, 4)]),
            // YXBanded keeps same-y bands with their gaps.
            (3, &[(0, 0, 4, 4), (6, 0, 4, 4), (0, 4, 4, 4)]),
        ];
        for (ordering, rectangles) in lists {
            client.send_and_pump(
                &mut server,
                &set_clip_rectangles(order, ordering, gc, 0, 0, rectangles),
            );
            ensure!(
                !client.has_pending(),
                "{order:?} ordering {ordering} rejected a legal list"
            );
        }
        // The final YXBanded list bounds writes to its union, including the
        // gap between the two rectangles in its first band.
        fill_pixmap(
            &mut client,
            &mut server,
            drawable,
            gc,
            24,
            8,
            8,
            0x1122_3344,
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 1, 1) == 0x0022_3344,
            "{order:?} the accepted YXBanded list wrote nothing inside its band"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 7, 1) == 0x0022_3344,
            "{order:?} the accepted YXBanded band missed a separated rectangle"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 5, 1) == 0,
            "{order:?} the accepted YXBanded band wrote its gap"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 6, 6) == 0,
            "{order:?} the accepted YXBanded list wrote outside its union"
        );
        // A later band that overlaps an earlier band vertically is a match
        // failure, and the previous clip stays in force.
        client.send_and_pump(
            &mut server,
            &set_clip_rectangles(order, 3, gc, 0, 0, &[(0, 0, 2, 2)]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the replacement YXBanded clip was refused"
        );
        client.send_and_pump(
            &mut server,
            &set_clip_rectangles(order, 3, gc, 0, 0, &[(0, 0, 4, 4), (2, 2, 4, 2)]),
        );
        ensure!(
            client.has_pending(),
            "{order:?} a vertically overlapping YXBanded band was accepted"
        );
        let overlap = crate::session::parse_error(order, &client.packet());
        ensure!(
            overlap.code == ERROR_BAD_MATCH,
            "{order:?} a vertically overlapping YXBanded band answered {}",
            overlap.code
        );
        fill_pixmap(
            &mut client,
            &mut server,
            drawable,
            gc,
            24,
            8,
            8,
            0x5566_7788,
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 1, 1) == 0x0066_7788,
            "{order:?} the old clip did not stay in force"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 3, 3) == 0x0022_3344,
            "{order:?} the rejected YXBanded list replaced the clip"
        );
    }
    Ok(())
}

// ------------------------------------------------------------------ TC-318

/// TC-318: clip and mask rejections keep the last effective clip.
pub fn rectangle_clips__rejections_keep_the_last_clip() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = Server::new(ServerConfig::new(COOKIE)).expect("core profile starts");
        let mut client = Client::connect(&mut server, order);
        let drawable = client.xid(1);
        depth_24_pixmap(&mut client, &mut server, drawable, 8, 8)?;
        let gc = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            gc,
            drawable,
            3,
            u32::MAX,
            0x1122_3344,
        )?;
        client.send_and_pump(
            &mut server,
            &set_clip_rectangles(order, 3, gc, 0, 0, &[(2, 2, 4, 4)]),
        );
        ensure!(!client.has_pending(), "{order:?} the base clip answered");
        let rejections: [(Vec<u8>, u8); 4] = [
            (
                set_clip_rectangles(order, 4, gc, 0, 0, &[(2, 2, 4, 4)]),
                ERROR_BAD_VALUE,
            ),
            (
                set_clip_rectangles(order, 1, gc, 0, 0, &[(2, 2, 4, 4), (1, 1, 1, 1)]),
                ERROR_BAD_MATCH,
            ),
            (
                set_clip_rectangles(order, 3, gc, 0, 0, &[(2, 2, 4, 4), (1, 1, 4, 4)]),
                ERROR_BAD_MATCH,
            ),
            (
                set_clip_rectangles(order, 0, 0x1234_5678, 0, 0, &[(2, 2, 4, 4)]),
                ERROR_BAD_GCONTEXT,
            ),
        ];
        for (request, expected) in rejections {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == expected,
                "{order:?} a clip rejection answered {}, expected {expected}",
                error.code
            );
            fill_pixmap(
                &mut client,
                &mut server,
                drawable,
                gc,
                24,
                8,
                8,
                0x99AA_BBCC,
            )?;
            ensure!(
                read_pixel(&mut client, &mut server, drawable, 1, 1) == 0,
                "{order:?} the last clip stopped bounding after a rejection"
            );
            ensure!(
                read_pixel(&mut client, &mut server, drawable, 3, 3) == 0x00AA_BBCC,
                "{order:?} the last clip no longer bounds after a rejection"
            );
        }
        // A foreign GC is refused.
        let mut other = Client::connect(&mut server, order);
        let foreign_gc = other.xid(9);
        gc_with(
            &mut other,
            &mut server,
            foreign_gc,
            client.root,
            3,
            u32::MAX,
            0,
        )?;
        let error = expect_error(
            &mut client,
            &mut server,
            &set_clip_rectangles(order, 0, foreign_gc, 0, 0, &[(0, 0, 4, 4)]),
        );
        ensure!(
            error.code == ERROR_BAD_GCONTEXT,
            "{order:?} a foreign GC answered {}",
            error.code
        );
        // The mask operands of `ChangeGC`.
        let missing = client.xid(9);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, gc, GC_CLIP_MASK, &[missing]),
        );
        ensure!(
            error.code == ERROR_BAD_PIXMAP,
            "{order:?} a missing clip mask answered {}",
            error.code
        );
        let root = client.root;
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, gc, GC_CLIP_MASK, &[root]),
        );
        ensure!(
            error.code == ERROR_BAD_PIXMAP,
            "{order:?} a window clip mask answered {}",
            error.code
        );
        // `GCClipMask` only accepts depth 1, so a wrong depth is a match
        // failure while a depth-1 live mask is a valid form outside the subset.
        let bitmap = client.xid(10);
        depth_one_pixmap(&mut client, &mut server, bitmap, 8, 8)?;
        let depth_one_mask = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, gc, GC_CLIP_MASK, &[bitmap]),
        );
        ensure!(
            depth_one_mask.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} a depth-1 mask answered {}",
            depth_one_mask.code
        );
        let bitmap_gc = client.xid(11);
        gc_with(&mut client, &mut server, bitmap_gc, bitmap, 3, 1, 0xFF)?;
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, bitmap_gc, GC_CLIP_MASK, &[bitmap]),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} a depth-1 clip mask answered {}",
            error.code
        );
        let depth_24_mask = client.xid(12);
        depth_24_pixmap(&mut client, &mut server, depth_24_mask, 8, 8)?;
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, gc, GC_CLIP_MASK, &[depth_24_mask]),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} a depth-24 mask answered {}",
            error.code
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, gc, GC_CLIP_MASK | (1 << 23), &[0, 0]),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} an undefined mask bit answered {}",
            error.code
        );
        fill_pixmap(
            &mut client,
            &mut server,
            drawable,
            gc,
            24,
            8,
            8,
            0xDDEE_FF00,
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 1, 1) == 0,
            "{order:?} a rejected mask change removed the clip"
        );
        ensure!(
            read_pixel(&mut client, &mut server, drawable, 3, 3) == 0x00EE_FF00,
            "{order:?} a rejected mask change removed the clip effect"
        );
    }
    Ok(())
}

// ------------------------------------------------------------------ TC-319

/// TC-319: depth-1 packed uploads write padded bit values without GC color
/// mapping.
pub fn bitmap_upload__writes_padded_bits_without_color_mapping() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = Server::new(ServerConfig::new(COOKIE)).expect("core profile starts");
        let mut client = Client::connect(&mut server, order);
        let drawable = client.xid(1);
        depth_one_pixmap(&mut client, &mut server, drawable, 13, 3)?;
        let gc = client.xid(2);
        gc_with(&mut client, &mut server, gc, drawable, 3, 1, 0xFFFF_FFFF)?;
        // Three 13-bit rows with 32-bit scanline padding: bits 0, 3 and 12.
        let mut rows = vec![0u8; 12];
        for row in rows.chunks_exact_mut(4) {
            row[0] = 0b0000_1001;
            row[1] = 0b0001_0000;
        }
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, drawable, gc, 13, 3, 0, 0, 0, 1, &rows),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the depth-1 upload answered"
        );
        for y in 0..3u16 {
            for x in [0u16, 3, 8, 12, 5] {
                let value = read_bitmap_pixel(&mut client, &mut server, drawable, 13, 3, x, y);
                let expected = matches!(x, 0 | 3 | 12);
                ensure!(
                    value == expected,
                    "{order:?} depth-1 bit ({x}, {y}) was {value}"
                );
            }
        }
        // The padding byte of a row is ignored and never written.
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 0, drawable, 0, 0, 13, 3, u32::MAX),
        );
        let image = crate::core_wire::parse_image(order, &reply);
        ensure!(
            image.data[2] == 0 && image.data[6] == 0 && image.data[10] == 0,
            "{order:?} row padding was written"
        );
        // A wrong payload size, depth mismatch and left pad are refused
        // without partial writes.
        let short = rows[..8].to_vec();
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(order, 2, drawable, gc, 13, 3, 0, 0, 0, 1, &short),
        );
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} a short payload answered {}",
            error.code
        );
        let deep = client.xid(5);
        depth_24_pixmap(&mut client, &mut server, deep, 8, 8)?;
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(order, 2, deep, gc, 13, 3, 0, 0, 0, 1, &rows),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} a depth mismatch answered {}",
            error.code
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(order, 2, drawable, gc, 13, 3, 0, 0, 1, 1, &rows),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} a nonzero left pad answered {}",
            error.code
        );
        ensure!(
            !read_bitmap_pixel(&mut client, &mut server, drawable, 13, 3, 5, 1),
            "{order:?} a rejected upload wrote a bit"
        );
        // A plane mask with its low bit clear writes nothing.
        let quiet = client.xid(6);
        gc_with(&mut client, &mut server, quiet, drawable, 3, 0, 0xFFFF_FFFF)?;
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, drawable, quiet, 13, 3, 0, 0, 0, 1, &rows),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the masked upload answered"
        );
        ensure!(
            !read_bitmap_pixel(&mut client, &mut server, drawable, 13, 3, 4, 0),
            "{order:?} a plane-masked upload wrote a bit"
        );
    }
    Ok(())
}

// -------------------------------------------------------------- TC-320, TC-321

/// TC-320: `NorthWest` keeps the upper-left overlap and `Forget` discards the
/// old interior on resize.
pub fn bit_gravity__northwest_keeps_and_forget_discards() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = Server::new(ServerConfig::new(COOKIE)).expect("core profile starts");
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        child_window(
            &mut client,
            &mut server,
            window,
            4,
            4,
            core_wire::INPUT_OUTPUT,
            &plain_attributes(),
        )?;
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let gc = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            gc,
            window,
            3,
            u32::MAX,
            0x0000_00BB,
        )?;
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, window, gc, &[(0, 0, 2, 2)]),
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 0, 0) == 0x0000_00BB,
            "{order:?} the painted window did not draw"
        );
        let mut attributes = plain_attributes();
        attributes.bit_gravity = Some(1);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} ChangeWindowAttributes answered"
        );
        let reported = attributes_of(&mut client, &mut server, window);
        ensure!(
            reported.bit_gravity == 1,
            "{order:?} bit gravity was reported as {}",
            reported.bit_gravity
        );
        // Grow: the overlap stays, uncovered pixels take the background.
        client.send_and_pump(&mut server, &configure_size(order, window, 6, 4));
        ensure!(!client.has_pending(), "{order:?} the grow answered");
        ensure!(
            read_pixel(&mut client, &mut server, window, 0, 0) == 0x0000_00BB,
            "{order:?} NorthWest did not keep the overlap"
        );
        let uncovered = read_pixel(&mut client, &mut server, window, 5, 3);
        ensure!(
            uncovered == 0x0000_AA00,
            "{order:?} an uncovered pixel took {uncovered:#X}"
        );
        // Shrink keeps the retained overlap.
        client.send_and_pump(&mut server, &configure_size(order, window, 4, 4));
        ensure!(
            read_pixel(&mut client, &mut server, window, 0, 0) == 0x0000_00BB,
            "{order:?} NorthWest lost the overlap on a shrink"
        );
        // `Forget` discards the old interior.
        attributes.bit_gravity = Some(0);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        ensure!(!client.has_pending(), "{order:?} the Forget write answered");
        client.send_and_pump(&mut server, &configure_size(order, window, 8, 4));
        ensure!(
            read_pixel(&mut client, &mut server, window, 0, 0) == 0x0000_AA00,
            "{order:?} Forget kept pixels from the old interior"
        );
        let fresh = read_pixel(&mut client, &mut server, window, 7, 3);
        ensure!(
            fresh == 0x0000_AA00,
            "{order:?} a Forget uncovered pixel took {fresh:#X}"
        );
    }
    Ok(())
}

/// TC-320: resizing a mapped window delivers ordinary `Expose` events for the
/// newly uncovered pixels, while `Forget` exposes the whole new interior.
pub fn bit_gravity__resize_exposes_newly_uncovered_pixels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = Server::new(ServerConfig::new(COOKIE)).expect("core profile starts");
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        let mut attributes = plain_attributes();
        attributes.event_mask = Some(core_wire::EVENT_MASK_EXPOSURE);
        child_window(
            &mut client,
            &mut server,
            window,
            8,
            8,
            core_wire::INPUT_OUTPUT,
            &attributes,
        )?;
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let _initial = expose_events(&mut client, &mut server);
        let gc = client.xid(2);
        gc_with(
            &mut client,
            &mut server,
            gc,
            window,
            3,
            u32::MAX,
            0x0000_00BB,
        )?;
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, window, gc, &[(0, 0, 8, 8)]),
        );

        // NorthWest: only the right and bottom strips are newly uncovered.
        let mut attributes = plain_attributes();
        attributes.bit_gravity = Some(1);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        client.send_and_pump(&mut server, &configure_size(order, window, 12, 10));
        let events = expose_events(&mut client, &mut server);
        let area: u32 = events
            .iter()
            .map(|event| u32::from(event.width) * u32::from(event.height))
            .sum();
        ensure!(
            area == 12 * 10 - 8 * 8,
            "{order:?} a NorthWest grow exposed {area} pixels"
        );
        ensure!(
            events.iter().all(|event| event.window == window),
            "{order:?} a NorthWest grow exposed a different window"
        );
        let counts: Vec<u16> = events.iter().map(|event| event.count).collect();
        ensure!(
            counts == (0..events.len() as u16).rev().collect::<Vec<u16>>(),
            "{order:?} a NorthWest grow ended its Expose batch on the first rectangle ({counts:?})"
        );
        ensure!(
            events.iter().any(|event| expose_covers(event, 8, 0))
                && events.iter().any(|event| expose_covers(event, 0, 9)),
            "{order:?} a NorthWest grow exposed no uncovered strip"
        );
        ensure!(
            !events.iter().any(|event| expose_covers(event, 0, 0)),
            "{order:?} a NorthWest grow exposed the retained overlap"
        );

        // Forget: the discarded interior is exposed in full.
        let mut attributes = plain_attributes();
        attributes.bit_gravity = Some(0);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        client.send_and_pump(&mut server, &configure_size(order, window, 14, 12));
        let events = expose_events(&mut client, &mut server);
        let area: u32 = events
            .iter()
            .map(|event| u32::from(event.width) * u32::from(event.height))
            .sum();
        ensure!(
            area == 14 * 12,
            "{order:?} a Forget resize exposed {area} pixels"
        );
        ensure!(
            events.iter().all(|event| event.window == window),
            "{order:?} a Forget resize exposed a different window"
        );
        let counts: Vec<u16> = events.iter().map(|event| event.count).collect();
        ensure!(
            counts == (0..events.len() as u16).rev().collect::<Vec<u16>>(),
            "{order:?} a Forget resize ended its Expose batch on the first rectangle ({counts:?})"
        );
        ensure!(
            events.iter().any(|event| expose_covers(event, 0, 0))
                && events.iter().any(|event| expose_covers(event, 13, 11)),
            "{order:?} a Forget resize left part of the interior unexposed"
        );
    }
    Ok(())
}

/// TC-321: invalid bit gravity writes change nothing and report the original
/// committed attributes.
pub fn bit_gravity__rejections_keep_committed_attributes() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = Server::new(ServerConfig::new(COOKIE)).expect("core profile starts");
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        child_window(
            &mut client,
            &mut server,
            window,
            4,
            4,
            core_wire::INPUT_OUTPUT,
            &plain_attributes(),
        )?;
        let mut north_west = plain_attributes();
        north_west.bit_gravity = Some(1);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &north_west),
        );
        let baseline = attributes_of(&mut client, &mut server, window);
        for (gravity, expected) in [
            (11u32, ERROR_BAD_VALUE),
            (2, ERROR_BAD_IMPLEMENTATION),
            (10, ERROR_BAD_IMPLEMENTATION),
        ] {
            let mut attributes = plain_attributes();
            attributes.bit_gravity = Some(gravity);
            let error = expect_error(
                &mut client,
                &mut server,
                &core_wire::change_window_attributes(order, window, &attributes),
            );
            ensure!(
                error.code == expected,
                "{order:?} gravity {gravity} answered {}",
                error.code
            );
            let reported = attributes_of(&mut client, &mut server, window);
            ensure!(
                reported.bit_gravity == baseline.bit_gravity,
                "{order:?} gravity {gravity} changed the committed value to {}",
                reported.bit_gravity
            );
            ensure!(
                reported.your_event_mask == baseline.your_event_mask,
                "{order:?} gravity {gravity} changed the event mask"
            );
        }
        // An invalid gravity mixed with a valid slot still commits nothing.
        let mut attributes = plain_attributes();
        attributes.bit_gravity = Some(2);
        attributes.event_mask = Some(1 << 17);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} the mixed request answered {}",
            error.code
        );
        let reported = attributes_of(&mut client, &mut server, window);
        ensure!(
            reported.bit_gravity == baseline.bit_gravity
                && reported.your_event_mask == baseline.your_event_mask,
            "{order:?} a rejected mixed request changed an attribute"
        );
        // The root, an InputOnly window and a non-window are refused.
        let mut attributes = plain_attributes();
        attributes.bit_gravity = Some(1);
        let root = client.root;
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(order, root, &attributes),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} the root answered {}",
            error.code
        );
        let input_only = client.xid(2);
        child_window(
            &mut client,
            &mut server,
            input_only,
            4,
            4,
            core_wire::INPUT_ONLY,
            &plain_attributes(),
        )?;
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(order, input_only, &attributes),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} an InputOnly window answered {}",
            error.code
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(order, 0x1234_5678, &attributes),
        );
        ensure!(
            error.code == ERROR_BAD_WINDOW,
            "{order:?} a non-window answered {}",
            error.code
        );
        // A valid mixed request commits both slots.
        let mut attributes = plain_attributes();
        attributes.bit_gravity = Some(1);
        attributes.event_mask = Some(1 << 17);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} a mixed valid request answered"
        );
        let reported = attributes_of(&mut client, &mut server, window);
        ensure!(
            reported.bit_gravity == 1 && reported.your_event_mask == (1 << 17),
            "{order:?} the mixed request did not commit both slots"
        );
    }
    Ok(())
}

// ------------------------------------------------------------------ TC-322

/// Four 4x4 ARGB32 rows: each row is one premultiplied value.
/// TC-322: selecting `nearest` keeps the default sampler; rejected operands
/// change no later pixel.
pub fn nearest_filter__keeps_the_default_sampler() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_RENDER);
        let (mut client, major, error_base) = with_render(&mut server, order);
        client.roundtrip(&mut server, &render::query_version(order, major, 0, 6));
        let source = client.xid(1);
        let destination = client.xid(2);
        depth_32_pixmap(&mut client, &mut server, source, 4, 4)?;
        depth_32_pixmap(&mut client, &mut server, destination, 4, 4)?;
        let gc = client.xid(3);
        gc_with(
            &mut client,
            &mut server,
            gc,
            source,
            3,
            u32::MAX,
            0xFFFF_FFFF,
        )?;
        // Distinct premultiplied rows the default and nearest sampler share.
        let pattern = [0x3020_4080u32, 0x6010_2040, 0x8008_1020, 0x9004_0810];
        let mut data = Vec::new();
        for value in pattern {
            for _ in 0..4 {
                data.extend_from_slice(&value.to_le_bytes());
            }
        }
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, source, gc, 4, 4, 0, 0, 0, 32, &data),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the pattern upload answered"
        );
        let source_picture = client.xid(4);
        let destination_picture = client.xid(5);
        client.send_and_pump(
            &mut server,
            &render::create_picture(
                order,
                major,
                source_picture,
                source,
                render::FORMAT_ARGB32,
                0,
                &[],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the source picture answered"
        );
        client.send_and_pump(
            &mut server,
            &render::create_picture(
                order,
                major,
                destination_picture,
                destination,
                render::FORMAT_ARGB32,
                0,
                &[],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the destination picture answered"
        );
        let composite = render::composite(
            order,
            major,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
            0,
            0,
            0,
            0,
            0,
            0,
            4,
            4,
        );
        client.send_and_pump(&mut server, &composite);
        ensure!(
            !client.has_pending(),
            "{order:?} the first Composite answered"
        );
        let before = read_rect(&mut client, &mut server, destination, 4, 4);
        ensure!(
            before.contains(&pattern[0]) && before.contains(&pattern[3]),
            "{order:?} the pre-filter composite read {before:?}"
        );
        // Selecting `nearest` succeeds and changes nothing.
        client.send_and_pump(
            &mut server,
            &render_set_picture_filter(order, major, source_picture, b"nearest", &[]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} SetPictureFilter(nearest) answered with output"
        );
        client.send_and_pump(&mut server, &composite);
        ensure!(
            !client.has_pending(),
            "{order:?} the post-filter Composite answered"
        );
        let after = read_rect(&mut client, &mut server, destination, 4, 4);
        ensure!(
            after == before,
            "{order:?} nearest changed the sampled pixels"
        );
        // `bilinear` is admitted on a drawable-backed Picture (C-204); at the
        // identity registration the four-tap rule selects the same center tap.
        client.send_and_pump(
            &mut server,
            &render_set_picture_filter(order, major, source_picture, b"bilinear", &[]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} SetPictureFilter(bilinear) answered with output"
        );
        client.send_and_pump(&mut server, &composite);
        ensure!(
            !client.has_pending(),
            "{order:?} the bilinear Composite answered"
        );
        let bilinear_pixels = read_rect(&mut client, &mut server, destination, 4, 4);
        ensure!(
            bilinear_pixels == before,
            "{order:?} bilinear at identity changed the sampled pixels"
        );
        // Rejections: other names, extra parameters and unknown pictures; a
        // rejected filter preserves the earlier filter state.
        let rejections: [(Vec<u8>, u8); 3] = [
            (
                render_set_picture_filter(order, major, source_picture, b"linear", &[]),
                ERROR_BAD_MATCH,
            ),
            (
                render_set_picture_filter(order, major, source_picture, b"nearest", &[1, 2]),
                ERROR_BAD_MATCH,
            ),
            (
                render_set_picture_filter(order, major, client.xid(77), b"nearest", &[]),
                error_base + 1,
            ),
        ];
        for (request, expected) in rejections {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == expected,
                "{order:?} a filter rejection answered {}, expected {expected}",
                error.code
            );
        }
        // A declared name length outside the frame is a length error.
        let truncated = Raw::new()
            .u8(major)
            .u8(30)
            .u16(order, 4)
            .u32(order, source_picture)
            .u16(order, 8)
            .pad(2)
            .raw(b"nea")
            .pad(1)
            .done();
        let error = expect_error(&mut client, &mut server, &truncated);
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} a truncated filter name answered {}",
            error.code
        );
        // A solid Picture is a match error, not a state change.
        let solid = client.xid(8);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(
                order,
                major,
                solid,
                render::Color {
                    red: 0xFFFF,
                    green: 0,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ),
        );
        ensure!(!client.has_pending(), "{order:?} CreateSolidFill answered");
        let error = expect_error(
            &mut client,
            &mut server,
            &render_set_picture_filter(order, major, solid, b"nearest", &[]),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} a solid Picture answered {}",
            error.code
        );
        // The rejected requests left later composite pixels alone.
        client.send_and_pump(&mut server, &composite);
        ensure!(
            !client.has_pending(),
            "{order:?} the final Composite answered"
        );
        let final_pixels = read_rect(&mut client, &mut server, destination, 4, 4);
        ensure!(
            final_pixels == before,
            "{order:?} rejected filter requests changed later pixels"
        );

        // Frozen TC-322 clip scenario: a three-pixel XRGB24 source, a green
        // 2x1 XRGB24 destination clipped to (0,0), and tx=0.5 so nearest
        // selects source (1,0) green while bilinear blends (0,0) and (1,0).
        let clip_source = client.xid(10);
        let clip_destination = client.xid(11);
        let clip_source_picture = client.xid(12);
        let clip_destination_picture = client.xid(13);
        depth_24_pixmap(&mut client, &mut server, clip_source, 3, 1)?;
        depth_24_pixmap(&mut client, &mut server, clip_destination, 2, 1)?;
        for (picture, drawable) in [
            (clip_source_picture, clip_source),
            (clip_destination_picture, clip_destination),
        ] {
            client.send_and_pump(
                &mut server,
                &render::create_picture(
                    order,
                    major,
                    picture,
                    drawable,
                    render::FORMAT_XRGB24,
                    0,
                    &[],
                ),
            );
            ensure!(!client.has_pending(), "{order:?} the clip Picture answered");
        }
        let red = render::Color {
            red: 0xFFFF,
            green: 0,
            blue: 0,
            alpha: 0xFFFF,
        };
        let green = render::Color {
            red: 0,
            green: 0xFFFF,
            blue: 0,
            alpha: 0xFFFF,
        };
        let blue = render::Color {
            red: 0,
            green: 0,
            blue: 0xFFFF,
            alpha: 0xFFFF,
        };
        for (x, color) in [(0i16, red), (1, green), (2, blue)] {
            client.send_and_pump(
                &mut server,
                &render::fill_rectangles(
                    order,
                    major,
                    render::OP_SRC,
                    clip_source_picture,
                    color,
                    &[(x, 0, 1, 1)],
                ),
            );
            ensure!(
                !client.has_pending(),
                "{order:?} the clip source fill answered"
            );
        }
        client.send_and_pump(
            &mut server,
            &render::fill_rectangles(
                order,
                major,
                render::OP_SRC,
                clip_destination_picture,
                green,
                &[(0, 0, 2, 1)],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the clip destination fill answered"
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_transform(
                order,
                major,
                clip_source_picture,
                [1 << 16, 0, 1 << 15, 0, 1 << 16, 0, 0, 0, 1 << 16],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the clip transform answered"
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(
                order,
                major,
                clip_destination_picture,
                0,
                0,
                &[(0, 0, 1, 1)],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the clip rectangle answered"
        );
        let clipped = render::composite(
            order,
            major,
            render::OP_SRC,
            clip_source_picture,
            0,
            clip_destination_picture,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
            1,
        );
        let fill_inside = |client: &mut Client, server: &mut Server| {
            client.send_and_pump(
                server,
                &render::fill_rectangles(
                    order,
                    major,
                    render::OP_SRC,
                    clip_destination_picture,
                    blue,
                    &[(0, 0, 1, 1)],
                ),
            );
            assert!(!client.has_pending(), "{order:?} the inside fill answered");
        };
        // Default sampler is nearest: the transformed point (1.0, 0.5)
        // selects the green source pixel at (1,0).
        fill_inside(&mut client, &mut server);
        client.send_and_pump(&mut server, &clipped);
        ensure!(
            !client.has_pending(),
            "{order:?} the default clip draw answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0000_FF00,
            "{order:?} the default nearest clip draw did not return green"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} the default clip draw changed the sentinel"
        );
        // Explicit nearest keeps the same result.
        client.send_and_pump(
            &mut server,
            &render_set_picture_filter(order, major, clip_source_picture, b"nearest", &[]),
        );
        ensure!(!client.has_pending(), "{order:?} the clip nearest answered");
        fill_inside(&mut client, &mut server);
        client.send_and_pump(&mut server, &clipped);
        ensure!(
            !client.has_pending(),
            "{order:?} the nearest clip draw answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0000_FF00,
            "{order:?} explicit nearest did not return green under the clip"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} nearest changed the clipped-out sentinel"
        );
        // A rejected request leaves the selected nearest sampler and both
        // pixels unchanged; compositing directly, with no filter reset,
        // must still take the nearest path.
        let error = expect_error(
            &mut client,
            &mut server,
            &render_set_picture_filter(order, major, clip_source_picture, b"linear", &[]),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} the clip rejection answered {}",
            error.code
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0000_FF00,
            "{order:?} the rejected request changed the clipped pixel"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} the rejected request changed the clipped-out sentinel"
        );
        client.send_and_pump(&mut server, &clipped);
        ensure!(
            !client.has_pending(),
            "{order:?} the post-rejection nearest draw answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0000_FF00,
            "{order:?} the rejection reset nearest to bilinear"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} the post-rejection nearest draw changed the sentinel"
        );

        // Select bilinear, then reject another request and composite again
        // without resetting the filter: the bilinear result must persist.
        client.send_and_pump(
            &mut server,
            &render_set_picture_filter(order, major, clip_source_picture, b"bilinear", &[]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the clip bilinear answered"
        );
        fill_inside(&mut client, &mut server);
        client.send_and_pump(&mut server, &clipped);
        ensure!(
            !client.has_pending(),
            "{order:?} the bilinear clip draw answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0080_8000,
            "{order:?} the clipped bilinear draw did not blend to (128,128,0)"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} the clipped bilinear draw changed the sentinel"
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &render_set_picture_filter(order, major, clip_source_picture, b"linear", &[1]),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} the bilinear rejection answered {}",
            error.code
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0080_8000,
            "{order:?} the rejected request changed the bilinear pixel"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} the rejected request changed the bilinear sentinel"
        );
        client.send_and_pump(&mut server, &clipped);
        ensure!(
            !client.has_pending(),
            "{order:?} the post-rejection bilinear draw answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0080_8000,
            "{order:?} the rejection reset bilinear to nearest"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} the post-rejection bilinear draw changed the sentinel"
        );

        // A legal name with nonzero parameters takes the same rejection path;
        // the selected bilinear filter must survive it without being reset.
        let error = expect_error(
            &mut client,
            &mut server,
            &render_set_picture_filter(order, major, clip_source_picture, b"nearest", &[1]),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} the parameter rejection answered {}",
            error.code
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0080_8000,
            "{order:?} the parameter rejection changed the bilinear pixel"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} the parameter rejection changed the bilinear sentinel"
        );
        client.send_and_pump(&mut server, &clipped);
        ensure!(
            !client.has_pending(),
            "{order:?} the post-parameter rejection draw answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0080_8000,
            "{order:?} a legal name with parameters reset bilinear to nearest"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} the post-parameter rejection draw changed the sentinel"
        );

        // A draw aimed at destination (1,0) is outside the destination clip
        // and must leave the green sentinel; without the clip bilinear would
        // paint (128,128,0) there.
        let outside = render::composite(
            order,
            major,
            render::OP_SRC,
            clip_source_picture,
            0,
            clip_destination_picture,
            0,
            0,
            0,
            0,
            1,
            0,
            1,
            1,
        );
        client.send_and_pump(&mut server, &outside);
        ensure!(
            !client.has_pending(),
            "{order:?} the clipped-out draw answered"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 1, 0) == 0x0000_FF00,
            "{order:?} a draw outside the destination clip overwrote the sentinel"
        );
        ensure!(
            read_pixel(&mut client, &mut server, clip_destination, 0, 0) == 0x0080_8000,
            "{order:?} the clipped-out draw changed the inside pixel"
        );
    }
    Ok(())
}

// ------------------------------------------------------------------ TC-346

/// TC-346: a complete minor-30 frame whose declared name overruns it is
/// `BadLength` even before RENDER 0.6 is negotiated, a well-framed one is
/// `BadRequest`, and the stream stays synchronized so the later filter
/// request and `GetImage` reply pair up (C-204).
pub fn picture_filter_framing__precedes_the_version_gate() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE);
        let (mut client, major, error_base) = with_render(&mut server, order);
        let source = client.xid(1);
        depth_32_pixmap(&mut client, &mut server, source, 1, 1)?;

        let (xfixes_major, _event, _error) =
            extension_identity(&mut client, &mut server, order, b"XFIXES").expect("XFIXES present");
        let (damage_major, _event, _error) =
            extension_identity(&mut client, &mut server, order, b"DAMAGE").expect("DAMAGE present");
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let source_monitor = client.xid(8);
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::damage_create(order, damage_major, source_monitor, source, 0),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the source CreateDamage answered"
        );

        // `nameLen` declares eight padded name bytes in a four-unit frame, so
        // the malformed complete frame is a length error before the version
        // gate and the operand checks.
        let overrun = Raw::new()
            .u8(major)
            .u8(30)
            .u16(order, 4)
            .u32(order, source)
            .u16(order, 8)
            .pad(2)
            .raw(b"nea")
            .pad(1)
            .done();
        let error = expect_error(&mut client, &mut server, &overrun);
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} an overrun filter name before negotiation answered {}",
            error.code
        );

        ensure!(
            crate::damage_protocol::damage_events(&mut server, &mut client).is_empty(),
            "{order:?} the malformed filter frame reported damage"
        );
        ensure!(
            read_pixel(&mut client, &mut server, source, 0, 0) == 0,
            "{order:?} the malformed filter frame changed the pixmap"
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &render_set_picture_filter(order, major, source, b"bilinear", &[]),
        );
        ensure!(
            error.code == ERROR_BAD_REQUEST,
            "{order:?} a well-framed filter before negotiation answered {}",
            error.code
        );

        ensure!(
            crate::damage_protocol::damage_events(&mut server, &mut client).is_empty(),
            "{order:?} the pre-negotiation filter reported damage"
        );
        ensure!(
            read_pixel(&mut client, &mut server, source, 0, 0) == 0,
            "{order:?} the pre-negotiation filter changed the pixmap"
        );

        let reply = client.roundtrip(&mut server, &render::query_version(order, major, 0, 6));
        ensure!(
            reply[0] == 1,
            "{order:?} QueryVersion answered {:?}",
            reply[0]
        );
        ensure!(
            order.u16(&reply[2..4]) == client.sequence(),
            "{order:?} QueryVersion reply skipped a sequence"
        );
        ensure!(
            order.u32(&reply[8..12]) == 0 && order.u32(&reply[12..16]) == 6,
            "{order:?} QueryVersion did not return 0.6"
        );

        let picture = client.xid(2);
        client.send_and_pump(
            &mut server,
            &render::create_picture(order, major, picture, source, render::FORMAT_ARGB32, 0, &[]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the drawable-backed Picture answered"
        );
        client.send_and_pump(
            &mut server,
            &render_set_picture_filter(order, major, picture, b"bilinear", &[]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} a valid filter request answered with output"
        );

        ensure!(
            crate::damage_protocol::damage_events(&mut server, &mut client).is_empty(),
            "{order:?} the valid filter request reported damage"
        );
        ensure!(
            read_pixel(&mut client, &mut server, source, 0, 0) == 0,
            "{order:?} the valid filter request changed the pixmap"
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 2, source, 0, 0, 1, 1, u32::MAX),
        );
        ensure!(
            reply[0] == 1,
            "{order:?} the post-filter GetImage answered {:?}",
            reply[0]
        );
        ensure!(
            order.u16(&reply[2..4]) == client.sequence(),
            "{order:?} the post-filter GetImage reply sequence drifted"
        );
        let image = core_wire::parse_image(order, &reply);
        ensure!(
            render::zpixmap_pixel(&image, 1, 0, 0) == 0,
            "{order:?} the filter request changed the pixmap"
        );

        // Target resolution precedes the name and parameter checks: a
        // missing XID with an invalid name and parameters is `Picture`.
        let missing = client.xid(90);
        let error = expect_error(
            &mut client,
            &mut server,
            &render_set_picture_filter(order, major, missing, b"linear", &[1, 2]),
        );
        ensure!(
            error.code == error_base + 1,
            "{order:?} a missing target with a bad name answered {}",
            error.code
        );

        ensure!(
            crate::damage_protocol::damage_events(&mut server, &mut client).is_empty(),
            "{order:?} the missing target reported damage"
        );
        ensure!(
            read_pixel(&mut client, &mut server, source, 0, 0) == 0,
            "{order:?} the missing target changed the pixmap"
        );
        // A solid target with an invalid name and parameters is `BadMatch`.
        let solid = client.xid(7);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(
                order,
                major,
                solid,
                render::Color {
                    red: 0xFFFF,
                    green: 0,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ),
        );
        ensure!(!client.has_pending(), "{order:?} solid fill answered");
        let error = expect_error(
            &mut client,
            &mut server,
            &render_set_picture_filter(order, major, solid, b"linear", &[1, 2]),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} a solid target with a bad name answered {}",
            error.code
        );

        ensure!(
            crate::damage_protocol::damage_events(&mut server, &mut client).is_empty(),
            "{order:?} the solid target reported damage"
        );
        ensure!(
            read_pixel(&mut client, &mut server, source, 0, 0) == 0,
            "{order:?} the solid target changed the pixmap"
        );

        // A rejected filter request leaves the selected sampler in place and
        // changes no pixel: the picture keeps its bilinear blend.
        let filtered = client.xid(3);
        let filtered_picture = client.xid(4);
        depth_32_pixmap(&mut client, &mut server, filtered, 2, 1)?;
        let destination = client.xid(5);
        let destination_picture = client.xid(6);
        depth_32_pixmap(&mut client, &mut server, destination, 1, 1)?;
        client.send_and_pump(
            &mut server,
            &render::create_picture(
                order,
                major,
                filtered_picture,
                filtered,
                render::FORMAT_ARGB32,
                0,
                &[],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the filtered Picture answered"
        );
        client.send_and_pump(
            &mut server,
            &render::create_picture(
                order,
                major,
                destination_picture,
                destination,
                render::FORMAT_ARGB32,
                0,
                &[],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the destination Picture answered"
        );
        for (rect, color) in [
            (
                (0, 0, 1, 1),
                render::Color {
                    red: 0xFFFF,
                    green: 0,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ),
            (
                (1, 0, 1, 1),
                render::Color {
                    red: 0,
                    green: 0xFFFF,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ),
        ] {
            client.send_and_pump(
                &mut server,
                &render::fill_rectangles(
                    order,
                    major,
                    render::OP_SRC,
                    filtered_picture,
                    color,
                    &[rect],
                ),
            );
            ensure!(!client.has_pending(), "{order:?} the row fill answered");
        }
        client.send_and_pump(
            &mut server,
            &render::set_picture_transform(
                order,
                major,
                filtered_picture,
                [1 << 16, 0, 1 << 15, 0, 1 << 16, 0, 0, 0, 1 << 16],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the Picture transform answered"
        );
        client.send_and_pump(
            &mut server,
            &render_set_picture_filter(order, major, filtered_picture, b"bilinear", &[]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the bilinear filter answered"
        );
        let composite = render::composite(
            order,
            major,
            render::OP_SRC,
            filtered_picture,
            0,
            destination_picture,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
            1,
        );
        client.send_and_pump(&mut server, &composite);
        ensure!(!client.has_pending(), "{order:?} the blend answered");
        let blended = read_pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            blended == 0xFF80_8000,
            "{order:?} the bilinear blend gave {blended:#010x}"
        );
        // Record the target drawable and watch both drawables for damage
        // before the rejected request.
        let source_before = read_rect(&mut client, &mut server, filtered, 2, 1);
        let destination_monitor = client.xid(9);
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::damage_create(
                order,
                damage_major,
                destination_monitor,
                destination,
                0,
            ),
        );
        ensure!(!client.has_pending(), "{order:?} CreateDamage answered");
        let filtered_monitor = client.xid(10);
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::damage_create(order, damage_major, filtered_monitor, filtered, 0),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the filtered CreateDamage answered"
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &render_set_picture_filter(order, major, filtered_picture, b"linear", &[1]),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} the rejected filter answered {}",
            error.code
        );
        // Before any redraw the rejected request changed neither drawable
        // nor reported damage.
        let events = crate::damage_protocol::damage_events(&mut server, &mut client);
        ensure!(
            events.is_empty(),
            "{order:?} the rejected filter reported damage {events:?}"
        );
        let rejected_destination = read_pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            rejected_destination == blended,
            "{order:?} the rejected filter changed the destination to {rejected_destination:#010x}"
        );
        let source_after_rejection = read_rect(&mut client, &mut server, filtered, 2, 1);
        ensure!(
            source_after_rejection == source_before,
            "{order:?} the rejected filter changed the target drawable"
        );
        // A later valid composite proves the selected sampler stayed bilinear.
        client.send_and_pump(&mut server, &composite);
        let events = crate::damage_protocol::damage_events(&mut server, &mut client);
        ensure!(
            !events.is_empty(),
            "{order:?} the second blend reported no damage"
        );
        let after = read_pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            after == blended,
            "{order:?} the rejected filter request reset the sampler to {after:#010x}"
        );
        let reply = client.roundtrip(&mut server, &render::query_version(order, major, 0, 6));
        ensure!(
            reply[0] == 1,
            "{order:?} the post-rejection QueryVersion answered {:?}",
            reply[0]
        );
    }
    Ok(())
}

/// TC-322/AC-72: the sampled composite scratch is preflighted from the live
/// arrays. A draw that fits the old 4 B/px estimate but not the real bytes is
/// `BadAlloc` before writing or damage, while a 1x1 draw still fits (C-25).
pub fn render_scratch_budget__refuses_before_writing() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let descriptors = xserver_core::profile::select(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE)
            .expect("RENDER and DAMAGE selection");
        let mut registry = ExtensionRegistry::new();
        for descriptor in descriptors {
            registry.register(descriptor).expect("complete descriptor");
        }
        let mut config = ServerConfig::new(crate::session::COOKIE);
        config.registry = registry;
        config.root_width = 1;
        config.root_height = 1;
        // Two 4x4 depth-24 drawables fit. The previous 88 B/px estimate
        // (1408 B) also fits, but the live 104/106 B/px arrays do not.
        config.limits.max_pixmap_bytes = 1_500;
        let mut server = Server::new(config).map_err(|error| error.to_string())?;
        let (mut client, major, _) = with_render(&mut server, order);
        client.roundtrip(&mut server, &render::query_version(order, major, 0, 6));
        let source = client.xid(1);
        let destination = client.xid(2);
        depth_24_pixmap(&mut client, &mut server, source, 4, 4)?;
        depth_24_pixmap(&mut client, &mut server, destination, 4, 4)?;
        let source_gc = client.xid(3);
        gc_with(
            &mut client,
            &mut server,
            source_gc,
            source,
            3,
            u32::MAX,
            0x00FF_0000,
        )?;
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, source, source_gc, &[(0, 0, 4, 4)]),
        );
        ensure!(!client.has_pending(), "{order:?} the source fill answered");
        let destination_gc = client.xid(4);
        gc_with(
            &mut client,
            &mut server,
            destination_gc,
            destination,
            3,
            u32::MAX,
            0x0000_FF00,
        )?;
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, destination, destination_gc, &[(0, 0, 4, 4)]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the destination fill answered"
        );
        let source_picture = client.xid(5);
        let destination_picture = client.xid(6);
        for (picture, drawable) in [(source_picture, source), (destination_picture, destination)] {
            client.send_and_pump(
                &mut server,
                &render::create_picture(
                    order,
                    major,
                    picture,
                    drawable,
                    render::FORMAT_XRGB24,
                    0,
                    &[],
                ),
            );
            ensure!(!client.has_pending(), "{order:?} the Picture answered");
        }
        let (xfixes_major, _, _) =
            extension_identity(&mut client, &mut server, order, b"XFIXES").expect("XFIXES present");
        let (damage_major, _, _) =
            extension_identity(&mut client, &mut server, order, b"DAMAGE").expect("DAMAGE present");
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let monitor = client.xid(7);
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::damage_create(order, damage_major, monitor, destination, 0),
        );
        ensure!(!client.has_pending(), "{order:?} CreateDamage answered");
        let sentinel = read_pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            sentinel == 0x0000_FF00,
            "{order:?} the destination sentinel is {sentinel:#010x}"
        );

        let composite = render::composite(
            order,
            major,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
            0,
            0,
            0,
            0,
            0,
            0,
            4,
            4,
        );
        let error = expect_error(&mut client, &mut server, &composite);
        ensure!(
            error.code == ERROR_ALLOC,
            "{order:?} the 4x4 Composite answered {}",
            error.code
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 0, 0) == sentinel,
            "{order:?} the refused Composite wrote a pixel"
        );
        ensure!(
            crate::damage_protocol::damage_events(&mut server, &mut client).is_empty(),
            "{order:?} the refused Composite reported damage"
        );

        let fill = render::fill_rectangles(
            order,
            major,
            render::OP_SRC,
            destination_picture,
            render::Color {
                red: 0xFFFF,
                green: 0,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(0, 0, 4, 4)],
        );
        let error = expect_error(&mut client, &mut server, &fill);
        ensure!(
            error.code == ERROR_ALLOC,
            "{order:?} the 4x4 FillRectangles answered {}",
            error.code
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 0, 0) == sentinel,
            "{order:?} the refused FillRectangles wrote a pixel"
        );
        ensure!(
            crate::damage_protocol::damage_events(&mut server, &mut client).is_empty(),
            "{order:?} the refused FillRectangles reported damage"
        );

        let trap = render::Trap {
            top: 0,
            bottom: 4 << 16,
            left: (0, 0, 0, 4 << 16),
            right: (4 << 16, 0, 4 << 16, 4 << 16),
        };
        let trapezoids = render::trapezoids(
            order,
            major,
            render::OP_SRC,
            source_picture,
            destination_picture,
            0,
            0,
            0,
            &[trap],
        );
        let error = expect_error(&mut client, &mut server, &trapezoids);
        ensure!(
            error.code == ERROR_ALLOC,
            "{order:?} the 4x4 Trapezoids answered {}",
            error.code
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 0, 0) == sentinel,
            "{order:?} the refused Trapezoids wrote a pixel"
        );
        ensure!(
            crate::damage_protocol::damage_events(&mut server, &mut client).is_empty(),
            "{order:?} the refused Trapezoids reported damage"
        );

        // One pixel fits the live 88 B/px scratch and writes the source.
        let one = render::composite(
            order,
            major,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
            1,
        );
        client.send_and_pump(&mut server, &one);
        let events = crate::damage_protocol::damage_events(&mut server, &mut client);
        ensure!(
            !events.is_empty(),
            "{order:?} the 1x1 Composite reported no damage"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 0, 0) == 0x00FF_0000,
            "{order:?} the 1x1 Composite did not write the source"
        );
    }
    Ok(())
}

// ------------------------------------------------------------------ TC-323

/// TC-323: a RENDER cursor outlives its source and is retired on `FreeCursor`.
pub fn render_cursor__outlives_source_and_retires_its_id() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server =
            server_with_extensions(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE | ENABLED_XI2);
        let (mut client, major, error_base) = with_render(&mut server, order);
        let xfixes_major = extension_identity(&mut client, &mut server, order, b"XFIXES")
            .unwrap()
            .0;
        let xi_major = extension_identity(&mut client, &mut server, order, b"XInputExtension")
            .unwrap()
            .0;
        client.roundtrip(&mut server, &render::query_version(order, major, 0, 6));
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        client.roundtrip(&mut server, &xi2_wire::query_version(order, xi_major, 2, 0));
        let pixmap = client.xid(1);
        let window = client.xid(2);
        child_window(
            &mut client,
            &mut server,
            window,
            4,
            4,
            core_wire::INPUT_OUTPUT,
            &plain_attributes(),
        )?;
        depth_32_pixmap(&mut client, &mut server, pixmap, 4, 4)?;
        let picture = client.xid(3);
        client.send_and_pump(
            &mut server,
            &render::create_picture(order, major, picture, pixmap, render::FORMAT_ARGB32, 0, &[]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the cursor picture answered"
        );
        // An ID naming another live resource is refused.
        let request = render_create_cursor(order, major, picture, picture, 0, 0);
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == ERROR_BAD_ID_CHOICE,
            "{order:?} a live picture ID answered {}",
            error.code
        );
        // The picture keeps its pixmap backing after `FreePixmap`.
        client.send_and_pump(&mut server, &core_wire::free_pixmap(order, pixmap));
        ensure!(!client.has_pending(), "{order:?} FreePixmap answered");
        let cursor = client.xid(4);
        client.send_and_pump(
            &mut server,
            &render_create_cursor(order, major, cursor, picture, 1, 1),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} CreateCursor against a retired pixmap answered"
        );
        client.send_and_pump(&mut server, &render::free_picture(order, major, picture));
        ensure!(!client.has_pending(), "{order:?} FreePicture answered");
        // Binding succeeds; unknown IDs do not.
        let mut attributes = plain_attributes();
        attributes.cursor = Some(cursor);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        ensure!(!client.has_pending(), "{order:?} CWCursor answered");
        let bogus = client.xid(99);
        let request = xi2_wire::change_cursor(order, xi_major, window, bogus, 2);
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == ERROR_BAD_CURSOR,
            "{order:?} an unknown XI cursor answered {}",
            error.code
        );
        client.send_and_pump(
            &mut server,
            &xi2_wire::change_cursor(order, xi_major, window, cursor, 2),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} XIChangeCursor answered with output"
        );
        // `CWCursor=None` clears the window binding.
        let mut attributes = plain_attributes();
        attributes.cursor = Some(0);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        ensure!(!client.has_pending(), "{order:?} CWCursor=None answered");
        // A freed cursor ID becomes unusable and then reusable.
        client.send_and_pump(&mut server, &crate::core_fonts::free_cursor(order, cursor));
        ensure!(!client.has_pending(), "{order:?} FreeCursor answered");
        let mut attributes = plain_attributes();
        attributes.cursor = Some(cursor);
        let request = core_wire::change_window_attributes(order, window, &attributes);
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == ERROR_BAD_CURSOR,
            "{order:?} binding a retired cursor answered {}",
            error.code
        );
        let second = client.xid(5);
        depth_32_pixmap(&mut client, &mut server, second, 4, 4)?;
        let second_picture = client.xid(6);
        client.send_and_pump(
            &mut server,
            &render::create_picture(
                order,
                major,
                second_picture,
                second,
                render::FORMAT_ARGB32,
                0,
                &[],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the second picture answered"
        );
        client.send_and_pump(
            &mut server,
            &render_create_cursor(order, major, cursor, second_picture, 0, 0),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} reusing a retired cursor ID answered"
        );
        // Operand and ID errors are classified.
        let live = window;
        let request = render_create_cursor(order, major, live, second_picture, 0, 0);
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == ERROR_BAD_ID_CHOICE,
            "{order:?} a live ID answered {}",
            error.code
        );
        let live = client.xid(71);
        let unknown = client.xid(72);
        let request = render_create_cursor(order, major, live, unknown, 0, 0);
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == error_base + 1,
            "{order:?} an unknown Picture answered {}",
            error.code
        );
        let hotspot = client.xid(73);
        depth_32_pixmap(&mut client, &mut server, hotspot, 4, 4)?;
        let hotspot_picture = client.xid(74);
        client.send_and_pump(
            &mut server,
            &render::create_picture(
                order,
                major,
                hotspot_picture,
                hotspot,
                render::FORMAT_ARGB32,
                0,
                &[],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the hotspot picture answered"
        );
        let live = client.xid(75);
        let request = render_create_cursor(order, major, live, hotspot_picture, 4, 0);
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} an out-of-bounds hotspot answered {}",
            error.code
        );
        let solid = client.xid(76);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(
                order,
                major,
                solid,
                render::Color {
                    red: 0xFFFF,
                    green: 0,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the solid picture answered"
        );
        let live = client.xid(77);
        let request = render_create_cursor(order, major, live, solid, 0, 0);
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} a solid source answered {}",
            error.code
        );
    }
    Ok(())
}

// ------------------------------------------------------------------ TC-324

fn open_glyph_cursor(
    client: &mut Client,
    server: &mut Server,
    font: u32,
    cursor: u32,
) -> Result<(), String> {
    client.send_and_pump(
        server,
        &crate::core_fonts::open_font(client.order, font, b"fixed"),
    );
    ensure!(!client.has_pending(), "OpenFont answered");
    client.send_and_pump(
        server,
        &crate::core_fonts::create_glyph_cursor(client.order, cursor, font, 0, b'X' as u16, 0),
    );
    ensure!(!client.has_pending(), "CreateGlyphCursor answered");
    Ok(())
}

/// TC-324: XFIXES names a live cursor by its exact atom bytes.
pub fn cursor_name__interns_exact_bytes_for_a_live_cursor() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_XFIXES_DAMAGE);
        let (mut client, xfixes_major, _) = with_xfixes(&mut server, order);
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        let cursor = client.xid(1);
        let font = client.xid(2);
        open_glyph_cursor(&mut client, &mut server, font, cursor)?;
        let name = b"fresh-cursor-name";
        let absent = core_wire::parse_intern_atom_reply(
            order,
            &client.roundtrip(&mut server, &core_wire::intern_atom_flag(order, 1, name)),
        );
        ensure!(
            absent == 0,
            "{order:?} the fresh name existed before SetCursorName"
        );
        client.send_and_pump(
            &mut server,
            &xfixes_set_cursor_name(order, xfixes_major, cursor, name),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} SetCursorName answered with output"
        );
        let owned = core_wire::parse_intern_atom_reply(
            order,
            &client.roundtrip(&mut server, &core_wire::intern_atom_flag(order, 1, name)),
        );
        let lookup = core_wire::parse_intern_atom_reply(
            order,
            &client.roundtrip(&mut server, &core_wire::intern_atom_flag(order, 1, name)),
        );
        ensure!(
            owned != 0 && lookup == owned,
            "{order:?} SetCursorName did not create the exact-byte atom ({owned}, {lookup})"
        );
        // An absent cursor creates no atom; so does a wrong-type operand.
        for bad in [client.xid(50), {
            let pixmap = client.xid(51);
            depth_24_pixmap(&mut client, &mut server, pixmap, 4, 4)?;
            pixmap
        }] {
            let fresh = b"rejected-cursor-name";
            let request = xfixes_set_cursor_name(order, xfixes_major, bad, fresh);
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == ERROR_BAD_CURSOR,
                "{order:?} cursor {bad:#X} answered {}",
                error.code
            );
            ensure!(
                core_wire::parse_intern_atom_reply(
                    order,
                    &client.roundtrip(&mut server, &core_wire::intern_atom_flag(order, 1, fresh))
                ) == 0,
                "{order:?} a rejected name interned an atom"
            );
        }
        // A foreign cursor is inaccessible to this connection.
        let mut other = Client::connect(&mut server, order);
        let foreign = other.xid(52);
        let other_font = other.xid(53);
        open_glyph_cursor(&mut other, &mut server, other_font, foreign)?;
        let foreign_name = b"foreign-cursor-name";
        let request = xfixes_set_cursor_name(order, xfixes_major, foreign, foreign_name);
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == ERROR_BAD_CURSOR,
            "{order:?} a foreign cursor answered {}",
            error.code
        );
        ensure!(
            core_wire::parse_intern_atom_reply(
                order,
                &client.roundtrip(
                    &mut server,
                    &core_wire::intern_atom_flag(order, 1, foreign_name)
                )
            ) == 0,
            "{order:?} a rejected foreign name interned an atom"
        );
        // Naming the same live cursor again succeeds.
        client.send_and_pump(
            &mut server,
            &xfixes_set_cursor_name(order, xfixes_major, cursor, name),
        );
        ensure!(!client.has_pending(), "{order:?} the second name answered");
    }
    Ok(())
}

// ------------------------------------------------------------------ TC-325

/// TC-325: the new minors follow selection and version negotiation, and
/// excluded requests stay rejected.
pub fn new_minors__follow_selection_and_negotiation() -> Result<(), String> {
    // Selection and discovery.
    for order in [Order::Le, Order::Be] {
        for (server, expect_render, expect_xfixes) in [
            (
                Server::new(ServerConfig::new(COOKIE)).expect("core profile starts"),
                false,
                false,
            ),
            (server_with_extensions(ENABLED_RENDER), true, false),
            (server_with_extensions(ENABLED_XFIXES_DAMAGE), false, true),
            (
                server_with_extensions(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE),
                true,
                true,
            ),
        ] {
            let mut server = server;
            let mut client = Client::connect(&mut server, order);
            let render_present =
                extension_identity(&mut client, &mut server, order, b"RENDER").is_some();
            let xfixes_present =
                extension_identity(&mut client, &mut server, order, b"XFIXES").is_some();
            ensure!(
                render_present == expect_render && xfixes_present == expect_xfixes,
                "{order:?} discovery was render {render_present}, xfixes {xfixes_present}"
            );
            if !expect_render {
                let error = expect_error(
                    &mut client,
                    &mut server,
                    &bare_extension_request(order, 254, 27, 1),
                );
                ensure!(
                    error.code == ERROR_BAD_REQUEST,
                    "{order:?} an unselected RENDER minor answered {}",
                    error.code
                );
            }
            if !expect_xfixes {
                let error = expect_error(
                    &mut client,
                    &mut server,
                    &bare_extension_request(order, 253, 23, 1),
                );
                ensure!(
                    error.code == ERROR_BAD_REQUEST,
                    "{order:?} an unselected XFIXES minor answered {}",
                    error.code
                );
            }
        }
    }
    // RENDER version gates.
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_RENDER);
        let (mut client, major, _) = with_render(&mut server, order);
        let picture = client.xid(1);
        let pixmap = client.xid(2);
        depth_32_pixmap(&mut client, &mut server, pixmap, 4, 4)?;
        client.send_and_pump(
            &mut server,
            &render::create_picture(order, major, picture, pixmap, render::FORMAT_ARGB32, 0, &[]),
        );
        ensure!(!client.has_pending(), "{order:?} the gate picture answered");
        let gate_cursor = client.xid(3);
        let request = render_create_cursor(order, major, gate_cursor, picture, 0, 0);
        let before_negotiation = expect_error(&mut client, &mut server, &request);
        ensure!(
            before_negotiation.code == ERROR_BAD_REQUEST,
            "{order:?} CreateCursor before negotiation answered {}",
            before_negotiation.code
        );
        let filter_before = expect_error(
            &mut client,
            &mut server,
            &render_set_picture_filter(order, major, picture, b"nearest", &[]),
        );
        ensure!(
            filter_before.code == ERROR_BAD_REQUEST,
            "{order:?} SetPictureFilter before negotiation answered {}",
            filter_before.code
        );
        for (minor, cursor_expected, filter_expected) in [
            (4u32, ERROR_BAD_REQUEST, ERROR_BAD_REQUEST),
            (5, 0, ERROR_BAD_REQUEST),
            (6, 0, 0),
        ] {
            client.roundtrip(&mut server, &render::query_version(order, major, 0, minor));
            let gate_cursor = client.xid(10 + minor as u32);
            let request = render_create_cursor(order, major, gate_cursor, picture, 0, 0);
            if cursor_expected == 0 {
                client.send_and_pump(&mut server, &request);
                ensure!(
                    !client.has_pending(),
                    "{order:?} at {minor} CreateCursor answered with output"
                );
            } else {
                let cursor_error = expect_error(&mut client, &mut server, &request);
                ensure!(
                    cursor_error.code == cursor_expected,
                    "{order:?} at {minor} CreateCursor answered {}",
                    cursor_error.code
                );
            }
            let filter_request = render_set_picture_filter(order, major, picture, b"nearest", &[]);
            if filter_expected == 0 {
                client.send_and_pump(&mut server, &filter_request);
                ensure!(
                    !client.has_pending(),
                    "{order:?} at {minor} SetPictureFilter answered with output"
                );
            } else {
                let filter_error = expect_error(&mut client, &mut server, &filter_request);
                ensure!(
                    filter_error.code == filter_expected,
                    "{order:?} at {minor} SetPictureFilter answered {}",
                    filter_error.code
                );
            }
        }
    }
    // XFIXES version gates and the core glyph cursor path.
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_XFIXES_DAMAGE);
        let (mut client, xfixes_major, _) = with_xfixes(&mut server, order);
        let cursor = client.xid(1);
        let font = client.xid(2);
        open_glyph_cursor(&mut client, &mut server, font, cursor)?;
        let before = expect_error(
            &mut client,
            &mut server,
            &xfixes_set_cursor_name(
                order,
                xfixes_major,
                cursor,
                b"before-negotiation-cursor-name",
            ),
        );
        ensure!(
            before.code == ERROR_BAD_REQUEST,
            "{order:?} SetCursorName before negotiation answered {}",
            before.code
        );
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                1,
                0,
            ),
        );
        let one = expect_error(
            &mut client,
            &mut server,
            &xfixes_set_cursor_name(order, xfixes_major, cursor, b"xfixes-1-0-cursor-name"),
        );
        ensure!(
            one.code == ERROR_BAD_REQUEST,
            "{order:?} SetCursorName at 1.0 answered {}",
            one.code
        );
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(
                order,
                xfixes_major,
                xfixes_damage_wire::XFIXES_MINOR_QUERY_VERSION,
                2,
                0,
            ),
        );
        client.send_and_pump(
            &mut server,
            &xfixes_set_cursor_name(order, xfixes_major, cursor, b"xfixes-2-0-cursor-name"),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} naming a core glyph cursor at 2.0 answered"
        );
    }
    // Excluded minors and the core exclusions stay rejected.
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE);
        let mut client = Client::connect(&mut server, order);
        let render_major = extension_identity(&mut client, &mut server, order, b"RENDER")
            .unwrap()
            .0;
        let xfixes_major = extension_identity(&mut client, &mut server, order, b"XFIXES")
            .unwrap()
            .0;
        let rejected: [(Vec<u8>, u8); 6] = [
            (
                bare_extension_request(order, render_major, 11, 1),
                ERROR_BAD_REQUEST,
            ),
            (
                bare_extension_request(order, render_major, 23, 1),
                ERROR_BAD_REQUEST,
            ),
            (
                bare_extension_request(order, render_major, 29, 1),
                ERROR_BAD_REQUEST,
            ),
            (
                bare_extension_request(order, xfixes_major, 4, 1),
                ERROR_BAD_REQUEST,
            ),
            (
                bare_extension_request(order, xfixes_major, 24, 1),
                ERROR_BAD_REQUEST,
            ),
            (
                Raw::new().u8(88).u8(0).u16(order, 1).done(),
                ERROR_BAD_REQUEST,
            ),
        ];
        for (request, expected) in rejected {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == expected,
                "{order:?} an excluded request answered {}",
                error.code
            );
        }
        // Core bitmap cursors are admitted in every profile (C-215, AC-220).
        let bitmap = client.xid(1);
        depth_one_pixmap(&mut client, &mut server, bitmap, 1, 1)?;
        let cursor = client.xid(2);
        client.send_and_pump(
            &mut server,
            &create_bitmap_cursor(order, cursor, bitmap, 0, (0, 0, 0), (0, 0, 0), 1, 1),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the admitted core CreateCursor answered with an error"
        );
    }
    // A selected set missing one new handler never starts.
    for order in [Order::Le, Order::Be] {
        for missing in [27u8, 30] {
            let mut incomplete = xserver_core::render_extension();
            incomplete.request_minors.retain(|minor| *minor != missing);
            ensure!(
                !incomplete.is_complete(),
                "{order:?} a missing RENDER {missing} handler passed"
            );
            let mut registry = ExtensionRegistry::new();
            registry
                .register(incomplete)
                .map_err(|error| error.to_string())?;
            let mut config = ServerConfig::new(COOKIE);
            config.registry = registry;
            match Server::new(config) {
                Err(ServerError::Registry(RegistryError::IncompleteImplementation { name })) => {
                    ensure!(
                        name == "RENDER",
                        "{order:?} a RENDER set missing only {missing} named {name}"
                    );
                }
                Ok(_) => {
                    return Err(format!(
                        "{order:?} a RENDER set missing only {missing} started service"
                    ));
                }
                Err(error) => {
                    return Err(format!(
                        "{order:?} a RENDER set missing only {missing} answered {error:?}"
                    ));
                }
            }
        }
        let mut xfixes = xserver_core::xfixes_extension();
        xfixes.request_minors.retain(|minor| *minor != 23);
        ensure!(
            !xfixes.is_complete(),
            "{order:?} a missing XFIXES handler passed"
        );
        let mut registry = ExtensionRegistry::new();
        registry
            .register(xfixes)
            .map_err(|error| error.to_string())?;
        registry
            .register(xserver_core::damage_extension())
            .map_err(|error| error.to_string())?;
        let mut config = ServerConfig::new(COOKIE);
        config.registry = registry;
        match Server::new(config) {
            Err(ServerError::Registry(RegistryError::IncompleteImplementation { name })) => {
                ensure!(
                    name == "XFIXES",
                    "{order:?} an XFIXES set missing only 23 named {name}"
                );
            }
            Ok(_) => {
                return Err(format!(
                    "{order:?} an XFIXES set missing only 23 started service"
                ));
            }
            Err(error) => {
                return Err(format!(
                    "{order:?} an XFIXES set missing only 23 answered {error:?}"
                ));
            }
        }
    }
    Ok(())
}

// -------------------------------------------------- core bitmap cursors (C-215)

/// Core `CreateCursor` (93); `mask` 0 names `None` and colors are CARD16.
#[allow(clippy::too_many_arguments)]
fn create_bitmap_cursor(
    order: Order,
    cid: u32,
    source: u32,
    mask: u32,
    fore: (u16, u16, u16),
    back: (u16, u16, u16),
    x: u16,
    y: u16,
) -> Vec<u8> {
    Raw::new()
        .u8(93)
        .u8(0)
        .u16(order, 8)
        .u32(order, cid)
        .u32(order, source)
        .u32(order, mask)
        .u16(order, fore.0)
        .u16(order, fore.1)
        .u16(order, fore.2)
        .u16(order, back.0)
        .u16(order, back.1)
        .u16(order, back.2)
        .u16(order, x)
        .u16(order, y)
        .done()
}

/// One 1x1 depth-1 bitmap plus one 1x1 cursor image (two C-25 retained rows).
const BITMAP_CURSOR_OVERHEAD: usize = 4 + 8;

/// A core-only server whose retained budget leaves room for exactly one
/// admitted 1x1 bitmap cursor beside the root (C-25, C-215).
fn bitmap_cursor_budget_server(root: u16) -> Server {
    let mut registry = ExtensionRegistry::new();
    for descriptor in xserver_core::profile::select(0).expect("core profile is linked") {
        registry
            .register(descriptor)
            .expect("core descriptor is complete");
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.root_width = root;
    config.root_height = root;
    // The root is charged one 32-bit pixel per position (C-25).
    config.limits.max_pixmap_bytes =
        usize::from(root) * usize::from(root) * 4 + BITMAP_CURSOR_OVERHEAD;
    Server::new(config).expect("core profile starts")
}

/// TC-340: core CreateCursor accepts a depth-1 source with an explicit or an
/// omitted mask in the core-only and selected profiles.
pub fn bitmap_cursor__accepts_depth_one_sources_with_either_mask_form() -> Result<(), String> {
    // Every supported selection serves core requests (C-215, AC-220).
    let profiles = [
        0,
        ENABLED_XC_MISC,
        ENABLED_SHAPE,
        ENABLED_RENDER,
        ENABLED_XFIXES_DAMAGE,
        ENABLED_XKB,
        ENABLED_RANDR,
        ENABLED_SHM,
        ENABLED_XI2,
        ENABLED_XTEST,
        ENABLED_RENDER | ENABLED_XFIXES_DAMAGE,
        ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE,
    ];
    for profile in profiles {
        for order in [Order::Le, Order::Be] {
            let mut server = server_with_extensions(profile);
            let mut client = Client::connect(&mut server, order);
            let window = client.xid(1);
            child_window(
                &mut client,
                &mut server,
                window,
                4,
                4,
                core_wire::INPUT_OUTPUT,
                &plain_attributes(),
            )?;
            let bitmap = client.xid(2);
            depth_one_pixmap(&mut client, &mut server, bitmap, 1, 1)?;
            // The source may also be its own mask, with the hotspot on the far
            // edge of the extent.
            let explicit = client.xid(3);
            client.send_and_pump(
                &mut server,
                &create_bitmap_cursor(order, explicit, bitmap, bitmap, (0, 0, 0), (0, 0, 0), 1, 1),
            );
            ensure!(
                !client.has_pending(),
                "{order:?} profile {profile} rejected an explicit-mask cursor"
            );
            // A different color pair changes nothing the server stores.
            let omitted = client.xid(4);
            client.send_and_pump(
                &mut server,
                &create_bitmap_cursor(
                    order,
                    omitted,
                    bitmap,
                    0,
                    (0xFFFF, 0, 0),
                    (0, 0xFFFF, 0xFFFF),
                    1,
                    1,
                ),
            );
            ensure!(
                !client.has_pending(),
                "{order:?} profile {profile} rejected an omitted-mask cursor"
            );
            for cursor in [explicit, omitted] {
                let mut attributes = plain_attributes();
                attributes.cursor = Some(cursor);
                client.send_and_pump(
                    &mut server,
                    &core_wire::change_window_attributes(order, window, &attributes),
                );
                ensure!(
                    !client.has_pending(),
                    "{order:?} profile {profile} rejected a bitmap CWCursor bind"
                );
            }
        }
    }
    Ok(())
}

/// TC-341: operand errors keep their X11 classes and the connection usable,
/// and an exhausted retained budget recovers once capacity is released.
pub fn bitmap_cursor__rejects_bad_operands_and_recovers_the_budget() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(0);
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        child_window(
            &mut client,
            &mut server,
            window,
            4,
            4,
            core_wire::INPUT_OUTPUT,
            &plain_attributes(),
        )?;
        let source = client.xid(2);
        depth_one_pixmap(&mut client, &mut server, source, 1, 1)?;
        let wide = client.xid(3);
        depth_one_pixmap(&mut client, &mut server, wide, 2, 1)?;
        let deep = client.xid(4);
        depth_32_pixmap(&mut client, &mut server, deep, 1, 1)?;
        let retired = client.xid(5);
        depth_one_pixmap(&mut client, &mut server, retired, 1, 1)?;
        client.send_and_pump(&mut server, &core_wire::free_pixmap(order, retired));
        ensure!(!client.has_pending(), "{order:?} FreePixmap answered");
        let missing = client.xid(60);

        // One past either extent is BadMatch, matched to core 93 and sequence.
        for (index, (mask, x, y)) in [(0, 2, 0), (source, 0, 2)].into_iter().enumerate() {
            let cid = client.xid(6 + index as u32);
            let request =
                create_bitmap_cursor(order, cid, source, mask, (0, 0, 0), (0, 0, 0), x, y);
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == ERROR_BAD_MATCH && error.major == 93 && error.minor == 0,
                "{order:?} hotspot ({x},{y}) answered {} at {}/{}",
                error.code,
                error.major,
                error.minor
            );
            // A rejected create leaves the candidate ID and the source usable.
            client.send_and_pump(
                &mut server,
                &create_bitmap_cursor(order, cid, source, 0, (0, 0, 0), (0, 0, 0), 1, 1),
            );
            ensure!(
                !client.has_pending(),
                "{order:?} a corrected hotspot did not reuse its ID"
            );
        }

        // Depth and mask size are BadMatch; missing, retired or wrong-type
        // operands are BadPixmap.
        let rejected: [(u32, u32, u32, u8); 5] = [
            (client.xid(8), deep, 0, ERROR_BAD_MATCH),
            (client.xid(9), source, deep, ERROR_BAD_MATCH),
            (client.xid(10), source, wide, ERROR_BAD_MATCH),
            (client.xid(11), missing, 0, ERROR_BAD_PIXMAP),
            (client.xid(12), retired, 0, ERROR_BAD_PIXMAP),
        ];
        for (cid, source_id, mask, expected) in rejected {
            let request =
                create_bitmap_cursor(order, cid, source_id, mask, (0, 0, 0), (0, 0, 0), 0, 0);
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == expected && error.major == 93 && error.minor == 0,
                "{order:?} operand ({source_id}, {mask}) answered {} not {expected}",
                error.code
            );
            ensure!(
                !client.has_pending(),
                "{order:?} a rejected create emitted an event or damage"
            );
        }
        let window_source =
            create_bitmap_cursor(order, client.xid(13), window, 0, (0, 0, 0), (0, 0, 0), 0, 0);
        let error = expect_error(&mut client, &mut server, &window_source);
        ensure!(
            error.code == ERROR_BAD_PIXMAP,
            "{order:?} a window used as a source answered {}",
            error.code
        );

        // An occupied or unowned new ID is BadIDChoice.
        for cid in [source, client.root] {
            let request = create_bitmap_cursor(order, cid, source, 0, (0, 0, 0), (0, 0, 0), 0, 0);
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == ERROR_BAD_ID_CHOICE,
                "{order:?} new ID {cid:#x} answered {}",
                error.code
            );
        }

        // The earlier accepted cursors still bind after every rejection.
        let mut attributes = plain_attributes();
        attributes.cursor = Some(client.xid(6));
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} a rejection changed the accepted cursor state"
        );
    }

    // Budget pressure: one admitted 1x1 cursor fits; the next is BadAlloc
    // until the first image is released (C-25, C-215).
    for order in [Order::Le, Order::Be] {
        let mut server = bitmap_cursor_budget_server(8);
        let mut client = Client::connect(&mut server, order);
        let source = client.xid(1);
        depth_one_pixmap(&mut client, &mut server, source, 1, 1)?;
        let first = client.xid(2);
        client.send_and_pump(
            &mut server,
            &create_bitmap_cursor(order, first, source, 0, (0, 0, 0), (0, 0, 0), 1, 1),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the budget-fitting cursor answered"
        );
        let second = client.xid(3);
        let request = create_bitmap_cursor(order, second, source, 0, (0, 0, 0), (0, 0, 0), 1, 1);
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == ERROR_ALLOC && error.major == 93,
            "{order:?} a full budget answered {}",
            error.code
        );
        client.send_and_pump(&mut server, &crate::core_fonts::free_cursor(order, first));
        ensure!(!client.has_pending(), "{order:?} FreeCursor answered");
        client.send_and_pump(
            &mut server,
            &create_bitmap_cursor(order, second, source, 0, (0, 0, 0), (0, 0, 0), 1, 1),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the retried cursor answered after capacity returned"
        );
    }
    Ok(())
}
