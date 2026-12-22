//! GTK4 `GSK_RENDERER=cairo` software presentation (C-211, AC-213).
//!
//! GSK's Cairo backend paints ordinary software pixels and uploads them with
//! packed `PutImage` requests, so the presentation path is the profile and the
//! host frame it drives. The realized-renderer observation on a live desktop
//! stays the UAT step; this checks the same profile and pixels headlessly.

use xserver_core::profile::{
    ENABLED_RANDR, ENABLED_RENDER, ENABLED_XFIXES_DAMAGE, ENABLED_XI2, ENABLED_XKB,
};
use xserver_core::{ExtensionRegistry, HostEvent, Server, ServerConfig};

use crate::core_wire;
use crate::ensure;
use crate::session::{query_extension_request, Client, COOKIE};
use crate::wirebytes::{Order, Raw};

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

/// The GTK4 software-presentation profile: `render,xfixes_damage,xkb,randr,xi2` without the
/// shared-memory extension (C-211, C-32).
fn gtk4_server() -> Server {
    let selection =
        ENABLED_RENDER | ENABLED_XFIXES_DAMAGE | ENABLED_XKB | ENABLED_RANDR | ENABLED_XI2;
    let descriptors = xserver_core::profile::select(selection).expect("the GTK4 selection");
    let mut registry = ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).expect("complete descriptor");
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.embedded = true;
    config.limits.frame_credit = 8;
    config.limits.max_leases = 16;
    Server::new(config).expect("GTK4 profile starts")
}

/// `ConfigureWindow` with `CWWidth|CWHeight`.
fn resize(order: Order, window: u32, width: u16, height: u16) -> Vec<u8> {
    Raw::new()
        .u8(12)
        .u8(0)
        .u16(order, 5)
        .u32(order, window)
        .u16(order, 0b1100)
        .pad(2)
        .u32(order, u32::from(width))
        .u32(order, u32::from(height))
        .done()
}

/// A deterministic asymmetric pattern so a row or column swap is visible.
fn pattern(width: u16, height: u16, phase: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..u32::from(height) {
        for x in 0..u32::from(width) {
            let value = (((phase + x) & 0xFF) << 16)
                | (((phase + 47 + y) & 0xFF) << 8)
                | ((phase + 13 + x * 5 + y * 3) & 0xFF);
            pixels.extend_from_slice(&value.to_le_bytes());
        }
    }
    pixels
}

/// Whole rows of a packed pattern.
fn band(pixels: &[u8], width: u16, first_row: u16, rows: u16) -> &[u8] {
    let stride = usize::from(width) * 4;
    &pixels[usize::from(first_row) * stride..usize::from(first_row + rows) * stride]
}

fn image(
    client: &mut Client,
    server: &mut Server,
    window: u32,
    width: u16,
    height: u16,
) -> Vec<u8> {
    let order = client.order;
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(order, 2, window, 0, 0, width, height, u32::MAX),
    );
    core_wire::parse_image(order, &reply).data
}

/// Drain queued host events, returning the last live frame.
fn last_frame(server: &mut Server) -> Option<(xserver_core::SurfaceId, u32, u32, Vec<u8>)> {
    let mut frame = None;
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame {
            surface,
            token,
            width,
            height,
            ..
        } = event
        {
            // `pop_event` moves the buffer into the lease, so read it there.
            let pixels = server
                .frame_pixels(token.0)
                .map(<[u8]>::to_vec)
                .unwrap_or_default();
            frame = Some((surface, width, height, pixels));
            let _ = server.finish_frame(token.0);
        }
    }
    frame
}

fn drain(server: &mut Server) {
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame { token, .. } = event {
            let _ = server.finish_frame(token.0);
        }
    }
}

