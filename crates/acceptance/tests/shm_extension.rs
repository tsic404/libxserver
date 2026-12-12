//! MIT-SHM 1.2 SysV subset behavior (C-128-C-137).
//!
//! Fixtures under `shm_wire` build and parse every packet from fixed offsets;
//! the tests never call the library's own codecs.

use std::collections::BTreeSet;

use xserver_core::{profile, HostEvent, Server, ENABLED_RANDR, ENABLED_SHM};

use acceptance::core_wire;
use acceptance::session::{self, Client};
use acceptance::shm_wire as wire;
use acceptance::wirebytes::{Order, Raw};

fn listed_names(reply: &[u8]) -> Vec<Vec<u8>> {
    let count = reply[1] as usize;
    let mut offset = 32;
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let len = reply[offset] as usize;
        names.push(reply[offset + 1..offset + 1 + len].to_vec());
        offset += 1 + len;
    }
    names
}

fn damage_pixels(events: &[acceptance::xfixes_damage_wire::DamageEvent]) -> BTreeSet<(i32, i32)> {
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

fn collect_damage(
    client: &mut Client,
    order: Order,
    event_base: u8,
) -> Vec<acceptance::xfixes_damage_wire::DamageEvent> {
    let mut events = Vec::new();
    while client.has_pending() {
        let packet = client.event();
        if packet[0] == event_base {
            events.push(acceptance::xfixes_damage_wire::parse_damage_event(
                order, &packet,
            ));
        }
    }
    events
}

extern "C" {
    fn geteuid() -> u32;
    fn getegid() -> u32;
}

fn commit(client: &mut Client, server: &mut Server, request: &[u8]) {
    client.send_and_pump(server, request);
    if client.has_pending() {
        let packet = client.packet();
        panic!(
            "void request unexpectedly produced type {} code {}",
            packet[0],
            packet.get(1).copied().unwrap_or(0)
        );
    }
}

fn bad_request(client: &mut Client, server: &mut Server, request: &[u8], minor: u8) {
    let error = session::expect_error(client, server, request);
    assert_eq!(error.code, 1, "{minor}: expected BadRequest");
    assert_eq!(error.minor, u16::from(minor), "{minor}: error minor");
}

fn create_pixmap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    depth: u8,
    pixmap: u32,
    width: u16,
    height: u16,
) {
    let root = client.root;
    commit(
        client,
        server,
        &core_wire::create_pixmap(order, depth, pixmap, root, width, height),
    );
}

fn create_gc(client: &mut Client, server: &mut Server, order: Order, gc: u32, drawable: u32) {
    commit(
        client,
        server,
        &core_wire::create_gc(order, gc, drawable, 0, &[]),
    );
}

#[allow(clippy::too_many_arguments)]
fn core_upload(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    depth: u8,
    drawable: u32,
    gc: u32,
    width: u16,
    height: u16,
    dst_x: i16,
    dst_y: i16,
    data: &[u8],
) {
    commit(
        client,
        server,
        &core_wire::put_image(
            order, 2, drawable, gc, width, height, dst_x, dst_y, 0, depth, data,
        ),
    );
}

/// Read one drawable rectangle as C-126 pixels.
#[allow(clippy::too_many_arguments)]
fn core_read(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    drawable: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    plane_mask: u32,
) -> Vec<Vec<u32>> {
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, drawable, x, y, width, height, plane_mask),
    );
    assert_eq!(reply[0], 1, "GetImage reply type");
    let units = order.u32(&reply[4..8]) as usize;
    assert_eq!(reply.len(), 32 + units * 4, "GetImage reply length");
    let depth = reply[1];
    let (stride, bytes_per_pixel) = wire::packed_layout(width, depth);
    let mut rows = Vec::new();
    for row in 0..height as usize {
        let start = 32 + row * stride;
        let mut pixels = Vec::new();
        for column in 0..width as usize {
            pixels.push(wire::unpack_pixel(
                &reply[start + column * bytes_per_pixel..],
                0,
                bytes_per_pixel,
            ));
        }
        rows.push(pixels);
    }
    rows
}

fn pattern_pixels(width: u16, height: u16, depth: u8) -> Vec<Vec<u32>> {
    let mask = if depth >= 32 {
        u32::MAX
    } else {
        (1u32 << depth) - 1
    };
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| ((x as u32) * 7 + (y as u32) * 13 + 1) & mask)
                .collect()
        })
        .collect()
}

/// Pack rows with nonzero row padding and set unused high pixel bits, so a
/// reader that honors padding or high bits observes a different image.
fn pack_rows_noisy(rows: &[Vec<u32>], width: u16, depth: u8) -> Vec<u8> {
    let (stride, bytes_per_pixel) = wire::packed_layout(width, depth);
    let mut data = vec![0xEEu8; stride * rows.len()];
    for (y, row) in rows.iter().enumerate() {
        for (x, pixel) in row.iter().enumerate() {
            let mut value = *pixel;
            if depth == 4 {
                value |= 0xF0;
            } else if depth == 24 {
                value |= 0xFF00_0000;
            }
            let bytes = wire::pack_pixel(value, bytes_per_pixel);
            let start = y * stride + x * bytes_per_pixel;
            data[start..start + bytes_per_pixel].copy_from_slice(&bytes);
        }
    }
    data
}

fn pack_rows(
    rows: &[Vec<u32>],
    width: u16,
    depth: u8,
    row_offset: usize,
    row_span: usize,
) -> Vec<u8> {
    let (stride, bytes_per_pixel) = wire::packed_layout(width, depth);
    let mut data = vec![0u8; stride * rows.len()];
    for (y, row) in rows.iter().enumerate() {
        for (x, pixel) in row.iter().enumerate().skip(row_offset).take(row_span) {
            let bytes = wire::pack_pixel(*pixel, bytes_per_pixel);
            let start = y * stride + x * bytes_per_pixel;
            data[start..start + bytes_per_pixel].copy_from_slice(&bytes);
        }
    }
    data
}

#[test]
fn profile__adds_mit_shm_when_selected() {
    let descriptors = profile::select(ENABLED_SHM).expect("shm selection is linked");
    assert_eq!(descriptors.len(), 1);
    assert_eq!(descriptors[0].name, "MIT-SHM");
    assert_eq!(descriptors[0].major_version, 1);
    assert_eq!(descriptors[0].minor_version, 2);
    assert_eq!(descriptors[0].event_range, 1);
    assert_eq!(descriptors[0].error_range, 1);

    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, first_event, first_error) = wire::identity(&mut client, &mut server, Order::Le);
    assert_eq!(
        major,
        server
            .registry()
            .find_name(b"MIT-SHM")
            .unwrap()
            .major_opcode
    );
    assert_eq!(first_event, 64);
    assert_eq!(first_error, 128);
}

#[test]
fn profile__rejects_unknown_bits_and_missing_sysv_backing() {
    assert!(matches!(
        profile::select(1 << 31),
        Err(profile::ProfileError::UnknownBits(_))
    ));
    assert!(matches!(
        profile::select_with_linked(ENABLED_SHM, 0),
        Err(profile::ProfileError::Unavailable("MIT-SHM"))
    ));
    let linked = profile::LINKED_SHM | profile::LINKED_RANDR;
    let selected = profile::select_with_linked(ENABLED_SHM | ENABLED_RANDR, linked)
        .expect("complete selections are available");
    let names: Vec<&str> = selected.iter().map(|entry| entry.name.as_str()).collect();
    assert!(names.contains(&"MIT-SHM"));
    assert!(names.contains(&"RANDR"));
    let mut bare = session::default_server();
    let mut client = Client::connect(&mut bare, Order::Le);
    assert!(session::extension_identity(&mut client, &mut bare, Order::Le, b"MIT-SHM").is_none());
}

#[test]
fn query_version__reports_sysv_shared_pixmaps() {
    for order in [Order::Le, Order::Be] {
        let mut server = wire::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = wire::identity(&mut client, &mut server, order);
        let reply = client.roundtrip_reply(&mut server, &wire::query_version(order, major));
        let parsed = wire::parse_query_reply(order, &reply);
        assert_eq!(parsed.shared_pixmaps, 1, "{order:?} shared pixmaps");
        assert_eq!((parsed.major, parsed.minor), (1, 2), "{order:?} version");
        assert_eq!(parsed.pixmap_format, 2, "{order:?} ZPixmap");
        // SAFETY: no arguments and no borrowed memory.
        let (uid, gid) = unsafe { (geteuid(), getegid()) };
        assert_eq!(parsed.uid, uid as u16, "{order:?} effective UID");
        assert_eq!(parsed.gid, gid as u16, "{order:?} effective GID");
        assert_eq!(parsed.units, 0, "{order:?} zero reply length");
        assert!(parsed.unused_tail, "{order:?} unused bytes are zero");
        assert_eq!(parsed.sequence, 2, "{order:?} reply sequence");
    }
}

