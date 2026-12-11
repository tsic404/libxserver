//! DAMAGE 1.1 report levels, ownership, repair, and presentation
//! independence (AC-78–AC-81, AC-83).

use std::collections::BTreeMap;

use xserver_core::{HostEvent, Server, Status, ENABLED_RENDER, ENABLED_SHAPE};

use crate::core_wire::{self, WindowAttributes, INPUT_ONLY, INPUT_OUTPUT};
use crate::ensure;
use crate::render_wire as render;
use crate::shape_wire as shape;
use crate::wirebytes::Order;
use crate::xfixes_damage_wire as wire;
use crate::xfixes_region::{
    attach, commit, create_gc, create_pixmap, expect_error, fetch_region, fill, pair_server,
    pair_server_with,
};

const INPUT_MOTION: u32 = 1;

pub(crate) fn damage_events(
    server: &mut Server,
    client: &mut crate::session::Client,
) -> Vec<wire::DamageEvent> {
    let order = client.order;
    let mut events = Vec::new();
    while client.has_pending() {
        let bytes = client.event();
        if bytes[0] == 0 {
            continue;
        }
        if bytes[0] == damage_event_base(server) {
            events.push(wire::parse_damage_event(order, &bytes));
        }
    }
    events
}

fn damage_event_base(server: &Server) -> u8 {
    server
        .registry()
        .find_name(b"DAMAGE")
        .and_then(|extension| extension.event_base)
        .expect("DAMAGE event base")
}

fn negotiate(server: &mut Server, client: &mut crate::session::Client) {
    let order = client.order;
    let xfixes = xfixes_major(server);
    let damage = damage_major(server);
    client.roundtrip(server, &wire::query_version(order, xfixes, 0, 2, 0));
    client.roundtrip(server, &wire::damage_query_version(order, damage, 1, 1));
}

fn xfixes_major(server: &Server) -> u8 {
    server
        .registry()
        .find_name(b"XFIXES")
        .expect("XFIXES")
        .major_opcode
}

fn damage_major(server: &Server) -> u8 {
    server
        .registry()
        .find_name(b"DAMAGE")
        .expect("DAMAGE")
        .major_opcode
}

fn sync_sequence(server: &mut Server, client: &mut crate::session::Client) -> Result<u16, String> {
    let reply = client.roundtrip(server, &core_wire::get_geometry(client.order, client.root));
    ensure!(reply[0] == 1, "sync reply was an error");
    Ok(client.order.u16(&reply[2..4]))
}

/// TC-131: every level reports the area its contract defines.
pub fn levels_report_the_contracted_area() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let mut client = pair.client;
        negotiate(&mut server, &mut client);
        let pixmap = client.xid(0x2000);
        let gc = client.xid(0x2001);
        create_pixmap(&mut client, &mut server, 24, pixmap, 16, 16)?;
        create_gc(&mut client, &mut server, gc, pixmap, 0xFFFFFF)?;

        let mut monitors = BTreeMap::new();
        for level in 0..=3u8 {
            let monitor = client.xid(0x2010 + level as u32);
            commit(
                &mut client,
                &mut server,
                &wire::damage_create(order, damage, monitor, pixmap, level),
            )?;
            monitors.insert(level, monitor);
        }

        fill(&mut client, &mut server, pixmap, gc, &[(1, 1, 2, 2)])?;
        let events = damage_events(&mut server, &mut client);
        let by_monitor = group_by_monitor(&events);
        expect_area(&by_monitor, monitors[&0], &[shape::rect(1, 1, 2, 2)])?;
        expect_area(&by_monitor, monitors[&1], &[shape::rect(1, 1, 2, 2)])?;
        expect_area(&by_monitor, monitors[&2], &[shape::rect(1, 1, 2, 2)])?;
        expect_area(&by_monitor, monitors[&3], &[shape::rect(0, 0, 16, 16)])?;

        // Repeating the same pixels reports again only for RawRectangles.
        fill(&mut client, &mut server, pixmap, gc, &[(1, 1, 2, 2)])?;
        let events = damage_events(&mut server, &mut client);
        let by_monitor = group_by_monitor(&events);
        expect_area(&by_monitor, monitors[&0], &[shape::rect(1, 1, 2, 2)])?;
        ensure!(
            !by_monitor.contains_key(&monitors[&1])
                && !by_monitor.contains_key(&monitors[&2])
                && !by_monitor.contains_key(&monitors[&3]),
            "{order:?} a repeat inside the extents reported again"
        );

        // New coverage outside the extents: Delta and Bounding report, NonEmpty
        // stays silent.
        fill(&mut client, &mut server, pixmap, gc, &[(3, 1, 2, 2)])?;
        let events = damage_events(&mut server, &mut client);
        let by_monitor = group_by_monitor(&events);
        expect_area(&by_monitor, monitors[&0], &[shape::rect(3, 1, 2, 2)])?;
        expect_area(&by_monitor, monitors[&1], &[shape::rect(3, 1, 2, 2)])?;
        expect_area(&by_monitor, monitors[&2], &[shape::rect(1, 1, 4, 2)])?;
        ensure!(
            !by_monitor.contains_key(&monitors[&3]),
            "{order:?} NonEmpty reported again without repair"
        );

        // A multi-rectangle report marks `more` on all but the last event.
        fill(
            &mut client,
            &mut server,
            pixmap,
            gc,
            &[(0, 8, 1, 1), (5, 8, 1, 1)],
        )?;
        let events = damage_events(&mut server, &mut client);
        let raw_events: Vec<&wire::DamageEvent> = events
            .iter()
            .filter(|event| event.damage == monitors[&0])
            .collect();
        ensure!(
            raw_events.len() == 2
                && raw_events[0].more
                && !raw_events[1].more
                && raw_events[0].area == shape::rect(0, 8, 1, 1)
                && raw_events[1].area == shape::rect(5, 8, 1, 1),
            "{order:?} RawRectangles report {raw_events:?}"
        );

        // Different Y bands keep ascending YX order, never overlap and set
        // `more` on every event except the last (C-80).
        fill(
            &mut client,
            &mut server,
            pixmap,
            gc,
            &[(2, 4, 2, 2), (2, 12, 2, 2)],
        )?;
        let events = damage_events(&mut server, &mut client);
        let raw_events: Vec<&wire::DamageEvent> = events
            .iter()
            .filter(|event| event.damage == monitors[&0])
            .collect();
        ensure!(
            raw_events.len() == 2
                && raw_events[0].area == shape::rect(2, 4, 2, 2)
                && raw_events[1].area == shape::rect(2, 12, 2, 2)
                && raw_events[0].more
                && !raw_events[1].more
                && i32::from(raw_events[0].area.y) + i32::from(raw_events[0].area.height)
                    <= i32::from(raw_events[1].area.y),
            "{order:?} multi-band RawRectangles {raw_events:?}"
        );
    }
    Ok(())
}

