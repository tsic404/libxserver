//! A core or MIT-SHM `PutImage` on a shaped mapped window with a GC clip
//! region reports exactly the in-clip pixels, and fully clipped repeats change
//! nothing.
//!
//! Covers design TC-209 / AC-126 (frozen
//! `tsic/libxserver-design@4b00a1cf91efcb702f7d7cbd453077cb9d7548bd`,
//! `docs/03-acceptance.md` line 1127).
//!
//! Two independent wire clients (one `l`, one `B`) drive a shaped, mapped
//! InputOutput window carrying a DAMAGE monitor and a GC whose clip region
//! excludes part of the window. A core `PutImage` — and, for cross-path
//! comparison, a MIT-SHM `PutImage` of the same pixels — is uploaded twice:
//!
//!   1. partially clipped: only the in-clip pixels change, and both the
//!      DAMAGE report and the next host frame carry exactly the written area;
//!   2. fully clipped: no pixel changes, no `DamageNotify`, and the next host
//!      frame carries no damage.
//!
//! Requests and replies are assembled and parsed from fixed offsets in
//! `core_wire` / `shm_wire` / `xfixes_damage_wire` / `shape_wire`; the server's
//! own codecs are never used to build or decode a packet.

use std::collections::BTreeSet;

use xserver_core::{HostEvent, Server, ENABLED_SHAPE, ENABLED_SHM, ENABLED_XFIXES_DAMAGE};

use acceptance::core_wire::{self, WindowAttributes, INPUT_OUTPUT};
use acceptance::ensure;
use acceptance::session::{self, extension_identity, Client};
use acceptance::shape_wire as shape;
use acceptance::shm_wire;
use acceptance::wirebytes::Order;
use acceptance::xfixes_damage_wire as dmg;

// --- independent helpers ----------------------------------------------------

fn opposite(order: Order) -> Order {
    match order {
        Order::Le => Order::Be,
        Order::Be => Order::Le,
    }
}

/// `xfixes`+`damage` plus `bits`, behind the embedded drive loop with one
/// frame of credit so each host frame stays queued until it is observed.
fn server_with(bits: u32) -> Server {
    let enabled = ENABLED_XFIXES_DAMAGE | bits;
    let descriptors =
        xserver_core::profile::select(enabled).expect("linked selection is available");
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

/// Pump one request that has no reply. Ordinary events on the connection are
/// drained; an error packet fails the probe.
fn commit(client: &mut Client, server: &mut Server, request: &[u8]) {
    commit_ctx(client, server, request, "void request");
}

fn commit_ctx(client: &mut Client, server: &mut Server, request: &[u8], what: &str) {
    client.send_and_pump(server, request);
    let order = client.order;
    while client.has_pending() {
        let packet = client.packet();
        assert_ne!(
            packet[0],
            0,
            "{what} failed: code {} bad {:#x} minor {} major {} opcode {}",
            packet.get(1).copied().unwrap_or(0),
            order.u32(&packet[4..8]),
            order.u16(&packet[8..10]),
            packet.get(10).copied().unwrap_or(0),
            packet.get(11).copied().unwrap_or(0),
        );
    }
}

/// Round trip a reply request on `client`, keeping events for the caller.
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

/// The host frame lease stores opaque pixels as B, G, R, X.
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

fn rects(list: &[(i16, i16, u16, u16)]) -> Vec<shape::Rect> {
    list.iter()
        .map(|(x, y, w, h)| shape::rect(*x, *y, *w, *h))
        .collect()
}

fn set_shape(
    client: &mut Client,
    server: &mut Server,
    major: u8,
    window: u32,
    list: &[(i16, i16, u16, u16)],
) {
    let order = client.order;
    commit(
        client,
        server,
        &shape::rectangles(
            order,
            major,
            shape::OP_SET,
            shape::KIND_BOUNDING,
            shape::ORDERING_UNSORTED,
            window,
            0,
            0,
            &rects(list),
        ),
    );
}

fn make_region(
    client: &mut Client,
    server: &mut Server,
    major: u8,
    index: u32,
    list: &[(i16, i16, u16, u16)],
) -> u32 {
    let order = client.order;
    let region = client.xid(index);
    commit_ctx(
        client,
        server,
        &dmg::create_region(order, major, region, &rects(list)),
        "create_region",
    );
    region
}

/// Retire every queued host frame so the surface's initial upsert frame is
/// settled before the writes under test, then assert the queue is empty.
fn settle_frames(server: &mut Server) {
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame { token, .. } = event {
            let _ = server.finish_frame(token.0);
        }
    }
    assert!(
        server.peek_host_event().is_none(),
        "settle left a host event queued"
    );
}

/// Copy the pixel lease `pop_host_event` moved out of the frame, then return
/// the credit so the next write can queue another frame.
fn lease_pixels(server: &mut Server, token: u64) -> Vec<u8> {
    let pixels = server.frame_pixels(token).expect("frame lease").to_vec();
    let _ = server.finish_frame(token);
    pixels
}