#[test]
fn excluded_minors__answer_bad_request_and_keep_dispatch() {
    for order in [Order::Le, Order::Be] {
        let mut server = wire::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = wire::identity(&mut client, &mut server, order);
        for minor in [wire::ATTACH_FD, wire::CREATE_SEGMENT, 42] {
            bad_request(
                &mut client,
                &mut server,
                &wire::excluded_request(order, major, minor),
                minor,
            );
        }
        // An admitted minor with the wrong declared length is `BadLength`
        // and leaves the stream aligned (C-5, C-129, TC-213).
        let overlong = Raw::new()
            .u8(major)
            .u8(wire::QUERY_VERSION)
            .u16(order, 2)
            .u32(order, 0)
            .done();
        let error = session::expect_error(&mut client, &mut server, &overlong);
        assert_eq!(error.code, 16, "{order:?} overlong QueryVersion");
        assert_eq!(error.minor, 0, "{order:?} overlong error minor");
        let short = Raw::new().u8(major).u8(wire::DETACH).u16(order, 1).done();
        let error = session::expect_error(&mut client, &mut server, &short);
        assert_eq!(error.code, 16, "{order:?} short Detach");

        // A later well-framed request still runs.
        let reply = client.roundtrip_reply(&mut server, &wire::query_version(order, major));
        assert_eq!(
            wire::parse_query_reply(order, &reply).minor,
            2,
            "{order:?} dispatch survived excluded minors"
        );
    }
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn attach__rejects_invalid_boolean_and_unusable_ids() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let segment = wire::Segment::create(4096);
    let seg_xid = client.xid(0x300);

    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg_xid, segment.shmid(), 2),
    );
    assert_eq!(error.code, 2, "invalid boolean is BadValue");

    let foreign = client.base + 0x0004_0000 + 0x500;
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, foreign, segment.shmid(), 0),
    );
    assert_eq!(error.code, 14, "foreign allocation is BadIDChoice");

    let claimed = client.xid(0x301);
    create_pixmap(&mut client, &mut server, Order::Le, 24, claimed, 2, 2);
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, claimed, segment.shmid(), 0),
    );
    assert_eq!(error.code, 14, "used XID is BadIDChoice");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn attach__enforces_owner_permissions() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);

    let group_access = wire::Segment::create_with_mode(4096, 0o640);
    let group_xid = client.xid(0x310);
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, group_xid, group_access.shmid(), 0),
    );
    assert_eq!(error.code, 10, "group access is BadAccess");

    let read_only = wire::Segment::create_with_mode(4096, 0o400);
    let read_only_xid = client.xid(0x311);
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, read_only_xid, read_only.shmid(), 0),
    );
    assert_eq!(error.code, 10, "missing owner write is BadAccess");

    let writable_xid = client.xid(0x312);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, writable_xid, read_only.shmid(), 1),
    );
    assert_eq!(read_only.nattch(), 1, "read-only mapping attached");
    commit(
        &mut client,
        &mut server,
        &wire::detach(Order::Le, major, writable_xid),
    );
    assert_eq!(read_only.nattch(), 0, "detach releases the mapping");

    let missing = wire::Segment::create(4096);
    let absent = missing.shmid() ^ 0x7FFF_0000;
    let absent_xid = client.xid(0x313);
    drop(missing);
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, absent_xid, absent, 0),
    );
    assert_eq!(error.code, 10, "absent segment is BadAccess");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn detach__retires_only_the_attaching_connection() {
    let mut server = wire::server();
    let mut first = Client::connect(&mut server, Order::Le);
    let mut second = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut first, &mut server, Order::Le);
    let _ = wire::identity(&mut second, &mut server, Order::Le);

    let segment = wire::Segment::create(4096);
    let payload = vec![0xA5u8; 512];
    segment.write(0, &payload);
    let seg = first.xid(0x320);
    commit(
        &mut first,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    assert_eq!(segment.nattch(), 1);
    commit(
        &mut first,
        &mut server,
        &wire::detach(Order::Le, major, seg),
    );
    assert_eq!(segment.nattch(), 0, "detach removes the mapping");
    assert_eq!(segment.read(0, 512), payload, "segment bytes stay");

    let error = session::expect_error(
        &mut first,
        &mut server,
        &wire::detach(Order::Le, major, seg),
    );
    assert_eq!((error.code, error.bad_value), (128, seg), "retired SEG");

    // A second connection cannot name the first one's attachment.
    let foreign = first.xid(0x321);
    commit(
        &mut first,
        &mut server,
        &wire::attach(Order::Le, major, foreign, segment.shmid(), 0),
    );
    let error = session::expect_error(
        &mut second,
        &mut server,
        &wire::detach(Order::Le, major, foreign),
    );
    assert_eq!((error.code, error.bad_value), (128, foreign), "foreign SEG");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn disconnect__retires_attachments_and_preserves_bytes() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let segment = wire::Segment::create(4096);
    segment.write(64, &[0x3Cu8; 16]);
    let seg = client.xid(0x330);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    assert_eq!(segment.nattch(), 1);
    drop(client);
    session::pump(&mut server);
    assert_eq!(segment.nattch(), 0, "disconnect detaches");
    assert_eq!(segment.read(64, 16), [0x3Cu8; 16], "bytes preserved");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shm_put_image__crops_a_read_only_source_and_reports_completion() {
    for order in [Order::Le, Order::Be] {
        let mut server = wire::server();
        let mut client = Client::connect(&mut server, order);
        let (major, first_event, _) = wire::identity(&mut client, &mut server, order);

        let segment = wire::Segment::create(4096);
        // 6x3 depth-8 image at pitch 8; only row 1 and columns 2..6 are copied.
        let image = pattern_pixels(6, 3, 8);
        let data = pack_rows(&image, 6, 8, 0, 6);
        // A nonzero, aligned source offset inside the read-only segment.
        segment.write(64, &data);
        let seg = client.xid(0x340);
        commit(
            &mut client,
            &mut server,
            &wire::attach(order, major, seg, segment.shmid(), 1),
        );

        let pixmap = client.xid(0x341);
        let gc = client.xid(0x342);
        create_pixmap(&mut client, &mut server, order, 8, pixmap, 4, 4);
        create_gc(&mut client, &mut server, order, gc, pixmap);

        // The upload is the request after this barrier.
        let barrier = client.roundtrip_reply(&mut server, &wire::query_version(order, major));
        let upload_sequence = wire::parse_query_reply(order, &barrier).sequence + 1;
        client.send_and_pump(
            &mut server,
            &wire::put_image(
                order, major, pixmap, gc, 6, 3, 2, 1, 4, 2, 0, 0, 8, 1, seg, 64,
            ),
        );
        let event = client.wait_event(&mut server);
        eprintln!(
            "DIAGSHM first={} code={} minor={}",
            event[0],
            event[1],
            order.u16(&event[8..10])
        );
        let completion = wire::parse_completion(order, &event, first_event);
        assert_eq!(completion.drawable, pixmap);
        assert_eq!(completion.minor_event, 3);
        assert_eq!(completion.major_event, major);
        assert_eq!(completion.shmseg, seg);
        assert_eq!(
            completion.offset, 64,
            "{order:?} Completion echoes the offset"
        );
        assert_eq!(
            completion.sequence, upload_sequence,
            "{order:?} Completion carries the upload sequence"
        );
        assert!(completion.unused);

        let rows = core_read(&mut client, &mut server, order, pixmap, 0, 0, 4, 4, !0);
        for y in 0..2 {
            for x in 0..4 {
                assert_eq!(
                    rows[y][x],
                    image[y + 1][x + 2],
                    "{order:?} pixel ({x}, {y})"
                );
            }
        }
        assert_eq!(
            rows[2],
            vec![0; 4],
            "{order:?} rows past the crop stay zero"
        );
        assert_eq!(
            rows[3],
            vec![0; 4],
            "{order:?} rows past the crop stay zero"
        );

        // The bytes were read at completion time: overwriting the source does
        // not change the committed destination.
        segment.write(64, &vec![0xEEu8; data.len()]);
        let rows_after = core_read(&mut client, &mut server, order, pixmap, 0, 0, 4, 4, !0);
        assert_eq!(rows_after, rows);
    }
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shm_put_image__rejects_bad_geometry_without_touching_pixels() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let segment = wire::Segment::create(32);
    let seg = client.xid(0x350);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 1),
    );
    let pixmap = client.xid(0x351);
    let gc = client.xid(0x352);
    create_pixmap(&mut client, &mut server, Order::Le, 8, pixmap, 4, 4);
    create_gc(&mut client, &mut server, Order::Le, gc, pixmap);

    // Out-of-image crop.
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::put_image(
            Order::Le,
            major,
            pixmap,
            gc,
            4,
            4,
            3,
            0,
            2,
            1,
            0,
            0,
            8,
            0,
            seg,
            0,
        ),
    );
    assert_eq!(error.code, 2, "out-of-image crop is BadValue");

    // Misaligned offset.
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::put_image(
            Order::Le,
            major,
            pixmap,
            gc,
            4,
            4,
            0,
            0,
            4,
            4,
            0,
            0,
            8,
            0,
            seg,
            2,
        ),
    );
    assert_eq!(error.code, 2, "misaligned offset is BadValue");

    // Footprint past the segment.
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::put_image(
            Order::Le,
            major,
            pixmap,
            gc,
            4,
            4,
            0,
            0,
            4,
            4,
            0,
            0,
            8,
            0,
            seg,
            32,
        ),
    );
    assert_eq!(error.code, 10, "footprint past the segment is BadAccess");

    // Invalid boolean.
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::put_image(
            Order::Le,
            major,
            pixmap,
            gc,
            4,
            4,
            0,
            0,
            4,
            4,
            0,
            0,
            8,
            2,
            seg,
            0,
        ),
    );
    assert_eq!(error.code, 2, "invalid boolean is BadValue");

    // Depth mismatch.
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::put_image(
            Order::Le,
            major,
            pixmap,
            gc,
            4,
            4,
            0,
            0,
            4,
            4,
            0,
            0,
            24,
            0,
            seg,
            0,
        ),
    );
    assert_eq!(error.code, 8, "depth mismatch is BadMatch");

    // Retired SEG.
    commit(
        &mut client,
        &mut server,
        &wire::detach(Order::Le, major, seg),
    );
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::put_image(
            Order::Le,
            major,
            pixmap,
            gc,
            4,
            4,
            0,
            0,
            4,
            4,
            0,
            0,
            8,
            0,
            seg,
            0,
        ),
    );
    assert_eq!(error.code, 128, "retired SEG is BadSeg");

    let rows = core_read(&mut client, &mut server, Order::Le, pixmap, 0, 0, 4, 4, !0);
    assert_eq!(rows, vec![vec![0; 4]; 4], "rejections change no pixels");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shm_get_image__writes_packed_bytes_without_completion() {
    for order in [Order::Le, Order::Be] {
        let mut server = wire::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = wire::identity(&mut client, &mut server, order);
        let segment = wire::Segment::create(256);
        let seg = client.xid(0x360);
        commit(
            &mut client,
            &mut server,
            &wire::attach(order, major, seg, segment.shmid(), 0),
        );

        let pixmap = client.xid(0x361);
        let gc = client.xid(0x362);
        create_pixmap(&mut client, &mut server, order, 24, pixmap, 5, 3);
        create_gc(&mut client, &mut server, order, gc, pixmap);
        let image = pattern_pixels(5, 3, 24);
        let data = pack_rows(&image, 5, 24, 0, 5);
        core_upload(
            &mut client,
            &mut server,
            order,
            24,
            pixmap,
            gc,
            5,
            3,
            0,
            0,
            &data,
        );

        // Read a 2x2 rectangle at (1, 1) into offset 8; bytes 0..8 stay.
        segment.write(0, &[0x11u8; 8]);
        let reply = client.roundtrip_reply(
            &mut server,
            &wire::get_image(order, major, pixmap, 1, 1, 2, 2, !0, 2, seg, 8),
        );
        let parsed = wire::parse_get_image_reply(order, &reply);
        assert_eq!(parsed.depth, 24);
        assert_eq!(parsed.visual, 0, "{order:?} pixmap visual is None");
        assert_eq!(
            parsed.size, 16,
            "{order:?} 2x2 depth-24 rows pack to 16 bytes"
        );
        assert_eq!(parsed.length_units, 0, "{order:?} no reply payload");
        let bytes = segment.read(0, 24);
        assert_eq!(&bytes[..8], &[0x11u8; 8], "{order:?} bytes before stay");
        let (stride, bytes_per_pixel) = wire::packed_layout(2, 24);
        for y in 0..2 {
            for x in 0..2 {
                let offset = 8 + y * stride + x * bytes_per_pixel;
                assert_eq!(
                    wire::unpack_pixel(&bytes[offset..], 0, bytes_per_pixel),
                    image[y + 1][x + 1],
                    "{order:?} pixel ({x}, {y})"
                );
            }
        }
        // No Completion for a read-back.
        let reply = client.roundtrip_reply(&mut server, &wire::query_version(order, major));
        assert_eq!(wire::parse_query_reply(order, &reply).minor, 2);
        assert!(!client.has_pending(), "{order:?} GetImage sends no event");
    }
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shm_get_image__rejects_read_only_and_invalid_ranges() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let pixmap = client.xid(0x370);
    create_pixmap(&mut client, &mut server, Order::Le, 24, pixmap, 4, 4);

    let read_only = wire::Segment::create(256);
    let ro_seg = client.xid(0x371);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, ro_seg, read_only.shmid(), 1),
    );
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::get_image(Order::Le, major, pixmap, 0, 0, 4, 4, !0, 2, ro_seg, 0),
    );
    assert_eq!(error.code, 10, "read-only attachment is BadAccess");

    let writable = wire::Segment::create(64);
    let seg = client.xid(0x372);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, writable.shmid(), 0),
    );
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::get_image(Order::Le, major, pixmap, 0, 0, 4, 4, !0, 2, seg, 2),
    );
    assert_eq!(error.code, 2, "misaligned offset is BadValue");
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::get_image(Order::Le, major, pixmap, 0, 0, 4, 4, !0, 2, seg, 56),
    );
    assert_eq!(error.code, 10, "short segment is BadAccess");
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::get_image(Order::Le, major, pixmap, 0, 0, 4, 4, !0, 0, seg, 0),
    );
    assert_eq!(error.code, 2, "XYBitmap is BadValue");
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::get_image(Order::Le, major, pixmap, 2, 2, 4, 4, !0, 2, seg, 0),
    );
    assert_eq!(error.code, 8, "invalid rectangle is BadMatch");
    let missing = client.xid(0x373);
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::get_image(Order::Le, major, missing, 0, 0, 1, 1, !0, 2, seg, 0),
    );
    assert_eq!(error.code, 9, "missing drawable is BadDrawable");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shared_pixmap__exposes_client_bytes_and_x_writes() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let segment = wire::Segment::create(4096);
    let image = pattern_pixels(4, 3, 24);
    let data = pack_rows(&image, 4, 24, 0, 4);
    segment.write(16, &data);
    let seg = client.xid(0x380);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );

    let pixmap = client.xid(0x381);
    let gc = client.xid(0x382);
    let root = client.root;
    commit(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, pixmap, root, 4, 3, 24, seg, 16),
    );
    create_gc(&mut client, &mut server, Order::Le, gc, pixmap);

    let rows = core_read(&mut client, &mut server, Order::Le, pixmap, 0, 0, 4, 3, !0);
    assert_eq!(rows, image, "client writes are visible to X reads");

    // X writes land in the same segment bytes.
    let replacement = pattern_pixels(4, 1, 24);
    let replacement_data = pack_rows(&replacement, 4, 24, 0, 4);
    core_upload(
        &mut client,
        &mut server,
        Order::Le,
        24,
        pixmap,
        gc,
        4,
        1,
        0,
        1,
        &replacement_data,
    );
    let bytes = segment.read(16, data.len());
    let (stride, bytes_per_pixel) = wire::packed_layout(4, 24);
    for (x, pixel) in replacement[0].iter().enumerate() {
        let offset = stride + x * bytes_per_pixel;
        assert_eq!(
            wire::unpack_pixel(&bytes[offset..], 0, bytes_per_pixel),
            *pixel,
            "X write at column {x}"
        );
    }

    // Detach keeps the pixmap usable on its original bytes.
    commit(
        &mut client,
        &mut server,
        &wire::detach(Order::Le, major, seg),
    );
    assert_eq!(segment.nattch(), 1, "the pixmap keeps the mapping");
    let rows = core_read(&mut client, &mut server, Order::Le, pixmap, 0, 0, 4, 3, !0);
    assert_eq!(rows[0], image[0]);
    assert_eq!(rows[1], replacement[0]);
    assert_eq!(rows[2], image[2]);
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shared_pixmap__keeps_original_backing_after_seg_reuse() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let first = wire::Segment::create(4096);
    let first_image = pattern_pixels(2, 2, 24);
    first.write(0, &pack_rows(&first_image, 2, 24, 0, 2));
    let seg = client.xid(0x390);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, first.shmid(), 0),
    );
    let pixmap = client.xid(0x391);
    let root = client.root;
    commit(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, pixmap, root, 2, 2, 24, seg, 0),
    );
    commit(
        &mut client,
        &mut server,
        &wire::detach(Order::Le, major, seg),
    );

    let second = wire::Segment::create(4096);
    second.write(0, &[0xFFu8; 64]);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, second.shmid(), 0),
    );
    assert_eq!(first.nattch(), 1, "the old pixmap retains its segment");
    assert_eq!(second.nattch(), 1, "the reused XID maps the new segment");
    let rows = core_read(&mut client, &mut server, Order::Le, pixmap, 0, 0, 2, 2, !0);
    assert_eq!(rows, first_image, "XID reuse never rebinds the pixmap");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shared_pixmap__rejects_read_only_bad_ranges_and_duplicate_ids() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let read_only = wire::Segment::create(4096);
    let ro_seg = client.xid(0x3A0);
    let root = client.root;
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, ro_seg, read_only.shmid(), 1),
    );
    let read_only_pid = client.xid(0x3A1);
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, read_only_pid, root, 2, 2, 24, ro_seg, 0),
    );
    assert_eq!(error.code, 10, "read-only attachment is BadAccess");

    let segment = wire::Segment::create(32);
    let seg = client.xid(0x3A2);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    let short_pid = client.xid(0x3A3);
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, short_pid, root, 4, 4, 24, seg, 0),
    );
    assert_eq!(error.code, 10, "short span is BadAccess");
    let zero_pid = client.xid(0x3A4);
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, zero_pid, root, 0, 4, 24, seg, 0),
    );
    assert_eq!(error.code, 2, "zero width is BadValue");
    let depth_pid = client.xid(0x3A5);
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, depth_pid, root, 1, 1, 1, seg, 0),
    );
    assert_eq!(error.code, 2, "unadvertised depth is BadValue");

    let created = client.xid(0x3A6);
    commit(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, created, root, 1, 1, 8, seg, 0),
    );
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, created, root, 1, 1, 8, seg, 0),
    );
    assert_eq!(error.code, 14, "used pixmap XID is BadIDChoice");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn attachment_admission__returns_bad_alloc_and_keeps_ids_free() {
    let root = wire::root_bytes(640, 480);
    let segment_size = 4096;
    let mut server = wire::server_with_pixel_budget(root + 2 * segment_size);
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);

    let first = wire::Segment::create(segment_size);
    let second = wire::Segment::create(segment_size);
    let third = wire::Segment::create(segment_size);
    let ids: [u32; 3] = [client.xid(0x3B0), client.xid(0x3B1), client.xid(0x3B2)];
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, ids[0], first.shmid(), 0),
    );
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, ids[1], second.shmid(), 0),
    );
    // Re-attaching the live SEG XID is a used ID, not a second charge.
    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, ids[0], first.shmid(), 0),
    );
    assert_eq!(error.code, 14, "a live attachment ID is already used");
    assert_eq!(first.nattch(), 1, "the second attach does not map again");

    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, ids[2], third.shmid(), 0),
    );
    assert_eq!(error.code, 11, "budget exhaustion is BadAlloc");
    assert_eq!(third.nattch(), 0, "a refused attachment maps nothing");

    // The refused ID stayed free: releasing capacity lets it bind.
    commit(
        &mut client,
        &mut server,
        &wire::detach(Order::Le, major, ids[0]),
    );
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, ids[2], third.shmid(), 0),
    );
    assert_eq!(third.nattch(), 1);
}