fn group_by_monitor(events: &[wire::DamageEvent]) -> BTreeMap<u32, Vec<wire::DamageEvent>> {
    let mut grouped = BTreeMap::new();
    for event in events {
        grouped
            .entry(event.damage)
            .or_insert_with(Vec::new)
            .push(*event);
    }
    grouped
}

fn expect_area(
    grouped: &BTreeMap<u32, Vec<wire::DamageEvent>>,
    monitor: u32,
    expected: &[shape::Rect],
) -> Result<(), String> {
    let events = grouped
        .get(&monitor)
        .ok_or_else(|| format!("monitor {monitor:#x} reported no damage, want {expected:?}"))?;
    let areas: Vec<shape::Rect> = events.iter().map(|event| event.area).collect();
    ensure!(
        areas == expected,
        "monitor {monitor:#x} reported {areas:?}, want {expected:?}"
    );
    ensure!(
        events
            .iter()
            .take(events.len().saturating_sub(1))
            .all(|event| event.more)
            && !events.last().unwrap().more,
        "monitor {monitor:#x} more bits are wrong"
    );
    Ok(())
}

/// C-79/C-80: a RENDER fill that stores the same values still commits a
/// write, so `RawRectangles` reports its region again.
pub fn raw_level__repeats_identical_render_writes() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = crate::session::server_with_extensions_embedded(
            xserver_core::ENABLED_XFIXES_DAMAGE | ENABLED_RENDER,
            true,
        );
        let pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let render_major = server
            .registry()
            .find_name(b"RENDER")
            .expect("RENDER")
            .major_opcode;
        let mut client = pair.client;
        let root = client.root;
        negotiate(&mut server, &mut client);

        let window = client.xid(0x9100);
        let mut attributes = WindowAttributes::default();
        attributes.background_pixel = Some(0);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        )?;
        commit(
            &mut client,
            &mut server,
            &core_wire::map_window(order, window),
        )?;

        let monitor = client.xid(0x9101);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, monitor, window, 0),
        )?;
        // Creating a monitor on a viewable window reports its interior first.
        let _ = damage_events(&mut server, &mut client);

        let reply = client.roundtrip(
            &mut server,
            &render::query_version(order, render_major, 0, 11),
        );
        ensure!(
            render::parse_version(order, &reply)
                == (render::Version {
                    major: 0,
                    minor: 11
                }),
            "{order:?} RENDER negotiation failed"
        );
        let solid = client.xid(0x9102);
        let destination = client.xid(0x9103);
        commit(
            &mut client,
            &mut server,
            &render::create_solid_fill(
                order,
                render_major,
                solid,
                render::Color {
                    red: 0,
                    green: 0,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ),
        )?;
        commit(
            &mut client,
            &mut server,
            &render::create_picture(
                order,
                render_major,
                destination,
                window,
                render::FORMAT_XRGB24,
                0,
                &[],
            ),
        )?;

        // The window background is black: both fills store the values already
        // present, yet each RENDER request commits a write.
        for round in 0..2 {
            commit(
                &mut client,
                &mut server,
                &render::fill_rectangles(
                    order,
                    render_major,
                    render::OP_SRC,
                    destination,
                    render::Color {
                        red: 0,
                        green: 0,
                        blue: 0,
                        alpha: 0xFFFF,
                    },
                    &[(0, 0, 20, 20)],
                ),
            )?;
            for _ in 0..8 {
                server.dispatch(4096);
            }
            let events = damage_events(&mut server, &mut client);
            let by_monitor = group_by_monitor(&events);
            expect_area(&by_monitor, monitor, &[shape::rect(0, 0, 20, 20)]).map_err(|error| {
                format!("{order:?} identical RENDER fill round {round}: {error}")
            })?;
        }
    }
    Ok(())
}