/// TC-330 / AC-213: the Cairo profile presents packed depth-24 uploads on a
/// live window, and a resize repaints a new surface.
pub fn gtk4_cairo_path__presents_packed_uploads() -> Result<(), String> {
    for order in ORDERS {
        let mut server = gtk4_server();
        let mut client = Client::connect(&mut server, order);
        // The selected profile offers exactly its names.
        for name in [
            b"RENDER".as_slice(),
            b"XFIXES",
            b"DAMAGE",
            b"XKEYBOARD",
            b"RANDR",
            b"XInputExtension",
        ] {
            let reply = client.roundtrip(&mut server, &query_extension_request(order, name));
            ensure!(
                reply[0] == 1 && reply[8] == 1,
                "{order:?} the GTK4 profile dropped {}",
                String::from_utf8_lossy(name)
            );
        }
        // Software rendering needs no GPU or shared-memory extension: the
        // discovery misses are ordinary replies, not X errors.
        for name in [b"DRI3".as_slice(), b"GLX", b"MIT-SHM", b"XFree86-DRI"] {
            let reply = client.roundtrip(&mut server, &query_extension_request(order, name));
            ensure!(
                reply[0] == 1 && reply[8] == 0,
                "{order:?} {} was offered on the Cairo profile",
                String::from_utf8_lossy(name)
            );
            ensure!(
                !client.has_pending(),
                "{order:?} {} discovery raised an X error",
                String::from_utf8_lossy(name)
            );
        }

        let window = client.xid(1);
        let gc = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                5,
                3,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, window, 0, &[]),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        ensure!(!client.has_pending(), "{order:?} the window setup answered");
        drain(&mut server);

        // Two legal packed requests cover the asymmetric 5x3 pattern.
        let first = pattern(5, 3, 0x11);
        for (row, rows) in [(0u16, 1u16), (1, 2)] {
            client.send_and_pump(
                &mut server,
                &core_wire::put_image(
                    order,
                    2,
                    window,
                    gc,
                    5,
                    rows,
                    0,
                    row as i16,
                    0,
                    24,
                    band(&first, 5, row, rows),
                ),
            );
            ensure!(
                !client.has_pending(),
                "{order:?} the row band at {row} answered"
            );
        }
        let readback = image(&mut client, &mut server, window, 5, 3);
        ensure!(
            readback == first,
            "{order:?} the packed upload read back differently"
        );
        let (surface, width, height, pixels) = last_frame(&mut server)
            .ok_or_else(|| format!("{order:?} the upload published no frame"))?;
        ensure!(
            width == 5 && height == 3,
            "{order:?} the live frame is {width}x{height}"
        );
        ensure!(
            pixels == first,
            "{order:?} the live frame does not show the uploaded pixels"
        );

        // A resize repaints a new surface; the old frame cannot prove it.
        client.send_and_pump(&mut server, &resize(order, window, 7, 4));
        let geometry = client.roundtrip(&mut server, &core_wire::get_geometry(order, window));
        let geometry = core_wire::parse_geometry(order, &geometry);
        ensure!(
            geometry.width == 7 && geometry.height == 4,
            "{order:?} the resized window is {}x{}",
            geometry.width,
            geometry.height
        );
        let second = pattern(7, 4, 0x40);
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, window, gc, 7, 4, 0, 0, 0, 24, &second),
        );
        ensure!(!client.has_pending(), "{order:?} the repaint answered");
        let readback = image(&mut client, &mut server, window, 7, 4);
        ensure!(
            readback == second,
            "{order:?} the repaint read back differently"
        );
        let (resized_surface, width, height, pixels) = last_frame(&mut server)
            .ok_or_else(|| format!("{order:?} the repaint published no frame"))?;
        ensure!(
            resized_surface == surface,
            "{order:?} the repaint moved to another surface"
        );
        ensure!(
            width == 7 && height == 4,
            "{order:?} the frame kept the retired surface {width}x{height}"
        );
        ensure!(
            pixels == second,
            "{order:?} the live frame does not show the repainted pixels"
        );
    }
    Ok(())
}

/// One delivered frame, copied out of its lease before returning it.
struct FrameRecord {
    token: u64,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    damage: Vec<xserver_core::Damage>,
}

/// Drain queued host events, returning every frame in delivery order.  Unless
/// `keep_last` holds it back, each lease is returned after its pixels are
/// copied; the held lease stays readable for the caller.
fn take_frames(server: &mut Server, keep_last: bool) -> Vec<FrameRecord> {
    let mut frames = Vec::new();
    while let Some(event) = server.pop_host_event() {
        let HostEvent::Frame {
            token,
            width,
            height,
            damage,
            ..
        } = event
        else {
            continue;
        };
        let pixels = server
            .frame_pixels(token.0)
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        frames.push(FrameRecord {
            token: token.0,
            width,
            height,
            pixels,
            damage,
        });
    }
    for frame in &frames {
        if keep_last && Some(frame.token) == frames.last().map(|last| last.token) {
            continue;
        }
        let _ = server.finish_frame(frame.token);
    }
    frames
}

