//! Core pixmap probe depths 4, 8 and 32 (C-13, C-36, C-37, C-60, C-61;
//! AC-62, AC-85, AC-86).
//!
//! Expected setup fields and image bytes are derived from the frozen
//! contracts, not from libxserver's codecs.

use xserver_core::{Server, ENABLED_RENDER};

use crate::core_wire::{self, Geometry};
use crate::ensure;
use crate::session::{self, default_server, Client};
use crate::wirebytes::Order;

const PROBE_DEPTHS: [u8; 3] = [4, 8, 32];
const ERROR_IMPLEMENTATION: u8 = 17;

struct SetupView {
    formats: Vec<(u8, u8, u8)>,
    depths: Vec<(u8, u16)>,
}

fn parse_setup(client: &Client) -> SetupView {
    let order = client.order;
    let bytes = &client.setup;
    let vendor_len = order.u16(&bytes[24..26]) as usize;
    let format_count = bytes[29] as usize;
    let formats_start = 40 + vendor_len.div_ceil(4) * 4;
    let mut formats = Vec::with_capacity(format_count);
    for index in 0..format_count {
        let offset = formats_start + index * 8;
        formats.push((bytes[offset], bytes[offset + 1], bytes[offset + 2]));
    }
    let screens_start = formats_start + format_count * 8;
    let depth_count = bytes[screens_start + 39] as usize;
    let mut offset = screens_start + 40;
    let mut depths = Vec::with_capacity(depth_count);
    for _ in 0..depth_count {
        let depth = bytes[offset];
        let visuals = order.u16(&bytes[offset + 2..offset + 4]);
        depths.push((depth, visuals));
        offset += 8 + visuals as usize * 24;
    }
    SetupView { formats, depths }
}

/// `(bits per pixel, scanline pad)` for the three probe depths (C-61).
fn format_for(depth: u8) -> (u8, u8, u8) {
    match depth {
        4 => (4, 8, 32),
        8 => (8, 8, 32),
        32 => (32, 32, 32),
        other => panic!("unexpected probe depth {other}"),
    }
}

fn depth_mask(depth: u8) -> u32 {
    if depth >= 32 {
        u32::MAX
    } else {
        (1u32 << depth) - 1
    }
}

fn create_pixmap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    pixmap: u32,
    depth: u8,
    width: u16,
    height: u16,
) {
    client.send_and_pump(
        server,
        &core_wire::create_pixmap(order, depth, pixmap, client.root, width, height),
    );
}

fn geometry(client: &mut Client, server: &mut Server, order: Order, drawable: u32) -> Geometry {
    let reply = client.roundtrip(server, &core_wire::get_geometry(order, drawable));
    core_wire::parse_geometry(order, &reply)
}

/// `CreateGC` with `plane_mask` before `foreground`, matching CW bit order.
fn create_fill_gc(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    gc: u32,
    drawable: u32,
    plane_mask: u32,
    foreground: u32,
) {
    client.send_and_pump(
        server,
        &core_wire::create_gc(
            order,
            gc,
            drawable,
            core_wire::GC_PLANE_MASK | core_wire::GC_FOREGROUND,
            &[plane_mask, foreground],
        ),
    );
}

fn expected_rows(depth: u8, width: u16, height: u16, pixel: u32, read_mask: u32) -> Vec<u8> {
    let bytes_per_pixel = if matches!(depth, 4 | 8) { 1 } else { 4 };
    let stride = (width as usize * bytes_per_pixel).div_ceil(4) * 4;
    let value = pixel & read_mask & depth_mask(depth);
    let mut data = Vec::with_capacity(stride * height as usize);
    for _ in 0..height {
        let row_start = data.len();
        for _ in 0..width {
            if bytes_per_pixel == 1 {
                data.push(value as u8);
            } else {
                data.extend_from_slice(&value.to_le_bytes());
            }
        }
        data.resize(row_start + stride, 0);
    }
    data
}

fn read_zpixmap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    drawable: u32,
    width: u16,
    height: u16,
    plane_mask: u32,
) -> Result<Vec<u8>, String> {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(order, 2, drawable, 0, 0, width, height, plane_mask),
    );
    let image = core_wire::parse_image(order, &reply);
    ensure!(
        reply.len() == 32 + image.data.len(),
        "{order:?} ZPixmap reply length disagrees with its payload"
    );
    Ok(image.data)
}