/// TC-132: events carry recipient order/sequence and one report timestamp.
pub fn events_carry_recipient_fields() -> Result<(), String> {
    let mut server = pair_server();
    let reader_le = attach(&mut server, Order::Le);
    let reader_be = attach(&mut server, Order::Be);
    let damage_le = reader_le.damage_major;
    let damage_be = reader_be.damage_major;

    // The pixmap belongs to the little-endian reader; the big-endian reader and
    // a third writer share it.
    let mut owner = reader_le.client;
    negotiate(&mut server, &mut owner);
    let pixmap = owner.xid(0x3000);
    create_pixmap(&mut owner, &mut server, 24, pixmap, 8, 8)?;
    let monitor_le = owner.xid(0x3001);
    commit(
        &mut owner,
        &mut server,
        &wire::damage_create(Order::Le, damage_le, monitor_le, pixmap, 1),
    )?;

    let mut other = reader_be.client;
    negotiate(&mut server, &mut other);
    let monitor_be = other.xid(0x3002);
    commit(
        &mut other,
        &mut server,
        &wire::damage_create(Order::Be, damage_be, monitor_be, pixmap, 1),
    )?;

    let mut writer = crate::session::Client::connect(&mut server, Order::Le);
    let writer_gc = writer.xid(0x3003);
    negotiate(&mut server, &mut writer);
    create_gc(&mut writer, &mut server, writer_gc, pixmap, 0xFFFFFF)?;
    let sequence_le = sync_sequence(&mut server, &mut owner)?;
    let sequence_be = sync_sequence(&mut server, &mut other)?;
    let _ = sync_sequence(&mut server, &mut writer)?;

    fill(&mut writer, &mut server, pixmap, writer_gc, &[(2, 2, 3, 3)])?;

    let le_events = damage_events(&mut server, &mut owner);
    let be_events = damage_events(&mut server, &mut other);
    ensure!(
        le_events.len() == 1 && be_events.len() == 1,
        "recipients got {} / {} events",
        le_events.len(),
        be_events.len()
    );
    let le = le_events[0];
    let be = be_events[0];
    ensure!(
        le.damage == monitor_le && be.damage == monitor_be,
        "events carried the wrong monitor ids"
    );
    ensure!(
        le.drawable == pixmap && be.drawable == pixmap,
        "events carried the wrong drawable"
    );
    ensure!(
        le.level == 1 && be.level == 1 && !le.more && !be.more,
        "level or more bit is wrong"
    );
    ensure!(
        le.area == shape::rect(2, 2, 3, 3) && be.area == shape::rect(2, 2, 3, 3),
        "area differs across recipients"
    );
    ensure!(
        le.geometry == shape::rect(0, 0, 8, 8) && be.geometry == shape::rect(0, 0, 8, 8),
        "pixmap geometry is not (0, 0, 8, 8)"
    );
    ensure!(
        le.sequence == sequence_le && be.sequence == sequence_be,
        "recipient sequence {} / {} != {} / {}",
        le.sequence,
        be.sequence,
        sequence_le,
        sequence_be
    );
    ensure!(
        le.timestamp == be.timestamp,
        "one report used two timestamps"
    );
    Ok(())
}