#[test]
fn core_packed_put_image__uploads_each_advertised_depth() {
    for order in [Order::Le, Order::Be] {
        let mut server = wire::server();
        let mut client = Client::connect(&mut server, order);
        let _ = wire::identity(&mut client, &mut server, order);
        for depth in [4u8, 8, 24, 32] {
            let width = 5u16;
            let height = 3u16;
            let pixmap = client.xid(0x400 + u32::from(depth));
            let gc = client.xid(0x500 + u32::from(depth));
            create_pixmap(
                &mut client,
                &mut server,
                order,
                depth,
                pixmap,
                width,
                height,
            );
            create_gc(&mut client, &mut server, order, gc, pixmap);
            let image = pattern_pixels(width, height, depth);
            // Row padding and unused high bits are nonzero and must be ignored.
            let data = pack_rows_noisy(&image, width, depth);
            core_upload(
                &mut client,
                &mut server,
                order,
                depth,
                pixmap,
                gc,
                width,
                height,
                0,
                0,
                &data,
            );
            let rows = core_read(
                &mut client,
                &mut server,
                order,
                pixmap,
                0,
                0,
                width,
                height,
                !0,
            );
            assert_eq!(rows, image, "{order:?} depth {depth} noisy packed upload");
        }
    }
}

#[test]
fn core_packed_put_image__validates_payload_and_format() {
    for order in [Order::Le, Order::Be] {
        let mut server = wire::server();
        let mut client = Client::connect(&mut server, order);
        let _ = wire::identity(&mut client, &mut server, order);
        let pixmap = client.xid(0x420);
        let gc = client.xid(0x421);
        create_pixmap(&mut client, &mut server, order, 8, pixmap, 4, 2);
        create_gc(&mut client, &mut server, order, gc, pixmap);
        let data = vec![0x5Au8; 8];

        // Nonzero packed left pad.
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(order, 2, pixmap, gc, 4, 2, 0, 0, 1, 8, &data),
        );
        assert_eq!(error.code, 8, "{order:?} nonzero left pad is BadMatch");

        // A payload shorter than padded row size times height.
        let short = vec![0x5Au8; 4];
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(order, 2, pixmap, gc, 4, 2, 0, 0, 0, 8, &short),
        );
        assert_eq!(error.code, 16, "{order:?} short payload is BadLength");

        // Depth-1 `ZPixmap` is the one packed form C-202 admits; its padded
        // row payload is still required.
        let bitmap = client.xid(0x422);
        let bitmap_gc = client.xid(0x423);
        create_pixmap(&mut client, &mut server, order, 1, bitmap, 8, 8);
        create_gc(&mut client, &mut server, order, bitmap_gc, bitmap);
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(order, 2, bitmap, bitmap_gc, 8, 8, 0, 0, 0, 1, &[0u8; 8]),
        );
        assert_eq!(
            error.code, 16,
            "{order:?} a short depth-1 payload is BadLength"
        );
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, bitmap, bitmap_gc, 8, 8, 0, 0, 0, 1, &[0u8; 32]),
        );
        assert!(
            !client.has_pending(),
            "{order:?} the admitted depth-1 upload answered with output"
        );

        // A planar upload at a packed depth reaches the C-51 exclusion, not
        // the startup-size check.
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(order, 1, pixmap, gc, 4, 2, 0, 0, 0, 8, &data),
        );
        assert_eq!(
            error.code, 17,
            "{order:?} planar depth-8 upload is BadImplementation"
        );

        // Rejections change no pixels.
        let rows = core_read(&mut client, &mut server, order, pixmap, 0, 0, 4, 2, !0);
        assert_eq!(rows, vec![vec![0; 4]; 2], "{order:?} rejected upload");
    }
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn core_and_shm_put_image__share_destination_rules() {
    use acceptance::core_wire::{INPUT_ONLY, INPUT_OUTPUT};

    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);

    let width = 4u16;
    let height = 3u16;
    let image = pattern_pixels(width, height, 24);
    let data = pack_rows(&image, width, 24, 0, width as usize);

    let segment = wire::Segment::create(4096);
    segment.write(0, &data);
    let seg = client.xid(0x430);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 1),
    );

    // `invert` (GX 10) with plane mask 0x00FF00FF at destination (-1, -1).
    let expected: Vec<Vec<u32>> = (0..6)
        .map(|y| {
            (0..6)
                .map(|x| {
                    let sx = x + 1;
                    let sy = y + 1;
                    if sx < 4 && sy < 3 {
                        0x00FF_00FF
                    } else {
                        0
                    }
                })
                .collect()
        })
        .collect();

    let mut results = Vec::new();
    for (index, shared) in [false, true].into_iter().enumerate() {
        let pixmap = client.xid(0x431 + index as u32);
        let gc = client.xid(0x435 + index as u32);
        create_pixmap(&mut client, &mut server, Order::Le, 24, pixmap, 6, 6);
        create_gc(&mut client, &mut server, Order::Le, gc, pixmap);
        commit(
            &mut client,
            &mut server,
            &core_wire::change_gc(Order::Le, gc, 0x0000_0003, &[10, 0x00FF_00FF]),
        );
        let request = if shared {
            wire::put_image(
                Order::Le,
                major,
                pixmap,
                gc,
                width,
                height,
                0,
                0,
                width,
                height,
                -1,
                -1,
                24,
                0,
                seg,
                0,
            )
        } else {
            core_wire::put_image(
                Order::Le,
                2,
                pixmap,
                gc,
                width,
                height,
                -1,
                -1,
                0,
                24,
                &data,
            )
        };
        commit(&mut client, &mut server, &request);
        let rows = core_read(&mut client, &mut server, Order::Le, pixmap, 0, 0, 6, 6, !0);
        assert_eq!(
            rows, expected,
            "shared={shared} expected destination pixels"
        );
        results.push(rows);
    }
    assert_eq!(results[0], results[1], "both upload paths clip identically");

    // TC-229: the same destination rules and error codes on both paths.
    let root = client.root;
    let input_only = client.xid(0x440);
    let input_attributes = core_wire::WindowAttributes {
        background_pixel: Some(0),
        ..Default::default()
    };
    commit(
        &mut client,
        &mut server,
        &core_wire::create_window(
            Order::Le,
            input_only,
            root,
            0,
            0,
            8,
            8,
            0,
            INPUT_ONLY,
            &input_attributes,
        ),
    );
    let shallow = client.xid(0x441);
    let shallow_gc = client.xid(0x442);
    create_pixmap(&mut client, &mut server, Order::Le, 8, shallow, 4, 4);
    create_gc(&mut client, &mut server, Order::Le, shallow_gc, shallow);
    let output_attributes = core_wire::WindowAttributes {
        background_pixel: Some(0),
        ..Default::default()
    };
    let output = client.xid(0x443);
    commit(
        &mut client,
        &mut server,
        &core_wire::create_window(
            Order::Le,
            output,
            root,
            0,
            0,
            8,
            8,
            0,
            INPUT_OUTPUT,
            &output_attributes,
        ),
    );
    commit(
        &mut client,
        &mut server,
        &core_wire::map_window(Order::Le, output),
    );

    for (index, shared) in [false, true].into_iter().enumerate() {
        let pixmap = client.xid(0x450 + index as u32 * 0x10);
        let gc = client.xid(0x451 + index as u32 * 0x10);
        create_pixmap(&mut client, &mut server, Order::Le, 24, pixmap, 6, 6);
        create_gc(&mut client, &mut server, Order::Le, gc, pixmap);
        let unknown_drawable = client.xid(0x46F);
        let unknown_gc = client.xid(0x46E);
        let cases: [(u32, u32, u8, &str); 4] = [
            (unknown_drawable, gc, 9, "unknown drawable"),
            (pixmap, unknown_gc, 13, "unknown GC"),
            (input_only, gc, 8, "InputOnly target"),
            (pixmap, shallow_gc, 8, "GC depth mismatch"),
        ];
        for (drawable, gc_id, code, label) in cases {
            let request = if shared {
                wire::put_image(
                    Order::Le,
                    major,
                    drawable,
                    gc_id,
                    width,
                    height,
                    0,
                    0,
                    width,
                    height,
                    0,
                    0,
                    24,
                    0,
                    seg,
                    0,
                )
            } else {
                core_wire::put_image(
                    Order::Le,
                    2,
                    drawable,
                    gc_id,
                    width,
                    height,
                    0,
                    0,
                    0,
                    24,
                    &data,
                )
            };
            let error = session::expect_error(&mut client, &mut server, &request);
            assert_eq!(error.code, code, "shared={shared} {label}");
        }
        let rows = core_read(&mut client, &mut server, Order::Le, pixmap, 0, 0, 6, 6, !0);
        assert_eq!(
            rows,
            vec![vec![0; 6]; 6],
            "shared={shared} errors change nothing"
        );
    }
}

