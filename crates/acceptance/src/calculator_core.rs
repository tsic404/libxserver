//! Calculator core requests: `XYBitmap` uploads, the bounded tile and line
//! pair GC forms, `PolyRectangle` outlines and the shipped Symbol face
//! (C-190–C-197; AC-197–AC-202, TC-308–TC-314).
//!
//! Requests and replies are assembled and inspected independently in
//! `core_wire`/`core_fonts`; the pinned face values come from
//! `font-adobe-75dpi 1.0.4/symb12.bdf`, never from the server's own tables.

use xserver_core::Server;

use crate::core_fonts;
use crate::core_wire::{self, WindowAttributes, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{self, Client};
use crate::shape_wire::rect;
use crate::wirebytes::{Order, Raw};
use crate::xfixes_damage_wire as damage_wire;
use crate::xfixes_region::{self as fx, attach, commit};

const ERROR_BAD_DRAWABLE: u8 = 9;
const ERROR_BAD_GCONTEXT: u8 = 13;
const ERROR_BAD_LENGTH: u8 = 16;
const ERROR_BAD_MATCH: u8 = 8;
const ERROR_BAD_PIXMAP: u8 = 4;
const ERROR_BAD_REQUEST: u8 = 1;
const ERROR_BAD_VALUE: u8 = 2;
const ERROR_IMPLEMENTATION: u8 = 17;
const ERROR_NAME: u8 = 15;
const ERROR_FONT: u8 = 7;

const GC_FUNCTION: u32 = 1 << 0;
const GC_PLANE_MASK: u32 = 1 << 1;
const GC_FOREGROUND: u32 = 1 << 2;
const GC_BACKGROUND: u32 = 1 << 3;
const GC_LINE_WIDTH: u32 = 1 << 4;
const GC_CAP_STYLE: u32 = 1 << 6;
const GC_FILL_STYLE: u32 = 1 << 8;
const GC_TILE: u32 = 1 << 10;
const GC_FONT: u32 = 1 << 14;
const GC_GRAPHICS_EXPOSURES: u32 = 1 << 16;

const GX_COPY: u32 = 3;
const GX_XOR: u32 = 6;
const CAP_PROJECTING: u32 = 3;

fn create_pixmap(
    client: &mut Client,
    server: &mut Server,
    depth: u8,
    id: u32,
    width: u16,
    height: u16,
) -> Result<(), String> {
    let order = client.order;
    fx::commit(
        client,
        server,
        &core_wire::create_pixmap(order, depth, id, client.root, width, height),
    )
}

fn create_gc(
    client: &mut Client,
    server: &mut Server,
    gc: u32,
    drawable: u32,
    mask: u32,
    values: &[u32],
) -> Result<(), String> {
    let order = client.order;
    fx::commit(
        client,
        server,
        &core_wire::create_gc(order, gc, drawable, mask, values),
    )
}

fn fill(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    gc: u32,
    rectangles: &[(i16, i16, u16, u16)],
) -> Result<(), String> {
    let order = client.order;
    fx::commit(
        client,
        server,
        &core_wire::poly_fill_rectangles(order, drawable, gc, rectangles),
    )
}

fn create_window(
    client: &mut Client,
    server: &mut Server,
    window: u32,
    width: u16,
    height: u16,
) -> Result<(), String> {
    let order = client.order;
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(0);
    fx::commit(
        client,
        server,
        &core_wire::create_window(
            order,
            window,
            client.root,
            0,
            0,
            width,
            height,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    )?;
    let order = client.order;
    fx::commit(client, server, &core_wire::map_window(order, window))
}

/// One `ZPixmap` read-back of a rectangle, rows in order.
fn read_block(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> Result<Vec<u32>, String> {
    let order = client.order;
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, drawable, x, y, width, height, 0xFFFF_FFFF),
    );
    ensure!(
        reply[0] == 1,
        "GetImage failed with code {} bad {:#x} major {}",
        reply[1],
        order.u32(&reply[4..8]),
        reply[10]
    );
    let image = core_wire::parse_image(order, &reply);
    ensure!(
        image.data.len() >= usize::from(width) * usize::from(height) * 4,
        "short image payload"
    );
    Ok(image
        .data
        .chunks_exact(4)
        .map(|pixel| u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]))
        .collect())
}

fn read_pixel(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    x: u16,
    y: u16,
) -> Result<u32, String> {
    Ok(read_block(client, server, drawable, x as i16, y as i16, 1, 1)?[0])
}

fn read_bitmap(
    client: &mut Client,
    server: &mut Server,
    pixmap: u32,
    width: u16,
    height: u16,
) -> Result<Vec<u8>, String> {
    let order = client.order;
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 0, pixmap, 0, 0, width, height, 0xFFFF_FFFF),
    );
    ensure!(reply[0] == 1, "bitmap read-back failed");
    let image = core_wire::parse_image(order, &reply);
    ensure!(image.depth == 1, "bitmap read depth {}", image.depth);
    Ok(image.data)
}

fn xybitmap(
    order: Order,
    drawable: u32,
    gc: u32,
    width: u16,
    height: u16,
    dst: (i16, i16),
    data: &[u8],
) -> Vec<u8> {
    core_wire::put_image(
        order, 0, drawable, gc, width, height, dst.0, dst.1, 0, 1, data,
    )
}

fn poly_rectangle(
    order: Order,
    drawable: u32,
    gc: u32,
    rectangles: &[(i16, i16, u16, u16)],
) -> Vec<u8> {
    let units = (12 + 8 * rectangles.len()) / 4;
    let mut raw = Raw::new()
        .u8(67)
        .u8(0)
        .u16(order, units as u16)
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

fn damage_events(server: &mut Server, client: &mut Client) -> Vec<damage_wire::DamageEvent> {
    let base = server
        .registry()
        .find_name(b"DAMAGE")
        .and_then(|extension| extension.event_base)
        .expect("DAMAGE event base");
    let order = client.order;
    let mut events = Vec::new();
    while client.has_pending() {
        let bytes = client.event();
        if bytes[0] == 0 {
            continue;
        }
        if bytes[0] == base {
            events.push(damage_wire::parse_damage_event(order, &bytes));
        }
    }
    events
}

/// Send one request that has no reply and surface its error immediately.
fn send_checked(client: &mut Client, server: &mut Server, request: &[u8]) -> Result<(), String> {
    fx::commit(client, server, request)
}

fn error_code(client: &mut Client, server: &mut Server, request: &[u8]) -> u8 {
    let order = client.order;
    // The sync reply is queued before the target can answer, so the target's
    // error (if any) is the packet that follows it.
    client.send(&core_wire::get_geometry(order, client.root));
    client.send(request);
    session::pump(server);
    let reply = client.packet();
    assert_eq!(reply[0], 1, "sync reply expected before the target");
    if client.has_pending() {
        let packet = client.packet();
        if packet[0] == 0 {
            return packet[1];
        }
    }
    0
}

/// TC-308: `XYBitmap` maps one bit plane to both admitted pixmap depths, and
/// row padding is ignored (AC-197, C-190, C-191).
pub fn xybitmap_uploads__map_bits_to_both_destinations() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);

        // The 2x2 tile form into a depth-24 pixmap: 1 -> foreground,
        // 0 -> background, padding bytes are not image data.
        let tile = client.xid(0x400);
        create_pixmap(&mut client, &mut server, 24, tile, 4, 4)?;
        let gc = client.xid(0x401);
        create_gc(
            &mut client,
            &mut server,
            gc,
            tile,
            GC_FOREGROUND_AND_BACKGROUND,
            &[0x0011_2233, 0x0044_5566],
        )?;
        let data = [
            0b0000_0010u8,
            0xAA,
            0xAA,
            0xAA,
            0b0000_0001,
            0xBB,
            0xBB,
            0xBB,
        ];
        client.send_and_pump(&mut server, &xybitmap(order, tile, gc, 2, 2, (1, 1), &data));
        ensure!(
            read_block(&mut client, &mut server, tile, 1, 1, 2, 2)?
                == vec![0x0044_5566, 0x0011_2233, 0x0011_2233, 0x0044_5566],
            "{order:?} 2x2 tile did not map bits to both source colors"
        );
        ensure!(
            read_pixel(&mut client, &mut server, tile, 0, 0)? == 0
                && read_pixel(&mut client, &mut server, tile, 3, 3)? == 0,
            "{order:?} the tile upload wrote outside its rectangle"
        );

        // The 28x48 icon form into a depth-1 pixmap, with nonzero row padding.
        let icon = client.xid(0x402);
        create_pixmap(&mut client, &mut server, 1, icon, 28, 48)?;
        let bgc = client.xid(0x403);
        create_gc(
            &mut client,
            &mut server,
            bgc,
            icon,
            GC_FOREGROUND | GC_BACKGROUND,
            &[1, 0],
        )?;
        let mut icon_data = vec![0u8; 4 * 48];
        for y in 0..48usize {
            for x in 0..28usize {
                if (x + 3 * y) % 7 == 0 {
                    icon_data[y * 4 + x / 8] |= 1 << (x % 8);
                }
            }
            icon_data[y * 4 + 3] |= 0xF0;
        }
        client.send_and_pump(
            &mut server,
            &xybitmap(order, icon, bgc, 28, 48, (0, 0), &icon_data),
        );
        let bits = read_bitmap(&mut client, &mut server, icon, 28, 48)?;
        for y in 0..48u16 {
            for x in 0..28u16 {
                let expected = (x as usize + 3 * y as usize) % 7 == 0;
                ensure!(
                    core_wire::bitmap_bit(&bits, 28, x, y) == expected,
                    "{order:?} icon bit ({x},{y}) is wrong"
                );
            }
        }
    }
    Ok(())
}

const GC_FOREGROUND_AND_BACKGROUND: u32 = GC_FOREGROUND | GC_BACKGROUND;