/// TC-133: viewable windows start damaged; pixmaps and unmapped windows do not.
pub fn initial_damage_covers_viewable_windows_only() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let mut client = pair.client;
        let root = client.root;
        negotiate(&mut server, &mut client);

        let window = client.xid(0x4000);
        let mut attributes = WindowAttributes::default();
        attributes.background_pixel = Some(0);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                30,
                20,
                20,
                10,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        )?;
        commit(
            &mut client,
            &mut server,
            &core_wire::map_window(order, window),
        )?;
        let monitor = client.xid(0x4001);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, monitor, window, 1),
        )?;
        let events = damage_events(&mut server, &mut client);
        ensure!(
            events.len() == 1
                && events[0].area == shape::rect(0, 0, 20, 10)
                && events[0].geometry == shape::rect(30, 20, 20, 10),
            "{order:?} initial window damage {events:?}"
        );

        let pixmap = client.xid(0x4002);
        create_pixmap(&mut client, &mut server, 24, pixmap, 4, 4)?;
        let pixmap_monitor = client.xid(0x4003);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, pixmap_monitor, pixmap, 1),
        )?;
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} a pixmap emitted initial damage"
        );

        let unmapped = client.xid(0x4004);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                unmapped,
                root,
                0,
                0,
                4,
                4,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        )?;
        let unmapped_monitor = client.xid(0x4005);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, unmapped_monitor, unmapped, 1),
        )?;
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} an unmapped window emitted initial damage"
        );
    }

    // A mapped window whose effective SHAPE clip is empty has no visible
    // interior: no level may report an initial area, not even a 0x0 box.
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server_with(ENABLED_SHAPE);
        let pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let shape_major = server
            .registry()
            .find_name(b"SHAPE")
            .expect("SHAPE")
            .major_opcode;
        let mut client = pair.client;
        let root = client.root;
        negotiate(&mut server, &mut client);
        let window = client.xid(0x4100);
        let mut attributes = WindowAttributes::default();
        attributes.background_pixel = Some(0);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                12,
                12,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        )?;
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
                &[],
            ),
        )?;
        commit(
            &mut client,
            &mut server,
            &core_wire::map_window(order, window),
        )?;
        for level in [wire::LEVEL_BOUNDING_BOX, wire::LEVEL_NON_EMPTY] {
            let monitor = client.xid(0x4110 + level as u32);
            commit(
                &mut client,
                &mut server,
                &wire::damage_create(order, damage, monitor, window, level),
            )?;
        }
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} an empty visible clip produced initial damage"
        );
    }
    Ok(())
}

/// TC-134 and TC-135: Subtract removes repaired coverage, fills `parts`, and
/// rearms each level.
pub fn subtract_returns_removed_coverage() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let xfixes = pair.xfixes_major;
        let mut client = pair.client;
        negotiate(&mut server, &mut client);
        let pixmap = client.xid(0x5000);
        let gc = client.xid(0x5001);
        create_pixmap(&mut client, &mut server, 24, pixmap, 16, 16)?;
        create_gc(&mut client, &mut server, gc, pixmap, 0xFFFFFF)?;

        // Delta accumulation of two disjoint rectangles.
        let monitor = client.xid(0x5002);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, monitor, pixmap, 1),
        )?;
        fill(
            &mut client,
            &mut server,
            pixmap,
            gc,
            &[(0, 0, 2, 2), (4, 0, 2, 2)],
        )?;
        let _ = damage_events(&mut server, &mut client);

        // `repair` and `parts` alias: the intersection lands in `parts` and the
        // remainder is reported immediately.
        let repair = client.xid(0x5003);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, repair, &[shape::rect(0, 0, 3, 2)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::damage_subtract(order, damage, monitor, repair, repair),
        )?;
        let events = damage_events(&mut server, &mut client);
        ensure!(
            events.len() == 1 && events[0].area == shape::rect(4, 0, 2, 2),
            "{order:?} remainder report {events:?}"
        );
        let (_, parts) = fetch_region(&mut client, &mut server, xfixes, repair)?;
        ensure!(
            parts == vec![shape::rect(0, 0, 2, 2)],
            "{order:?} aliased parts read back as {parts:?}"
        );

        // Clearing with `repair = None` leaves the remainder in `parts` and
        // sends nothing; a fresh draw reports again.
        let parts = client.xid(0x5004);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, parts, &[]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::damage_subtract(order, damage, monitor, 0, parts),
        )?;
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} a full clear emitted an event"
        );
        let (_, removed) = fetch_region(&mut client, &mut server, xfixes, parts)?;
        ensure!(
            removed == vec![shape::rect(4, 0, 2, 2)],
            "{order:?} cleared remainder read back as {removed:?}"
        );
        fill(&mut client, &mut server, pixmap, gc, &[(6, 0, 1, 1)])?;
        let events = damage_events(&mut server, &mut client);
        ensure!(
            events.len() == 1 && events[0].area == shape::rect(6, 0, 1, 1),
            "{order:?} post-clear draw reported {events:?}"
        );

        // NonEmpty re-arms after a full clear and reports the whole drawable.
        let empty_monitor = client.xid(0x5005);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, empty_monitor, pixmap, 3),
        )?;
        fill(&mut client, &mut server, pixmap, gc, &[(1, 1, 1, 1)])?;
        let events: Vec<wire::DamageEvent> = damage_events(&mut server, &mut client)
            .into_iter()
            .filter(|event| event.damage == empty_monitor)
            .collect();
        ensure!(
            events.len() == 1 && events[0].area == shape::rect(0, 0, 16, 16),
            "{order:?} NonEmpty initial report {events:?}"
        );
        commit(
            &mut client,
            &mut server,
            &wire::damage_subtract(order, damage, empty_monitor, 0, 0),
        )?;
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} NonEmpty clear emitted an event"
        );
        fill(&mut client, &mut server, pixmap, gc, &[(2, 2, 1, 1)])?;
        let events: Vec<wire::DamageEvent> = damage_events(&mut server, &mut client)
            .into_iter()
            .filter(|event| event.damage == empty_monitor)
            .collect();
        ensure!(
            events.len() == 1 && events[0].area == shape::rect(0, 0, 16, 16),
            "{order:?} NonEmpty did not re-arm"
        );

        // NonEmpty with a partial repair reports the whole drawable remainder
        // immediately and writes the removed intersection into `parts`.
        let partial_monitor = client.xid(0x5008);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, partial_monitor, pixmap, 3),
        )?;
        fill(
            &mut client,
            &mut server,
            pixmap,
            gc,
            &[(8, 0, 2, 2), (12, 0, 2, 2)],
        )?;
        let events: Vec<wire::DamageEvent> = damage_events(&mut server, &mut client)
            .into_iter()
            .filter(|event| event.damage == partial_monitor)
            .collect();
        ensure!(
            events.len() == 1 && events[0].area == shape::rect(0, 0, 16, 16),
            "{order:?} NonEmpty accumulation {events:?}"
        );
        let partial_repair = client.xid(0x5009);
        let partial_parts = client.xid(0x500A);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, partial_repair, &[shape::rect(8, 0, 2, 2)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, partial_parts, &[]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::damage_subtract(
                order,
                damage,
                partial_monitor,
                partial_repair,
                partial_parts,
            ),
        )?;
        let events: Vec<wire::DamageEvent> = damage_events(&mut server, &mut client)
            .into_iter()
            .filter(|event| event.damage == partial_monitor)
            .collect();
        ensure!(
            events.len() == 1 && events[0].area == shape::rect(0, 0, 16, 16),
            "{order:?} NonEmpty partial repair did not report the remainder: {events:?}"
        );
        let (_, removed) = fetch_region(&mut client, &mut server, xfixes, partial_parts)?;
        ensure!(
            removed == vec![shape::rect(8, 0, 2, 2)],
            "{order:?} NonEmpty partial repair parts {removed:?}"
        );

        // RawRectangles keeps no accumulation: `parts` is validated only.
        let raw_monitor = client.xid(0x5006);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, raw_monitor, pixmap, 0),
        )?;
        let raw_parts = client.xid(0x5007);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, raw_parts, &[shape::rect(9, 9, 1, 1)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::damage_subtract(order, damage, raw_monitor, 0, raw_parts),
        )?;
        let (_, unchanged) = fetch_region(&mut client, &mut server, xfixes, raw_parts)?;
        ensure!(
            unchanged == vec![shape::rect(9, 9, 1, 1)],
            "{order:?} RawRectangles changed parts to {unchanged:?}"
        );
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} RawRectangles reported on Subtract"
        );
    }
    Ok(())
}

