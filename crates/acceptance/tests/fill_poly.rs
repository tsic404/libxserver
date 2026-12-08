//! A convex `FillPoly` on a mapped depth-24 window paints the pixels inside a
//! partial clip and reports the fill through DAMAGE and the next host frame;
//! rejected operands change neither pixels nor damage.
//!
//! Covers design AC-163 / TC-268 under the frozen
//! `tsic/libxserver-design@f01e22f536c7b6637b0d186f1dab0334a0db0f29`
//! (C-159).

use std::collections::BTreeSet;

use xserver_core::{HostEvent, Server, ENABLED_XFIXES_DAMAGE};

use acceptance::core_wire::{self, WindowAttributes, INPUT_OUTPUT};
use acceptance::ensure;
use acceptance::session::{self, extension_identity, Client};
use acceptance::shape_wire as shape;
use acceptance::wirebytes::Order;
use acceptance::xfixes_damage_wire as dmg;

fn opposite(order: Order) -> Order {
    match order {
        Order::Le => Order::Be,
        Order::Be => Order::Le,
    }
}

/// The XFIXES/DAMAGE profile behind the embedded drive loop with one frame of
/// credit, so each committed fill stays queued until it is observed.
fn server_with_clip_and_damage() -> Server {
    let descriptors = xserver_core::profile::select(ENABLED_XFIXES_DAMAGE)
        .expect("linked selection is available");
    let mut registry = xserver_core::ExtensionRegistry::new();
    for descriptor in descriptors {
        registry
            .register(descriptor)
            .expect("selected descriptor is complete");
    }
    let mut config = xserver_core::ServerConfig::new(session::COOKIE);
    config.registry = registry;
    config.embedded = true;
    config.limits.frame_credit = 1;
    Server::new(config).expect("selected profile starts")
}

fn commit(client: &mut Client, server: &mut Server, request: &[u8]) {
    client.send_and_pump(server, request);
    assert!(!client.has_pending(), "request produced a packet");
}

fn expect_error(client: &mut Client, server: &mut Server, request: &[u8], code: u8) {
    client.send_and_pump(server, request);
    let packet = client.packet();
    assert_eq!(packet[0], 0, "expected an X error packet");
    assert_eq!(
        packet[1],
        code,
        "expected X error {code}, got {} (bad {:#x}, major {}, minor {})",
        packet[1],
        client.order.u32(&packet[4..8]),
        packet.get(10).copied().unwrap_or(0),
        client.order.u16(&packet[8..10]),
    );
}

fn drain_damage(client: &mut Client, base: u8) -> Vec<dmg::DamageEvent> {
    let order = client.order;
    let mut events = Vec::new();
    while client.has_pending() {
        let bytes = client.event();
        if bytes[0] == base {
            events.push(dmg::parse_damage_event(order, &bytes));
        }
    }
    events
}

fn damage_pixels(events: &[dmg::DamageEvent]) -> BTreeSet<(i32, i32)> {
    let mut pixels = BTreeSet::new();
    for event in events {
        let (x0, y0) = (i32::from(event.area.x), i32::from(event.area.y));
        for y in y0..y0 + i32::from(event.area.height) {
            for x in x0..x0 + i32::from(event.area.width) {
                pixels.insert((x, y));
            }
        }
    }
    pixels
}

fn settle_frames(server: &mut Server) {
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame { token, .. } = event {
            let _ = server.finish_frame(token.0);
        }
    }
    assert!(server.peek_host_event().is_none(), "settle left an event");
}

fn next_frame(server: &mut Server) -> (Vec<xserver_core::Damage>, u64) {
    let (damage, token) = server
        .pop_host_event()
        .and_then(|event| match event {
            HostEvent::Frame { token, damage, .. } => Some((damage, token.0)),
            _ => None,
        })
        .expect("the admitted fill queued one host frame");
    assert!(
        server.peek_host_event().is_none(),
        "more than one host frame was queued"
    );
    (damage, token)
}

fn lease_pixels(server: &mut Server, token: u64) -> Vec<u8> {
    let pixels = server.frame_pixels(token).expect("frame lease").to_vec();
    let _ = server.finish_frame(token);
    pixels
}