/// TC-309: the destination clip, raster function and plane mask bound an
/// `XYBitmap` write, and a fully clipped repeat changes nothing (AC-197).
pub fn xybitmap_writes__clip_under_function_and_mask() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = fx::pair_server();
        let pair = attach(&mut server, order);
        let xfixes_major = pair.xfixes_major;
        let damage_major = pair.damage_major;
        let mut client = pair.client;
        client.roundtrip(
            &mut server,
            &damage_wire::query_version(order, xfixes_major, 0, 2, 0),
        );
        client.roundtrip(
            &mut server,
            &damage_wire::damage_query_version(order, damage_major, 1, 1),
        );

        let pixmap = client.xid(0x410);
        create_pixmap(&mut client, &mut server, 24, pixmap, 48, 4)?;
        let base_gc = client.xid(0x415);
        create_gc(
            &mut client,
            &mut server,
            base_gc,
            pixmap,
            GC_FOREGROUND | GC_BACKGROUND,
            &[0x0000_AA55, 0],
        )?;
        fill(&mut client, &mut server, pixmap, base_gc, &[(0, 0, 48, 4)])?;
        let gc = client.xid(0x411);
        create_gc(
            &mut client,
            &mut server,
            gc,
            pixmap,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND | GC_BACKGROUND,
            &[GX_XOR, 0x00FF_00, 0x0000_F000, 0x0000_0F00],
        )?;
        let base = 0x0000_AA55u32;
        // A GC clip of x in 4..12, y in 0..2.
        let region = client.xid(0x412);
        commit(
            &mut client,
            &mut server,
            &damage_wire::create_region(order, xfixes_major, region, &[rect(0, 0, 8, 2)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &damage_wire::set_gc_clip_region(order, xfixes_major, gc, region, 4, 0),
        )?;
        let monitor = client.xid(0x414);
        commit(
            &mut client,
            &mut server,
            &damage_wire::damage_create(order, damage_major, monitor, pixmap, 0),
        )?;
        let _ = damage_events(&mut server, &mut client);
        commit(
            &mut client,
            &mut server,
            &damage_wire::damage_subtract(order, damage_major, monitor, 0, 0),
        )?;
        // 40 bits per row (> one 32-bit scanline unit), drawn from x = -8.
        let mut data = vec![0u8; 8 * 4];
        for y in 0..4usize {
            for x in 0..40usize {
                if (x + 5 * y) % 6 == 0 {
                    data[y * 8 + x / 8] |= 1 << (x % 8);
                }
            }
        }
        client.send_and_pump(
            &mut server,
            &xybitmap(order, pixmap, gc, 40, 4, (-8, 0), &data),
        );
        let after = read_block(&mut client, &mut server, pixmap, 0, 0, 48, 4)?;
        let plane = 0x00FF_00u32;
        for y in 0..4usize {
            for x in 0..48usize {
                let in_clip = (4..12).contains(&x) && y < 2;
                let source_x = x as i32 + 8;
                let expected = if in_clip {
                    let source = if source_x < 40 && (source_x as usize + 5 * y) % 6 == 0 {
                        0x0000_F000
                    } else {
                        0x0000_0F00
                    };
                    ((source ^ base) & plane) | (base & !plane)
                } else {
                    base
                };
                ensure!(
                    after[y * 48 + x] == expected,
                    "{order:?} pixel ({x},{y}) = {:#x}, expected {expected:#x}",
                    after[y * 48 + x]
                );
            }
        }
        let events = damage_events(&mut server, &mut client);
        ensure!(
            !events.is_empty(),
            "{order:?} the committed upload produced no DAMAGE"
        );
        let area = events[0].area;
        ensure!(
            area.x == 4 && area.y == 0 && area.width <= 8 && area.height <= 2,
            "{order:?} DAMAGE area {:?} exceeds the clipped write",
            (area.x, area.y, area.width, area.height)
        );
        // Repair, then repeat with a clip that excludes the image.
        commit(
            &mut client,
            &mut server,
            &damage_wire::damage_subtract(order, damage_major, monitor, 0, 0),
        )?;
        let before = read_block(&mut client, &mut server, pixmap, 0, 0, 48, 4)?;
        client.send_and_pump(
            &mut server,
            &xybitmap(order, pixmap, gc, 40, 4, (20, 3), &data),
        );
        let after = read_block(&mut client, &mut server, pixmap, 0, 0, 48, 4)?;
        ensure!(
            before == after,
            "{order:?} a fully clipped repeat changed pixels"
        );
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} a fully clipped repeat produced DAMAGE"
        );
    }
    Ok(())
}

/// TC-310: malformed or out-of-subset `XYBitmap` uploads report the frozen
/// error and leave the pixmap unchanged (AC-198).
pub fn rejected_xybitmap_uploads__leave_the_pixmap_intact() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let pixmap = client.xid(0x420);
        create_pixmap(&mut client, &mut server, 24, pixmap, 8, 4)?;
        let gc = client.xid(0x421);
        create_gc(
            &mut client,
            &mut server,
            gc,
            pixmap,
            GC_FOREGROUND | GC_BACKGROUND,
            &[0x0000_00FF, 0x0000_0000],
        )?;
        fill(&mut client, &mut server, pixmap, gc, &[(0, 0, 8, 4)])?;

        let good = xybitmap(
            order,
            pixmap,
            gc,
            4,
            2,
            (1, 1),
            &[0x0F, 0, 0, 0, 0xF0, 0, 0, 0],
        );
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &xybitmap(order, pixmap, gc, 4, 2, (1, 1), &[0x0F, 0, 0, 0]),
            ) == ERROR_BAD_LENGTH,
            "{order:?} a short payload is not BadLength"
        );
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &xybitmap(
                    order,
                    pixmap,
                    gc,
                    4,
                    2,
                    (1, 1),
                    &[0x0F, 0, 0, 0, 0xF0, 0, 0, 0, 0]
                ),
            ) == ERROR_BAD_LENGTH,
            "{order:?} a long payload is not BadLength"
        );
        for (name, request, code) in [
            (
                "source depth",
                core_wire::put_image(order, 0, pixmap, gc, 4, 2, 1, 1, 0, 2, &[0u8; 8]),
                ERROR_BAD_MATCH,
            ),
            (
                "left pad below the pad",
                core_wire::put_image(order, 0, pixmap, gc, 4, 2, 1, 1, 3, 1, &[0u8; 8]),
                ERROR_IMPLEMENTATION,
            ),
            (
                "left pad at the pad",
                core_wire::put_image(order, 0, pixmap, gc, 4, 2, 1, 1, 32, 1, &[0u8; 8]),
                ERROR_BAD_MATCH,
            ),
            (
                "missing drawable",
                xybitmap(order, client.xid(0x4FF), gc, 4, 2, (0, 0), &[0u8; 8]),
                ERROR_BAD_DRAWABLE,
            ),
            (
                "missing GC",
                xybitmap(order, pixmap, client.xid(0x4FE), 4, 2, (0, 0), &[0u8; 8]),
                ERROR_BAD_GCONTEXT,
            ),
            (
                "window destination",
                xybitmap(order, client.root, gc, 4, 2, (0, 0), &[0u8; 8]),
                ERROR_IMPLEMENTATION,
            ),
        ] {
            let actual = error_code(&mut client, &mut server, &request);
            ensure!(
                actual == code,
                "{order:?} {name} reported {actual} instead of {code}"
            );
        }
        for depth in [4u8, 8, 32] {
            let other = client.xid(0x430 + u32::from(depth));
            create_pixmap(&mut client, &mut server, depth, other, 8, 4)?;
            let other_gc = client.xid(0x440 + u32::from(depth));
            create_gc(&mut client, &mut server, other_gc, other, 0, &[])?;
            ensure!(
                error_code(
                    &mut client,
                    &mut server,
                    &xybitmap(order, other, other_gc, 4, 2, (0, 0), &[0u8; 8])
                ) == ERROR_IMPLEMENTATION,
                "{order:?} depth {depth} accepted an XYBitmap upload"
            );
        }
        // The admitted upload still runs on the same connection, and the
        // rejected requests left the background intact.
        let before = read_block(&mut client, &mut server, pixmap, 0, 0, 8, 4)?;
        ensure!(
            before.iter().all(|pixel| *pixel == 0x0000_00FF),
            "{order:?} a rejected upload wrote pixels: {before:?}"
        );
        client.send_and_pump(&mut server, &good);
        let after = read_block(&mut client, &mut server, pixmap, 0, 0, 8, 4)?;
        ensure!(
            after[1 * 8 + 1..=1 * 8 + 4] == [0x0000_00FF; 4]
                && after[2 * 8 + 1..=2 * 8 + 4] == [0; 4],
            "{order:?} the admitted retry after rejections is wrong: {after:?}"
        );
        // The existing planar and packed uploads still behave.
        let planar = client.xid(0x4A0);
        create_pixmap(&mut client, &mut server, 1, planar, 4, 2)?;
        let planar_gc = client.xid(0x4A1);
        create_gc(
            &mut client,
            &mut server,
            planar_gc,
            planar,
            GC_FOREGROUND | GC_BACKGROUND,
            &[1, 0],
        )?;
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(
                order,
                1,
                planar,
                planar_gc,
                4,
                2,
                0,
                0,
                0,
                1,
                &[0xA5, 0, 0, 0, 0x3C, 0, 0, 0],
            ),
        );
        let bits = read_bitmap(&mut client, &mut server, planar, 4, 2)?;
        ensure!(
            core_wire::bitmap_bit(&bits, 4, 0, 0)
                && !core_wire::bitmap_bit(&bits, 4, 1, 0)
                && core_wire::bitmap_bit(&bits, 4, 2, 1),
            "{order:?} the XYPixmap form regressed"
        );
        // A second plane is outside the single-plane subset.
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &core_wire::put_image(order, 1, planar, planar_gc, 4, 2, 0, 0, 0, 1, &[0xFF; 16]),
            ) == ERROR_BAD_LENGTH,
            "{order:?} a two-plane XYPixmap upload was accepted"
        );
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(
                order,
                2,
                pixmap,
                gc,
                1,
                1,
                0,
                0,
                0,
                24,
                &[0x11, 0x22, 0x33, 0x00],
            ),
        );
        ensure!(
            read_pixel(&mut client, &mut server, pixmap, 0, 0)? == 0x0033_2211,
            "{order:?} the ZPixmap form regressed"
        );

        // A frame above the advertised cap is rejected before any write; the
        // connection is not reused afterwards.
        let mut oversized = vec![0u8; 4097 * 4];
        oversized[0] = 72;
        oversized[1] = 0;
        oversized[2..4].copy_from_slice(&order.put_u16(4097));
        ensure!(
            error_code(&mut client, &mut server, &oversized) == ERROR_BAD_LENGTH,
            "{order:?} a frame above the cap is not BadLength"
        );
    }
    Ok(())
}

