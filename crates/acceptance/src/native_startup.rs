//! Native xeyes startup startup subset: atoms, properties, upload, colormap,
//! startup window creation, subwindow mapping, exposure, and depth-24 fills
//! (AC-50..AC-55, TC-79..TC-86).
//!
//! Wire bytes are built and inspected independently in `core_wire` and
//! `shape_wire`, so an assertion fails when the served bytes stop matching the
//! frozen X11 layouts.

use xserver_core::{HostEvent, Server, ServerConfig, ENABLED_SHAPE};

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{self, Client};
use crate::shape_wire as shape;
use crate::wirebytes::Order;

const WM_CLASS_ATOM: u32 = 67;
const WM_CLIENT_LEADER_NAME: &[u8] = b"WM_CLIENT_LEADER";
const WM_NAME_ATOM: u32 = 39;
const STRING_ATOM: u32 = 31;
const WINDOW_ATOM: u32 = 33;
const RESOURCE_MANAGER_ATOM: u32 = 23;
const WM_ICON_NAME_ATOM: u32 = 37;

fn create_window(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    parent: u32,
    wid: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    border: u16,
    attributes: &WindowAttributes,
) {
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            wid,
            parent,
            x,
            y,
            width,
            height,
            border,
            core_wire::INPUT_OUTPUT,
            attributes,
        ),
    );
}

fn intern(client: &mut Client, server: &mut Server, order: Order, name: &[u8]) -> u32 {
    let reply = client.roundtrip(server, &core_wire::intern_atom(order, false, name));
    core_wire::parse_intern_atom_reply(order, &reply)
}

fn u32_bytes(order: Order, value: u32) -> [u8; 4] {
    match order {
        Order::Le => value.to_le_bytes(),
        Order::Be => value.to_be_bytes(),
    }
}

fn read_bitmap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    pixmap: u32,
) -> (Vec<bool>, Vec<u8>) {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(order, 0, pixmap, 0, 0, 48, 32, 0xFFFF_FFFF),
    );
    let image = core_wire::parse_image(order, &reply);
    let mut bits = Vec::with_capacity(48 * 32);
    for y in 0..32u16 {
        for x in 0..48u16 {
            bits.push(core_wire::bitmap_bit(&image.data, 48, x, y));
        }
    }
    (bits, image.data)
}

fn pattern(x: u16, y: u16) -> bool {
    (x as u32 * 5 + y as u32 * 11) % 7 < 3
}

/// TC-79 / AC-50: predefined IDs, no-creation lookups, and atoms shared after
/// a connection ends.
pub fn atom_lookups_keep_predefined_ids_and_bind_new_atoms() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut first = Client::connect(&mut server, order);
        for attempt in 0..2 {
            let reply = first.roundtrip(
                &mut server,
                &core_wire::intern_atom(order, true, b"SCREEN_RESOURCES"),
            );
            let atom = core_wire::parse_intern_atom_reply(order, &reply);
            ensure!(
                atom == 0,
                "{order:?} SCREEN_RESOURCES lookup {attempt} created atom {atom:#x}"
            );
        }
        let reply = first.roundtrip(
            &mut server,
            &core_wire::intern_atom(order, true, b"WM_CLASS"),
        );
        ensure!(
            core_wire::parse_intern_atom_reply(order, &reply) == WM_CLASS_ATOM,
            "{order:?} predefined WM_CLASS changed ID"
        );
        let reply = first.roundtrip(
            &mut server,
            &core_wire::intern_atom(order, false, b"WM_CLASS"),
        );
        ensure!(
            core_wire::parse_intern_atom_reply(order, &reply) == WM_CLASS_ATOM,
            "{order:?} creating WM_CLASS changed its predefined ID"
        );
        let delete_window = intern(&mut first, &mut server, order, b"WM_DELETE_WINDOW");
        ensure!(
            delete_window > 68,
            "{order:?} interned WM_DELETE_WINDOW reused a predefined ID {delete_window:#x}"
        );
        let error = session::expect_error(
            &mut first,
            &mut server,
            &core_wire::intern_atom_flag(order, 2, b"WM_PROTOCOLS"),
        );
        ensure!(
            error.code == core_wire::ERROR_VALUE && error.bad_value == 2,
            "{order:?} invalid only-if-exists answered code {} value {}",
            error.code,
            error.bad_value
        );
        drop(first);
        session::pump(&mut server);
        let mut second = Client::connect(&mut server, order);
        let reply = second.roundtrip(
            &mut server,
            &core_wire::intern_atom(order, true, b"WM_DELETE_WINDOW"),
        );
        ensure!(
            core_wire::parse_intern_atom_reply(order, &reply) == delete_window,
            "{order:?} WM_DELETE_WINDOW was renumbered after the creating client exited"
        );
    }
    Ok(())
}