/// TC-136: Add submits clipped damage without painting or changing operands.
pub fn add_reports_without_painting() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let xfixes = pair.xfixes_major;
        let mut client = pair.client;
        negotiate(&mut server, &mut client);
        let pixmap = client.xid(0x6000);
        let other = client.xid(0x6001);
        create_pixmap(&mut client, &mut server, 24, pixmap, 16, 16)?;
        create_pixmap(&mut client, &mut server, 24, other, 16, 16)?;
        let first = client.xid(0x6002);
        let second = client.xid(0x6003);
        let elsewhere = client.xid(0x6004);
        for (monitor, drawable) in [(first, pixmap), (second, pixmap), (elsewhere, other)] {
            commit(
                &mut client,
                &mut server,
                &wire::damage_create(order, damage, monitor, drawable, 1),
            )?;
        }
        let region = client.xid(0x6005);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, region, &[shape::rect(14, 14, 4, 4)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::damage_add(order, damage, pixmap, region),
        )?;
        let events = damage_events(&mut server, &mut client);
        let by_monitor = group_by_monitor(&events);
        expect_area(&by_monitor, first, &[shape::rect(14, 14, 2, 2)])?;
        expect_area(&by_monitor, second, &[shape::rect(14, 14, 2, 2)])?;
        ensure!(
            !by_monitor.contains_key(&elsewhere),
            "{order:?} Add reached a monitor on another drawable"
        );

        // The operand region and the pixels are unchanged.
        let (_, operand) = fetch_region(&mut client, &mut server, xfixes, region)?;
        ensure!(
            operand == vec![shape::rect(14, 14, 4, 4)],
            "{order:?} Add changed its region operand"
        );
        for (x, y) in [(14, 14), (15, 15)] {
            ensure!(
                crate::xfixes_region::read_pixel(&mut client, &mut server, pixmap, x, y)? == 0,
                "{order:?} Add painted pixel ({x},{y})"
            );
        }

        // Repair read-back exposes the accumulated clipped region.
        let parts = client.xid(0x6006);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, parts, &[]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::damage_subtract(order, damage, first, 0, parts),
        )?;
        let (_, repaired) = fetch_region(&mut client, &mut server, xfixes, parts)?;
        ensure!(
            repaired == vec![shape::rect(14, 14, 2, 2)],
            "{order:?} Add repair read-back {repaired:?}"
        );
        let _ = damage_events(&mut server, &mut client);

        // A fully out-of-bounds Add reports nothing.
        let outside = client.xid(0x6007);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, outside, &[shape::rect(20, 20, 2, 2)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::damage_add(order, damage, pixmap, outside),
        )?;
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} an out-of-bounds Add reported damage"
        );
    }
    Ok(())
}