fn assert_no_frame(server: &mut Server) {
    assert!(
        server.peek_host_event().is_none(),
        "a rejected fill queued a host frame"
    );
}

fn frame_pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let offset = ((y * width + x) * 4) as usize;
    [pixels[offset], pixels[offset + 1], pixels[offset + 2]]
}

fn damage_covers(damage: &[xserver_core::Damage], x: u32, y: u32) -> bool {
    damage.iter().any(|rect| {
        i64::from(x) >= i64::from(rect.x)
            && i64::from(y) >= i64::from(rect.y)
            && i64::from(x) < i64::from(rect.x) + i64::from(rect.width)
            && i64::from(y) < i64::from(rect.y) + i64::from(rect.height)
    })
}

fn sync_reply(client: &mut Client, server: &mut Server, request: &[u8]) -> Vec<u8> {
    client.send_and_pump(server, request);
    loop {
        let packet = client.packet();
        if packet[0] == 1 {
            return packet;
        }
        assert_ne!(packet[0], 0, "request failed with code {}", packet[1]);
        client.buffer_event(packet);
    }
}

fn read_pixel(client: &mut Client, server: &mut Server, drawable: u32, x: i16, y: i16) -> u32 {
    let order = client.order;
    let reply = sync_reply(
        client,
        server,
        &core_wire::get_image(order, 2, drawable, x, y, 1, 1, 0x00FF_FFFF),
    );
    let image = core_wire::parse_image(order, &reply);
    assert!(image.data.len() >= 4, "GetImage returned no pixel");
    u32::from_le_bytes([image.data[0], image.data[1], image.data[2], image.data[3]]) & 0x00FF_FFFF
}

/// Read the whole 8x6 pixmap in the depth-appropriate `GetImage` format.
fn read_pixmap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    pixmap: u32,
    depth: u8,
) -> Vec<u8> {
    let (format, mask) = if depth == 1 {
        (0, 0xFFFF_FFFF)
    } else {
        (2, 0x00FF_FFFF)
    };
    let reply = sync_reply(
        client,
        server,
        &core_wire::get_image(order, format, pixmap, 0, 0, 8, 6, mask),
    );
    core_wire::parse_image(order, &reply).data
}