/// TC-80 / AC-50: the absent root resource property reads empty, and atom or
/// window rejection leaves the connection usable.
pub fn absent_resource_property_returns_empty_and_bad_atoms_keep_session() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_property(
                order,
                false,
                root,
                RESOURCE_MANAGER_ATOM,
                STRING_ATOM,
                0,
                100_000_000,
            ),
        );
        ensure!(
            reply.len() == 32,
            "{order:?} absent property reply sized {} bytes",
            reply.len()
        );
        let parsed = core_wire::parse_get_property_reply(order, &reply);
        ensure!(
            parsed.format == 0
                && parsed.type_atom == 0
                && parsed.bytes_after == 0
                && parsed.value_len == 0
                && parsed.value.is_empty(),
            "{order:?} absent property reply was {parsed:?}"
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::get_property(order, false, root, RESOURCE_MANAGER_ATOM, 0x00FF_FFFF, 0, 0),
        );
        ensure!(
            error.code == core_wire::ERROR_ATOM && error.bad_value == 0x00FF_FFFF,
            "{order:?} undefined type answered code {} value {:#x}",
            error.code,
            error.bad_value
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::get_property(order, false, root, 0x00FF_FFFE, 0, 0, 0),
        );
        ensure!(
            error.code == core_wire::ERROR_ATOM && error.bad_value == 0x00FF_FFFE,
            "{order:?} undefined property answered code {} value {:#x}",
            error.code,
            error.bad_value
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::get_property(
                order,
                false,
                0x00AB_CDEF,
                RESOURCE_MANAGER_ATOM,
                STRING_ATOM,
                0,
                0,
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_WINDOW,
            "{order:?} unknown window answered code {}",
            error.code
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::get_property_flag(order, 2, root, RESOURCE_MANAGER_ATOM, STRING_ATOM, 0, 0),
        );
        ensure!(
            error.code == core_wire::ERROR_VALUE && error.bad_value == 2,
            "{order:?} invalid delete boolean answered code {} value {}",
            error.code,
            error.bad_value
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_property(
                order,
                false,
                root,
                RESOURCE_MANAGER_ATOM,
                STRING_ATOM,
                0,
                100_000_000,
            ),
        );
        let parsed = core_wire::parse_get_property_reply(order, &reply);
        ensure!(
            parsed.type_atom == 0 && parsed.value.is_empty(),
            "{order:?} valid read after a rejection returned {parsed:?}"
        );
    }
    Ok(())
}