/// TC-137 and TC-138: monitors never leak across owners, incarnations, or
/// connection lifetime.
pub fn monitors_stay_with_their_owner() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let mut owner = pair.client;
        let root = owner.root;
        negotiate(&mut server, &mut owner);

        let pixmap = owner.xid(0x7000);
        let gc = owner.xid(0x7001);
        create_pixmap(&mut owner, &mut server, 24, pixmap, 16, 16)?;
        create_gc(&mut owner, &mut server, gc, pixmap, 0xFFFFFF)?;
        let owned_monitor = owner.xid(0x7002);
        commit(
            &mut owner,
            &mut server,
            &wire::damage_create(order, damage, owned_monitor, pixmap, 1),
        )?;

        let mut other = crate::session::Client::connect(&mut server, order);
        negotiate(&mut server, &mut other);
        let other_monitor = other.xid(0x7003);
        commit(
            &mut other,
            &mut server,
            &wire::damage_create(order, damage, other_monitor, pixmap, 1),
        )?;

        // A foreign monitor ID is BadDamage for destroy and subtract.
        let error = crate::session::expect_error(
            &mut other,
            &mut server,
            &wire::damage_destroy(order, damage, owned_monitor),
        );
        ensure!(
            error.code == pair.damage_error && error.bad_value == owned_monitor,
            "{order:?} foreign destroy -> {error:?}"
        );
        let error = crate::session::expect_error(
            &mut other,
            &mut server,
            &wire::damage_subtract(order, damage, owned_monitor, 0, 0),
        );
        ensure!(
            error.code == pair.damage_error && error.bad_value == owned_monitor,
            "{order:?} foreign subtract -> {error:?}"
        );

        // Each monitor sees only its own ID and keeps its own accumulation.
        fill(&mut owner, &mut server, pixmap, gc, &[(1, 1, 2, 2)])?;
        let owner_events = damage_events(&mut server, &mut owner);
        let other_events = damage_events(&mut server, &mut other);
        ensure!(
            owner_events
                .iter()
                .all(|event| event.damage == owned_monitor)
                && other_events
                    .iter()
                    .all(|event| event.damage == other_monitor)
                && owner_events.len() == 1
                && other_events.len() == 1,
            "{order:?} monitors leaked: {owner_events:?} / {other_events:?}"
        );
        commit(
            &mut owner,
            &mut server,
            &wire::damage_subtract(order, damage, owned_monitor, 0, 0),
        )?;
        fill(&mut owner, &mut server, pixmap, gc, &[(1, 1, 2, 2)])?;
        let owner_events = damage_events(&mut server, &mut owner);
        let other_events = damage_events(&mut server, &mut other);
        ensure!(
            owner_events.len() == 1 && owner_events[0].damage == owned_monitor,
            "{order:?} cleared owner did not report fresh coverage"
        );
        ensure!(
            other_events.is_empty(),
            "{order:?} another owner's accumulation was cleared"
        );

        // Destroying one monitor leaves the other receiving new coverage.
        commit(
            &mut owner,
            &mut server,
            &wire::damage_destroy(order, damage, owned_monitor),
        )?;
        fill(&mut owner, &mut server, pixmap, gc, &[(5, 5, 1, 1)])?;
        ensure!(
            damage_events(&mut server, &mut owner).is_empty(),
            "{order:?} a destroyed monitor still reported"
        );
        let other_events = damage_events(&mut server, &mut other);
        ensure!(
            other_events.len() == 1 && other_events[0].damage == other_monitor,
            "{order:?} the surviving monitor reported {other_events:?}"
        );

        // Disconnecting the survivor's owner stops its deliveries.
        drop(other);
        fill(&mut owner, &mut server, pixmap, gc, &[(6, 6, 1, 1)])?;
        server.run_until_idle();

        // Free the pixmap, reuse its XID, and confirm the old monitor is gone.
        let stale = owned_monitor;
        commit(
            &mut owner,
            &mut server,
            &core_wire::free_pixmap(order, pixmap),
        )?;
        create_pixmap(&mut owner, &mut server, 24, pixmap, 16, 16)?;
        let error = crate::session::expect_error(
            &mut owner,
            &mut server,
            &wire::damage_destroy(order, damage, stale),
        );
        ensure!(
            error.code == pair.damage_error,
            "{order:?} stale monitor id survived its drawable"
        );
        fill(&mut owner, &mut server, pixmap, gc, &[(7, 7, 1, 1)])?;
        ensure!(
            damage_events(&mut server, &mut owner).is_empty(),
            "{order:?} a reused drawable XID notified old monitors"
        );

        // The window case ends monitors when the window is destroyed.
        let window = owner.xid(0x7010);
        let attributes = WindowAttributes::default();
        commit(
            &mut owner,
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
                INPUT_OUTPUT,
                &attributes,
            ),
        )?;
        commit(
            &mut owner,
            &mut server,
            &core_wire::map_window(order, window),
        )?;
        let window_monitor = owner.xid(0x7011);
        commit(
            &mut owner,
            &mut server,
            &wire::damage_create(order, damage, window_monitor, window, 0),
        )?;
        // Drain the initial report before the window retires.
        let _ = damage_events(&mut server, &mut owner);
        commit(
            &mut owner,
            &mut server,
            &core_wire::destroy_window(order, window),
        )?;
        let error = crate::session::expect_error(
            &mut owner,
            &mut server,
            &wire::damage_subtract(order, damage, window_monitor, 0, 0),
        );
        ensure!(
            error.code == pair.damage_error,
            "{order:?} a destroyed window left its monitor alive"
        );
        // Reusing the window XID starts unrouted: no old monitor follows it.
        let replacement = window;
        commit(
            &mut owner,
            &mut server,
            &core_wire::create_window(
                order,
                replacement,
                root,
                0,
                0,
                8,
                8,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        )?;
        commit(
            &mut owner,
            &mut server,
            &core_wire::map_window(order, replacement),
        )?;
        let replacement_gc = owner.xid(0x7012);
        create_gc(
            &mut owner,
            &mut server,
            replacement_gc,
            replacement,
            0xFFFFFF,
        )?;
        fill(
            &mut owner,
            &mut server,
            replacement,
            replacement_gc,
            &[(1, 1, 1, 1)],
        )?;
        let reused_events = damage_events(&mut server, &mut owner);
        ensure!(
            reused_events.is_empty(),
            "{order:?} a reused window XID notified an old monitor: {reused_events:?}"
        );
    }
    Ok(())
}