fn with_format(mut request: Vec<u8>, index: usize, format: u8) -> Vec<u8> {
    request[index] = format;
    request
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shm_image_formats__distinguish_undefined_and_unshared() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let segment = wire::Segment::create(256);
    let seg = client.xid(0x510);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    let pixmap = client.xid(0x511);
    let gc = client.xid(0x512);
    create_pixmap(&mut client, &mut server, Order::Le, 8, pixmap, 4, 4);
    create_gc(&mut client, &mut server, Order::Le, gc, pixmap);

    let put = wire::put_image(
        Order::Le,
        major,
        pixmap,
        gc,
        4,
        4,
        0,
        0,
        4,
        4,
        0,
        0,
        8,
        0,
        seg,
        0,
    );
    let error = session::expect_error(&mut client, &mut server, &with_format(put.clone(), 29, 1));
    assert_eq!(error.code, 17, "XYPixmap upload is BadImplementation");
    let error = session::expect_error(&mut client, &mut server, &with_format(put, 29, 3));
    assert_eq!(error.code, 2, "undefined upload format is BadValue");

    let get = wire::get_image(Order::Le, major, pixmap, 0, 0, 4, 4, !0, 2, seg, 0);
    let error = session::expect_error(&mut client, &mut server, &with_format(get.clone(), 20, 1));
    assert_eq!(error.code, 17, "XYPixmap read-back is BadImplementation");
    let error = session::expect_error(&mut client, &mut server, &with_format(get, 20, 3));
    assert_eq!(error.code, 2, "undefined read-back format is BadValue");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shared_pixmap__overlapping_transfer_reads_source_before_write() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let segment = wire::Segment::create(4096);
    let image = vec![vec![0x10, 0x20, 0x30, 0x40]];
    segment.write(0, &pack_rows(&image, 4, 24, 0, 4));
    let seg = client.xid(0x520);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    let pixmap = client.xid(0x521);
    let gc = client.xid(0x522);
    let root = client.root;
    commit(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, pixmap, root, 4, 1, 24, seg, 0),
    );
    create_gc(&mut client, &mut server, Order::Le, gc, pixmap);

    // Move columns 1..3 onto columns 0..2 from the same segment.
    client.send_and_pump(
        &mut server,
        &wire::put_image(
            Order::Le,
            major,
            pixmap,
            gc,
            4,
            1,
            1,
            0,
            3,
            1,
            0,
            0,
            24,
            0,
            seg,
            0,
        ),
    );
    assert!(!client.has_pending(), "overlapping transfer failed");
    let bytes = segment.read(0, 16);
    let (_, bytes_per_pixel) = wire::packed_layout(4, 24);
    let mut row = Vec::new();
    for x in 0..4 {
        row.push(wire::unpack_pixel(
            &bytes[x * bytes_per_pixel..],
            0,
            bytes_per_pixel,
        ));
    }
    assert_eq!(row, vec![0x20, 0x30, 0x40, 0x40], "source read pre-write");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shared_pixmap__picture_keeps_pixels_after_free_and_detach() {
    use acceptance::render_wire as render;

    let mut server = session::server_with_extensions(ENABLED_SHM | xserver_core::ENABLED_RENDER);
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let render_major = server.registry().find_name(b"RENDER").unwrap().major_opcode;
    client.roundtrip(
        &mut server,
        &render::query_version(Order::Le, render_major, 0, 11),
    );

    let segment = wire::Segment::create(4096);
    let image = pattern_pixels(2, 2, 24);
    segment.write(0, &pack_rows(&image, 2, 24, 0, 2));
    let seg = client.xid(0x530);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    let pixmap = client.xid(0x531);
    let root = client.root;
    commit(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, pixmap, root, 2, 2, 24, seg, 0),
    );
    let source_picture = client.xid(0x532);
    commit(
        &mut client,
        &mut server,
        &render::create_picture(
            Order::Le,
            render_major,
            source_picture,
            pixmap,
            render::FORMAT_XRGB24,
            0,
            &[],
        ),
    );
    let destination = client.xid(0x533);
    create_pixmap(&mut client, &mut server, Order::Le, 24, destination, 2, 2);
    let destination_picture = client.xid(0x534);
    commit(
        &mut client,
        &mut server,
        &render::create_picture(
            Order::Le,
            render_major,
            destination_picture,
            destination,
            render::FORMAT_XRGB24,
            0,
            &[],
        ),
    );

    // The picture retains the shared pixels after FreePixmap and Detach.
    commit(
        &mut client,
        &mut server,
        &core_wire::free_pixmap(Order::Le, pixmap),
    );
    commit(
        &mut client,
        &mut server,
        &wire::detach(Order::Le, major, seg),
    );
    assert_eq!(segment.nattch(), 1, "the picture retains the mapping");
    commit(
        &mut client,
        &mut server,
        &render::composite(
            Order::Le,
            render_major,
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
            2,
            2,
        ),
    );
    let rows = core_read(
        &mut client,
        &mut server,
        Order::Le,
        destination,
        0,
        0,
        2,
        2,
        !0,
    );
    assert_eq!(rows, image, "retained shared pixels composite");

    commit(
        &mut client,
        &mut server,
        &render::free_picture(Order::Le, render_major, source_picture),
    );
    assert_eq!(segment.nattch(), 0, "the last reference unmaps the segment");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn attach__claims_the_seg_xid_until_detach() {
    let mut server = wire::server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let segment = wire::Segment::create(256);
    let root = client.root;
    let seg = client.xid(0x540);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    assert_eq!(segment.nattch(), 1);

    let error = session::expect_error(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    assert_eq!(error.code, 14, "second Attach on a live SEG is BadIDChoice");

    // Every other create request sees the attachment as a used XID.
    let error = session::expect_error(
        &mut client,
        &mut server,
        &core_wire::create_pixmap(Order::Le, 24, seg, root, 2, 2),
    );
    assert_eq!(error.code, 14, "SEG XID is not free for CreatePixmap");

    commit(
        &mut client,
        &mut server,
        &wire::detach(Order::Le, major, seg),
    );
    assert_eq!(segment.nattch(), 0);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    assert_eq!(segment.nattch(), 1, "the retired ID is reusable");
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shm_put_image__empty_clip_completes_only_when_requested() {
    for order in [Order::Le, Order::Be] {
        let mut server = wire::server();
        let mut client = Client::connect(&mut server, order);
        let (major, first_event, _) = wire::identity(&mut client, &mut server, order);
        let segment = wire::Segment::create(256);
        segment.write(0, &pack_rows(&pattern_pixels(4, 3, 8), 4, 8, 0, 4));
        let seg = client.xid(0x550);
        commit(
            &mut client,
            &mut server,
            &wire::attach(order, major, seg, segment.shmid(), 1),
        );
        let pixmap = client.xid(0x551);
        let gc = client.xid(0x552);
        create_pixmap(&mut client, &mut server, order, 8, pixmap, 4, 4);
        create_gc(&mut client, &mut server, order, gc, pixmap);

        // Entirely off-drawable: one Completion, no pixels.
        client.send_and_pump(
            &mut server,
            &wire::put_image(
                order, major, pixmap, gc, 4, 3, 0, 0, 4, 3, -8, -8, 8, 1, seg, 0,
            ),
        );
        let event = client.wait_event(&mut server);
        let completion = wire::parse_completion(order, &event, first_event);
        assert_eq!(completion.drawable, pixmap, "{order:?} empty clip drawable");
        assert_eq!(completion.shmseg, seg, "{order:?} empty clip SEG");
        let rows = core_read(&mut client, &mut server, order, pixmap, 0, 0, 4, 4, !0);
        assert_eq!(
            rows,
            vec![vec![0; 4]; 4],
            "{order:?} empty clip changes nothing"
        );

        // The same empty clip without the flag sends no event.
        client.send_and_pump(
            &mut server,
            &wire::put_image(
                order, major, pixmap, gc, 4, 3, 0, 0, 4, 3, -8, -8, 8, 0, seg, 0,
            ),
        );
        let reply = client.roundtrip_reply(&mut server, &wire::query_version(order, major));
        assert_eq!(wire::parse_query_reply(order, &reply).minor, 2);
        assert!(
            !client.has_pending(),
            "{order:?} no Completion when not asked"
        );
    }
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shared_pixmap__only_x_writes_report_damage() {
    use acceptance::xfixes_damage_wire as damage;

    let mut server =
        session::server_with_extensions(ENABLED_SHM | xserver_core::ENABLED_XFIXES_DAMAGE);
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = wire::identity(&mut client, &mut server, Order::Le);
    let damage_major = server.registry().find_name(b"DAMAGE").unwrap().major_opcode;
    let event_base = server
        .registry()
        .find_name(b"DAMAGE")
        .unwrap()
        .event_base
        .expect("DAMAGE event base");
    client.roundtrip(
        &mut server,
        &damage::damage_query_version(Order::Le, damage_major, 1, 1),
    );

    let segment = wire::Segment::create(4096);
    let image = pattern_pixels(4, 2, 24);
    segment.write(0, &pack_rows(&image, 4, 24, 0, 4));
    let seg = client.xid(0x560);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 0),
    );
    let pixmap = client.xid(0x561);
    let root = client.root;
    commit(
        &mut client,
        &mut server,
        &wire::create_pixmap(Order::Le, major, pixmap, root, 4, 2, 24, seg, 0),
    );
    let monitor = client.xid(0x562);
    commit(
        &mut client,
        &mut server,
        &damage::damage_create(
            Order::Le,
            damage_major,
            monitor,
            pixmap,
            damage::LEVEL_RAW_RECTANGLES,
        ),
    );

    // A direct client write alone causes no DAMAGE or event.
    segment.write(0, &[0xFFu8; 32]);
    session::pump(&mut server);
    assert!(
        !client.has_pending(),
        "client writes produce no DamageNotify"
    );

    // An X write into the same pixmap reports damage.
    let gc = client.xid(0x563);
    create_gc(&mut client, &mut server, Order::Le, gc, pixmap);
    client.send_and_pump(
        &mut server,
        &wire::put_image(
            Order::Le,
            major,
            pixmap,
            gc,
            4,
            2,
            0,
            0,
            4,
            2,
            0,
            0,
            24,
            0,
            seg,
            0,
        ),
    );
    let mut reported = None;
    while client.has_pending() {
        let bytes = client.event();
        if bytes[0] == event_base {
            reported = Some(damage::parse_damage_event(Order::Le, &bytes));
        }
    }
    let reported = reported.expect("X write produced no DamageNotify");
    assert_eq!(reported.drawable, pixmap, "damage names the shared pixmap");

    // A read-back is not a write and reports nothing.
    let _ = core_read(&mut client, &mut server, Order::Le, pixmap, 0, 0, 4, 2, !0);
    assert!(!client.has_pending(), "reads produce no DamageNotify");
}

#[test]
fn union_profile__lists_exact_name_order_and_keeps_slots_disjoint() {
    use xserver_core::{ENABLED_RENDER, ENABLED_SHAPE, ENABLED_XC_MISC};

    let enabled = ENABLED_SHM | ENABLED_RANDR | ENABLED_RENDER | ENABLED_SHAPE | ENABLED_XC_MISC;
    let expected: [(&[u8], u8, u8); 5] = [
        (b"MIT-SHM", 1, 1),
        (b"RANDR", 2, 4),
        (b"RENDER", 0, 5),
        (b"SHAPE", 1, 0),
        (b"XC-MISC", 0, 0),
    ];
    for order in [Order::Le, Order::Be] {
        let mut server = session::server_with_extensions(enabled);
        let mut client = Client::connect(&mut server, order);
        let reply = client.roundtrip(&mut server, &session::list_extensions_request(order));
        assert_eq!(
            listed_names(&reply),
            expected
                .iter()
                .map(|(name, _, _)| name.to_vec())
                .collect::<Vec<_>>(),
            "{order:?} union ListExtensions order"
        );

        let mut majors = Vec::new();
        let mut events = Vec::new();
        let mut errors = Vec::new();
        for (name, event_range, error_range) in expected {
            let (major, event_base, error_base) =
                session::extension_identity(&mut client, &mut server, order, name)
                    .unwrap_or_else(|| panic!("{order:?} {name:?} was not advertised"));
            assert!(
                (128..=255).contains(&major),
                "{order:?} {name:?} major {major}"
            );
            majors.push(major);
            if event_range == 0 {
                assert_eq!(event_base, 0, "{order:?} {name:?} has no event slot");
            } else {
                assert!(event_base >= 64, "{order:?} {name:?} event base");
                assert!(
                    u16::from(event_base) + u16::from(event_range) <= 128,
                    "{order:?} {name:?} event range"
                );
                events.push((event_base, event_range));
            }
            if error_range == 0 {
                assert_eq!(error_base, 0, "{order:?} {name:?} has no error slot");
            } else {
                assert!(error_base >= 128, "{order:?} {name:?} error base");
                assert!(
                    u16::from(error_base) + u16::from(error_range) <= 256,
                    "{order:?} {name:?} error range"
                );
                errors.push((error_base, error_range));
            }
        }
        majors.sort_unstable();
        majors.dedup();
        assert_eq!(majors.len(), expected.len(), "{order:?} opcodes overlap");
        for (bases, limit) in [(&mut events, 64u16), (&mut errors, 0u16)] {
            bases.sort_unstable();
            for pair in bases.windows(2) {
                assert!(
                    u16::from(pair[0].0) + u16::from(pair[0].1) <= u16::from(pair[1].0),
                    "{order:?} extension slots overlap: {pair:?}"
                );
            }
            let _ = limit;
        }
    }
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn window_put_image__honors_shape_child_and_gc_clip() {
    use acceptance::core_wire::{WindowAttributes, INPUT_OUTPUT};
    use acceptance::{shape_wire as shape, xfixes_damage_wire as damage};
    use xserver_core::ENABLED_XFIXES_DAMAGE;

    for order in [Order::Le, Order::Be] {
        let mut server = session::server_with_extensions_embedded(
            ENABLED_SHM | xserver_core::ENABLED_SHAPE | ENABLED_XFIXES_DAMAGE,
            true,
        );
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = wire::identity(&mut client, &mut server, order);
        let shape_major = server.registry().find_name(b"SHAPE").unwrap().major_opcode;
        let xfixes_major = server.registry().find_name(b"XFIXES").unwrap().major_opcode;
        let damage_major = server.registry().find_name(b"DAMAGE").unwrap().major_opcode;
        let damage_event = server
            .registry()
            .find_name(b"DAMAGE")
            .unwrap()
            .event_base
            .expect("DAMAGE event base");
        client.roundtrip(&mut server, &shape::query_version(order, shape_major));
        client.roundtrip(
            &mut server,
            &damage::query_version(order, xfixes_major, 0, 2, 0),
        );
        client.roundtrip(
            &mut server,
            &damage::damage_query_version(order, damage_major, 1, 1),
        );

        let root = client.root;
        let attributes = WindowAttributes {
            background_pixel: Some(0),
            ..Default::default()
        };
        let window = client.xid(0x700);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                2,
                2,
                8,
                8,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::map_window(order, window),
        );
        let child = client.xid(0x701);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                child,
                window,
                4,
                2,
                2,
                2,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::map_window(order, child),
        );
        commit(
            &mut client,
            &mut server,
            &shape::rectangles(
                order,
                shape_major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                shape::ORDERING_UNSORTED,
                window,
                0,
                0,
                &[shape::rect(0, 0, 8, 4)],
            ),
        );
        let gc = client.xid(0x702);
        create_gc(&mut client, &mut server, order, gc, window);
        let region = client.xid(0x703);
        commit(
            &mut client,
            &mut server,
            &damage::create_region(order, xfixes_major, region, &[shape::rect(0, 0, 8, 4)]),
        );
        commit(
            &mut client,
            &mut server,
            &damage::set_gc_clip_region(order, xfixes_major, gc, region, 0, 0),
        );

        let segment = wire::Segment::create(4096);
        let image = pattern_pixels(8, 8, 24);
        segment.write(0, &pack_rows(&image, 8, 24, 0, 8));
        let seg = client.xid(0x704);
        commit(
            &mut client,
            &mut server,
            &wire::attach(order, major, seg, segment.shmid(), 1),
        );

        let monitor = client.xid(0x705);
        client.send_and_pump(
            &mut server,
            &damage::damage_create(
                order,
                damage_major,
                monitor,
                window,
                damage::LEVEL_RAW_RECTANGLES,
            ),
        );
        // The monitor reports its initial interior damage; drop it.
        let _ = collect_damage(&mut client, order, damage_event);
        while server.pop_host_event().is_some() {}

        client.send_and_pump(
            &mut server,
            &wire::put_image(
                order, major, window, gc, 8, 8, 0, 0, 8, 8, 0, 0, 24, 0, seg, 0,
            ),
        );

        // SHAPE bounding (rows 0..4), GC region (rows 0..4) and the mapped
        // child (columns 4..6, rows 2..4) shape the written pixels.
        let mut expected = vec![vec![0u32; 8]; 8];
        let mut written = BTreeSet::new();
        for y in 0..4 {
            for x in 0..8 {
                if (4..6).contains(&x) && (2..4).contains(&y) {
                    continue;
                }
                expected[y][x] = image[y][x];
                written.insert((x as i32, y as i32));
            }
        }
        let rows = core_read(&mut client, &mut server, order, window, 0, 0, 8, 8, !0);
        assert_eq!(rows, expected, "{order:?} window write respects every clip");

        let reported = collect_damage(&mut client, order, damage_event);
        assert_eq!(
            damage_pixels(&reported),
            written,
            "{order:?} X DAMAGE covers exactly the written pixels"
        );

        let mut frame = None;
        while let Some(event) = server.pop_host_event() {
            if let HostEvent::Frame { damage, width, .. } = event {
                if width == 8 {
                    frame = Some(damage);
                }
            }
        }
        let host_damage = frame.expect("no host frame after the write");
        let host_damage: Vec<acceptance::xfixes_damage_wire::DamageEvent> = host_damage
            .iter()
            .map(|rect| acceptance::xfixes_damage_wire::DamageEvent {
                level: damage::LEVEL_RAW_RECTANGLES,
                more: false,
                sequence: 0,
                drawable: window,
                damage: monitor,
                timestamp: 0,
                area: shape::rect(
                    rect.x as i16,
                    rect.y as i16,
                    rect.width as u16,
                    rect.height as u16,
                ),
                geometry: shape::rect(0, 0, 8, 8),
            })
            .collect();
        let host_pixels = damage_pixels(&host_damage);
        assert!(
            written.is_subset(&host_pixels),
            "{order:?} host frame damage misses written pixels"
        );
        let allowed: BTreeSet<(i32, i32)> =
            (0..4).flat_map(|y| (0..8).map(move |x| (x, y))).collect();
        assert!(
            host_pixels.is_subset(&allowed),
            "{order:?} host frame damage escapes the shape and GC clip"
        );
    }
}