/// TC-81 / AC-51: every committed replacement notifies exactly the
/// `PropertyChange` subscribers, in commit order; a length mismatch is
/// rejected without an event or state change.
pub fn property_replacements_notify_only_subscribers_in_commit_order() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut subscriber = Client::connect(&mut server, order);
        let mut bystander = Client::connect(&mut server, order);
        let root = subscriber.root;
        let window = subscriber.xid(1);
        let attributes = WindowAttributes {
            background_pixmap: Some(0),
            border_pixel: Some(subscriber.black_pixel),
            bit_gravity: Some(1),
            event_mask: Some(
                core_wire::EVENT_MASK_STRUCTURE_NOTIFY | core_wire::EVENT_MASK_PROPERTY_CHANGE,
            ),
            colormap: Some(subscriber.default_colormap),
            ..WindowAttributes::default()
        };
        create_window(
            &mut subscriber,
            &mut server,
            order,
            root,
            window,
            0,
            0,
            150,
            100,
            1,
            &attributes,
        );
        let leader = intern(&mut subscriber, &mut server, order, WM_CLIENT_LEADER_NAME);
        ensure!(
            leader != 0,
            "{order:?} WM_CLIENT_LEADER was not created for the replacement"
        );
        let class = b"xeyes\0XEyes\0";
        let leader_value = u32_bytes(order, window);
        subscriber.send_and_pump(
            &mut server,
            &core_wire::change_property(order, 0, window, WM_CLASS_ATOM, STRING_ATOM, 8, class),
        );
        subscriber.send_and_pump(
            &mut server,
            &core_wire::change_property(order, 0, window, leader, WINDOW_ATOM, 32, &leader_value),
        );
        subscriber.send_and_pump(
            &mut server,
            &core_wire::change_property(order, 0, window, WM_CLASS_ATOM, STRING_ATOM, 8, class),
        );
        let mut last_time = 0;
        for atom in [WM_CLASS_ATOM, leader, WM_CLASS_ATOM] {
            let event = subscriber.event();
            let notice = core_wire::parse_property_notify(order, &event);
            ensure!(
                notice.window == window && notice.atom == atom,
                "{order:?} PropertyNotify described window {:#x} atom {:#x}, expected {window:#x}/{atom:#x}",
                notice.window,
                notice.atom
            );
            ensure!(
                notice.state == core_wire::PROPERTY_NEW_VALUE,
                "{order:?} PropertyNotify state was {}",
                notice.state
            );
            ensure!(
                notice.time > 0 && notice.time >= last_time,
                "{order:?} PropertyNotify time went from {last_time} to {}",
                notice.time
            );
            last_time = notice.time;
        }
        ensure!(
            !bystander.has_pending(),
            "{order:?} a non-subscriber received PropertyNotify"
        );
        ensure!(
            !subscriber.has_pending(),
            "{order:?} an extra PropertyNotify was delivered"
        );
        // A five-byte STRING arrives padded to eight wire bytes; the stored
        // value keeps exactly its five bytes (C-49).
        subscriber.send_and_pump(
            &mut server,
            &core_wire::change_property(order, 0, window, WM_NAME_ATOM, STRING_ATOM, 8, b"xeyes"),
        );
        let notice = core_wire::parse_property_notify(order, &subscriber.event());
        ensure!(
            notice.atom == WM_NAME_ATOM,
            "{order:?} padded replacement notified atom {:#x}",
            notice.atom
        );
        let reply = subscriber.roundtrip(
            &mut server,
            &core_wire::get_property(order, false, window, WM_NAME_ATOM, STRING_ATOM, 0, 2),
        );
        let parsed = core_wire::parse_get_property_reply(order, &reply);
        ensure!(
            parsed.value_len == 5 && parsed.value == b"xeyes" && parsed.bytes_after == 0,
            "{order:?} padded WM_NAME read back as {parsed:?}"
        );
        let error = session::expect_error(
            &mut subscriber,
            &mut server,
            &core_wire::change_property_len(
                order,
                0,
                window,
                WM_CLASS_ATOM,
                STRING_ATOM,
                8,
                4,
                b"12345678",
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_LENGTH,
            "{order:?} inconsistent payload answered code {}",
            error.code
        );
        ensure!(
            !subscriber.has_pending(),
            "{order:?} a rejected replacement emitted PropertyNotify"
        );
        let reply = subscriber.roundtrip(
            &mut server,
            &core_wire::get_property(order, false, window, WM_CLASS_ATOM, STRING_ATOM, 0, 4),
        );
        let parsed = core_wire::parse_get_property_reply(order, &reply);
        ensure!(
            parsed.format == 8
                && parsed.type_atom == STRING_ATOM
                && parsed.value == class
                && parsed.value_len == class.len() as u32
                && parsed.bytes_after == 0,
            "{order:?} stored WM_CLASS read back as {parsed:?}"
        );
        let reply = subscriber.roundtrip(
            &mut server,
            &core_wire::get_property(order, false, window, leader, WINDOW_ATOM, 0, 1),
        );
        let parsed = core_wire::parse_get_property_reply(order, &reply);
        ensure!(
            parsed.format == 32
                && parsed.type_atom == WINDOW_ATOM
                && parsed.value == leader_value
                && parsed.value_len == 1
                && parsed.bytes_after == 0,
            "{order:?} format-32 WM_CLIENT_LEADER read back as {parsed:?}"
        );
        // A reader in the opposite byte order sees the same 32-bit values
        // re-encoded for its connection, so the stored form is not wire bytes.
        let reader_order = match order {
            Order::Le => Order::Be,
            Order::Be => Order::Le,
        };
        let mut reader = Client::connect(&mut server, reader_order);
        let reply = reader.roundtrip(
            &mut server,
            &core_wire::get_property(reader_order, false, window, leader, WINDOW_ATOM, 0, 1),
        );
        let parsed = core_wire::parse_get_property_reply(reader_order, &reply);
        ensure!(
            parsed.value == u32_bytes(reader_order, window),
            "{reader_order:?} reader decoded WM_CLIENT_LEADER as {:?}",
            parsed.value
        );
    }
    Ok(())
}