/// AC-85 / TC-143: setup advertises the probe formats and depths in every
/// available profile; each depth creates, reports geometry, frees once and
/// rejects a second free plus unadvertised depths.
pub fn probe_depths__are_advertised_and_follow_lifecycle() -> Result<(), String> {
    for (profile, mut server) in [
        ("core-only", default_server()),
        ("SHAPE-only", session::server_with_extensions(0x2)),
        ("RENDER", session::server_with_extensions(ENABLED_RENDER)),
    ] {
        for order in [Order::Le, Order::Be] {
            let mut client = Client::connect(&mut server, order);
            let view = parse_setup(&client);
            ensure!(
                view.formats.len() == 5,
                "{profile} {order:?} advertises {} pixmap formats",
                view.formats.len()
            );
            for depth in [1u8, 4, 8, 24, 32] {
                let want = if depth == 24 {
                    (24, 32, 32)
                } else if depth == 1 {
                    (1, 1, 32)
                } else {
                    format_for(depth)
                };
                ensure!(
                    view.formats.contains(&want),
                    "{profile} {order:?} format list {:?} lacks {want:?}",
                    view.formats
                );
            }
            for (depth, bits, pad) in view.formats.iter().copied() {
                let duplicate = view
                    .formats
                    .iter()
                    .filter(|(other, _, _)| *other == depth)
                    .count();
                ensure!(
                    duplicate == 1,
                    "{profile} {order:?} depth {depth} has {duplicate} formats"
                );
                ensure!(pad == 32, "{profile} {order:?} depth {depth} pad is {pad}");
                let want_bits = match depth {
                    1 => 1,
                    4 | 8 => 8,
                    24 | 32 => 32,
                    other => return Err(format!("unexpected format depth {other}")),
                };
                ensure!(
                    bits == want_bits,
                    "{profile} {order:?} depth {depth} pins {bits} bits per pixel"
                );
            }
            ensure!(
                view.depths.len() == 5,
                "{profile} {order:?} advertises {} screen depths: {:?}",
                view.depths.len(),
                view.depths
            );
            ensure!(
                view.depths
                    .iter()
                    .filter(|(depth, visuals)| *depth == 24 && *visuals == 1)
                    .count()
                    == 1,
                "{profile} {order:?} lacks the sole depth-24 visual: {:?}",
                view.depths
            );
            for depth in [1u8, 4, 8, 32] {
                ensure!(
                    view.depths.contains(&(depth, 0)),
                    "{profile} {order:?} depth {depth} is not visual-free: {:?}",
                    view.depths
                );
            }
            ensure!(
                view.depths
                    .iter()
                    .filter(|(_, visuals)| *visuals > 0)
                    .count()
                    == 1,
                "{profile} {order:?} has visuals beyond depth 24: {:?}",
                view.depths
            );

            for depth in PROBE_DEPTHS {
                let pixmap = client.xid(depth as u32);
                create_pixmap(&mut client, &mut server, order, pixmap, depth, 7, 3);
                let view = geometry(&mut client, &mut server, order, pixmap);
                ensure!(
                    view.depth == depth && view.width == 7 && view.height == 3,
                    "{profile} {order:?} depth {depth} geometry is {view:?}"
                );
                client.send_and_pump(&mut server, &core_wire::free_pixmap(order, pixmap));
                let error = session::expect_error(
                    &mut client,
                    &mut server,
                    &core_wire::free_pixmap(order, pixmap),
                );
                ensure!(
                    error.code == 4 && error.bad_value == pixmap,
                    "{profile} {order:?} second free answered code {} value {:#x}",
                    error.code,
                    error.bad_value
                );
                create_pixmap(&mut client, &mut server, order, pixmap, depth, 7, 3);
                let view = geometry(&mut client, &mut server, order, pixmap);
                ensure!(
                    view.depth == depth && view.width == 7 && view.height == 3,
                    "{profile} {order:?} reused XID for depth {depth} is {view:?}"
                );
            }

            let root = client.root;
            let pid = client.xid(0x40);
            let error = session::expect_error(
                &mut client,
                &mut server,
                &core_wire::create_pixmap(order, 16, pid, root, 7, 3),
            );
            ensure!(
                error.code == core_wire::ERROR_VALUE && error.bad_value == 16,
                "{profile} {order:?} unadvertised depth answered code {} value {:#x}",
                error.code,
                error.bad_value
            );
        }
    }
    Ok(())
}