/// TC-140: damage operands report their own error and keep the ID available.
pub fn rejected_damage_reports_the_operand() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let xfixes = pair.xfixes_major;
        let damage_error = pair.damage_error;
        let mut client = pair.client;
        let root = client.root;
        negotiate(&mut server, &mut client);
        let pixmap = client.xid(0x8000);
        create_pixmap(&mut client, &mut server, 24, pixmap, 4, 4)?;

        // Missing drawable.
        let fresh = client.xid(0x8001);
        let missing = client.xid(0x8FFF);
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, fresh, missing, 1),
        );
        ensure!(
            error.code == 9 && error.bad_value == missing,
            "{order:?} missing drawable -> {error:?}"
        );
        // The refused create left the ID available.
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, fresh, pixmap, 1),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::damage_destroy(order, damage, fresh),
        )?;

        // InputOnly and invalid level.
        let input_only = client.xid(0x8002);
        let attributes = WindowAttributes::default();
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                input_only,
                root,
                0,
                0,
                4,
                4,
                0,
                INPUT_ONLY,
                &attributes,
            ),
        )?;
        let monitor = client.xid(0x8003);
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, monitor, input_only, 1),
        );
        ensure!(error.code == 8, "{order:?} InputOnly -> {error:?}");
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, monitor, pixmap, 4),
        );
        ensure!(
            error.code == 2 && error.bad_value == 4,
            "{order:?} invalid level -> {error:?}"
        );
        // Live or foreign create IDs are BadIDChoice.
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, pixmap, pixmap, 1),
        );
        ensure!(error.code == 14, "{order:?} live create ID -> {error:?}");

        // Add operands.
        let region = client.xid(0x8004);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, region, &[shape::rect(0, 0, 1, 1)]),
        )?;
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_add(order, damage, pixmap, 0),
        );
        ensure!(
            error.code == pair.xfixes_error,
            "{order:?} zero Add region -> {error:?}"
        );
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_add(order, damage, missing, region),
        );
        ensure!(
            error.code == 9,
            "{order:?} Add missing drawable -> {error:?}"
        );
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_add(order, damage, input_only, region),
        );
        ensure!(error.code == 8, "{order:?} Add InputOnly -> {error:?}");

        // Foreign region operands follow the region rules.
        let mut foreign_client = crate::session::Client::connect(&mut server, order);
        let (foreign_major, _, _) =
            crate::session::extension_identity(&mut foreign_client, &mut server, order, b"XFIXES")
                .ok_or("XFIXES")?;
        foreign_client.roundtrip(
            &mut server,
            &wire::query_version(order, foreign_major, 0, 2, 0),
        );
        let foreign_region = foreign_client.xid(0x8100);
        commit(
            &mut foreign_client,
            &mut server,
            &wire::create_region(order, foreign_major, foreign_region, &[]),
        )?;
        let monitor = client.xid(0x8005);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, monitor, pixmap, 1),
        )?;
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_subtract(order, damage, monitor, foreign_region, 0),
        );
        ensure!(
            error.code == pair.xfixes_error,
            "{order:?} foreign Subtract repair -> {error:?}"
        );
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} a rejected Subtract produced damage"
        );
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_add(order, damage, pixmap, foreign_region),
        );
        ensure!(
            error.code == pair.xfixes_error,
            "{order:?} foreign Add region -> {error:?}"
        );
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} a rejected Add produced damage"
        );
        // Another connection's XID is not a claimable monitor ID.
        let foreign_id = foreign_client.xid(0x8101);
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, foreign_id, pixmap, 1),
        );
        ensure!(
            error.code == 14 && error.bad_value == foreign_id,
            "{order:?} foreign create ID -> {error:?}"
        );

        // Absent monitor IDs and a partial frame.
        let absent = client.xid(0x8FFE);
        let error = crate::session::expect_error(
            &mut client,
            &mut server,
            &wire::damage_destroy(order, damage, absent),
        );
        ensure!(
            error.code == damage_error,
            "{order:?} absent destroy -> {error:?}"
        );
        ensure!(
            client.roundtrip(&mut server, &core_wire::get_geometry(order, root))[0] == 1,
            "{order:?} session ended after rejected damage requests"
        );
    }
    Ok(())
}