/// TC-82 / AC-52: the depth-1 `XYPixmap` upload preserves both bit values with
/// row padding ignored, and the two rejected forms leave pixels untouched.
pub fn xypixmap_upload_preserves_bits_and_rejects_bad_forms() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let pixmap = client.xid(1);
        let gc = client.xid(2);
        let depth_gc = client.xid(3);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, pixmap, root, 48, 32),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, pixmap, 0, &[]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc, core_wire::GC_FOREGROUND, &[1]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, pixmap, gc, &[(0, 0, 48, 32)]),
        );
        let stride = 8usize;
        let mut data = vec![0xFFu8; stride * 32];
        for y in 0..32u16 {
            for x in 0..48u16 {
                if pattern(x, y) {
                    let index = y as usize * stride + x as usize / 8;
                    data[index] |= 1 << (x as usize % 8);
                } else {
                    let index = y as usize * stride + x as usize / 8;
                    data[index] &= !(1 << (x as usize % 8));
                }
            }
        }
        ensure!(
            (0..32u16).any(|y| (0..48u16).any(|x| pattern(x, y)))
                && (0..32u16).any(|y| (0..48u16).any(|x| !pattern(x, y))),
            "{order:?} upload pattern does not contain both bit values"
        );
        ensure!(
            data[6] == 0xFF && data[7] == 0xFF,
            "{order:?} upload row padding was not nonzero"
        );
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 1, pixmap, gc, 48, 32, 0, 0, 0, 1, &data),
        );
        let (bits, _) = read_bitmap(&mut client, &mut server, order, pixmap);
        for y in 0..32u16 {
            for x in 0..48u16 {
                ensure!(
                    bits[y as usize * 48 + x as usize] == pattern(x, y),
                    "{order:?} uploaded pixel ({x},{y}) read back as {}",
                    bits[y as usize * 48 + x as usize]
                );
            }
        }
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 0, pixmap, 0, 0, 48, 32, 0xFFFF_FFFF),
        );
        let image = core_wire::parse_image(order, &reply);
        for (row, bytes) in image.data.chunks_exact(8).enumerate() {
            ensure!(
                bytes[6] == 0 && bytes[7] == 0,
                "{order:?} read-back row {row} kept input padding {bytes:?}"
            );
        }
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(order, 1, pixmap, gc, 48, 32, 0, 0, 0, 1, &data[..200]),
        );
        ensure!(
            error.code == core_wire::ERROR_LENGTH,
            "{order:?} short payload answered code {}",
            error.code
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, depth_gc, root, 0, &[]),
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(order, 1, pixmap, depth_gc, 48, 32, 0, 0, 0, 1, &data),
        );
        ensure!(
            error.code == core_wire::ERROR_MATCH,
            "{order:?} depth-24 GC answered code {}",
            error.code
        );
        let (bits, _) = read_bitmap(&mut client, &mut server, order, pixmap);
        for y in 0..32u16 {
            for x in 0..48u16 {
                ensure!(
                    bits[y as usize * 48 + x as usize] == pattern(x, y),
                    "{order:?} rejected upload changed pixel ({x},{y})"
                );
            }
        }
    }
    Ok(())
}

/// TC-83 / AC-53: the setup default map answers the advertised black and white
/// pixels with exact RGB records and rejects unknown maps or pixels without
/// losing the connection.
pub fn default_colormap_queries_return_black_and_white() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let map = client.default_colormap;
        let black = client.black_pixel;
        let white = client.white_pixel;
        ensure!(map != 0, "{order:?} setup named no default colormap");
        ensure!(
            map == xserver_core::ROOT_COLORMAP,
            "{order:?} setup default map {map:#x} is not the advertised one"
        );
        let reply = client.roundtrip(&mut server, &core_wire::query_colors(order, map, &[black]));
        let colors = core_wire::parse_query_colors_reply(order, &reply);
        ensure!(
            colors
                == [core_wire::ColorRecord {
                    red: 0,
                    green: 0,
                    blue: 0
                }],
            "{order:?} black pixel queried as {colors:?}"
        );
        let reply = client.roundtrip(&mut server, &core_wire::query_colors(order, map, &[white]));
        let colors = core_wire::parse_query_colors_reply(order, &reply);
        ensure!(
            colors
                == [core_wire::ColorRecord {
                    red: 0xFFFF,
                    green: 0xFFFF,
                    blue: 0xFFFF
                }],
            "{order:?} white pixel queried as {colors:?}"
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::query_colors(order, 0x1234_5678, &[black]),
        );
        ensure!(
            error.code == core_wire::ERROR_COLORMAP && error.bad_value == 0x1234_5678,
            "{order:?} unknown colormap answered code {} value {:#x}",
            error.code,
            error.bad_value
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::query_colors(order, map, &[0x0100_0000]),
        );
        ensure!(
            error.code == core_wire::ERROR_VALUE && error.bad_value == 0x0100_0000,
            "{order:?} invalid pixel answered code {} value {:#x}",
            error.code,
            error.bad_value
        );
        let reply = client.roundtrip(&mut server, &core_wire::query_colors(order, map, &[white]));
        let colors = core_wire::parse_query_colors_reply(order, &reply);
        ensure!(
            colors.len() == 1 && colors[0].red == 0xFFFF,
            "{order:?} valid query after rejection returned {colors:?}"
        );
    }
    Ok(())
}

fn expose_covers(expose: &core_wire::Expose, x: i16, y: i16) -> bool {
    let left = expose.x as i32;
    let top = expose.y as i32;
    (x as i32) >= left
        && (y as i32) >= top
        && (x as i32) < left + expose.width as i32
        && (y as i32) < top + expose.height as i32
}