/// TC-311: the admitted tile and line-pair GC forms work with `CopyArea`,
/// `PolyText8` and expose the tile refusal to fills (AC-199).
pub fn admitted_gc_forms__work_with_existing_operations() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(0x450);
        create_window(&mut client, &mut server, window, 40, 20)?;
        let tile = client.xid(0x451);
        create_pixmap(&mut client, &mut server, 24, tile, 2, 2)?;
        let tile_gc_for_tile = client.xid(0x452);
        create_gc(
            &mut client,
            &mut server,
            tile_gc_for_tile,
            tile,
            GC_FOREGROUND,
            &[0x00AA_00AA],
        )?;
        fill(
            &mut client,
            &mut server,
            tile,
            tile_gc_for_tile,
            &[(0, 0, 2, 2)],
        )?;

        let font = client.xid(0x453);
        send_checked(
            &mut client,
            &mut server,
            &core_fonts::open_font(order, font, b"fixed"),
        )?;
        let tile_gc = client.xid(0x454);
        create_gc(
            &mut client,
            &mut server,
            tile_gc,
            window,
            GC_TILE | GC_FILL_STYLE | GC_FONT | GC_BACKGROUND | GC_GRAPHICS_EXPOSURES,
            &[0x00FF_FFFF, 1, tile, font, 0],
        )?;
        let tile_exposure_gc = client.xid(0x45D);
        create_gc(
            &mut client,
            &mut server,
            tile_exposure_gc,
            window,
            GC_TILE | GC_FILL_STYLE | GC_FONT | GC_BACKGROUND | GC_GRAPHICS_EXPOSURES,
            &[0x00FF_FFFF, 1, tile, font, 1],
        )?;
        let line_gc = client.xid(0x455);
        create_gc(
            &mut client,
            &mut server,
            line_gc,
            window,
            GC_LINE_WIDTH | GC_CAP_STYLE | GC_FONT | GC_FOREGROUND | GC_BACKGROUND | GC_FILL_STYLE,
            &[0x0000_00FF, 0, 2, CAP_PROJECTING, 0, font],
        )?;
        let plain_gc = client.xid(0x456);
        create_gc(
            &mut client,
            &mut server,
            plain_gc,
            window,
            GC_FONT | GC_FOREGROUND | GC_BACKGROUND | GC_FILL_STYLE,
            &[0x0000_00FF, 0, 0, font],
        )?;
        let clear_gc = client.xid(0x459);
        create_gc(
            &mut client,
            &mut server,
            clear_gc,
            window,
            GC_FOREGROUND | GC_BACKGROUND,
            &[0, 0],
        )?;

        // CopyArea uses the drawable source even with a bound tile.
        let source = client.xid(0x457);
        create_pixmap(&mut client, &mut server, 24, source, 8, 4)?;
        let source_gc = client.xid(0x458);
        create_gc(
            &mut client,
            &mut server,
            source_gc,
            source,
            GC_FOREGROUND,
            &[0x0000_00CC],
        )?;
        fill(&mut client, &mut server, source, source_gc, &[(2, 1, 3, 2)])?;
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, source, window, tile_gc, 2, 1, 10, 5, 3, 2),
        )?;
        let copied = read_block(&mut client, &mut server, window, 10, 5, 3, 2)?;
        ensure!(
            copied.iter().all(|pixel| *pixel == 0x0000_00CC),
            "{order:?} CopyArea with the tile GC copied {copied:?}"
        );

        // The tile binding outlives the pixmap XID, and a later create with
        // the reused XID resolves the live pixmap instead.
        client.send_and_pump(&mut server, &core_wire::free_pixmap(order, tile));
        create_pixmap(&mut client, &mut server, 24, tile, 2, 2)?;
        fill(
            &mut client,
            &mut server,
            window,
            clear_gc,
            &[(0, 0, 40, 20)],
        )?;

        // A fill that would paint with the explicit tile is refused.
        let before = read_block(&mut client, &mut server, window, 0, 0, 40, 20)?;
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &core_wire::poly_fill_rectangles(order, window, tile_gc, &[(0, 0, 5, 5)]),
            ) == ERROR_IMPLEMENTATION,
            "{order:?} a tiled fill was not refused"
        );
        ensure!(
            before == read_block(&mut client, &mut server, window, 0, 0, 40, 20)?,
            "{order:?} the refused tiled fill wrote pixels"
        );

        // PolyText8 under the solid line GC matches ordinary line defaults.
        let items = core_fonts::text_item(b"Wg", 0);
        send_checked(
            &mut client,
            &mut server,
            &core_fonts::poly_text8(order, window, line_gc, 2, 14, &items),
        )?;
        let line_text = read_block(&mut client, &mut server, window, 0, 0, 20, 18)?;
        ensure!(
            line_text.iter().any(|pixel| *pixel == 0x0000_00FF),
            "{order:?} the line-pair PolyText8 painted no ink"
        );
        ensure!(
            line_text.iter().any(|pixel| *pixel == 0),
            "{order:?} the line-pair PolyText8 covered its background"
        );
        fill(
            &mut client,
            &mut server,
            window,
            clear_gc,
            &[(0, 0, 40, 20)],
        )?;
        send_checked(
            &mut client,
            &mut server,
            &core_fonts::poly_text8(order, window, plain_gc, 2, 14, &items),
        )?;
        let plain_text = read_block(&mut client, &mut server, window, 0, 0, 20, 18)?;
        ensure!(
            line_text == plain_text,
            "{order:?} the line pair changed PolyText8 ink"
        );

        // C-147/C-148: the copy raster reports a hole and a clean copy.
        let copy_source = client.xid(0x45A);
        create_pixmap(&mut client, &mut server, 24, copy_source, 16, 2)?;
        let copy_destination = client.xid(0x45B);
        create_pixmap(&mut client, &mut server, 24, copy_destination, 8, 2)?;
        let copy_gc = client.xid(0x45C);
        create_gc(
            &mut client,
            &mut server,
            copy_gc,
            copy_source,
            GC_GRAPHICS_EXPOSURES,
            &[1],
        )?;
        // Source x=12 leaves four columns unavailable.
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(
                order,
                copy_source,
                copy_destination,
                copy_gc,
                12,
                0,
                0,
                0,
                8,
                2,
            ),
        )?;
        let event = client.event();
        let exposure = core_wire::parse_graphics_exposure(order, &event);
        ensure!(
            exposure.drawable == copy_destination
                && exposure.major == 62
                && exposure.minor == 0
                && exposure.x == 4
                && exposure.y == 0
                && exposure.width == 4
                && exposure.height == 2,
            "{order:?} copy hole exposure is {exposure:?}"
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(
                order,
                copy_source,
                copy_destination,
                copy_gc,
                0,
                0,
                0,
                0,
                8,
                2,
            ),
        )?;
        let event = client.event();
        let (_, drawable, major) = core_wire::parse_no_exposure(order, &event);
        ensure!(
            drawable == copy_destination && major == 62,
            "{order:?} clean copy exposure names {drawable:#x}/{major}"
        );

        // C-147: an explicit tile GC still reports copy holes and clean
        // copies; a fill-only exposure check would miss a missing event here.
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(
                order,
                copy_source,
                copy_destination,
                tile_exposure_gc,
                12,
                0,
                0,
                0,
                8,
                2,
            ),
        )?;
        let event = client.event();
        let exposure = core_wire::parse_graphics_exposure(order, &event);
        ensure!(
            exposure.drawable == copy_destination
                && exposure.major == 62
                && exposure.minor == 0
                && exposure.x == 4
                && exposure.y == 0
                && exposure.width == 4
                && exposure.height == 2,
            "{order:?} tile-GC copy hole exposure is {exposure:?}"
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(
                order,
                copy_source,
                copy_destination,
                tile_exposure_gc,
                0,
                0,
                0,
                0,
                8,
                2,
            ),
        )?;
        let event = client.event();
        let (_, drawable, major) = core_wire::parse_no_exposure(order, &event);
        ensure!(
            drawable == copy_destination && major == 62,
            "{order:?} tile-GC clean copy exposure names {drawable:#x}/{major}"
        );
    }
    Ok(())
}