fn frame_pixel(frame: &FrameRecord, x: u32, y: u32) -> u32 {
    let offset = (y as usize * frame.width as usize + x as usize) * 4;
    u32::from_le_bytes([
        frame.pixels[offset],
        frame.pixels[offset + 1],
        frame.pixels[offset + 2],
        frame.pixels[offset + 3],
    ])
}

fn damaging(frame: &FrameRecord, x: i32, y: i32) -> bool {
    frame.damage.iter().any(|rect| {
        x >= rect.x
            && y >= rect.y
            && x < rect.x + rect.width as i32
            && y < rect.y + rect.height as i32
    })
}

/// TC-285 / AC-178 precondition: the composed frame must pick up a border
/// recolour that no drawing request damaged, even when the same batch only
/// damages another row.
pub fn border_recolour__reaches_the_composed_frame() -> Result<(), String> {
    const OLD: u32 = 0x00FF_0000;
    const NEW: u32 = 0x0000_FF00;
    for order in ORDERS {
        let mut server = gtk4_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        let child = client.xid(2);
        let gc = client.xid(3);
        let root = client.root;
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                8,
                8,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes {
                    background_pixel: Some(0x0011_1111),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                child,
                window,
                1,
                1,
                2,
                2,
                1,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes {
                    background_pixel: Some(0x0022_2222),
                    border_pixel: Some(OLD),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, window, 0, &[]),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, child));
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let mapped = take_frames(&mut server, false);
        let base = mapped
            .last()
            .ok_or_else(|| format!("{order:?} mapping composed no frame"))?;
        ensure!(
            frame_pixel(base, 1, 1) == OLD,
            "{order:?} the child border is {:#010x}, not the created colour",
            frame_pixel(base, 1, 1)
        );

        // Recolour the child border; composition samples it (C-42), so the
        // frame cache cannot be repaired by drawing damage.
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(
                order,
                child,
                &core_wire::WindowAttributes {
                    border_pixel: Some(NEW),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        // Damage only the bottom row: an unrelated, non-overlapping request.
        let row = pattern(8, 1, 0x33);
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, window, gc, 8, 1, 0, 7, 0, 24, &row),
        );
        ensure!(!client.has_pending(), "{order:?} the row upload answered");
        let frames = take_frames(&mut server, false);
        ensure!(
            !frames.is_empty(),
            "{order:?} the recolour published no frame"
        );
        let last = frames.last().expect("checked non-empty");
        ensure!(
            frame_pixel(last, 1, 1) == NEW,
            "{order:?} the frame kept the old border colour"
        );
        ensure!(
            frames.iter().any(|frame| damaging(frame, 1, 1)),
            "{order:?} no frame damage covered the recoloured border"
        );
        // The unrelated row still arrived through the same composed frame.
        ensure!(
            frame_pixel(last, 0, 7) == u32::from_le_bytes([row[0], row[1], row[2], row[3]]),
            "{order:?} the row upload is missing from the composed frame"
        );
    }
    Ok(())
}