/// TC-84 / AC-54: a cleared child is not exposed and owns no surface while the
/// parent is unmapped; mapping the parent delivers `MapNotify` first and then
/// one covering exposure batch.
pub fn child_mapping_exposes_after_parent_notifications() -> Result<(), String> {
    let order = Order::Le;
    let mut server = session::server_with_extensions_embedded(ENABLED_SHAPE, true);
    let mut client = Client::connect(&mut server, order);
    let major = session::extension_identity(&mut client, &mut server, order, b"SHAPE")
        .map(|(major, _, _)| major)
        .ok_or_else(|| "SHAPE was not advertised".to_owned())?;
    let root = client.root;
    let top = client.xid(1);
    let child = client.xid(2);
    let default_map = client.default_colormap;
    let black = client.black_pixel;
    let top_attributes = WindowAttributes {
        background_pixmap: Some(0),
        border_pixel: Some(black),
        bit_gravity: Some(1),
        event_mask: Some(
            core_wire::EVENT_MASK_STRUCTURE_NOTIFY | core_wire::EVENT_MASK_PROPERTY_CHANGE,
        ),
        colormap: Some(default_map),
        ..WindowAttributes::default()
    };
    create_window(
        &mut client,
        &mut server,
        order,
        root,
        top,
        0,
        0,
        150,
        100,
        1,
        &top_attributes,
    );
    let child_attributes = WindowAttributes {
        background_pixmap: Some(0),
        border_pixel: Some(black),
        event_mask: Some(core_wire::EVENT_MASK_EXPOSURE),
        colormap: Some(default_map),
        ..WindowAttributes::default()
    };
    create_window(
        &mut client,
        &mut server,
        order,
        top,
        child,
        10,
        10,
        80,
        60,
        0,
        &child_attributes,
    );
    // A known child fill must survive the background-less clear (C-54).
    let child_gc = client.xid(3);
    client.send_and_pump(
        &mut server,
        &core_wire::create_gc(
            order,
            child_gc,
            child,
            core_wire::GC_FOREGROUND,
            &[0x00FF_0000],
        ),
    );
    client.send_and_pump(
        &mut server,
        &core_wire::poly_fill_rectangles(order, child, child_gc, &[(0, 0, 80, 60)]),
    );
    client.send_and_pump(
        &mut server,
        &core_wire::clear_area(order, false, child, 0, 0, 0, 0),
    );
    client.send_and_pump(
        &mut server,
        &shape::rectangles(
            order,
            major,
            shape::OP_SET,
            shape::KIND_BOUNDING,
            shape::ORDERING_UNSORTED,
            top,
            0,
            0,
            &[shape::rect(0, 0, 100, 100), shape::rect(110, 0, 40, 100)],
        ),
    );
    client.send_and_pump(&mut server, &core_wire::map_subwindows(order, top));
    ensure!(
        !client.has_pending(),
        "mapping children under an unmapped parent delivered events"
    );
    ensure!(
        server.pop_host_event().is_none(),
        "an unmapped parent produced a host surface"
    );
    client.send_and_pump(&mut server, &core_wire::map_window(order, top));
    let first = client.wait_event(&mut server);
    ensure!(
        first[0] == 19,
        "the event before the exposure batch was type {} instead of MapNotify",
        first[0]
    );
    ensure!(
        order.u32(&first[4..8]) == top,
        "MapNotify named {:#x}, expected {top:#x}",
        order.u32(&first[4..8])
    );
    let event = client.wait_event(&mut server);
    let expose = core_wire::parse_expose(order, &event);
    ensure!(
        expose.window == child,
        "Expose named {:#x}, expected the child {child:#x}",
        expose.window
    );
    ensure!(
        expose.count == 0,
        "the exposure batch ended with count {}",
        expose.count
    );
    ensure!(
        expose_covers(&expose, 0, 0) && expose_covers(&expose, 79, 59),
        "exposure rectangle {expose:?} does not cover the child interior"
    );
    ensure!(
        !client.has_pending(),
        "extra events followed the child exposure batch"
    );
    let mut frame = None;
    let mut frame_width = 0;
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame {
            token,
            width: queued_width,
            ..
        } = event
        {
            frame = Some(token.0);
            frame_width = queued_width;
        }
    }
    let frame = frame.ok_or_else(|| "mapping the parent produced no host frame".to_owned())?;
    ensure!(frame_width == 150, "parent frame width is {frame_width}");
    let pixels = server
        .frame_pixels(frame)
        .ok_or_else(|| "no pixels for the parent frame".to_owned())?
        .to_vec();
    ensure!(
        frame_pixel(&pixels, frame_width, 10, 10) == [255, 0, 0],
        "the background-less clear changed the child pixel to {:?}",
        frame_pixel(&pixels, frame_width, 10, 10)
    );
    server.finish_frame(frame);
    Ok(())
}