/// TC-312: rejected GC forms claim nothing and change nothing; `ChangeGC`
/// adds no line or tile writes (AC-200).
pub fn rejected_gc_forms__cannot_create_or_change_a_gc() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(0x460);
        create_window(&mut client, &mut server, window, 20, 20)?;
        let depth24_pixmap = client.xid(0x461);
        create_pixmap(&mut client, &mut server, 24, depth24_pixmap, 4, 4)?;
        let depth1_pixmap = client.xid(0x462);
        create_pixmap(&mut client, &mut server, 1, depth1_pixmap, 4, 4)?;
        let big = client.xid(0x463);
        create_pixmap(&mut client, &mut server, 24, big, 4, 4)?;

        let rejected = client.xid(0x464);
        for (name, mask, values, code) in [
            (
                "retired tile",
                GC_TILE | GC_FILL_STYLE,
                vec![1, client.xid(0x4EE)],
                ERROR_BAD_PIXMAP,
            ),
            (
                "window tile",
                GC_TILE | GC_FILL_STYLE,
                vec![1, window],
                ERROR_BAD_PIXMAP,
            ),
            (
                "wrong-depth tile",
                GC_TILE | GC_FILL_STYLE,
                vec![1, depth1_pixmap],
                ERROR_BAD_MATCH,
            ),
            (
                "wrong-size tile",
                GC_TILE | GC_FILL_STYLE,
                vec![1, big],
                ERROR_IMPLEMENTATION,
            ),
            (
                "tile without Tiled",
                GC_TILE,
                vec![depth24_pixmap],
                ERROR_IMPLEMENTATION,
            ),
            (
                "undefined cap",
                GC_LINE_WIDTH | GC_CAP_STYLE,
                vec![2, 4],
                ERROR_BAD_VALUE,
            ),
            (
                "other width",
                GC_LINE_WIDTH | GC_CAP_STYLE,
                vec![3, CAP_PROJECTING],
                ERROR_IMPLEMENTATION,
            ),
            (
                "other cap",
                GC_LINE_WIDTH | GC_CAP_STYLE,
                vec![2, 1],
                ERROR_IMPLEMENTATION,
            ),
            (
                "partial slot list",
                GC_FOREGROUND | GC_BACKGROUND,
                vec![0x11],
                ERROR_BAD_LENGTH,
            ),
            ("undefined mask bit", 1 << 23, vec![0], ERROR_BAD_VALUE),
            ("defined line style", 1 << 5, vec![0], ERROR_IMPLEMENTATION),
            ("defined join style", 1 << 7, vec![0], ERROR_IMPLEMENTATION),
            (
                "defined stipple",
                1 << 11,
                vec![depth24_pixmap],
                ERROR_IMPLEMENTATION,
            ),
            (
                "defined clip mask",
                1 << 19,
                vec![depth24_pixmap],
                ERROR_IMPLEMENTATION,
            ),
        ] {
            let gc = if name == "retired tile" || name == "wrong-depth tile" {
                rejected
            } else {
                client.xid(0x465)
            };
            let request = core_wire::create_gc(order, gc, window, mask, &values);
            let actual = error_code(&mut client, &mut server, &request);
            ensure!(
                actual == code,
                "{order:?} {name} reported {actual} instead of {code}"
            );
        }
        // The rejected create XID is reusable.
        create_gc(
            &mut client,
            &mut server,
            rejected,
            window,
            GC_FOREGROUND,
            &[0x0000_0033],
        )?;
        fill(
            &mut client,
            &mut server,
            window,
            rejected,
            &[(0, 0, 20, 20)],
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, window, 3, 3)? == 0x0000_0033,
            "{order:?} the reused create XID did not claim the GC"
        );

        // ChangeGC refuses the line fields and keeps the old foreground.
        let gc = client.xid(0x466);
        create_gc(
            &mut client,
            &mut server,
            gc,
            window,
            GC_FOREGROUND | GC_FILL_STYLE,
            &[0x0000_0077, 0],
        )?;
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &core_wire::change_gc(
                    order,
                    gc,
                    GC_LINE_WIDTH | GC_CAP_STYLE | GC_FOREGROUND,
                    &[2, CAP_PROJECTING, 0x0000_00EE],
                ),
            ) == ERROR_IMPLEMENTATION,
            "{order:?} ChangeGC accepted the line fields"
        );
        fill(&mut client, &mut server, window, gc, &[(0, 0, 20, 20)])?;
        ensure!(
            read_pixel(&mut client, &mut server, window, 4, 4)? == 0x0000_0077,
            "{order:?} the rejected ChangeGC replaced the foreground"
        );
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &Raw::new()
                    .u8(57)
                    .u8(0)
                    .u16(order, 4)
                    .u32(order, gc)
                    .u32(order, 0x467)
                    .u32(order, 0)
                    .done(),
            ) == ERROR_BAD_REQUEST,
            "{order:?} CopyGC is not BadRequest"
        );
    }
    Ok(())
}

/// Whether `(x, y)` is inside the two-pixel outline C-195 paints.
fn ring_contains(rect: (i16, i16, u16, u16), x: i32, y: i32) -> bool {
    let (rx, ry, rw, rh) = (
        i32::from(rect.0),
        i32::from(rect.1),
        i32::from(rect.2),
        i32::from(rect.3),
    );
    let outer = x >= rx - 1 && x < rx + rw + 1 && y >= ry - 1 && y < ry + rh + 1;
    let inner = x >= rx + 1 && x < rx + rw - 1 && y >= ry + 1 && y < ry + rh - 1;
    outer && !inner
}