/// AC-86 / TC-144: clear, filled, masked and unmasked `ZPixmap` reads at the
/// probe depths, with depth-limited pixels, zero padding and the documented
/// rejection classes.
pub fn probe_depth_pixels__round_trip_with_depth_and_masks() -> Result<(), String> {
    let filled = [
        (
            4u8,
            5u16,
            0xFFFF_FFFFu32,
            0x1234_567Du32,
            0x5u32,
            0xFFFF_FFF3u32,
        ),
        (8u8, 5u16, 0xFFFF_FFFF, 0x1234_56A5, 0x0F, 0xFFFF_FF30),
        (
            32u8,
            5u16,
            0xFFFF_FFFF,
            0xA5A5_5A5A,
            0xFFFF_0000,
            0x5A5A_FFFF,
        ),
    ];
    for (profile, mut server) in [
        ("core-only", default_server()),
        ("SHAPE-only", session::server_with_extensions(0x2)),
        ("RENDER", session::server_with_extensions(ENABLED_RENDER)),
    ] {
        for order in [Order::Le, Order::Be] {
            let mut client = Client::connect(&mut server, order);
            for (depth, width, full_mask, first_foreground, partial_mask, second_foreground) in
                filled
            {
                let pixmap = client.xid(depth as u32 + 0x20);
                let gc = client.xid(depth as u32 + 0x30);
                create_pixmap(&mut client, &mut server, order, pixmap, depth, width, 3);
                let clear =
                    read_zpixmap(&mut client, &mut server, order, pixmap, width, 3, full_mask)?;
                ensure!(
                    clear == expected_rows(depth, width, 3, 0, full_mask),
                    "{profile} {order:?} depth {depth} clear read is not zero rows: {clear:?}"
                );
                let reply = client.roundtrip(
                    &mut server,
                    &core_wire::get_image(order, 2, pixmap, 0, 0, width, 3, full_mask),
                );
                let image = core_wire::parse_image(order, &reply);
                ensure!(
                    image.depth == depth && image.visual == 0,
                    "{profile} {order:?} depth {depth} read reported depth {} visual {:#x}",
                    image.depth,
                    image.visual
                );

                create_fill_gc(
                    &mut client,
                    &mut server,
                    order,
                    gc,
                    pixmap,
                    full_mask,
                    first_foreground,
                );
                client.send_and_pump(
                    &mut server,
                    &core_wire::poly_fill_rectangles(order, pixmap, gc, &[(0, 0, width, 3)]),
                );
                let first = first_foreground & depth_mask(depth);
                let unmasked =
                    read_zpixmap(&mut client, &mut server, order, pixmap, width, 3, full_mask)?;
                ensure!(
                    unmasked == expected_rows(depth, width, 3, first, full_mask),
                    "{profile} {order:?} depth {depth} unmasked fill read as {unmasked:?}"
                );

                client.send_and_pump(
                    &mut server,
                    &core_wire::change_gc(
                        order,
                        gc,
                        core_wire::GC_PLANE_MASK | core_wire::GC_FOREGROUND,
                        &[partial_mask, second_foreground],
                    ),
                );
                client.send_and_pump(
                    &mut server,
                    &core_wire::poly_fill_rectangles(order, pixmap, gc, &[(0, 0, width, 3)]),
                );
                let masked_value = (second_foreground & partial_mask & depth_mask(depth))
                    | (first & !partial_mask & depth_mask(depth));
                let masked =
                    read_zpixmap(&mut client, &mut server, order, pixmap, width, 3, full_mask)?;
                ensure!(
                    masked == expected_rows(depth, width, 3, masked_value, full_mask),
                    "{profile} {order:?} depth {depth} masked fill read as {masked:?}"
                );

                let read_mask = partial_mask;
                let masked_read =
                    read_zpixmap(&mut client, &mut server, order, pixmap, width, 3, read_mask)?;
                ensure!(
                    masked_read == expected_rows(depth, width, 3, masked_value, read_mask),
                    "{profile} {order:?} depth {depth} plane-masked read as {masked_read:?}"
                );

                let window_gc = client.xid(0x50 + depth as u32);
                let root = client.root;
                create_fill_gc(
                    &mut client,
                    &mut server,
                    order,
                    window_gc,
                    root,
                    full_mask,
                    first_foreground,
                );
                let error = session::expect_error(
                    &mut client,
                    &mut server,
                    &core_wire::poly_fill_rectangles(order, pixmap, window_gc, &[(0, 0, width, 3)]),
                );
                ensure!(
                    error.code == core_wire::ERROR_MATCH,
                    "{profile} {order:?} depth {depth} mismatched GC answered code {}",
                    error.code
                );
                // Only solid PolyFillRectangle gains support at these depths.
                let arcs = [core_wire::ArcSpec {
                    x: 0,
                    y: 0,
                    width,
                    height: 3,
                    angle1: 0,
                    angle2: 360 * 64,
                }];
                let error = session::expect_error(
                    &mut client,
                    &mut server,
                    &core_wire::poly_fill_arcs(order, pixmap, gc, &arcs),
                );
                ensure!(
                    error.code == ERROR_IMPLEMENTATION,
                    "{profile} {order:?} depth {depth} PolyFillArc answered code {}",
                    error.code
                );
                let unchanged =
                    read_zpixmap(&mut client, &mut server, order, pixmap, width, 3, full_mask)?;
                ensure!(
                    unchanged == masked,
                    "{profile} {order:?} depth {depth} pixels changed after BadMatch"
                );

                for (format, want) in [
                    (0u8, core_wire::ERROR_VALUE),
                    (1u8, ERROR_IMPLEMENTATION),
                    (3u8, core_wire::ERROR_VALUE),
                ] {
                    let error = session::expect_error(
                        &mut client,
                        &mut server,
                        &core_wire::get_image(order, format, pixmap, 0, 0, width, 3, full_mask),
                    );
                    ensure!(
                        error.code == want,
                        "{profile} {order:?} depth {depth} format {format} answered code {}",
                        error.code
                    );
                }
                let reread =
                    read_zpixmap(&mut client, &mut server, order, pixmap, width, 3, full_mask)?;
                ensure!(
                    reread == masked,
                    "{profile} {order:?} depth {depth} valid reread changed pixels"
                );
            }
        }
    }
    Ok(())
}