/// TC-85 / AC-54: an unknown colormap and a missing parent are rejected
/// without events, and both requests succeed on retry in the same session.
pub fn invalid_create_and_missing_parent_report_errors_without_events() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let window = client.xid(1);
        let unknown_map = 0xDEAD_BEEFu32;
        let attributes = WindowAttributes {
            background_pixmap: Some(0),
            colormap: Some(unknown_map),
            ..WindowAttributes::default()
        };
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                150,
                100,
                1,
                core_wire::INPUT_OUTPUT,
                &attributes,
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_COLORMAP && error.bad_value == unknown_map,
            "{order:?} unknown colormap answered code {} value {:#x}",
            error.code,
            error.bad_value
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::map_subwindows(order, 0x00AB_CDEF),
        );
        ensure!(
            error.code == core_wire::ERROR_WINDOW,
            "{order:?} missing parent answered code {}",
            error.code
        );
        ensure!(
            !client.has_pending(),
            "{order:?} rejected startup requests delivered events"
        );
        let retry_attributes = WindowAttributes {
            background_pixmap: Some(0),
            border_pixel: Some(client.black_pixel),
            bit_gravity: Some(1),
            event_mask: Some(core_wire::EVENT_MASK_SUBSTRUCTURE_NOTIFY),
            colormap: Some(client.default_colormap),
            ..WindowAttributes::default()
        };
        create_window(
            &mut client,
            &mut server,
            order,
            root,
            window,
            0,
            0,
            150,
            100,
            1,
            &retry_attributes,
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the valid retry created a window twice or emitted an event"
        );
        let child = client.xid(2);
        create_window(
            &mut client,
            &mut server,
            order,
            window,
            child,
            0,
            0,
            20,
            20,
            0,
            &WindowAttributes::default(),
        );
        let created = client.wait_event(&mut server);
        ensure!(
            created[0] == 16 && order.u32(&created[8..12]) == child,
            "{order:?} child creation delivered event type {} for {:#x}",
            created[0],
            order.u32(&created[8..12])
        );
        client.send_and_pump(&mut server, &core_wire::map_subwindows(order, window));
        let event = client.wait_event(&mut server);
        ensure!(
            event[0] == 19 && order.u32(&event[8..12]) == child,
            "{order:?} retried MapSubwindows delivered event type {} for {:#x}",
            event[0],
            order.u32(&event[8..12])
        );
    }
    Ok(())
}

fn frame_pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let offset = ((y * width + x) * 4) as usize;
    [pixels[offset + 2], pixels[offset + 1], pixels[offset]]
}

/// TC-86 / AC-55: two full depth-24 ellipses draw in one request but stop at
/// the shaped parent's cut-out, including a start angle 90° with a 360° extent.
pub fn depth24_ellipses_stay_inside_the_shaped_child() -> Result<(), String> {
    let order = Order::Le;
    let mut server = session::server_with_extensions_embedded(ENABLED_SHAPE, true);
    let mut client = Client::connect(&mut server, order);
    let major = session::extension_identity(&mut client, &mut server, order, b"SHAPE")
        .map(|(major, _, _)| major)
        .ok_or_else(|| "SHAPE was not advertised".to_owned())?;
    let root = client.root;
    let top = client.xid(1);
    let child = client.xid(2);
    let gc = client.xid(3);
    create_window(
        &mut client,
        &mut server,
        order,
        root,
        top,
        0,
        0,
        150,
        100,
        0,
        &WindowAttributes::default(),
    );
    create_window(
        &mut client,
        &mut server,
        order,
        top,
        child,
        0,
        0,
        150,
        100,
        0,
        &WindowAttributes::default(),
    );
    client.send_and_pump(&mut server, &core_wire::map_window(order, child));
    client.send_and_pump(&mut server, &core_wire::map_window(order, top));
    client.send_and_pump(
        &mut server,
        &shape::rectangles(
            order,
            major,
            shape::OP_SET,
            shape::KIND_BOUNDING,
            shape::ORDERING_UNSORTED,
            top,
            0,
            0,
            &[shape::rect(0, 0, 66, 100), shape::rect(76, 0, 74, 100)],
        ),
    );
    client.send_and_pump(
        &mut server,
        &core_wire::create_gc(order, gc, child, core_wire::GC_FOREGROUND, &[0x00FF_FFFF]),
    );
    let arcs = [
        core_wire::ArcSpec {
            x: 0,
            y: 0,
            width: 71,
            height: 100,
            angle1: 5760,
            angle2: 23040,
        },
        core_wire::ArcSpec {
            x: 79,
            y: 0,
            width: 71,
            height: 100,
            angle1: 5760,
            angle2: 23040,
        },
    ];
    client.send_and_pump(
        &mut server,
        &core_wire::poly_fill_arcs(order, child, gc, &arcs),
    );
    let mut token = None;
    let mut width = 0;
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame {
            token: queued,
            width: frame_width,
            ..
        } = event
        {
            token = Some(queued.0);
            width = frame_width;
        }
    }
    let token = token.ok_or_else(|| "no host frame after the ellipse fill".to_owned())?;
    ensure!(width == 150, "frame width is {width}");
    let pixels = server
        .frame_pixels(token)
        .ok_or_else(|| "no pixels for the ellipse frame".to_owned())?
        .to_vec();
    let white = [255, 255, 255];
    let black = [0, 0, 0];
    for (x, y) in [(35, 50), (114, 50)] {
        ensure!(
            frame_pixel(&pixels, width, x, y) == white,
            "ellipse center ({x},{y}) is {:?}",
            frame_pixel(&pixels, width, x, y)
        );
    }
    ensure!(
        frame_pixel(&pixels, width, 55, 15) == white,
        "the 90° start with a 360° extent left the top-right quadrant black: {:?}",
        frame_pixel(&pixels, width, 55, 15)
    );
    ensure!(
        frame_pixel(&pixels, width, 77, 50) == black,
        "the gap between the ellipses is not black: {:?}",
        frame_pixel(&pixels, width, 77, 50)
    );
    ensure!(
        frame_pixel(&pixels, width, 68, 50) == black,
        "the parent cut-out did not clip the ellipse fill: {:?}",
        frame_pixel(&pixels, width, 68, 50)
    );
    server.finish_frame(token);
    Ok(())
}