/// TC-313: `PolyRectangle` paints only the two-pixel outline, visits pixels
/// once per rectangle and honours clip, function and plane mask (AC-201).
pub fn poly_rectangle__paints_the_clipped_outline_only() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = fx::pair_server();
        let pair = attach(&mut server, order);
        let xfixes_major = pair.xfixes_major;
        let damage_major = pair.damage_major;
        let mut client = pair.client;
        client.roundtrip(
            &mut server,
            &damage_wire::query_version(order, xfixes_major, 0, 2, 0),
        );
        client.roundtrip(
            &mut server,
            &damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let window = client.xid(0x470);
        create_window(&mut client, &mut server, window, 60, 40)?;
        // A non-zero base shows that pixels outside the plane mask keep their
        // previous value, not just that painted pixels changed.
        let base = 0x0012_3456u32;
        let base_gc = client.xid(0x47f);
        create_gc(
            &mut client,
            &mut server,
            base_gc,
            window,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GX_COPY, 0x00FF_FFFF, base],
        )?;
        fill(&mut client, &mut server, window, base_gc, &[(0, 0, 60, 40)])?;
        let gc = client.xid(0x471);
        create_gc(
            &mut client,
            &mut server,
            gc,
            window,
            GC_LINE_WIDTH
                | GC_CAP_STYLE
                | GC_FUNCTION
                | GC_PLANE_MASK
                | GC_FOREGROUND
                | GC_FILL_STYLE,
            &[GX_XOR, 0x0000_0F0F, 0x0000_00FF, 2, CAP_PROJECTING, 0],
        )?;
        let plane = 0x0000_0F0Fu32;
        let foreground = 0x0000_00FFu32;
        let mut expected = vec![base; 60 * 40];
        let masked = |destination: u32| {
            let result = (foreground ^ destination) & plane;
            result | (destination & !plane & 0x00FF_FFFF)
        };
        for (x, y, width, height) in [(10i16, 10i16, 20u16, 10u16), (18, 6, 20, 10)] {
            for py in (y as i32 - 1)..(y as i32 + height as i32 + 1) {
                for px in (x as i32 - 1)..(x as i32 + width as i32 + 1) {
                    let inner = px >= x as i32 + 1
                        && px < x as i32 + width as i32 - 1
                        && py >= y as i32 + 1
                        && py < y as i32 + height as i32 - 1;
                    if inner || px < 0 || py < 0 || px >= 60 || py >= 40 {
                        continue;
                    }
                    let index = py as usize * 60 + px as usize;
                    expected[index] = masked(expected[index]);
                }
            }
        }
        commit(
            &mut client,
            &mut server,
            &poly_rectangle(order, window, gc, &[(10, 10, 20, 10), (18, 6, 20, 10)]),
        )?;
        let pixels = read_block(&mut client, &mut server, window, 0, 0, 60, 40)?;
        for index in 0..pixels.len() {
            ensure!(
                pixels[index] == expected[index],
                "{order:?} PolyRectangle pixel {} = {:#x}, expected {:#x}",
                index,
                pixels[index],
                expected[index]
            );
        }

        // A GC clip bounds the outline, and the rejected forms write nothing.
        let region = client.xid(0x472);
        commit(
            &mut client,
            &mut server,
            &damage_wire::create_region(order, xfixes_major, region, &[rect(0, 0, 15, 40)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &damage_wire::set_gc_clip_region(order, xfixes_major, gc, region, 0, 0),
        )?;
        let monitor = client.xid(0x473);
        commit(
            &mut client,
            &mut server,
            &damage_wire::damage_create(order, damage_major, monitor, window, 0),
        )?;
        let _ = damage_events(&mut server, &mut client);
        commit(
            &mut client,
            &mut server,
            &damage_wire::damage_subtract(order, damage_major, monitor, 0, 0),
        )?;
        commit(
            &mut client,
            &mut server,
            &poly_rectangle(order, window, gc, &[(10, 10, 20, 10)]),
        )?;
        let events = damage_events(&mut server, &mut client);
        ensure!(
            !events.is_empty(),
            "{order:?} PolyRectangle committed no DAMAGE"
        );
        ensure!(
            i32::from(events[0].area.x) + i32::from(events[0].area.width) <= 15,
            "{order:?} DAMAGE area exceeds the GC clip: {:?}",
            (
                events[0].area.x,
                events[0].area.y,
                events[0].area.width,
                events[0].area.height
            )
        );

        // The clipped pass repaints only the ring inside the GC clip.
        let after_clip = read_block(&mut client, &mut server, window, 0, 0, 60, 40)?;
        for index in 0..after_clip.len() {
            let x = (index % 60) as i32;
            let y = (index / 60) as i32;
            let repainted = x < 15 && ring_contains((10, 10, 20, 10), x, y);
            let want = if repainted {
                masked(expected[index])
            } else {
                expected[index]
            };
            ensure!(
                after_clip[index] == want,
                "{order:?} clipped PolyRectangle pixel ({x},{y}) = {:#x}, expected {want:#x}",
                after_clip[index]
            );
        }

        // C-195: legal geometry outside the drawable and GC clip must not
        // expand one run per source row before the fill clips it away.
        let offscreen = vec![(-30000i16, -30000i16, 65535u16, 65535u16); 1500];
        let started = std::time::Instant::now();
        commit(
            &mut client,
            &mut server,
            &poly_rectangle(order, window, gc, &offscreen),
        )?;
        ensure!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{order:?} off-screen PolyRectangle expanded {:?} before clipping",
            started.elapsed()
        );
        ensure!(
            after_clip == read_block(&mut client, &mut server, window, 0, 0, 60, 40)?,
            "{order:?} off-screen PolyRectangle wrote pixels"
        );

        // C-195: a batch whose blocks do cross the target must stay bounded
        // too.  512 identical outlines are an even XOR, so pixels stay put.
        let _ = damage_events(&mut server, &mut client);
        let visible_before = read_block(&mut client, &mut server, window, 0, 0, 60, 40)?;
        let intersecting = vec![(10i16, -30000i16, 20u16, 65000u16); 512];
        let started = std::time::Instant::now();
        commit(
            &mut client,
            &mut server,
            &poly_rectangle(order, window, gc, &intersecting),
        )?;
        ensure!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{order:?} intersecting PolyRectangle batch expanded {:?}",
            started.elapsed()
        );
        let _ = damage_events(&mut server, &mut client);
        ensure!(
            visible_before == read_block(&mut client, &mut server, window, 0, 0, 60, 40)?,
            "{order:?} intersecting PolyRectangle batch wrote pixels"
        );

        let shallow = client.xid(0x478);
        create_pixmap(&mut client, &mut server, 1, shallow, 4, 4)?;
        let shallow_gc = client.xid(0x479);
        create_gc(&mut client, &mut server, shallow_gc, shallow, 0, &[])?;
        let plain_gc = client.xid(0x474);
        create_gc(
            &mut client,
            &mut server,
            plain_gc,
            window,
            GC_FOREGROUND,
            &[0x0000_0011],
        )?;
        let before = read_block(&mut client, &mut server, window, 0, 0, 60, 40)?;
        for (name, request, code) in [
            (
                "partial record",
                Raw::new()
                    .u8(67)
                    .u8(0)
                    .u16(order, 4)
                    .u32(order, window)
                    .u32(order, gc)
                    .raw(&[0u8; 4])
                    .done(),
                ERROR_BAD_LENGTH,
            ),
            (
                "wrong-depth GC",
                poly_rectangle(order, window, shallow_gc, &[(1, 1, 2, 2)]),
                ERROR_BAD_MATCH,
            ),
            (
                "zero extent",
                poly_rectangle(order, window, gc, &[(2, 2, 0, 4)]),
                ERROR_IMPLEMENTATION,
            ),
        ] {
            let actual = error_code(&mut client, &mut server, &request);
            ensure!(
                actual == code,
                "{order:?} {name} reported {actual} instead of {code}"
            );
        }
        ensure!(
            before == read_block(&mut client, &mut server, window, 0, 0, 60, 40)?,
            "{order:?} a rejected PolyRectangle wrote pixels"
        );
        let pixmap = client.xid(0x476);
        create_pixmap(&mut client, &mut server, 24, pixmap, 8, 8)?;
        let pixmap_gc = client.xid(0x477);
        create_gc(
            &mut client,
            &mut server,
            pixmap_gc,
            pixmap,
            GC_LINE_WIDTH | GC_CAP_STYLE,
            &[2, CAP_PROJECTING],
        )?;
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &poly_rectangle(order, pixmap, pixmap_gc, &[(1, 1, 2, 2)]),
            ) == ERROR_IMPLEMENTATION,
            "{order:?} a pixmap destination was accepted"
        );
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &poly_rectangle(order, window, plain_gc, &[(1, 1, 2, 2)]),
            ) == ERROR_IMPLEMENTATION,
            "{order:?} a GC without the line pair was accepted"
        );
        ensure!(
            before == read_block(&mut client, &mut server, window, 0, 0, 60, 40)?,
            "{order:?} a rejected destination form wrote pixels"
        );
        // A valid retry after the rejections must still land, under the same
        // partial plane mask and GC clip.
        commit(
            &mut client,
            &mut server,
            &poly_rectangle(order, window, gc, &[(1, 1, 5, 5)]),
        )?;
        let after_retry = read_block(&mut client, &mut server, window, 0, 0, 60, 40)?;
        let index = 60 + 1;
        let want = masked(before[index]);
        ensure!(
            after_retry[index] == want && after_retry[index] != before[index],
            "{order:?} retry after rejections did not draw: {:#x} -> {:#x}, expected {want:#x}",
            before[index],
            after_retry[index]
        );
    }
    Ok(())
}

/// C-195: `PolyRectangle` keeps legal start coordinates above the signed
/// 16-bit wire maximum instead of saturating them, so no outline row or column
/// moves and the interior stays clear.
pub fn poly_rectangle__keeps_wide_coordinates() -> Result<(), String> {
    const SIDE: u16 = 24;
    const SPAN: u16 = 40000;
    const START: i16 = 32760;
    for order in [Order::Le, Order::Be] {
        let mut server = fx::pair_server();
        let pair = attach(&mut server, order);
        let xfixes_major = pair.xfixes_major;
        let damage_major = pair.damage_major;
        let mut client = pair.client;
        client.roundtrip(
            &mut server,
            &damage_wire::query_version(order, xfixes_major, 0, 2, 0),
        );
        client.roundtrip(
            &mut server,
            &damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        for vertical in [true, false] {
            let window = client.xid(if vertical { 0x4a0 } else { 0x4a2 });
            let gc = client.xid(if vertical { 0x4a1 } else { 0x4a3 });
            let (width, height) = if vertical { (SIDE, SPAN) } else { (SPAN, SIDE) };
            // Shift the window so the wide local coordinate maps back into
            // the root and stays readable through the signed 16-bit GetImage.
            let (window_x, window_y) = if vertical { (0, -32759) } else { (-32759, 0) };
            let mut attributes = WindowAttributes::default();
            attributes.background_pixel = Some(0);
            let root = client.root;
            fx::commit(
                &mut client,
                &mut server,
                &core_wire::create_window(
                    order,
                    window,
                    root,
                    window_x,
                    window_y,
                    width,
                    height,
                    0,
                    INPUT_OUTPUT,
                    &attributes,
                ),
            )?;
            fx::commit(
                &mut client,
                &mut server,
                &core_wire::map_window(order, window),
            )?;
            create_gc(
                &mut client,
                &mut server,
                gc,
                window,
                GC_LINE_WIDTH | GC_CAP_STYLE | GC_FOREGROUND,
                &[0x0000_00FF, 2, CAP_PROJECTING],
            )?;
            let rect = if vertical {
                (4, START, 10, 20)
            } else {
                (START, 4, 20, 10)
            };
            commit(
                &mut client,
                &mut server,
                &poly_rectangle(order, window, gc, &[rect]),
            )?;
            let (read_x, read_y, read_width, read_height) = if vertical {
                (0, START - 1, SIDE, 25)
            } else {
                (START - 1, 0, 25, SIDE)
            };
            let pixels = read_block(
                &mut client,
                &mut server,
                window,
                read_x,
                read_y,
                read_width,
                read_height,
            )?;
            for (index, pixel) in pixels.iter().enumerate() {
                let x = i32::from(read_x) + (index % read_width as usize) as i32;
                let y = i32::from(read_y) + (index / read_width as usize) as i32;
                let want = if ring_contains(rect, x, y) { 0xFF } else { 0 };
                ensure!(
                    *pixel == want,
                    "{order:?} wide PolyRectangle pixel ({x},{y}) = {pixel:#x}, expected {want:#x}"
                );
            }

            // ADR-011 A: DamageNotify keeps a signed 16-bit origin and an
            // unsigned width/height per rectangle.  A rectangle whose origin
            // fits keeps its full extent even when its far edge crosses
            // 32768; when any part of the logical report cannot be encoded,
            // the whole report becomes one enclosing rectangle.  The
            // accumulation and `parts` stay exact, so the read-back is the
            // same wire view of that exact region.
            let monitor = client.xid(if vertical { 0x4a4 } else { 0x4a5 });
            let bounding = client.xid(if vertical { 0x4a6 } else { 0x4a7 });
            let delta = client.xid(if vertical { 0x4aa } else { 0x4ab });
            let nonempty = client.xid(if vertical { 0x4ac } else { 0x4ad });
            for (id, level) in [(monitor, 0), (bounding, 2), (delta, 1), (nonempty, 3)] {
                commit(
                    &mut client,
                    &mut server,
                    &damage_wire::damage_create(order, damage_major, id, window, level),
                )?;
            }
            let _ = damage_events(&mut server, &mut client);
            for id in [monitor, bounding, delta, nonempty] {
                commit(
                    &mut client,
                    &mut server,
                    &damage_wire::damage_subtract(order, damage_major, id, 0, 0),
                )?;
            }
            let _ = damage_events(&mut server, &mut client);
            commit(
                &mut client,
                &mut server,
                &poly_rectangle(order, window, gc, &[rect]),
            )?;
            let events = damage_events(&mut server, &mut client);
            ensure!(
                !events.is_empty(),
                "{order:?} wide PolyRectangle emitted no DAMAGE"
            );
            let raw: Vec<_> = events
                .iter()
                .filter(|event| event.damage == monitor)
                .collect();
            let delta_events: Vec<_> = events
                .iter()
                .filter(|event| event.damage == delta)
                .collect();
            let bounds: Vec<_> = events
                .iter()
                .filter(|event| event.damage == bounding)
                .collect();
            let want = if vertical {
                (3, 32759, 12, 22)
            } else {
                (32759, 3, 22, 12)
            };
            for (name, list) in [
                ("raw", &raw),
                ("delta", &delta_events),
                ("bounding", &bounds),
            ] {
                ensure!(
                    list.len() == 1,
                    "{order:?} {name} wide DAMAGE was not one enclosing area: {list:?}"
                );
                let area = list[0].area;
                ensure!(
                    (
                        i32::from(area.x),
                        i32::from(area.y),
                        i32::from(area.width),
                        i32::from(area.height)
                    ) == want,
                    "{order:?} {name} fallback {area:?}, expected {want:?}"
                );
                ensure!(
                    !list[0].more,
                    "{order:?} {name} fallback did not clear more: {list:?}"
                );
            }
            ensure!(
                raw[0].area.x >= 0 && raw[0].area.y >= 0,
                "{order:?} raw fallback origin is not representable: {raw:?}"
            );
            // NonEmpty reports the first transition with the whole drawable,
            // never the outline's enclosing area.
            let empty_events: Vec<_> = events
                .iter()
                .filter(|event| event.damage == nonempty)
                .collect();
            ensure!(
                empty_events.len() == 1
                    && (
                        i32::from(empty_events[0].area.x),
                        i32::from(empty_events[0].area.y),
                        i32::from(empty_events[0].area.width),
                        i32::from(empty_events[0].area.height)
                    ) == (0, 0, i32::from(width), i32::from(height))
                    && !empty_events[0].more,
                "{order:?} NonEmpty area {:?}, expected the full drawable",
                empty_events
            );
            // Repeating the same write before repair adds no new delta and
            // keeps NonEmpty silent (C-80).
            commit(
                &mut client,
                &mut server,
                &poly_rectangle(order, window, gc, &[rect]),
            )?;
            let repeat = damage_events(&mut server, &mut client);
            ensure!(
                repeat
                    .iter()
                    .all(|event| event.damage != delta && event.damage != nonempty),
                "{order:?} repeat before repair reported {repeat:?}"
            );
            // The fallback covers the bottom rows while the logical parts
            // resource keeps the exact removed region.
            let parts = client.xid(if vertical { 0x4a8 } else { 0x4a9 });
            commit(
                &mut client,
                &mut server,
                &damage_wire::create_region(order, xfixes_major, parts, &[]),
            )?;
            commit(
                &mut client,
                &mut server,
                &damage_wire::damage_subtract(order, damage_major, delta, 0, parts),
            )?;
            let reply = client.roundtrip_reply(
                &mut server,
                &damage_wire::fetch_region(order, xfixes_major, parts),
            );
            let (extents, rectangles) = damage_wire::parse_fetch_region(order, &reply);
            ensure!(
                rectangles.len() == 1,
                "{order:?} parts read-back was not one enclosing area: {rectangles:?}"
            );
            let area = rectangles[0];
            ensure!(
                (
                    i32::from(extents.x),
                    i32::from(extents.y),
                    i32::from(extents.width),
                    i32::from(extents.height)
                ) == want,
                "{order:?} parts extents {extents:?}, expected {want:?}"
            );
            ensure!(
                (
                    i32::from(area.x),
                    i32::from(area.y),
                    i32::from(area.width),
                    i32::from(area.height)
                ) == want,
                "{order:?} parts fallback {area:?}, expected {want:?}"
            );
        }
    }
    Ok(())
}

/// ADR-011 A: a draw whose logical coverage lies wholly above the signed
/// origin still reports one enclosing area, keeps the exact `parts` region and
/// sets `more` clear.
pub fn poly_rectangle__falls_back_for_a_high_side_clip() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = fx::pair_server();
        let pair = attach(&mut server, order);
        let xfixes_major = pair.xfixes_major;
        let damage_major = pair.damage_major;
        let mut client = pair.client;
        client.roundtrip(
            &mut server,
            &damage_wire::query_version(order, xfixes_major, 0, 2, 0),
        );
        client.roundtrip(
            &mut server,
            &damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        for vertical in [true, false] {
            high_side_clip_case(
                &mut client,
                &mut server,
                order,
                xfixes_major,
                damage_major,
                vertical,
                if vertical { 0x4b0 } else { 0x4d0 },
            )?;
        }
    }
    Ok(())
}