/// AC-62 / TC-104 (RENDER off): discovery omits RENDER while depth-8 and
/// depth-32 pixmaps create and read back clear pixels.
pub fn render_absent__core_probe_pixmaps_still_work() -> Result<(), String> {
    for (profile, mut server) in [
        ("core-only", default_server()),
        ("SHAPE-only", session::server_with_extensions(0x2)),
    ] {
        for order in [Order::Le, Order::Be] {
            let mut client = Client::connect(&mut server, order);
            let reply = client.roundtrip(
                &mut server,
                &session::query_extension_request(order, b"RENDER"),
            );
            ensure!(
                reply[8] == 0,
                "{profile} {order:?} discovery still reports RENDER"
            );
            for depth in [8u8, 32] {
                let pixmap = client.xid(0x80 + depth as u32);
                create_pixmap(&mut client, &mut server, order, pixmap, depth, 3, 3);
                let view = geometry(&mut client, &mut server, order, pixmap);
                ensure!(
                    view.depth == depth && view.width == 3 && view.height == 3,
                    "{profile} {order:?} RENDER-off depth {depth} geometry {view:?}"
                );
                let clear = read_zpixmap(&mut client, &mut server, order, pixmap, 3, 3, u32::MAX)?;
                ensure!(
                    clear == expected_rows(depth, 3, 3, 0, u32::MAX),
                    "{profile} {order:?} RENDER-off depth {depth} clear read {clear:?}"
                );
            }
        }
    }
    Ok(())
}