/// C-6/C-25 regression: a surface-capacity rejection names the request that
/// triggered it, so `MapWindow` reports major 8 and `MapSubwindows` major 9.
pub fn map_alloc_failures_report_the_requesting_opcode() -> Result<(), String> {
    let order = Order::Le;
    let mut config = ServerConfig::new(session::COOKIE);
    config.embedded = true;
    config.limits.max_surfaces = 1;
    let mut server = Server::new(config).map_err(|error| error.to_string())?;
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let mut windows = Vec::new();
    for index in 1..=3 {
        let window = client.xid(index);
        windows.push(window);
        create_window(
            &mut client,
            &mut server,
            order,
            root,
            window,
            0,
            0,
            20,
            20,
            0,
            &WindowAttributes::default(),
        );
    }
    // One surface remains: the topmost child takes it and the next request
    // fails inside `MapSubwindows`.
    let error = session::expect_error(
        &mut client,
        &mut server,
        &core_wire::map_subwindows(order, root),
    );
    ensure!(
        error.code == core_wire::ERROR_ALLOC && error.major == 9,
        "{order:?} MapSubwindows capacity rejection answered code {} major {}",
        error.code,
        error.major
    );
    ensure!(
        error.bad_value == windows[1],
        "{order:?} MapSubwindows rejection named {:#x}, expected {:#x}",
        error.bad_value,
        windows[1]
    );
    let error = session::expect_error(
        &mut client,
        &mut server,
        &core_wire::map_window(order, windows[0]),
    );
    ensure!(
        error.code == core_wire::ERROR_ALLOC && error.major == 8,
        "{order:?} MapWindow capacity rejection answered code {} major {}",
        error.code,
        error.major
    );
    Ok(())
}

fn read_window_pixel(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    window: u32,
    x: i16,
    y: i16,
) -> u32 {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(order, 2, window, x, y, 1, 1, 0xFFFF_FFFF),
    );
    assert_eq!(
        reply[0], 1,
        "GetImage answered error code {} major {}",
        reply[1], reply[10]
    );
    let image = core_wire::parse_image(order, &reply);
    // The setup reply fixes the image byte order to LSBFirst (C-4, C-13).
    u32::from_le_bytes(image.data[0..4].try_into().expect("one pixel"))
}

/// C-53/C-54: an omitted `BackgroundPixmap` is `None`, so `ClearArea` neither
/// writes the background pixel nor disturbs earlier drawing.
pub fn omitted_background__clears_keep_filled_pixels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        let root = client.root;
        let attributes = WindowAttributes {
            border_pixel: Some(client.black_pixel),
            colormap: Some(client.default_colormap),
            ..WindowAttributes::default()
        };
        create_window(
            &mut client,
            &mut server,
            order,
            root,
            window,
            0,
            0,
            16,
            16,
            0,
            &attributes,
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let gc = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, window, core_wire::GC_FOREGROUND, &[0x00FF_0000]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, window, gc, &[(0, 0, 8, 8)]),
        );
        let filled = read_window_pixel(&mut client, &mut server, order, window, 2, 2);
        ensure!(
            filled == 0x00FF_0000,
            "{order:?} the filled pixel read back as {filled:#010x}"
        );
        client.send_and_pump(
            &mut server,
            &core_wire::clear_area(order, false, window, 0, 0, 0, 0),
        );
        let after_clear = read_window_pixel(&mut client, &mut server, order, window, 2, 2);
        ensure!(
            after_clear == filled,
            "{order:?} ClearArea wrote {after_clear:#010x} over the filled pixel"
        );
    }
    Ok(())
}