/// One axis of TC-326/TC-328: a high-side clip retires into the enclosing
/// fallback, a same-ID repair returns the removed low strip, and the cleared
/// high part stays reusable as an exact region.
fn high_side_clip_case(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    xfixes_major: u8,
    damage_major: u8,
    vertical: bool,
    base: u32,
) -> Result<(), String> {
    let window = client.xid(base);
    let gc = client.xid(base + 1);
    let region = client.xid(base + 2);
    let raw = client.xid(base + 4);
    let bounding = client.xid(base + 5);
    let delta = client.xid(base + 6);
    let added = client.xid(base + 7);
    let parts = client.xid(base + 9);
    let negative = client.xid(base + 10);
    let union = client.xid(base + 11);
    let high = client.xid(base + 12);
    let neg_back = client.xid(base + 13);
    let clean = client.xid(base + 14);
    let clip_gc = client.xid(base + 15);
    let lead = format!("{order:?} vertical={vertical}");
    let area = |event: &damage_wire::DamageEvent| {
        (
            i32::from(event.area.x),
            i32::from(event.area.y),
            i32::from(event.area.width),
            i32::from(event.area.height),
        )
    };

    let (width, height): (u16, u16) = if vertical { (24, 40000) } else { (40000, 24) };
    let (window_x, window_y): (i16, i16) = if vertical { (0, -32759) } else { (-32759, 0) };
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(0);
    let root = client.root;
    fx::commit(
        client,
        server,
        &core_wire::create_window(
            order,
            window,
            root,
            window_x,
            window_y,
            width,
            height,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    )?;
    fx::commit(client, server, &core_wire::map_window(order, window))?;
    create_gc(
        client,
        server,
        gc,
        window,
        GC_LINE_WIDTH | GC_CAP_STYLE | GC_FOREGROUND,
        &[0x0000_00FF, 2, CAP_PROJECTING],
    )?;
    // The valid strip is 32760..32762 on the high axis; the +19 clip origin
    // moves it to 32779..32781, leaving only the outline's bottom band.
    let clip_rect = if vertical {
        rect(3, 32760, 12, 2)
    } else {
        rect(32760, 3, 2, 12)
    };
    let (clip_x, clip_y): (i16, i16) = if vertical { (0, 19) } else { (19, 0) };
    commit(
        client,
        server,
        &damage_wire::create_region(order, xfixes_major, region, &[clip_rect]),
    )?;
    commit(
        client,
        server,
        &damage_wire::set_gc_clip_region(order, xfixes_major, gc, region, clip_x, clip_y),
    )?;
    for (id, level) in [(raw, 0), (bounding, 2), (delta, 1)] {
        commit(
            client,
            server,
            &damage_wire::damage_create(order, damage_major, id, window, level),
        )?;
    }
    let _ = damage_events(server, client);
    for id in [raw, bounding, delta] {
        commit(
            client,
            server,
            &damage_wire::damage_subtract(order, damage_major, id, 0, 0),
        )?;
    }
    let _ = damage_events(server, client);

    let outline = if vertical {
        (4, 32760, 10, 20)
    } else {
        (32760, 4, 20, 10)
    };
    let want = if vertical {
        (3, 32767, 12, 14)
    } else {
        (32767, 3, 14, 12)
    };
    commit(
        client,
        server,
        &poly_rectangle(order, window, gc, &[outline]),
    )?;
    let events = damage_events(server, client);
    for (name, id) in [("raw", raw), ("bounding", bounding), ("delta", delta)] {
        let list: Vec<_> = events.iter().filter(|event| event.damage == id).collect();
        ensure!(
            list.len() == 1 && area(list[0]) == want && !list[0].more,
            "{lead} {name} high-clip report {list:?}, expected {want:?}"
        );
    }
    let (read_x, read_y, read_w, read_h) = if vertical {
        (3i16, 32767i16, 12u16, 14u16)
    } else {
        (32767, 3, 14, 12)
    };
    // Only the two cells beyond the last representable origin were painted.
    let cell_painted = |index: usize| {
        if vertical {
            index / read_w as usize >= 12
        } else {
            index % read_w as usize >= 12
        }
    };
    let rows = read_block(client, server, window, read_x, read_y, read_w, read_h)?;
    ensure!(
        rows.iter()
            .enumerate()
            .all(|(index, pixel)| { *pixel == if cell_painted(index) { 0xFF } else { 0 } }),
        "{lead} high-clip pixels {rows:?}"
    );

    // TC-328: DAMAGE Add reports the low strip, a same-ID repair leaves the
    // high strip as the remainder, and clearing it emits no new delta.
    let low = if vertical {
        (3, 32763, 12, 2)
    } else {
        (32763, 3, 2, 12)
    };
    let low_area = if vertical {
        (3, 32763, 12, 2)
    } else {
        (32763, 3, 2, 12)
    };
    commit(
        client,
        server,
        &damage_wire::create_region(
            order,
            xfixes_major,
            added,
            &[rect(low.0, low.1, low.2, low.3)],
        ),
    )?;
    commit(
        client,
        server,
        &damage_wire::damage_add(order, damage_major, window, added),
    )?;
    let events = damage_events(server, client);
    let low_events: Vec<_> = events
        .iter()
        .filter(|event| event.damage == delta)
        .collect();
    ensure!(
        low_events.len() == 1 && area(low_events[0]) == low_area && !low_events[0].more,
        "{lead} DAMAGE Add low strip {low_events:?}"
    );
    // `repair` and `parts` are the same XID: the server must read the old
    // repair value before replacing the region with what it removed.
    commit(
        client,
        server,
        &damage_wire::create_region(
            order,
            xfixes_major,
            parts,
            &[rect(low.0, low.1, low.2, low.3)],
        ),
    )?;
    commit(
        client,
        server,
        &damage_wire::damage_subtract(order, damage_major, delta, parts, parts),
    )?;
    let events = damage_events(server, client);
    let remainders: Vec<_> = events
        .iter()
        .filter(|event| event.damage == delta)
        .collect();
    ensure!(
        remainders.len() == 1 && area(remainders[0]) == want && !remainders[0].more,
        "{lead} high-clip remainder {remainders:?}"
    );
    let reply = client.roundtrip_reply(
        server,
        &damage_wire::fetch_region(order, xfixes_major, parts),
    );
    let (extents, rectangles) = damage_wire::parse_fetch_region(order, &reply);
    ensure!(
        rectangles.len() == 1
            && (
                i32::from(extents.x),
                i32::from(extents.y),
                i32::from(extents.width),
                i32::from(extents.height)
            ) == low_area
            && (
                i32::from(rectangles[0].x),
                i32::from(rectangles[0].y),
                i32::from(rectangles[0].width),
                i32::from(rectangles[0].height)
            ) == low_area,
        "{lead} aliased parts {extents:?} {rectangles:?}"
    );
    commit(
        client,
        server,
        &damage_wire::damage_subtract(order, damage_major, delta, 0, parts),
    )?;
    let events = damage_events(server, client);
    ensure!(
        events.iter().all(|event| event.damage != delta),
        "{lead} clearing the remainder emitted a delta: {events:?}"
    );
    let reply = client.roundtrip_reply(
        server,
        &damage_wire::fetch_region(order, xfixes_major, parts),
    );
    let (extents, rectangles) = damage_wire::parse_fetch_region(order, &reply);
    ensure!(
        rectangles.len() == 1
            && (
                i32::from(extents.x),
                i32::from(extents.y),
                i32::from(extents.width),
                i32::from(extents.height)
            ) == want
            && (
                i32::from(rectangles[0].x),
                i32::from(rectangles[0].y),
                i32::from(rectangles[0].width),
                i32::from(rectangles[0].height)
            ) == want,
        "{lead} cleared parts {extents:?} {rectangles:?}"
    );

    // TC-326: one negative pixel makes the union span exceed CARD16. The
    // rejected request names itself, carries no reply, and changes nothing.
    let negative_rect = if vertical {
        (3, -32768, 1, 1)
    } else {
        (-32768, 3, 1, 1)
    };
    let negative_area = if vertical {
        (3, -32768, 1, 1)
    } else {
        (-32768, 3, 1, 1)
    };
    commit(
        client,
        server,
        &damage_wire::create_region(
            order,
            xfixes_major,
            negative,
            &[rect(
                negative_rect.0,
                negative_rect.1,
                negative_rect.2,
                negative_rect.3,
            )],
        ),
    )?;
    commit(
        client,
        server,
        &damage_wire::create_region(order, xfixes_major, union, &[]),
    )?;
    commit(
        client,
        server,
        &damage_wire::union_region(order, xfixes_major, parts, negative, union),
    )?;
    let error = session::expect_error(
        client,
        server,
        &damage_wire::fetch_region(order, xfixes_major, union),
    );
    ensure!(
        error.code == ERROR_IMPLEMENTATION,
        "{lead} oversized FetchRegion gave code {}",
        error.code
    );
    ensure!(
        !client.has_pending(),
        "{lead} rejected FetchRegion left a reply or extra packet"
    );
    commit(
        client,
        server,
        &damage_wire::create_region(order, xfixes_major, high, &[]),
    )?;
    commit(
        client,
        server,
        &damage_wire::intersect_region(order, xfixes_major, union, parts, high),
    )?;
    commit(
        client,
        server,
        &damage_wire::create_region(order, xfixes_major, neg_back, &[]),
    )?;
    commit(
        client,
        server,
        &damage_wire::intersect_region(order, xfixes_major, union, negative, neg_back),
    )?;
    for (name, region, expected) in [("high", high, want), ("negative", neg_back, negative_area)] {
        let reply = client.roundtrip_reply(
            server,
            &damage_wire::fetch_region(order, xfixes_major, region),
        );
        let (extents, rectangles) = damage_wire::parse_fetch_region(order, &reply);
        ensure!(
            rectangles.len() == 1
                && (
                    i32::from(extents.x),
                    i32::from(extents.y),
                    i32::from(extents.width),
                    i32::from(extents.height)
                ) == expected
                && (
                    i32::from(rectangles[0].x),
                    i32::from(rectangles[0].y),
                    i32::from(rectangles[0].width),
                    i32::from(rectangles[0].height)
                ) == expected,
            "{lead} {name} operand back {extents:?} {rectangles:?}"
        );
    }
    let reply = client.roundtrip_reply(
        server,
        &damage_wire::fetch_region(order, xfixes_major, parts),
    );
    let (_, rectangles) = damage_wire::parse_fetch_region(order, &reply);
    ensure!(
        rectangles.len() == 1
            && (
                i32::from(rectangles[0].x),
                i32::from(rectangles[0].y),
                i32::from(rectangles[0].width),
                i32::from(rectangles[0].height)
            ) == want,
        "{lead} failed FetchRegion changed parts: {rectangles:?}"
    );

    // The cleared high part is itself the exact clip: at the origin it admits
    // only the two real cells.  Each region paints its own clean target: the
    // wire fallback of both is the same rectangle, and sharing a target would
    // let an under-painted `parts` pass on the pixels `high` left behind.
    let (clean_w, clean_h): (u16, u16) = if vertical { (16, 40000) } else { (40000, 16) };
    let parts_clean = client.xid(base + 16);
    let parts_gc = client.xid(base + 17);
    for (name, clip, target, target_gc) in [
        ("high", high, clean, clip_gc),
        ("parts", parts, parts_clean, parts_gc),
    ] {
        create_pixmap(client, server, 24, target, clean_w, clean_h)?;
        create_gc(
            client,
            server,
            target_gc,
            target,
            GC_FOREGROUND,
            &[0x0000_00FF],
        )?;
        commit(
            client,
            server,
            &damage_wire::set_gc_clip_region(order, xfixes_major, target_gc, clip, 0, 0),
        )?;
        fill(
            client,
            server,
            target,
            target_gc,
            &[(read_x, read_y, read_w, read_h)],
        )?;
        let clipped = read_block(client, server, target, read_x, read_y, read_w, read_h)?;
        ensure!(
            clipped
                .iter()
                .enumerate()
                .all(|(index, pixel)| { *pixel == if cell_painted(index) { 0xFF } else { 0 } }),
            "{lead} {name} clip painted {clipped:?}"
        );
    }

    // A fresh high write after the clear starts a new delta report.
    commit(
        client,
        server,
        &poly_rectangle(order, window, gc, &[outline]),
    )?;
    let events = damage_events(server, client);
    let fresh: Vec<_> = events
        .iter()
        .filter(|event| event.damage == delta)
        .collect();
    ensure!(
        fresh.len() == 1 && area(fresh[0]) == want && !fresh[0].more,
        "{lead} fresh high write {fresh:?}"
    );
    Ok(())
}

/// ADR-011 A exact crossing: an origin inside the signed range keeps its full
/// unsigned extent through notification and `FetchRegion`.
pub fn fill_rectangles__keeps_an_exact_far_edge() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = fx::pair_server();
        let pair = attach(&mut server, order);
        let xfixes_major = pair.xfixes_major;
        let damage_major = pair.damage_major;
        let mut client = pair.client;
        client.roundtrip(
            &mut server,
            &damage_wire::query_version(order, xfixes_major, 0, 2, 0),
        );
        client.roundtrip(
            &mut server,
            &damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        for vertical in [true, false] {
            exact_far_edge_case(
                &mut client,
                &mut server,
                order,
                xfixes_major,
                damage_major,
                vertical,
                if vertical { 0x4c0 } else { 0x4e0 },
            )?;
        }
    }
    Ok(())
}