/// TC-336/C-133 and C-214: an `IncludeInferiors` destination reached through
/// MIT-SHM writes the bordered child's own pixels and answers exactly one
/// Completion per upload sequence, an installed empty clip answers one and
/// writes nothing, and the border budget preflight needs no storage because
/// the planned region never leaves the owner's interior.
#[test]
#[ignore = "integration: real SysV shared memory"]
fn shm_put_image__include_inferiors_routes_and_counts_completions() {
    use acceptance::core_wire::{WindowAttributes, INPUT_OUTPUT};

    for order in [Order::Le, Order::Be] {
        let mut server = wire::server();
        let mut client = Client::connect(&mut server, order);
        let (major, first_event, _) = wire::identity(&mut client, &mut server, order);
        let root = client.root;
        let parent = client.xid(0x800);
        let child = client.xid(0x801);
        // The child carries a two-pixel border, so the border-storage branch of
        // the budget preflight is part of this fixture.
        for (id, parent_id, x, y, width, height, border) in [
            (parent, root, 0, 0, 8, 6, 0u16),
            (child, parent, 0, 0, 4, 2, 2),
        ] {
            commit(
                &mut client,
                &mut server,
                &core_wire::create_window(
                    order,
                    id,
                    parent_id,
                    x,
                    y,
                    width,
                    height,
                    border,
                    INPUT_OUTPUT,
                    &WindowAttributes {
                        background_pixel: Some(0),
                        border_pixel: Some(0),
                        ..Default::default()
                    },
                ),
            );
            commit(&mut client, &mut server, &core_wire::map_window(order, id));
        }
        let include = client.xid(0x802);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                include,
                parent,
                0x0001 | 0x0002 | 0x0004 | 0x8000,
                &[3, u32::MAX, 0x00AA_0000, 1],
            ),
        );
        let segment = wire::Segment::create(512);
        // A non-zero low byte keeps the border readback meaningful: a parent
        // pixel of zero would satisfy the comparison without the border.
        let pattern: Vec<Vec<u32>> = pattern_pixels(4, 2, 24)
            .iter()
            .map(|row| row.iter().map(|value| value | 0x0000_0101).collect())
            .collect();
        assert!(pattern[0][0] != 0, "{order:?} the pattern starts at zero");
        segment.write(0, &pack_rows(&pattern, 4, 24, 0, 4));
        let seg = client.xid(0x803);
        commit(
            &mut client,
            &mut server,
            &wire::attach(order, major, seg, segment.shmid(), 1),
        );

        // Completion count for one upload sequence, read after a reply that
        // separates its packets from every earlier event.
        let completions = |client: &mut Client,
                           server: &mut Server,
                           sequence: u16,
                           label: &str|
         -> Vec<wire::Completion> {
            let root = client.root;
            let _ = client.roundtrip_reply(server, &core_wire::get_geometry(order, root));
            let mut found = Vec::new();
            while client.has_pending() {
                let packet = client.event();
                if packet[0] == first_event {
                    let completion = wire::parse_completion(order, &packet, first_event);
                    if completion.sequence == sequence {
                        found.push(completion);
                    }
                }
            }
            let _ = label;
            found
        };

        // Normal budget: the child's interior takes the upload.
        client.send_and_pump(
            &mut server,
            &wire::put_image(
                order, major, parent, include, 4, 2, 0, 0, 4, 2, 2, 2, 24, 1, seg, 0,
            ),
        );
        let upload = client.sequence();
        let seen = completions(&mut client, &mut server, upload, "normal");
        assert_eq!(
            seen.len(),
            1,
            "{order:?} one upload answered {} Completions",
            seen.len()
        );
        assert_eq!(seen[0].drawable, parent, "{order:?} completion drawable");
        assert_eq!(seen[0].shmseg, seg, "{order:?} completion SEG");
        let rows = core_read(&mut client, &mut server, order, child, 0, 0, 4, 2, !0);
        for (y, row) in pattern.iter().enumerate() {
            for (x, value) in row.iter().enumerate() {
                assert_eq!(
                    rows[y][x], *value,
                    "{order:?} child pixel ({x},{y}) missed the SHM upload"
                );
            }
        }

        // Seed the child with a value the pattern never holds, so an upload
        // that ignores the installed empty clip cannot read back the pattern.
        let seed = client.xid(0x804);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                seed,
                child,
                0x0001 | 0x0002 | 0x0004,
                &[3, u32::MAX, 0x0055_5555],
            ),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::poly_fill_rectangles(order, child, seed, &[(0, 0, 4, 2)]),
        );
        let seeded = core_read(&mut client, &mut server, order, child, 0, 0, 4, 2, !0);
        for row in &seeded {
            assert_eq!(
                row,
                &vec![0x0055_5555; 4],
                "{order:?} the seed did not land"
            );
        }

        // An installed empty clip is still one Completion, and the child keeps
        // the seeded pixels.
        commit(
            &mut client,
            &mut server,
            &Raw::new()
                .u8(59)
                .u8(0)
                .u16(order, 3)
                .u32(order, include)
                .i16(order, 0)
                .i16(order, 0)
                .done(),
        );
        client.send_and_pump(
            &mut server,
            &wire::put_image(
                order, major, parent, include, 4, 2, 0, 0, 4, 2, 2, 2, 24, 1, seg, 0,
            ),
        );
        let upload = client.sequence();
        let seen = completions(&mut client, &mut server, upload, "empty clip");
        assert_eq!(
            seen.len(),
            1,
            "{order:?} the empty clip answered {} Completions",
            seen.len()
        );
        let rows = core_read(&mut client, &mut server, order, child, 0, 0, 4, 2, !0);
        for row in &rows {
            assert_eq!(
                row,
                &vec![0x0055_5555; 4],
                "{order:?} the empty clip let the upload through"
            );
        }

        // The same generous budget also admits an upload whose destination
        // covers the child's own border ring: one Completion, and the interior
        // column that the request reaches takes the source column. The empty
        // clip is replaced by one rectangle covering the whole parent first.
        commit(
            &mut client,
            &mut server,
            &Raw::new()
                .u8(59)
                .u8(0)
                .u16(order, 5)
                .u32(order, include)
                .i16(order, 0)
                .i16(order, 0)
                .i16(order, 0)
                .i16(order, 0)
                .u16(order, 8)
                .u16(order, 6)
                .done(),
        );
        client.send_and_pump(
            &mut server,
            &wire::put_image(
                order, major, parent, include, 4, 2, 0, 0, 4, 2, 1, 2, 24, 1, seg, 0,
            ),
        );
        let upload = client.sequence();
        let seen = completions(&mut client, &mut server, upload, "border ring");
        assert_eq!(
            seen.len(),
            1,
            "{order:?} the border-ring upload answered {} Completions",
            seen.len()
        );
        let rows = core_read(&mut client, &mut server, order, child, 0, 0, 4, 2, !0);
        for (y, row) in pattern.iter().enumerate().take(2) {
            for x in 0..3usize {
                assert_eq!(
                    rows[y][x],
                    row[x + 1],
                    "{order:?} border-ring pixel ({x},{y}) missed the source column"
                );
            }
        }
        // The child's left border is visible from the parent: reading the
        // parent at (1, 2) and (1, 3) returns the border pixels the upload
        // charged for, source column 0 of each row.
        for (y, row) in pattern.iter().enumerate().take(2) {
            let read = core_read(
                &mut client,
                &mut server,
                order,
                parent,
                1,
                2 + y as i16,
                1,
                1,
                !0,
            );
            assert_eq!(
                read[0][0],
                row[0],
                "{order:?} parent (1,{}) did not show the child border",
                2 + y
            );
        }
    }

    // With 12 bytes left after the fixture is built, an upload whose
    // destination covers the child's still-unwritten border ring must be
    // refused before any pixel changes: one extension `BadAlloc`, no
    // `Completion` and no owner `DamageNotify`.
    let headroom = 748;
    let descriptors =
        xserver_core::profile::select(ENABLED_SHM | xserver_core::ENABLED_XFIXES_DAMAGE)
            .expect("shm and damage selection");
    let mut registry = xserver_core::ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).expect("complete descriptor");
    }
    let mut config = xserver_core::ServerConfig::new(session::COOKIE);
    config.registry = registry;
    config.embedded = true;
    config.limits.max_pixmap_bytes = wire::root_bytes(640, 480) + headroom;
    let mut server = Server::new(config).expect("shm and damage profile");
    let order = Order::Le;
    let mut client = Client::connect(&mut server, order);
    let (major, first_event, _) = wire::identity(&mut client, &mut server, order);
    let (damage_major, damage_first_event, _) =
        session::extension_identity(&mut client, &mut server, order, b"DAMAGE")
            .expect("DAMAGE is advertised");
    client.roundtrip(
        &mut server,
        &acceptance::xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
    );
    let root = client.root;
    let parent = client.xid(0x810);
    let child = client.xid(0x811);
    for (id, parent_id, x, y, width, height, border) in [
        (parent, root, 0, 0, 8, 6, 0u16),
        (child, parent, 0, 0, 4, 2, 2),
    ] {
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                id,
                parent_id,
                x,
                y,
                width,
                height,
                border,
                INPUT_OUTPUT,
                &WindowAttributes {
                    background_pixel: Some(0),
                    border_pixel: Some(0),
                    ..Default::default()
                },
            ),
        );
        commit(&mut client, &mut server, &core_wire::map_window(order, id));
    }
    let include = client.xid(0x812);
    commit(
        &mut client,
        &mut server,
        &core_wire::create_gc(
            order,
            include,
            parent,
            0x0001 | 0x0002 | 0x0004 | 0x8000,
            &[3, u32::MAX, 0x00AA_0000, 1],
        ),
    );
    let segment = wire::Segment::create(512);
    let pattern = pattern_pixels(4, 2, 24);
    segment.write(0, &pack_rows(&pattern, 4, 24, 0, 4));
    let seg = client.xid(0x813);
    commit(
        &mut client,
        &mut server,
        &wire::attach(order, major, seg, segment.shmid(), 1),
    );
    let monitor = client.xid(0x814);
    client.send_and_pump(
        &mut server,
        &acceptance::xfixes_damage_wire::damage_create(order, damage_major, monitor, child, 0),
    );
    let _ = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
    while client.has_pending() {
        let _ = client.event();
    }
    let before = core_read(&mut client, &mut server, order, child, 0, 0, 4, 2, !0);
    // The child's border is visible from the parent, so its baseline is taken
    // before the request that must not change it.
    let border_before = core_read(&mut client, &mut server, order, parent, 1, 2, 1, 2, !0);
    client.send_and_pump(
        &mut server,
        &wire::put_image(
            order, major, parent, include, 4, 2, 0, 0, 4, 2, 1, 2, 24, 1, seg, 0,
        ),
    );
    let upload = client.sequence();
    let packet = client.packet();
    let error = session::parse_error(order, &packet);
    assert_eq!(
        error.sequence, upload,
        "{order:?} the error does not name the refused upload"
    );
    assert_eq!(
        error.code, 11,
        "{order:?} a border-ring upload beyond the budget is BadAlloc"
    );
    assert_eq!(
        error.major, major,
        "{order:?} the error major is not MIT-SHM"
    );
    assert_eq!(error.minor, 3, "{order:?} the error minor is not PutImage");
    let _ = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
    let mut completions_seen = 0;
    let mut damage_seen = 0;
    while client.has_pending() {
        let packet = client.event();
        if packet[0] == first_event
            && wire::parse_completion(order, &packet, first_event).sequence == upload
        {
            completions_seen += 1;
        }
        if packet[0] == damage_first_event {
            damage_seen += 1;
        }
    }
    assert_eq!(
        completions_seen, 0,
        "{order:?} the refused upload answered {completions_seen} Completions"
    );
    assert_eq!(
        damage_seen, 0,
        "{order:?} the refused upload reported {damage_seen} owner damage events"
    );
    let after = core_read(&mut client, &mut server, order, child, 0, 0, 4, 2, !0);
    assert_eq!(
        after, before,
        "{order:?} the refused upload changed child pixels"
    );
    let border_after = core_read(&mut client, &mut server, order, parent, 1, 2, 1, 2, !0);
    assert_eq!(
        border_after, border_before,
        "{order:?} the refused upload changed the child border"
    );
    while client.has_pending() {
        let _ = client.event();
    }

    // The same budget admits the interior-only upload: the refusal above came
    // from the border ring that the (1, 2) geometry reaches, not from a lack
    // of budget in general.
    client.send_and_pump(
        &mut server,
        &wire::put_image(
            order, major, parent, include, 4, 2, 0, 0, 4, 2, 2, 2, 24, 1, seg, 0,
        ),
    );
    let upload = client.sequence();
    let _ = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
    let mut completions_seen = 0;
    let mut upload_damage = 0;
    while client.has_pending() {
        let packet = client.event();
        assert_ne!(
            packet[0], 0,
            "{order:?} the interior upload was refused with code {}",
            packet[1]
        );
        if packet[0] == first_event
            && wire::parse_completion(order, &packet, first_event).sequence == upload
        {
            completions_seen += 1;
        }
        if packet[0] == damage_first_event {
            let event = acceptance::xfixes_damage_wire::parse_damage_event(order, &packet);
            // C-82: the report must name this upload's sequence, the drawable
            // that was written and the monitor that watches it.
            if event.drawable == child && event.sequence == upload && event.damage == monitor {
                upload_damage += 1;
            }
        }
    }
    assert_eq!(
        completions_seen, 1,
        "{order:?} the interior upload answered {completions_seen} Completions"
    );
    let rows = core_read(&mut client, &mut server, order, child, 0, 0, 4, 2, !0);
    for (y, row) in pattern.iter().enumerate() {
        for (x, value) in row.iter().enumerate() {
            assert_eq!(
                rows[y][x], *value,
                "{order:?} interior pixel ({x},{y}) missed the upload"
            );
        }
    }
    // The same monitor reports the admitted SHM upload itself, so the empty
    // report after the refusal is a real absence and not a deaf monitor.
    assert!(
        upload_damage > 0,
        "{order:?} the child monitor reported no damage for the admitted SHM upload"
    );
}