/// TC-330 / AC-213 wide surface: damage beyond `i16::MAX` keeps both its
/// pixels and its rectangle when only the damaged span is recomposed.
pub fn wide_span__keeps_pixels_and_damage_beyond_i16() -> Result<(), String> {
    const SURFACE_WIDTH: u16 = 34_000;
    const CHILD_X: i16 = 32_767;
    const CHILD_WIDTH: u16 = 900;
    for order in ORDERS {
        let mut server = gtk4_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        let child = client.xid(2);
        let gc = client.xid(3);
        let root = client.root;
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                SURFACE_WIDTH,
                4,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes {
                    background_pixel: Some(0x0011_1111),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                child,
                window,
                CHILD_X,
                0,
                CHILD_WIDTH,
                4,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes {
                    background_pixel: Some(0x0022_2222),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(&mut server, &core_wire::create_gc(order, gc, child, 0, &[]));
        client.send_and_pump(&mut server, &core_wire::map_window(order, child));
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let mapped = take_frames(&mut server, false);
        let base = mapped
            .last()
            .ok_or_else(|| format!("{order:?} the wide surface composed no frame"))?;
        ensure!(
            base.width == u32::from(SURFACE_WIDTH) && frame_pixel(base, 33_000, 1) == 0x0022_2222,
            "{order:?} the surface beyond i16 is not composed"
        );

        // Draw on the child near its far edge: surface-local x is 33_267.
        let span = pattern(4, 4, 0x55);
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, child, gc, 4, 4, 500, 0, 0, 24, &span),
        );
        ensure!(!client.has_pending(), "{order:?} the far upload answered");
        let frames = take_frames(&mut server, false);
        let last = frames
            .last()
            .ok_or_else(|| format!("{order:?} the far upload published no frame"))?;
        let far_x = CHILD_X as u32 + 500;
        ensure!(
            frame_pixel(last, far_x, 0) != 0x0022_2222,
            "{order:?} the far upload did not reach the frame"
        );
        ensure!(
            frames.iter().any(|frame| damaging(frame, 33_267, 0)),
            "{order:?} damage beyond i16::MAX was narrowed away"
        );
    }
    Ok(())
}

/// AC-108 / TC-179: HIDE releases the composed cache, an already delivered
/// lease stays readable, and the remapped frame is complete again.
pub fn hide_and_remap__keeps_leases_and_recomposes_the_frame() -> Result<(), String> {
    for order in ORDERS {
        let mut server = gtk4_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        let gc = client.xid(2);
        let root = client.root;
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                10,
                10,
                6,
                3,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes {
                    background_pixel: Some(0x0012_1212),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, window, 0, &[]),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let _ = take_frames(&mut server, false);
        let painted = pattern(6, 3, 0x77);
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, window, gc, 6, 3, 0, 0, 0, 24, &painted),
        );
        // Keep the painted lease: HIDE must not invalidate delivered pixels.
        let frames = take_frames(&mut server, true);
        let held = frames
            .last()
            .filter(|frame| frame.width == 6 && frame.height == 3 && frame.pixels == painted)
            .ok_or_else(|| format!("{order:?} the painted frame was not delivered"))?;
        ensure!(
            frames.iter().any(|frame| frame.token == held.token),
            "{order:?} the painted lease disappeared"
        );
        client.send_and_pump(&mut server, &core_wire::unmap_window(order, window));
        let hidden = take_frames(&mut server, false);
        ensure!(hidden.is_empty(), "{order:?} HIDE queued a frame");
        ensure!(
            server.frame_pixels(held.token) == Some(painted.as_slice()),
            "{order:?} HIDE invalidated a delivered lease"
        );
        let _ = server.finish_frame(held.token);

        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let remapped = take_frames(&mut server, false);
        let frame = remapped
            .last()
            .ok_or_else(|| format!("{order:?} the remap composed no frame"))?;
        let readback = image(&mut client, &mut server, window, 6, 3);
        ensure!(
            frame.width == 6 && frame.height == 3 && frame.pixels == readback,
            "{order:?} the remapped frame is not the whole surface"
        );
    }
    Ok(())
}