/// The single queued host frame: its damage and credit token. The embedded
/// bound holds one frame, so exactly one is queued per admitted write.
fn next_frame(server: &mut Server) -> (Vec<xserver_core::Damage>, u64) {
    let (damage, token) = server
        .pop_host_event()
        .and_then(|event| match event {
            HostEvent::Frame { token, damage, .. } => Some((damage, token.0)),
            _ => None,
        })
        .expect("the admitted write queued exactly one host frame");
    assert!(
        server.peek_host_event().is_none(),
        "more than one host frame was queued"
    );
    (damage, token)
}

/// A write that changes nothing queues no host frame.
fn assert_no_frame(server: &mut Server) {
    assert!(
        server.peek_host_event().is_none(),
        "a no-op write queued a host frame"
    );
}

fn drain(client: &mut Client, base: u8) -> Vec<dmg::DamageEvent> {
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

/// 6x4 source image, every pixel a distinct opaque colour.
fn source_pixels(width: u16, height: u16) -> Vec<Vec<u32>> {
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| 0x0101_0101u32.wrapping_mul(u32::from(1 + 0x10 * y + x)))
                .collect()
        })
        .collect()
}

fn packed(pixels: &[Vec<u32>], width: u16, height: u16) -> Vec<u8> {
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for row in &pixels[..height as usize] {
        for pixel in &row[..width as usize] {
            data.extend_from_slice(&pixel.to_le_bytes());
        }
    }
    data
}

/// Everything the carriers below share: the shaped, mapped window, its GC
/// with the clipping region, and the DAMAGE monitor on the opposite-order
/// connection. `bits` selects the extensions enabled after the DAMAGE pair.
struct Scene {
    server: Server,
    writer: Client,
    watcher: Client,
    window: u32,
    gc: u32,
    xfixes_major: u8,
    damage_base: u8,
    expected: BTreeSet<(i32, i32)>,
}