/// TC-141: DAMAGE follows committed writes, not host frames; SHAPE-only edits
/// report nothing and a lease does not delay the event.
pub fn damage_follows_committed_writes() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = crate::session::server_with_extensions_embedded(
            xserver_core::ENABLED_XFIXES_DAMAGE | ENABLED_SHAPE | ENABLED_RENDER,
            true,
        );
        let pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let shape_major = server
            .registry()
            .find_name(b"SHAPE")
            .expect("SHAPE")
            .major_opcode;
        let render_major = server
            .registry()
            .find_name(b"RENDER")
            .expect("RENDER")
            .major_opcode;
        let mut client = pair.client;
        let root = client.root;
        negotiate(&mut server, &mut client);

        let window = client.xid(0x9000);
        let gc = client.xid(0x9001);
        let mut attributes = WindowAttributes::default();
        attributes.background_pixel = Some(0);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        )?;
        commit(
            &mut client,
            &mut server,
            &core_wire::map_window(order, window),
        )?;
        create_gc(&mut client, &mut server, gc, window, 0xFFFFFF)?;
        let monitor = client.xid(0x9002);
        commit(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, monitor, window, 1),
        )?;
        let _ = damage_events(&mut server, &mut client);
        commit(
            &mut client,
            &mut server,
            &wire::damage_subtract(order, damage, monitor, 0, 0),
        )?;

        // A SHAPE edit alone commits no X pixels.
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
                &[shape::rect(0, 0, 20, 10)],
            ),
        )?;
        for _ in 0..8 {
            server.dispatch(4096);
        }
        ensure!(
            damage_events(&mut server, &mut client).is_empty(),
            "{order:?} a SHAPE-only edit produced X damage"
        );

        // A RENDER fill inside the new clip commits pixels and must notify.
        let reply = client.roundtrip(
            &mut server,
            &render::query_version(order, render_major, 0, 11),
        );
        ensure!(
            render::parse_version(order, &reply)
                == (render::Version {
                    major: 0,
                    minor: 11
                }),
            "{order:?} RENDER negotiation failed"
        );
        let solid = client.xid(0x9003);
        let destination = client.xid(0x9004);
        commit(
            &mut client,
            &mut server,
            &render::create_solid_fill(
                order,
                render_major,
                solid,
                render::Color {
                    red: 0xFFFF,
                    green: 0xFFFF,
                    blue: 0xFFFF,
                    alpha: 0xFFFF,
                },
            ),
        )?;
        commit(
            &mut client,
            &mut server,
            &render::create_picture(
                order,
                render_major,
                destination,
                window,
                render::FORMAT_XRGB24,
                0,
                &[],
            ),
        )?;

        // Hold the next frame lease; a fill must notify before it completes.
        let mut held = None;
        while let Some(event) = server.pop_host_event() {
            if let HostEvent::Frame { token, .. } = event {
                held = Some(token);
                break;
            }
        }
        let lease = held.ok_or_else(|| format!("{order:?} no host frame lease"))?;
        ensure!(
            server.leases_outstanding() > 0,
            "{order:?} the lease was not outstanding"
        );
        commit(
            &mut client,
            &mut server,
            &render::fill_rectangles(
                order,
                render_major,
                render::OP_SRC,
                destination,
                render::Color {
                    red: 0xFFFF,
                    green: 0xFFFF,
                    blue: 0xFFFF,
                    alpha: 0xFFFF,
                },
                &[(0, 0, 20, 20)],
            ),
        )?;
        for _ in 0..8 {
            server.dispatch(4096);
        }
        let events = damage_events(&mut server, &mut client);
        ensure!(
            !events.is_empty(),
            "{order:?} a RENDER fill inside the new clip did not notify"
        );
        ensure!(
            crate::xfixes_region::read_pixel(&mut client, &mut server, window, 0, 0)? == 0xFFFFFF
                && crate::xfixes_region::read_pixel(&mut client, &mut server, window, 0, 15)? == 0,
            "{order:?} the RENDER fill did not stay inside the new clip"
        );
        ensure!(
            server.leases_outstanding() > 0,
            "{order:?} the event waited for frame completion"
        );
        ensure!(
            server.finish_frame(lease.0) == Status::Ok,
            "{order:?} finishing the held frame failed"
        );
    }
    Ok(())
}

#[allow(dead_code)]
fn unused_input_motion() {
    let _ = INPUT_MOTION;
}