/// One axis of TC-327: an origin inside the signed range keeps its full
/// unsigned extent through notification and the full-subtract read-back.
fn exact_far_edge_case(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    xfixes_major: u8,
    damage_major: u8,
    vertical: bool,
    base: u32,
) -> Result<(), String> {
    let pixmap = client.xid(base);
    let gc = client.xid(base + 1);
    let raw = client.xid(base + 4);
    let bounding = client.xid(base + 5);
    let delta = client.xid(base + 6);
    let parts = client.xid(base + 7);
    let (width, height): (u16, u16) = if vertical { (16, 40000) } else { (40000, 16) };
    create_pixmap(client, server, 24, pixmap, width, height)?;
    create_gc(client, server, gc, pixmap, GC_FOREGROUND, &[0x0000_00FF])?;
    for (id, level) in [(raw, 0), (bounding, 2), (delta, 1)] {
        commit(
            client,
            server,
            &damage_wire::damage_create(order, damage_major, id, pixmap, level),
        )?;
    }
    let _ = damage_events(server, client);
    for id in [raw, bounding, delta] {
        commit(
            client,
            server,
            &damage_wire::damage_subtract(order, damage_major, id, 0, 0),
        )?;
    }
    let _ = damage_events(server, client);
    let (fill_x, fill_y, fill_w, fill_h): (i16, i16, u16, u16) = if vertical {
        (3, 32761, 2, 18)
    } else {
        (32761, 3, 18, 2)
    };
    let want = if vertical {
        (3, 32761, 2, 18)
    } else {
        (32761, 3, 18, 2)
    };
    let lead = format!("{order:?} vertical={vertical}");
    fill(
        client,
        server,
        pixmap,
        gc,
        &[(fill_x, fill_y, fill_w, fill_h)],
    )?;
    let events = damage_events(server, client);
    for (name, id) in [("raw", raw), ("bounding", bounding), ("delta", delta)] {
        let list: Vec<_> = events.iter().filter(|event| event.damage == id).collect();
        ensure!(
            list.len() == 1
                && (
                    i32::from(list[0].area.x),
                    i32::from(list[0].area.y),
                    i32::from(list[0].area.width),
                    i32::from(list[0].area.height)
                ) == want
                && !list[0].more,
            "{lead} {name} exact area {list:?}, expected {want:?}"
        );
    }
    let pixels = read_block(client, server, pixmap, fill_x, fill_y, fill_w, fill_h)?;
    ensure!(
        pixels.iter().all(|pixel| *pixel == 0xFF),
        "{lead} exact crossing pixels = {pixels:?}"
    );
    commit(
        client,
        server,
        &damage_wire::create_region(order, xfixes_major, parts, &[]),
    )?;
    commit(
        client,
        server,
        &damage_wire::damage_subtract(order, damage_major, delta, 0, parts),
    )?;
    let reply = client.roundtrip_reply(
        server,
        &damage_wire::fetch_region(order, xfixes_major, parts),
    );
    let (extents, rectangles) = damage_wire::parse_fetch_region(order, &reply);
    ensure!(
        rectangles.len() == 1
            && (
                i32::from(extents.x),
                i32::from(extents.y),
                i32::from(extents.width),
                i32::from(extents.height)
            ) == want
            && (
                i32::from(rectangles[0].x),
                i32::from(rectangles[0].y),
                i32::from(rectangles[0].width),
                i32::from(rectangles[0].height)
            ) == want,
        "{lead} exact parts extents/area {extents:?} {rectangles:?}"
    );
    Ok(())
}