/// C-25/C-47: interned names share the retained-byte budget, duplicates do not
/// charge it again, and a rejected intern leaves the namespace unchanged.
pub fn interned_names__stay_within_the_retained_byte_budget() -> Result<(), String> {
    const ROOT_BYTES: usize = 640 * 480 * 4;
    let order = Order::Le;
    let mut server = session::xc_misc_server_with_limits(0x0003_FFFF, 256 * 1024, ROOT_BYTES + 24);
    let mut client = Client::connect(&mut server, order);
    let first = intern(&mut client, &mut server, order, b"TWELVE_BYTES");
    ensure!(first != 0, "the first intern returned atom 0");
    let duplicate = intern(&mut client, &mut server, order, b"TWELVE_BYTES");
    ensure!(
        duplicate == first,
        "the duplicate intern returned {duplicate} instead of {first}"
    );
    let second = intern(&mut client, &mut server, order, b"ANOTHER_12BY");
    ensure!(second != first, "two names share atom {first}");
    let error = session::expect_error(
        &mut client,
        &mut server,
        &core_wire::intern_atom(order, false, b"OVER_BUDGET_"),
    );
    ensure!(
        error.code == core_wire::ERROR_ALLOC && error.major == 16 && error.bad_value == 0,
        "an over-budget intern answered code {} major {} value {:#x}",
        error.code,
        error.major,
        error.bad_value
    );
    let reply = client.roundtrip(
        &mut server,
        &core_wire::intern_atom(order, true, b"OVER_BUDGET_"),
    );
    ensure!(
        core_wire::parse_intern_atom_reply(order, &reply) == 0,
        "a rejected intern still created an atom"
    );
    let reply = client.roundtrip(
        &mut server,
        &core_wire::intern_atom(order, true, b"TWELVE_BYTES"),
    );
    ensure!(
        core_wire::parse_intern_atom_reply(order, &reply) == first,
        "the first atom did not survive the rejected intern"
    );
    Ok(())
}

/// C-25/C-49: property payloads share the retained-byte budget, a replacement
/// accounts for the discarded value, a rejected replacement leaves the stored
/// value intact, and destroying the window releases its payloads.
pub fn property_payloads__stay_within_the_retained_byte_budget() -> Result<(), String> {
    const ROOT_BYTES: usize = 640 * 480 * 4;
    const WINDOW_BYTES: usize = 16 * 16 * 4;
    let order = Order::Le;
    let budget = ROOT_BYTES + WINDOW_BYTES + 64;
    let mut server = session::xc_misc_server_with_limits(0x0003_FFFF, 256 * 1024, budget);
    let mut client = Client::connect(&mut server, order);
    let window = client.xid(1);
    let root = client.root;
    let attributes = WindowAttributes {
        background_pixmap: Some(0),
        border_pixel: Some(client.black_pixel),
        colormap: Some(client.default_colormap),
        ..WindowAttributes::default()
    };
    create_window(
        &mut client,
        &mut server,
        order,
        root,
        window,
        0,
        0,
        16,
        16,
        0,
        &attributes,
    );
    let first = [b'a'; 40];
    client.send_and_pump(
        &mut server,
        &core_wire::change_property(order, 0, window, WM_NAME_ATOM, STRING_ATOM, 8, &first),
    );
    let reply = client.roundtrip(
        &mut server,
        &core_wire::get_property(order, false, window, WM_NAME_ATOM, STRING_ATOM, 0, 100),
    );
    ensure!(
        core_wire::parse_get_property_reply(order, &reply).value == first,
        "the first property value was not stored"
    );
    let error = session::expect_error(
        &mut client,
        &mut server,
        &core_wire::change_property(order, 0, window, WM_NAME_ATOM, STRING_ATOM, 8, &[b'b'; 70]),
    );
    ensure!(
        error.code == core_wire::ERROR_ALLOC && error.major == 18,
        "an over-budget property replacement answered code {} major {}",
        error.code,
        error.major
    );
    let reply = client.roundtrip(
        &mut server,
        &core_wire::get_property(order, false, window, WM_NAME_ATOM, STRING_ATOM, 0, 100),
    );
    ensure!(
        core_wire::parse_get_property_reply(order, &reply).value == first,
        "a rejected replacement discarded the stored value"
    );
    client.send_and_pump(
        &mut server,
        &core_wire::change_property(order, 0, window, WM_NAME_ATOM, STRING_ATOM, 8, &[b'c'; 20]),
    );
    let reply = client.roundtrip(
        &mut server,
        &core_wire::get_property(order, false, window, WM_NAME_ATOM, STRING_ATOM, 0, 100),
    );
    ensure!(
        core_wire::parse_get_property_reply(order, &reply).value == [b'c'; 20],
        "the smaller replacement was not stored"
    );
    let error = session::expect_error(
        &mut client,
        &mut server,
        &core_wire::change_property(
            order,
            0,
            window,
            WM_ICON_NAME_ATOM,
            STRING_ATOM,
            8,
            &[b'd'; 50],
        ),
    );
    ensure!(
        error.code == core_wire::ERROR_ALLOC && error.major == 18,
        "a second over-budget property answered code {} major {}",
        error.code,
        error.major
    );
    client.send_and_pump(&mut server, &core_wire::destroy_window(order, window));
    let pixmap = client.xid(2);
    client.send_and_pump(
        &mut server,
        &core_wire::create_pixmap(order, 24, pixmap, client.root, 16, 16),
    );
    let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, pixmap));
    ensure!(
        core_wire::parse_geometry(order, &reply).depth == 24,
        "destroying the window did not release its property payloads"
    );
    Ok(())
}