#[test]
fn convex_polygon_fill__paints_interior_clips_edges_and_damages_frame() -> Result<(), String> {
    // The triangle (1,1)-(11,1)-(1,9) crosses every row 1..8. The GC clip
    // keeps x < 7, which cuts off the right part of the path.
    let inside = |x: i32, y: i32| {
        let center_x = x as f64 + 0.5;
        let center_y = y as f64 + 0.5;
        center_x > 1.0 && center_y > 1.0 && (center_x - 1.0) / 10.0 + (center_y - 1.0) / 8.0 < 1.0
    };
    let painted: BTreeSet<(i32, i32)> = (0..12)
        .flat_map(|x| (0..10).map(move |y| (x, y)))
        .filter(|&(x, y)| x < 7 && inside(x, y))
        .collect();
    // The polygon's tight bounds clipped by the GC region. Damage may cover
    // pixels the path does not, but must stay inside the destination clip
    // (C-79).
    let damage_bounds: BTreeSet<(i32, i32)> =
        (1..7).flat_map(|x| (1..9).map(move |y| (x, y))).collect();

    for order in [Order::Le, Order::Be] {
        let mut server = server_with_clip_and_damage();
        let mut writer = Client::connect(&mut server, order);
        let mut watcher = Client::connect(&mut server, opposite(order));
        let watcher_order = watcher.order;

        let (xfixes_major, _, _) = extension_identity(&mut writer, &mut server, order, b"XFIXES")
            .expect("XFIXES is discoverable");
        let (damage_major, _, _) = extension_identity(&mut writer, &mut server, order, b"DAMAGE")
            .expect("DAMAGE is discoverable");
        let _ = writer.roundtrip(
            &mut server,
            &dmg::query_version(order, xfixes_major, 0, 2, 0),
        );
        let _ = writer.roundtrip(
            &mut server,
            &dmg::damage_query_version(order, damage_major, 1, 1),
        );
        let _ = watcher.roundtrip(
            &mut server,
            &dmg::query_version(watcher_order, xfixes_major, 0, 2, 0),
        );
        let _ = watcher.roundtrip(
            &mut server,
            &dmg::damage_query_version(watcher_order, damage_major, 1, 1),
        );
        let damage_base = server
            .registry()
            .find_name(b"DAMAGE")
            .and_then(|extension| extension.event_base)
            .expect("DAMAGE event base");

        let root = writer.root;
        let window = writer.xid(0x0300);
        commit(
            &mut writer,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                12,
                10,
                0,
                INPUT_OUTPUT,
                &WindowAttributes {
                    background_pixel: Some(0x0000_0000),
                    ..WindowAttributes::default()
                },
            ),
        );
        commit(
            &mut writer,
            &mut server,
            &core_wire::map_window(order, window),
        );
        settle_frames(&mut server);

        // A monitor on a viewable window starts with the visible interior as
        // damage (C-79); drain that before the fill under test.
        let monitor = watcher.xid(0x0310);
        watcher.send_and_pump(
            &mut server,
            &dmg::damage_create(
                watcher_order,
                damage_major,
                monitor,
                window,
                dmg::LEVEL_RAW_RECTANGLES,
            ),
        );
        let initial = damage_pixels(&drain_damage(&mut watcher, damage_base));
        let interior: BTreeSet<(i32, i32)> =
            (0..12).flat_map(|x| (0..10).map(move |y| (x, y))).collect();
        ensure!(
            initial == interior,
            "{order:?} monitor start reported {initial:?} instead of the interior"
        );

        let gc = writer.xid(0x0320);
        commit(
            &mut writer,
            &mut server,
            &core_wire::create_gc(order, gc, window, core_wire::GC_FOREGROUND, &[0x00FF_FFFF]),
        );
        let clip = writer.xid(0x0330);
        commit(
            &mut writer,
            &mut server,
            &dmg::create_region(order, xfixes_major, clip, &[shape::rect(0, 0, 7, 10)]),
        );
        commit(
            &mut writer,
            &mut server,
            &dmg::set_gc_clip_region(order, xfixes_major, gc, clip, 0, 0),
        );

        let points = [(1i16, 1i16), (11, 1), (1, 9)];
        commit(
            &mut writer,
            &mut server,
            &core_wire::fill_poly(order, window, gc, 2, 0, &points),
        );

        let damage = damage_pixels(&drain_damage(&mut watcher, damage_base));
        ensure!(
            painted.is_subset(&damage),
            "{order:?} DAMAGE {damage:?} misses painted pixels {painted:?}"
        );
        ensure!(
            damage.is_subset(&damage_bounds),
            "{order:?} DAMAGE {damage:?} left the destination clip {damage_bounds:?}"
        );

        let (frame_damage, token) = next_frame(&mut server);
        let frame_pixels = lease_pixels(&mut server, token);
        ensure!(
            frame_pixels.len() == 12 * 10 * 4,
            "{order:?} frame is not 12x10x4"
        );
        let white = [0xFF, 0xFF, 0xFF];
        let black = [0, 0, 0];
        for y in 0..10u32 {
            for x in 0..12u32 {
                let is_painted = painted.contains(&(x as i32, y as i32));
                let want = if is_painted { white } else { black };
                ensure!(
                    frame_pixel(&frame_pixels, 12, x, y) == want,
                    "{order:?} frame pixel ({x},{y}) is {:?}, want {want:?}",
                    frame_pixel(&frame_pixels, 12, x, y)
                );
                if is_painted {
                    ensure!(
                        damage_covers(&frame_damage, x, y),
                        "{order:?} frame damage {frame_damage:?} misses ({x},{y})"
                    );
                }
            }
        }
        for rect in &frame_damage {
            ensure!(
                rect.x >= 0
                    && rect.y >= 0
                    && i64::from(rect.x) + i64::from(rect.width) <= 12
                    && i64::from(rect.y) + i64::from(rect.height) <= 10,
                "{order:?} frame damage {rect:?} leaves the window"
            );
        }

        // Interior, clipped and exterior read-back pixels.
        ensure!(
            read_pixel(&mut writer, &mut server, window, 2, 2) == 0x00FF_FFFF,
            "{order:?} the interior pixel was not filled"
        );
        ensure!(
            read_pixel(&mut writer, &mut server, window, 8, 2) == 0,
            "{order:?} the clipped pixel changed"
        );
        ensure!(
            read_pixel(&mut writer, &mut server, window, 10, 8) == 0,
            "{order:?} the exterior pixel changed"
        );

        // Rejected operands: an out-of-range shape, then the well-framed but
        // unadmitted `Previous` coordinate mode. Neither changes pixels,
        // DAMAGE or a frame (C-12, C-13, C-159).
        expect_error(
            &mut writer,
            &mut server,
            &core_wire::fill_poly(order, window, gc, 3, 0, &points),
            core_wire::ERROR_VALUE,
        );
        assert_no_frame(&mut server);
        ensure!(
            drain_damage(&mut watcher, damage_base).is_empty(),
            "{order:?} an invalid shape produced DamageNotify"
        );
        ensure!(
            read_pixel(&mut writer, &mut server, window, 2, 2) == 0x00FF_FFFF,
            "{order:?} an invalid shape changed pixels"
        );

        expect_error(
            &mut writer,
            &mut server,
            &core_wire::fill_poly(order, window, gc, 2, 1, &points),
            core_wire::ERROR_IMPLEMENTATION,
        );
        assert_no_frame(&mut server);
        ensure!(
            drain_damage(&mut watcher, damage_base).is_empty(),
            "{order:?} Previous coordinates produced DamageNotify"
        );
        ensure!(
            read_pixel(&mut writer, &mut server, window, 2, 2) == 0x00FF_FFFF,
            "{order:?} Previous coordinates changed pixels"
        );

        // Fewer than three points touch no pixel and queue no frame.
        let short = [(2i16, 2i16), (5, 5)];
        commit(
            &mut writer,
            &mut server,
            &core_wire::fill_poly(order, window, gc, 0, 0, &short),
        );
        assert_no_frame(&mut server);
        ensure!(
            drain_damage(&mut watcher, damage_base).is_empty(),
            "{order:?} a two-point path produced DamageNotify"
        );
        ensure!(
            read_pixel(&mut writer, &mut server, window, 2, 2) == 0x00FF_FFFF,
            "{order:?} a two-point path changed pixels"
        );
    }
    Ok(())
}