/// The pinned `symb12.bdf` (font-adobe-75dpi 1.0.4) records the four label
/// bytes the calculator flow draws.
struct SymbolGlyph {
    code: u8,
    left: i16,
    advance: i16,
    ascent: i16,
    rows: &'static [u32],
}

const SYMBOL_GLYPHS: [SymbolGlyph; 4] = [
    SymbolGlyph {
        code: 0xd6,
        left: 0,
        advance: 7,
        ascent: 12,
        rows: &[64, 64, 64, 32, 32, 32, 38, 21, 20, 20, 8, 8],
    },
    SymbolGlyph {
        code: 0x60,
        left: 0,
        advance: 6,
        ascent: 12,
        rows: &[127],
    },
    SymbolGlyph {
        code: 0x70,
        left: 0,
        advance: 7,
        ascent: 6,
        rows: &[126, 37, 36, 36, 100, 38],
    },
    SymbolGlyph {
        code: 0xb8,
        left: 1,
        advance: 7,
        ascent: 6,
        rows: &[4, 0, 31, 0, 4],
    },
];

/// TC-314: both Symbol names resolve to the same pinned face, and
/// `PolyText8` paints its bytes with the item deltas (AC-202).
pub fn symbol_face__resolves_and_draws_the_label_bytes() -> Result<(), String> {
    const PATTERN: &[u8] = b"-adobe-symbol-*-*-*-*-*-120-*-*-*-*-*-*";
    const FULL: &[u8] = b"-Adobe-Symbol-Medium-R-Normal--12-120-75-75-P-74-Adobe-FontSpecific";
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let by_pattern = client.xid(0x480);
        let by_name = client.xid(0x481);
        client.send_and_pump(
            &mut server,
            &core_fonts::open_font(order, by_pattern, PATTERN),
        );
        client.send_and_pump(&mut server, &core_fonts::open_font(order, by_name, FULL));
        let pattern_reply =
            client.roundtrip(&mut server, &core_fonts::query_font(order, by_pattern));
        let name_reply = client.roundtrip(&mut server, &core_fonts::query_font(order, by_name));
        ensure!(
            pattern_reply[0] == 1,
            "{order:?} the pattern OpenFont did not resolve: code {}",
            pattern_reply[1]
        );
        ensure!(
            name_reply[0] == 1,
            "{order:?} the full-name OpenFont did not resolve: code {}",
            name_reply[1]
        );
        let mut pattern_body = pattern_reply.clone();
        let mut name_body = name_reply.clone();
        pattern_body[2..4].fill(0);
        name_body[2..4].fill(0);
        ensure!(
            pattern_body == name_body,
            "{order:?} the pattern and full name resolved to different faces"
        );
        let font = core_fonts::parse_query_font(order, &pattern_reply);
        ensure!(
            font.ascent == 11
                && font.descent == 3
                && font.min_char == 32
                && font.max_char == 254
                && font.default_char == 32
                && !font.all_chars_exist,
            "{order:?} Symbol metrics changed: ascent {} descent {} range {}-{} default {} all {}",
            font.ascent,
            font.descent,
            font.min_char,
            font.max_char,
            font.default_char,
            font.all_chars_exist
        );
        ensure!(
            (
                font.min_bounds.left,
                font.min_bounds.right,
                font.min_bounds.width,
                font.min_bounds.ascent,
                font.min_bounds.descent
            ) == (-1, 1, 3, -2, -11),
            "{order:?} Symbol min bounds changed"
        );
        ensure!(
            (
                font.max_bounds.left,
                font.max_bounds.right,
                font.max_bounds.width,
                font.max_bounds.ascent,
                font.max_bounds.descent
            ) == (4, 13, 13, 12, 4),
            "{order:?} Symbol max bounds changed"
        );
        for glyph in SYMBOL_GLYPHS {
            let info = font.char_infos[glyph.code as usize - 32];
            ensure!(
                info.left == glyph.left
                    && info.width == glyph.advance
                    && info.ascent == glyph.ascent,
                "{order:?} Symbol glyph {:#x} metrics differ: {:?}",
                glyph.code,
                (info.left, info.width, info.ascent)
            );
        }

        // Draw the four label bytes from one baseline with two item deltas.
        let window = client.xid(0x482);
        create_window(&mut client, &mut server, window, 40, 24)?;
        let clear_gc = client.xid(0x487);
        create_gc(
            &mut client,
            &mut server,
            clear_gc,
            window,
            GC_FOREGROUND | GC_BACKGROUND,
            &[0, 0],
        )?;
        let gc = client.xid(0x483);
        create_gc(
            &mut client,
            &mut server,
            gc,
            window,
            GC_FONT | GC_FOREGROUND | GC_BACKGROUND,
            &[0x0000_00FF, 0, by_pattern],
        )?;
        let start_x = 3i32;
        let baseline = 18i32;
        let mut items = Vec::new();
        let mut pen = start_x;
        let mut expected = vec![0u32; 40 * 24];
        // Two documents, so the second item's delta moves the pen first.
        for (chars, delta) in [
            (vec![SYMBOL_GLYPHS[0].code, SYMBOL_GLYPHS[1].code], 2i8),
            (vec![SYMBOL_GLYPHS[2].code, SYMBOL_GLYPHS[3].code], -1i8),
        ] {
            items.extend_from_slice(&core_fonts::text_item(&chars, delta));
            // C-197: the item delta moves the pen before its text.
            pen += i32::from(delta);
            for code in chars {
                let glyph = SYMBOL_GLYPHS
                    .iter()
                    .find(|glyph| glyph.code == code)
                    .expect("pinned glyph");
                for (row, bits) in glyph.rows.iter().enumerate() {
                    for column in 0..32i32 {
                        if bits & (1 << column) == 0 {
                            continue;
                        }
                        let x = pen + i32::from(glyph.left) + column;
                        let y = baseline - i32::from(glyph.ascent) + row as i32;
                        if x < 0 || y < 0 || x >= 40 || y >= 24 {
                            continue;
                        }
                        expected[y as usize * 40 + x as usize] = 0x0000_00FF;
                    }
                }
                pen += i32::from(glyph.advance);
            }
        }
        client.send_and_pump(
            &mut server,
            &core_fonts::poly_text8(order, window, gc, start_x as i16, baseline as i16, &items),
        );
        let pixels = read_block(&mut client, &mut server, window, 0, 0, 40, 24)?;
        ensure!(
            pixels == expected,
            "{order:?} the Symbol ink does not match the pinned face"
        );

        // Closing the font ID keeps the GC's face; the reuse still draws.
        client.send_and_pump(&mut server, &core_fonts::close_font(order, by_pattern));
        fill(
            &mut client,
            &mut server,
            window,
            clear_gc,
            &[(0, 0, 40, 24)],
        )?;
        client.send_and_pump(
            &mut server,
            &core_fonts::poly_text8(order, window, gc, start_x as i16, baseline as i16, &items),
        );
        ensure!(
            read_block(&mut client, &mut server, window, 0, 0, 40, 24)? == expected,
            "{order:?} the live GC lost its Symbol face after CloseFont"
        );

        // Unknown size or family, and an unbound font ID.
        let unknown_size = client.xid(0x484);
        let unknown_family = client.xid(0x485);
        let unbound = client.xid(0x486);
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &core_fonts::open_font(
                    order,
                    unknown_size,
                    b"-adobe-symbol-medium-r-normal--24-240-75-75-p-74-adobe-fontspecific",
                ),
            ) == ERROR_NAME,
            "{order:?} the 24-point Symbol name resolved"
        );
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &core_fonts::open_font(order, unknown_family, b"no-such-family"),
            ) == ERROR_NAME,
            "{order:?} an unknown family resolved"
        );
        ensure!(
            error_code(
                &mut client,
                &mut server,
                &core_fonts::query_font(order, unbound),
            ) == ERROR_FONT,
            "{order:?} an unbound font ID resolved"
        );
    }
    Ok(())
}