/// AC-213 wide drawable: a RENDER fill whose changed rows begin beyond
/// `i16::MAX` must keep both its pixels and its damage rectangle.
pub fn render_changed_rows__keep_pixels_and_damage_beyond_i16() -> Result<(), String> {
    const SURFACE_WIDTH: u16 = 40_000;
    const FILL_X: u16 = 32_000;
    const SEED_WIDTH: u16 = 800;
    const FILL_WIDTH: u16 = 3_000;
    const COLOUR: u32 = 0x00FF_0000;
    for order in ORDERS {
        let mut server = gtk4_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        let gc = client.xid(2);
        let picture = client.xid(3);
        let root = client.root;
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                SURFACE_WIDTH,
                4,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, window, 0, &[]),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let _ = take_frames(&mut server, false);

        // Seed the left part of the fill with its final colour, so only rows
        // beyond `i16::MAX` differ and become the reported change.
        let mut seed = Vec::with_capacity(usize::from(SEED_WIDTH) * 4 * 4);
        for _ in 0..usize::from(SEED_WIDTH) * 4 {
            seed.extend_from_slice(&COLOUR.to_le_bytes());
        }
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(
                order,
                2,
                window,
                gc,
                SEED_WIDTH,
                4,
                FILL_X as i16,
                0,
                0,
                24,
                &seed,
            ),
        );
        ensure!(!client.has_pending(), "{order:?} the seed upload answered");
        let _ = take_frames(&mut server, false);

        let (major, _, _) =
            crate::session::extension_identity(&mut client, &mut server, order, b"RENDER")
                .ok_or_else(|| format!("{order:?} RENDER was not discoverable"))?;
        crate::render_protocol::pixmap_picture(
            &mut client,
            &mut server,
            major,
            window,
            picture,
            crate::render_wire::FORMAT_XRGB24,
            0,
            &[],
        );
        crate::render_protocol::fill(
            &mut client,
            &mut server,
            major,
            picture,
            crate::render_wire::Color {
                red: 0xFFFF,
                green: 0,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(FILL_X as i16, 0, FILL_WIDTH, 4)],
        );
        ensure!(!client.has_pending(), "{order:?} the RENDER fill answered");

        let frames = take_frames(&mut server, false);
        let last = frames
            .last()
            .ok_or_else(|| format!("{order:?} the wide RENDER fill published no frame"))?;
        ensure!(
            frames.iter().any(|frame| damaging(frame, 33_000, 0)),
            "{order:?} RENDER damage beyond i16::MAX was narrowed away"
        );
        ensure!(
            frame_pixel(last, 33_000, 0) == COLOUR,
            "{order:?} the changed row beyond i16::MAX is missing"
        );
        ensure!(
            frame_pixel(last, 32_700, 0) == COLOUR,
            "{order:?} the unchanged seeded row is missing"
        );
        ensure!(
            frame_pixel(last, SURFACE_WIDTH as u32 - 500, 0) == 0,
            "{order:?} the RENDER fill wrote past its rectangle"
        );
    }
    Ok(())
}

/// AC-213 wide drawable: a `PutImage` whose written span starts beyond
/// `i16::MAX` after the child cover is removed keeps its pixels and damage.
pub fn put_image_clip__keeps_pixels_and_damage_beyond_i16() -> Result<(), String> {
    const SURFACE_WIDTH: u16 = 35_000;
    const CHILD_WIDTH: u16 = 33_000;
    const DST_X: i16 = 32_000;
    const SPAN: u16 = 3_000;
    for order in ORDERS {
        let mut server = gtk4_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        let child = client.xid(2);
        let gc = client.xid(3);
        let root = client.root;
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                SURFACE_WIDTH,
                1,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                child,
                window,
                0,
                0,
                CHILD_WIDTH,
                1,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes {
                    background_pixel: Some(0x0022_2222),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, window, 0, &[]),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, child));
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let _ = take_frames(&mut server, false);

        // The child covers [0, 33_000); the request spans [32_000, 35_000),
        // so the written span starts at 33_000, beyond `i16::MAX`.
        let span = pattern(SPAN, 1, 0x5A);
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, window, gc, SPAN, 1, DST_X, 0, 0, 24, &span),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the clipped upload answered"
        );

        let frames = take_frames(&mut server, false);
        let last = frames.last().ok_or_else(|| {
            format!("{order:?} the clipped upload beyond i16::MAX published no frame")
        })?;
        let far = u32::from(DST_X as u16) + 2_000;
        let expected = u32::from_le_bytes([
            span[2_000 * 4],
            span[2_000 * 4 + 1],
            span[2_000 * 4 + 2],
            span[2_000 * 4 + 3],
        ]);
        ensure!(
            frame_pixel(last, far, 0) == expected,
            "{order:?} the clipped span beyond i16::MAX is missing"
        );
        ensure!(
            frames.iter().any(|frame| damaging(frame, far as i32, 0)),
            "{order:?} PutImage damage beyond i16::MAX was narrowed away"
        );
        ensure!(
            frame_pixel(last, 20_000, 0) == 0x0022_2222,
            "{order:?} the child cover changed"
        );
    }
    Ok(())
}