#[test]
fn polygon_fill__applies_raster_function_plane_mask_and_foreground() -> Result<(), String> {
    let background = 0x0012_3456;
    let after_and = 0x0012_0056;
    let after_plane_copy = 0x0012_FF56;
    let points = [(1i16, 1i16), (9, 1), (1, 3)];

    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let window = client.xid(0x0400);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                10,
                5,
                0,
                INPUT_OUTPUT,
                &WindowAttributes {
                    background_pixel: Some(background),
                    ..WindowAttributes::default()
                },
            ),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::map_window(order, window),
        );

        // GXand keeps only the foreground's red and blue bits.
        let gc = client.xid(0x0410);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                gc,
                window,
                core_wire::GC_FUNCTION | core_wire::GC_PLANE_MASK | core_wire::GC_FOREGROUND,
                &[1, 0x00FF_FFFF, 0x00FF_00FF],
            ),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::fill_poly(order, window, gc, 2, 0, &points),
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 2, 2) == after_and,
            "{order:?} GXand produced the wrong interior pixel"
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 8, 4) == background,
            "{order:?} GXand changed an exterior pixel"
        );

        // Copy under a green-only plane mask changes only the green channel.
        commit(
            &mut client,
            &mut server,
            &core_wire::change_gc(
                order,
                gc,
                core_wire::GC_FUNCTION | core_wire::GC_PLANE_MASK | core_wire::GC_FOREGROUND,
                &[3, 0x0000_FF00, 0x0000_FF00],
            ),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::fill_poly(order, window, gc, 2, 0, &points),
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 2, 2) == after_plane_copy,
            "{order:?} plane-mask copy produced the wrong interior pixel"
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 8, 4) == background,
            "{order:?} plane-mask copy changed an exterior pixel"
        );
    }
    Ok(())
}