#[test]
#[ignore = "integration: real SysV shared memory"]
fn shm_put_image__completion_does_not_wait_for_frame_credit() {
    use acceptance::core_wire::{WindowAttributes, INPUT_OUTPUT};
    use xserver_core::{ExtensionRegistry, ServerConfig};

    let descriptors = xserver_core::profile::select(ENABLED_SHM).expect("shm selection");
    let mut registry = ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).expect("complete descriptor");
    }
    let mut config = ServerConfig::new(session::COOKIE);
    config.registry = registry;
    config.embedded = true;
    config.limits.frame_credit = 1;
    let mut server = Server::new(config).expect("embedded shm profile");
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, first_event, _) = wire::identity(&mut client, &mut server, Order::Le);

    let root = client.root;
    let attributes = WindowAttributes {
        background_pixel: Some(0),
        ..Default::default()
    };
    let window = client.xid(0x710);
    commit(
        &mut client,
        &mut server,
        &core_wire::create_window(
            Order::Le,
            window,
            root,
            0,
            0,
            4,
            4,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    );
    commit(
        &mut client,
        &mut server,
        &core_wire::map_window(Order::Le, window),
    );
    let gc = client.xid(0x711);
    create_gc(&mut client, &mut server, Order::Le, gc, window);

    // Spend the only frame credit and keep the lease outstanding.
    commit(
        &mut client,
        &mut server,
        &core_wire::poly_fill_rectangles(Order::Le, window, gc, &[(0, 0, 4, 4)]),
    );
    let mut held = false;
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame { .. } = event {
            held = true;
        }
    }
    assert!(held, "the fill produced no host frame");
    assert!(
        server.leases_outstanding() >= 1,
        "no frame lease outstanding"
    );

    let segment = wire::Segment::create(256);
    segment.write(0, &pack_rows(&pattern_pixels(4, 4, 24), 4, 24, 0, 4));
    let seg = client.xid(0x712);
    commit(
        &mut client,
        &mut server,
        &wire::attach(Order::Le, major, seg, segment.shmid(), 1),
    );
    client.send_and_pump(
        &mut server,
        &wire::put_image(
            Order::Le,
            major,
            window,
            gc,
            4,
            4,
            0,
            0,
            4,
            4,
            0,
            0,
            24,
            1,
            seg,
            0,
        ),
    );
    let event = client.wait_event(&mut server);
    let completion = wire::parse_completion(Order::Le, &event, first_event);
    assert_eq!(completion.drawable, window);
    assert_eq!(completion.shmseg, seg);
    assert!(
        server.leases_outstanding() >= 1,
        "Completion must not wait for frame credit"
    );
}