fn scene(order: Order, bits: u32) -> Scene {
    // The clipped write can change only these destination pixels: the GC clip
    // keeps rows 2..4 and the SHAPE bounding keeps columns 1..8.
    let expected: BTreeSet<(i32, i32)> = (2..4).flat_map(|y| (1..6).map(move |x| (x, y))).collect();

    let mut server = server_with(bits);
    let mut writer = Client::connect(&mut server, order);
    let mut watcher = Client::connect(&mut server, opposite(order));
    let watcher_order = watcher.order;

    let (xfixes_major, _, _) = extension_identity(&mut writer, &mut server, order, b"XFIXES")
        .expect("XFIXES is discoverable");
    let (damage_major, _, _) = extension_identity(&mut writer, &mut server, order, b"DAMAGE")
        .expect("DAMAGE is discoverable");
    let (shape_major, _, _) = extension_identity(&mut writer, &mut server, order, b"SHAPE")
        .expect("SHAPE is discoverable");

    // Both extension identities negotiate on each connection before any
    // region or monitor request is served.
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
    let window = writer.xid(0x0500);
    commit(
        &mut writer,
        &mut server,
        &core_wire::create_window(
            order,
            window,
            root,
            0,
            0,
            8,
            6,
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

    // The bounding shape leaves column 0 uncovered; a write reaching it is
    // clipped by SHAPE while the GC clip drops the top rows.
    set_shape(
        &mut writer,
        &mut server,
        shape_major,
        window,
        &[(1, 0, 7, 6)],
    );

    settle_frames(&mut server);

    settle_frames(&mut server);
    drain(&mut writer, 0xff);
    drain(&mut watcher, 0xff);

    // The watcher owns so its notifications land on a
    // connection the writer never round trips.
    let monitor = watcher.xid(0x0510);
    commit(
        &mut watcher,
        &mut server,
        &dmg::damage_create(
            watcher_order,
            damage_major,
            monitor,
            window,
            dmg::LEVEL_RAW_RECTANGLES,
        ),
    );

    let gc = writer.xid(0x0530);
    commit(
        &mut writer,
        &mut server,
        &core_wire::create_gc(order, gc, window, 0, &[]),
    );

    let clip = make_region(
        &mut writer,
        &mut server,
        xfixes_major,
        0x0520,
        &[(0, 2, 8, 4)],
    );
    commit_ctx(
        &mut writer,
        &mut server,
        &dmg::set_gc_clip_region(order, xfixes_major, gc, clip, 0, 0),
        "set_gc_clip(clip)",
    );

    Scene {
        server,
        writer,
        watcher,
        window,
        gc,
        xfixes_major,
        damage_base,
        expected,
    }
}

#[test]
fn clipped_put_image_on_shaped_window__reports_clip_and_fully_clipped_repeat_changes_nothing(
) -> Result<(), String> {
    let width = 6u16;
    let height = 4u16;

    for order in [Order::Le, Order::Be] {
        let Scene {
            mut server,
            mut writer,
            mut watcher,
            window,
            gc,
            xfixes_major,
            damage_base,
            expected,
        } = scene(order, ENABLED_SHAPE);
        let pixels = source_pixels(width, height);
        let data = packed(&pixels, width, height);

        // --- 1. partially clipped core PutImage ----------------------------
        commit(
            &mut writer,
            &mut server,
            &core_wire::put_image(order, 2, window, gc, width, height, 0, 0, 0, 24, &data),
        );

        let written = damage_pixels(&drain(&mut watcher, damage_base));
        ensure!(
            written == expected,
            "{order:?} partial-clip DAMAGE covered {written:?} instead of {expected:?}"
        );

        let (frame_damage, token) = next_frame(&mut server);
        let frame_pixels = lease_pixels(&mut server, token);
        ensure!(
            frame_pixels.len() == 8 * 6 * 4,
            "{order:?} frame is not 8x6x4"
        );
        for y in 0..6u32 {
            for x in 0..8u32 {
                // dst (0,0): the frame pixel at (x,y) carries source (x,y);
                // the lease stores it B, G, R, X.
                let want = if expected.contains(&(x as i32, y as i32)) {
                    let pixel = pixels[y as usize][x as usize];
                    [pixel as u8, (pixel >> 8) as u8, (pixel >> 16) as u8]
                } else {
                    [0, 0, 0]
                };
                let got = frame_pixel(&frame_pixels, 8, x, y);
                ensure!(
                    got == want,
                    "{order:?} frame pixel ({x},{y}) got {got:?} want {want:?}"
                );
                ensure!(
                    damage_covers(&frame_damage, x, y) == expected.contains(&(x as i32, y as i32)),
                    "{order:?} frame damage {frame_damage:?} disagrees at ({x},{y})"
                );
            }
        }

        // --- 2. the same write again, now fully clipped --------------------
        let empty = make_region(&mut writer, &mut server, xfixes_major, 0x0521, &[]);
        commit_ctx(
            &mut writer,
            &mut server,
            &dmg::set_gc_clip_region(order, xfixes_major, gc, empty, 0, 0),
            "set_gc_clip(empty)",
        );
        commit(
            &mut writer,
            &mut server,
            &core_wire::put_image(order, 2, window, gc, width, height, 0, 0, 0, 24, &data),
        );
        ensure!(
            drain(&mut watcher, damage_base).is_empty(),
            "{order:?} a fully clipped PutImage produced DamageNotify"
        );
        // A fully clipped repeat writes nothing, so it queues no frame.
        assert_no_frame(&mut server);
        // The read-back is still the first write: dst (3,3) carries source
        // (3,3), unchanged by the fully clipped repeat.
        let want = pixels[3][3] & 0x00FF_FFFF;
        let pixel = read_pixel(&mut watcher, &mut server, window, 3, 3);
        ensure!(
            pixel == want,
            "{order:?} repeat changed the read-back pixel: got {pixel:#x} want {want:#x}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn clipped_shm_put_image_on_shaped_window__reports_the_same_partial_clip_as_the_core_path(
) -> Result<(), String> {
    let width = 6u16;
    let height = 4u16;

    for order in [Order::Le, Order::Be] {
        let Scene {
            mut server,
            mut writer,
            mut watcher,
            window,
            gc,
            damage_base,
            expected,
            ..
        } = scene(order, ENABLED_SHAPE | ENABLED_SHM);
        let (shm_major, _, _) = extension_identity(&mut writer, &mut server, order, b"MIT-SHM")
            .expect("MIT-SHM is discoverable");
        let pixels = source_pixels(width, height);
        let data = packed(&pixels, width, height);
        let want = pixels[3][3] & 0x00FF_FFFF;

        // --- the MIT-SHM path clips and reports identically ----------------
        let segment = shm_wire::Segment::create(4096);
        segment.write(0, &data);
        let shmseg = writer.xid(0x0540);
        commit(
            &mut writer,
            &mut server,
            &shm_wire::attach(order, shm_major, shmseg, segment.shmid(), 1),
        );
        {
            let request = shm_wire::put_image(
                order, shm_major, window, gc, width, height, 0, 0, width, height, 0, 0, 24, 0,
                shmseg, 0,
            );
            writer.send_and_pump(&mut server, &request);
            if writer.has_pending() {
                let packet = writer.packet();
                panic!(
                    "shm put_image produced type {} code {} bad {:#x} minor {} major {}",
                    packet[0],
                    packet.get(1).copied().unwrap_or(0),
                    writer.order.u32(&packet[4..8]),
                    writer.order.u16(&packet[8..10]),
                    packet.get(10).copied().unwrap_or(0),
                );
            }
        }
        let shared = damage_pixels(&drain(&mut watcher, damage_base));
        ensure!(
            shared == expected,
            "{order:?} the SHM path covered {shared:?} instead of {expected:?}"
        );
        let (frame_damage, token) = next_frame(&mut server);
        let _ = lease_pixels(&mut server, token);
        for y in 0..6u32 {
            for x in 0..8u32 {
                ensure!(
                    damage_covers(&frame_damage, x, y) == expected.contains(&(x as i32, y as i32)),
                    "{order:?} the SHM frame damage disagrees at ({x},{y})"
                );
            }
        }
        let pixel = read_pixel(&mut watcher, &mut server, window, 3, 3);
        ensure!(
            pixel == want,
            "{order:?} the SHM write wrote the wrong pixel"
        );
    }
    Ok(())
}