/// C-159 grants polygons on depth-24 `InputOutput` windows only: a pixmap at
/// any supported depth is a valid drawable but outside the subset, so the
/// request is rejected before pixels, DAMAGE or a frame.
#[test]
fn pixmap_fill_poly__rejects_all_depths_without_pixels_or_damage() -> Result<(), String> {
    let points = [(1i16, 1i16), (7, 1), (1, 5)];

    for order in [Order::Le, Order::Be] {
        let mut server = server_with_clip_and_damage();
        let mut writer = Client::connect(&mut server, order);
        let mut watcher = Client::connect(&mut server, opposite(order));
        let watcher_order = watcher.order;

        let (xfixes_major, _, _) = extension_identity(&mut writer, &mut server, order, b"XFIXES")
            .expect("XFIXES is discoverable");
        let (damage_major, _, _) = extension_identity(&mut writer, &mut server, order, b"DAMAGE")
            .expect("DAMAGE is discoverable");
        let _ = writer.roundtrip(
            &mut server,
            &dmg::query_version(order, xfixes_major, 0, 2, 0),
        );
        let _ = writer.roundtrip(
            &mut server,
            &dmg::damage_query_version(order, damage_major, 1, 1),
        );
        let _ = watcher.roundtrip(
            &mut server,
            &dmg::query_version(watcher_order, xfixes_major, 0, 2, 0),
        );
        let _ = watcher.roundtrip(
            &mut server,
            &dmg::damage_query_version(watcher_order, damage_major, 1, 1),
        );
        let damage_base = server
            .registry()
            .find_name(b"DAMAGE")
            .and_then(|extension| extension.event_base)
            .expect("DAMAGE event base");

        let root = writer.root;
        for depth in [1u8, 4, 8, 24, 32] {
            let pixmap = writer.xid(0x0500 + u32::from(depth));
            commit(
                &mut writer,
                &mut server,
                &core_wire::create_pixmap(order, depth, pixmap, root, 8, 6),
            );
            let gc = writer.xid(0x0600 + u32::from(depth));
            commit(
                &mut writer,
                &mut server,
                &core_wire::create_gc(order, gc, pixmap, core_wire::GC_FOREGROUND, &[1]),
            );
            let monitor = watcher.xid(0x0700 + u32::from(depth));
            watcher.send_and_pump(
                &mut server,
                &dmg::damage_create(
                    watcher_order,
                    damage_major,
                    monitor,
                    pixmap,
                    dmg::LEVEL_RAW_RECTANGLES,
                ),
            );
            ensure!(
                drain_damage(&mut watcher, damage_base).is_empty(),
                "{order:?} depth {depth} pixmap monitor started with damage"
            );

            // Paint every pixel with foreground 1 so a rejected polygon that
            // clears or repaints is visible, then drain that fill's damage.
            commit(
                &mut writer,
                &mut server,
                &core_wire::poly_fill_rectangles(order, pixmap, gc, &[(0, 0, 8, 6)]),
            );
            drain_damage(&mut watcher, damage_base);
            let before = read_pixmap(&mut writer, &mut server, order, pixmap, depth);
            ensure!(
                before.iter().any(|byte| *byte != 0),
                "{order:?} depth {depth} pixmap prefill left no pixel set"
            );

            expect_error(
                &mut writer,
                &mut server,
                &core_wire::fill_poly(order, pixmap, gc, 2, 0, &points),
                core_wire::ERROR_IMPLEMENTATION,
            );
            assert_no_frame(&mut server);
            ensure!(
                drain_damage(&mut watcher, damage_base).is_empty(),
                "{order:?} a depth {depth} pixmap fill produced DamageNotify"
            );
            let after = read_pixmap(&mut writer, &mut server, order, pixmap, depth);
            ensure!(
                after == before,
                "{order:?} a rejected depth {depth} pixmap fill changed pixels"
            );
        }
    }
    Ok(())
}
