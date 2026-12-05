//! SHAPE 1.1 discovery, region semantics, notifications, and rejection
//! (AC-34 - AC-38, AC-42, AC-45 - AC-48).

use xserver_core::profile::{
    select, select_with_linked, ProfileError, ENABLED_SHAPE, ENABLED_XC_MISC,
};
use xserver_core::Server;

use crate::core_wire::{self, WindowAttributes, INPUT_ONLY, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{
    extension_identity, list_extensions_request, server_with_extensions, Client, ErrorPacket,
};
use crate::shape_wire::{self as shape, Rect};
use crate::wirebytes::Order;

const ERROR_BAD_MATCH: u8 = 8;
const ERROR_BAD_PIXMAP: u8 = 4;
const ERROR_BAD_VALUE: u8 = 2;
const ERROR_BAD_WINDOW: u8 = 3;

fn shape_server() -> Server {
    server_with_extensions(ENABLED_SHAPE)
}

fn attach(server: &mut Server, order: Order) -> (Client, u8, u8) {
    let mut client = Client::connect(server, order);
    let (major, first_event, _) =
        extension_identity(&mut client, server, order, b"SHAPE").expect("SHAPE is discoverable");
    (client, major, first_event)
}

fn sync_reply(client: &mut Client, server: &mut Server, order: Order) -> Vec<u8> {
    client.roundtrip(server, &core_wire::get_geometry(order, client.root))
}

fn expect_error(client: &mut Client, server: &mut Server, request: &[u8]) -> ErrorPacket {
    crate::session::expect_error(client, server, request)
}

/// TC-57: the host's selection bits decide which complete implementations are
/// advertised, and a SHAPE miss reports zero opcode and bases (AC-34).
pub fn profiles_advertise_only_the_selected_extensions() -> Result<(), String> {
    assert_names(select(0).unwrap(), &[])?;
    assert_names(select(ENABLED_XC_MISC).unwrap(), &["XC-MISC"])?;
    assert_names(select(ENABLED_SHAPE).unwrap(), &["SHAPE"])?;
    assert_names(
        select(ENABLED_XC_MISC | ENABLED_SHAPE).unwrap(),
        &["SHAPE", "XC-MISC"],
    )?;

    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_SHAPE);
        let mut client = Client::connect(&mut server, order);
        let reply = client.roundtrip(&mut server, &list_extensions_request(order));
        ensure!(
            reply[1] == 1 && reply[32] as usize == 5 && &reply[33..38] == b"SHAPE",
            "{order:?} SHAPE-only ListExtensions names are wrong"
        );
        let (major, first_event, first_error) =
            extension_identity(&mut client, &mut server, order, b"SHAPE").expect("SHAPE present");
        ensure!(
            (128..=255).contains(&major),
            "{order:?} SHAPE major {major} outside 128-255"
        );
        ensure!(
            (64..=127).contains(&first_event) && first_error == 0,
            "{order:?} SHAPE event base {first_event} error base {first_error}"
        );
        let reply = client.roundtrip(
            &mut server,
            &crate::session::query_extension_request(order, b"XC-MISC"),
        );
        ensure!(
            reply[8] == 0 && reply[9] == 0 && reply[10] == 0 && reply[11] == 0,
            "{order:?} unselected XC-MISC was reported present"
        );

        // The reverse miss: SHAPE must be absent with zero identity fields on
        // a profile that links only XC-MISC (TC-57).
        let mut server = server_with_extensions(ENABLED_XC_MISC);
        let mut client = Client::connect(&mut server, order);
        let reply = client.roundtrip(
            &mut server,
            &crate::session::query_extension_request(order, b"SHAPE"),
        );
        ensure!(
            reply[8] == 0 && reply[9] == 0 && reply[10] == 0 && reply[11] == 0,
            "{order:?} unselected SHAPE was reported present or returned an identity"
        );

        let mut server = server_with_extensions(ENABLED_SHAPE | ENABLED_XC_MISC);
        let mut client = Client::connect(&mut server, order);
        let reply = client.roundtrip(&mut server, &list_extensions_request(order));
        ensure!(
            reply[1] == 2
                && reply[32] as usize == 5
                && &reply[33..38] == b"SHAPE"
                && reply[38] as usize == 7
                && &reply[39..46] == b"XC-MISC",
            "{order:?} combined ListExtensions order is not SHAPE then XC-MISC"
        );
        let (shape_major, _, _) =
            extension_identity(&mut client, &mut server, order, b"SHAPE").expect("SHAPE present");
        let (xc_major, _, _) = extension_identity(&mut client, &mut server, order, b"XC-MISC")
            .expect("XC-MISC present");
        let version = shape::parse_version(
            order,
            &client.roundtrip(&mut server, &shape::query_version(order, shape_major)),
        );
        ensure!(
            version == shape::Version { major: 1, minor: 1 },
            "{order:?} SHAPE version is {version:?}"
        );
        let version = client.roundtrip(
            &mut server,
            &crate::xc_misc::get_version_request(order, xc_major, 1, 1),
        );
        let (major, minor) = crate::xc_misc::parse_version(order, &version)?;
        ensure!(
            (major, minor) == (1, 1),
            "{order:?} XC-MISC version is {major}.{minor}"
        );
    }
    Ok(())
}

fn assert_names(
    selected: Vec<xserver_core::ExtensionDescriptor>,
    expected: &[&str],
) -> Result<(), String> {
    let mut names: Vec<&str> = selected
        .iter()
        .map(|descriptor| descriptor.name.as_str())
        .collect();
    names.sort_unstable();
    ensure!(
        names == expected,
        "selection produced {names:?}, want {expected:?}"
    );
    ensure!(
        selected.iter().all(|descriptor| descriptor.is_complete()),
        "selection advertised an incomplete implementation"
    );
    Ok(())
}

/// TC-58: unavailable, incomplete, and unknown selections fail before any
/// instance exists (AC-34).
pub fn unavailable_or_unknown_selections_fail_before_service() -> Result<(), String> {
    ensure!(
        matches!(
            select_with_linked(ENABLED_SHAPE, 0),
            Err(ProfileError::Unavailable("SHAPE"))
        ),
        "unlinked SHAPE selection was accepted"
    );
    ensure!(
        matches!(
            select_with_linked(ENABLED_SHAPE | ENABLED_XC_MISC, ENABLED_XC_MISC),
            Err(ProfileError::Unavailable("SHAPE"))
        ),
        "combined selection accepted an unlinked SHAPE"
    );
    ensure!(
        matches!(select(0x10), Err(ProfileError::Unavailable("Present"))),
        "the Present bit without its XFIXES/DAMAGE dependency was accepted"
    );

    // An incomplete SHAPE handler set must be refused by registration.
    let metadata = xserver_core::ExtensionDescriptor::new(
        "SHAPE",
        &[0, 1, 2, 3, 4, 5, 6, 7, 8],
        xserver_core::ExtensionKind::MetadataOnly,
    );
    ensure!(
        !metadata.is_complete(),
        "metadata-only SHAPE reported a complete handler"
    );
    let partial = xserver_core::ExtensionDescriptor::new(
        "SHAPE",
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        xserver_core::ExtensionKind::Shape,
    );
    ensure!(
        !partial.is_complete(),
        "a handler set with an uncovered minor reported complete"
    );
    Ok(())
}

/// TC-59: discovery and version work in either order on an independent client
/// (AC-35).
pub fn discovery_and_version_work_in_either_order() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_SHAPE);
        let mut client = Client::connect(&mut server, order);
        let list = client.roundtrip(&mut server, &list_extensions_request(order));
        ensure!(
            list[1] == 1 && &list[33..33 + 5] == b"SHAPE",
            "{order:?} SHAPE is missing from ListExtensions"
        );
        let (major, first_event, first_error) =
            extension_identity(&mut client, &mut server, order, b"SHAPE").expect("SHAPE present");
        ensure!(
            (128..=255).contains(&major) && (64..=127).contains(&first_event) && first_error == 0,
            "{order:?} SHAPE identity {major}/{first_event}/{first_error}"
        );
        let reply = client.roundtrip(&mut server, &shape::query_version(order, major));
        ensure!(
            shape::parse_version(order, &reply) == shape::Version { major: 1, minor: 1 },
            "{order:?} version query is not 1.1"
        );

        // A fresh connection may read shape state before any version query.
        let mut fresh = Client::connect(&mut server, order);
        let (fresh_major, _, _) =
            extension_identity(&mut fresh, &mut server, order, b"SHAPE").expect("SHAPE present");
        let window = fresh.xid(1);
        fresh.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                fresh.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        let reply = fresh.roundtrip(
            &mut server,
            &shape::query_extents(order, fresh_major, window),
        );
        let extents = shape::parse_extents(order, &reply);
        ensure!(
            extents.bounding == shape::rect(0, 0, 20, 20) && !extents.bounding_shaped,
            "{order:?} fresh extents are {extents:?}"
        );
        let reply = fresh.roundtrip(&mut server, &shape::query_version(order, fresh_major));
        ensure!(
            shape::parse_version(order, &reply) == shape::Version { major: 1, minor: 1 },
            "{order:?} version after extents is not 1.1"
        );
    }
    Ok(())
}

/// TC-60: unknown minors are `BadRequest` and an overlong version request is
/// `BadLength`, with both envelopes naming the failing opcode (AC-35).
pub fn unknown_minor_and_overlong_version_are_rejected() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_SHAPE);
        let (mut client, major, _) = attach(&mut server, order);
        let request = crate::wirebytes::Raw::new()
            .u8(major)
            .u8(9)
            .u16(order, 1)
            .done();
        let error = expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == 1,
            "{order:?} unknown minor returned error {}",
            error.code
        );
        ensure!(
            error.major == major && error.minor == 9,
            "{order:?} unknown-minor envelope names {}/{}",
            error.major,
            error.minor
        );
        let sequence = error.sequence;

        let error = expect_error(
            &mut client,
            &mut server,
            &shape::overlong_query_version(order, major),
        );
        ensure!(
            error.code == 16,
            "{order:?} overlong version returned error {}",
            error.code
        );
        ensure!(
            error.sequence == sequence.wrapping_add(1) && error.major == major,
            "{order:?} overlong envelope sequence/major is wrong"
        );
        let reply = client.roundtrip(&mut server, &shape::query_version(order, major));
        ensure!(
            shape::parse_version(order, &reply) == shape::Version { major: 1, minor: 1 },
            "{order:?} version query failed after rejections"
        );
    }
    Ok(())
}

fn paint_bitmap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    pixmap: u32,
    gc: u32,
    rectangles: &[(i16, i16, u16, u16)],
) {
    client.send_and_pump(
        server,
        &core_wire::create_gc(order, gc, pixmap, core_wire::GC_FOREGROUND, &[1]),
    );
    client.send_and_pump(
        server,
        &core_wire::poly_fill_rectangles(order, pixmap, gc, rectangles),
    );
}

/// TC-61: another client reads the committed, translated bitmap shape after
/// the source pixmap is freed (AC-36).
pub fn committed_bitmap_shape_is_readable_by_another_client() -> Result<(), String> {
    for (first, second) in [(Order::Le, Order::Be), (Order::Be, Order::Le)] {
        let mut server = shape_server();
        let (mut a, major, _) = attach(&mut server, first);
        let (mut b, b_major, _) = attach(&mut server, second);
        ensure!(
            major == b_major,
            "two connections discovered different SHAPE majors"
        );
        let window = a.xid(1);
        a.send_and_pump(
            &mut server,
            &core_wire::create_window(
                first,
                window,
                a.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        let pixmap = a.xid(2);
        let gc = a.xid(3);
        a.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(first, 1, pixmap, a.root, 8, 8),
        );
        paint_bitmap(&mut a, &mut server, first, pixmap, gc, &[(1, 2, 5, 3)]);
        a.send_and_pump(
            &mut server,
            &shape::mask(
                first,
                major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                window,
                -2,
                3,
                pixmap,
            ),
        );
        a.send_and_pump(&mut server, &core_wire::free_pixmap(first, pixmap));
        let reply = sync_reply(&mut a, &mut server, first);
        ensure!(reply[0] == 1, "{first:?} A lost its sync reply");

        let reply = b.roundtrip(&mut server, &shape::query_extents(second, b_major, window));
        let extents = shape::parse_extents(second, &reply);
        ensure!(
            extents.bounding_shaped
                && !extents.clip_shaped
                && extents.bounding == shape::rect(-1, 5, 5, 3),
            "{first:?}/{second:?} B read {extents:?}"
        );

        a.send_and_pump(
            &mut server,
            &shape::mask(
                first,
                major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                window,
                0,
                0,
                0,
            ),
        );
        let reply = sync_reply(&mut a, &mut server, first);
        ensure!(reply[0] == 1, "{first:?} A reset lost its sync reply");
        let reply = b.roundtrip(&mut server, &shape::query_extents(second, b_major, window));
        let extents = shape::parse_extents(second, &reply);
        ensure!(
            !extents.bounding_shaped && extents.bounding == shape::rect(0, 0, 20, 20),
            "{first:?} B read reset extents {extents:?}"
        );
    }
    Ok(())
}

fn set_regions(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    window: u32,
    kind: u8,
    rects: &[Rect],
) {
    client.send_and_pump(
        server,
        &shape::rectangles(
            order,
            major,
            shape::OP_SET,
            kind,
            shape::ORDERING_UNSORTED,
            window,
            0,
            0,
            rects,
        ),
    );
}

/// TC-62: each `Combine` operation produces its defined coverage and reports
/// a valid ordering (AC-37).
pub fn combine_operations_produce_the_defined_coverage() -> Result<(), String> {
    let expected: [(u8, &[(i32, i32)]); 5] = [
        (shape::OP_SET, &[(2, 6)]),
        (shape::OP_UNION, &[(0, 6)]),
        (shape::OP_INTERSECT, &[(2, 4)]),
        (shape::OP_SUBTRACT, &[(0, 2)]),
        (shape::OP_INVERT, &[(4, 6)]),
    ];
    for order in [Order::Le, Order::Be] {
        let mut server = shape_server();
        let (mut client, major, _) = attach(&mut server, order);
        let destination = client.xid(1);
        let source = client.xid(2);
        for window in [destination, source] {
            client.send_and_pump(
                &mut server,
                &core_wire::create_window(
                    order,
                    window,
                    client.root,
                    0,
                    0,
                    20,
                    20,
                    0,
                    INPUT_OUTPUT,
                    &WindowAttributes::default(),
                ),
            );
        }
        set_regions(
            &mut client,
            &mut server,
            order,
            major,
            source,
            shape::KIND_BOUNDING,
            &[shape::rect(2, 0, 4, 10)],
        );
        for (operation, intervals) in expected {
            set_regions(
                &mut client,
                &mut server,
                order,
                major,
                destination,
                shape::KIND_BOUNDING,
                &[shape::rect(0, 0, 4, 10)],
            );
            client.send_and_pump(
                &mut server,
                &shape::combine(
                    order,
                    major,
                    operation,
                    shape::KIND_BOUNDING,
                    shape::KIND_BOUNDING,
                    destination,
                    0,
                    0,
                    source,
                ),
            );
            let reply = client.roundtrip(
                &mut server,
                &shape::get_rectangles(order, major, destination, shape::KIND_BOUNDING),
            );
            let (ordering, rectangles) = shape::parse_get_rectangles(order, &reply);
            ensure!(
                ordering <= shape::ORDERING_YXBANDED,
                "{order:?} operation {operation} reported ordering {ordering}"
            );
            ensure!(
                shape::covered_intervals(&rectangles, 1) == intervals,
                "{order:?} operation {operation} covers {:?}, want {intervals:?}",
                shape::covered_intervals(&rectangles, 1)
            );
        }
    }
    Ok(())
}

/// TC-63: offsets keep signed coordinates and an explicit empty region has no
/// rectangles (AC-37).
pub fn offset_and_empty_regions_keep_signed_coordinates() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = shape_server();
        let (mut client, major, _) = attach(&mut server, order);
        let window = client.xid(1);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        set_regions(
            &mut client,
            &mut server,
            order,
            major,
            window,
            shape::KIND_BOUNDING,
            &[shape::rect(2, 2, 8, 6)],
        );
        client.send_and_pump(
            &mut server,
            &shape::offset(order, major, shape::KIND_BOUNDING, window, -5, -3),
        );
        let reply = client.roundtrip(
            &mut server,
            &shape::get_rectangles(order, major, window, shape::KIND_BOUNDING),
        );
        let (_, rectangles) = shape::parse_get_rectangles(order, &reply);
        ensure!(
            rectangles.len() == 1 && rectangles[0] == shape::rect(-3, -1, 8, 6),
            "{order:?} offset region is {rectangles:?}"
        );

        set_regions(
            &mut client,
            &mut server,
            order,
            major,
            window,
            shape::KIND_BOUNDING,
            &[],
        );
        let reply = client.roundtrip(
            &mut server,
            &shape::get_rectangles(order, major, window, shape::KIND_BOUNDING),
        );
        let (_, rectangles) = shape::parse_get_rectangles(order, &reply);
        ensure!(
            rectangles.is_empty(),
            "{order:?} an explicit empty region returned {rectangles:?}"
        );
        let reply = client.roundtrip(&mut server, &shape::query_extents(order, major, window));
        let extents = shape::parse_extents(order, &reply);
        ensure!(
            extents.bounding_shaped,
            "{order:?} an explicit empty region is not shaped"
        );
    }
    Ok(())
}

/// TC-64: `ShapeNotify` follows each connection's own selection and uses its
/// byte order and sequence (AC-38).
pub fn notifications_follow_per_client_selection() -> Result<(), String> {
    for (listener_order, changer_order) in [(Order::Be, Order::Le), (Order::Le, Order::Be)] {
        let mut server = shape_server();
        let (mut changer, changer_major, _) = attach(&mut server, changer_order);
        let (mut listener, major, event_base) = attach(&mut server, listener_order);
        ensure!(
            changer_major == major && (64..=127).contains(&event_base),
            "SHAPE identity disagrees between connections"
        );
        let window = changer.xid(1);
        changer.send_and_pump(
            &mut server,
            &core_wire::create_window(
                changer_order,
                window,
                changer.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );

        for (client, order) in [
            (&mut changer, changer_order),
            (&mut listener, listener_order),
        ] {
            let reply = client.roundtrip(&mut server, &shape::input_selected(order, major, window));
            ensure!(
                !shape::parse_input_selected(&reply),
                "{order:?} reported an initial selection"
            );
        }
        listener.send_and_pump(
            &mut server,
            &shape::select_input(listener_order, major, window, 1),
        );
        let reply = listener.roundtrip(
            &mut server,
            &shape::input_selected(listener_order, major, window),
        );
        ensure!(
            shape::parse_input_selected(&reply),
            "listener selection was not stored"
        );
        let listener_sequence = listener_order.u16(&reply[2..4]);
        changer.send_and_pump(
            &mut server,
            &shape::rectangles(
                changer_order,
                changer_major,
                shape::OP_SET,
                shape::KIND_INPUT,
                shape::ORDERING_UNSORTED,
                window,
                0,
                0,
                &[shape::rect(0, 0, 10, 10)],
            ),
        );
        let reply = sync_reply(&mut changer, &mut server, changer_order);
        ensure!(reply[0] == 1, "changer barrier saw a stray packet");

        let event = listener.wait_event(&mut server);
        ensure!(
            event[0] == event_base,
            "{listener_order:?} event type {} is not the SHAPE base {event_base}",
            event[0]
        );
        let notify = shape::parse_shape_event(listener_order, &event);
        ensure!(
            notify.kind == shape::KIND_INPUT
                && notify.window == window
                && notify.extents == shape::rect(0, 0, 10, 10)
                && notify.shaped,
            "{listener_order:?} notify is {notify:?}"
        );
        ensure!(
            notify.sequence == listener_sequence,
            "{listener_order:?} notify sequence {} is not the connection sequence {listener_sequence}",
            notify.sequence
        );
        let changer_reply = sync_reply(&mut changer, &mut server, changer_order);
        ensure!(
            changer_reply[0] == 1,
            "{changer_order:?} changer received a notification it did not select"
        );

        listener.send_and_pump(
            &mut server,
            &shape::select_input(listener_order, major, window, 0),
        );
        let reply = listener.roundtrip(
            &mut server,
            &shape::input_selected(listener_order, major, window),
        );
        ensure!(
            !shape::parse_input_selected(&reply),
            "listener selection was not cleared"
        );
        changer.send_and_pump(
            &mut server,
            &shape::rectangles(
                changer_order,
                changer_major,
                shape::OP_SET,
                shape::KIND_INPUT,
                shape::ORDERING_UNSORTED,
                window,
                0,
                0,
                &[shape::rect(1, 1, 8, 8)],
            ),
        );
        let reply = sync_reply(&mut changer, &mut server, changer_order);
        ensure!(reply[0] == 1, "changer barrier after disabling is dirty");
        let reply = sync_reply(&mut listener, &mut server, listener_order);
        ensure!(
            reply[0] == 1,
            "listener received a notify after clearing its selection"
        );
    }
    Ok(())
}

/// TC-68 and TC-69: an invalid kind or a wrong-depth mask changes nothing and
/// the same connection keeps working (AC-42).
pub fn invalid_edits_preserve_shape_and_connection() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = shape_server();
        let (mut changer, major, _) = attach(&mut server, order);
        let (mut listener, listener_major, _) = attach(&mut server, order);
        ensure!(major == listener_major, "SHAPE majors diverge");
        let window = changer.xid(1);
        changer.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                changer.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        set_regions(
            &mut changer,
            &mut server,
            order,
            major,
            window,
            shape::KIND_BOUNDING,
            &[shape::rect(0, 0, 10, 10)],
        );
        listener.send_and_pump(
            &mut server,
            &shape::select_input(order, listener_major, window, 1),
        );
        let bitmap = changer.xid(2);
        let gc = changer.xid(3);
        changer.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, bitmap, changer.root, 10, 10),
        );
        paint_bitmap(
            &mut changer,
            &mut server,
            order,
            bitmap,
            gc,
            &[(0, 0, 5, 5)],
        );

        let error = expect_error(
            &mut changer,
            &mut server,
            &shape::mask(
                order,
                major,
                shape::OP_SET,
                shape::KIND_INPUT + 1,
                window,
                0,
                0,
                bitmap,
            ),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} invalid kind returned {}",
            error.code
        );
        ensure!(
            error.major == major && error.minor == 2,
            "{order:?} invalid-kind envelope names {}/{}",
            error.major,
            error.minor
        );
        let unchanged = query_extents(&mut changer, &mut server, order, major, window);
        let listener_reply = sync_reply(&mut listener, &mut server, order);
        ensure!(
            listener_reply[0] == 1,
            "{order:?} rejected edit produced a notification"
        );

        let depth24 = changer.xid(4);
        changer.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, depth24, changer.root, 10, 10),
        );
        let error = expect_error(
            &mut changer,
            &mut server,
            &shape::mask(
                order,
                major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                window,
                0,
                0,
                depth24,
            ),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} depth-24 mask returned {}",
            error.code
        );
        ensure!(
            query_extents(&mut changer, &mut server, order, major, window) == unchanged,
            "{order:?} rejected mask changed the stored extents"
        );
        let listener_reply = sync_reply(&mut listener, &mut server, order);
        ensure!(
            listener_reply[0] == 1,
            "{order:?} rejected depth mask produced a notification"
        );
    }
    Ok(())
}

fn query_extents(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    window: u32,
) -> shape::Extents {
    let reply = client.roundtrip(server, &shape::query_extents(order, major, window));
    shape::parse_extents(order, &reply)
}

/// TC-72 and TC-73: a false ordering claim and illegal input-only operands are
/// `BadMatch` without changing stored regions (AC-45).
pub fn ordering_and_input_only_claims_are_rejected() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = shape_server();
        let (mut client, major, _) = attach(&mut server, order);
        let (mut listener, _, _) = attach(&mut server, order);
        let window = client.xid(1);
        let input_only = client.xid(2);
        let shaped = client.xid(3);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                input_only,
                client.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_ONLY,
                &WindowAttributes::default(),
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                shaped,
                client.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        set_regions(
            &mut client,
            &mut server,
            order,
            major,
            window,
            shape::KIND_BOUNDING,
            &[shape::rect(0, 0, 10, 10)],
        );
        listener.send_and_pump(&mut server, &shape::select_input(order, major, window, 1));

        let descending = [
            shape::rect(0, 10, 4, 2),
            shape::rect(0, 4, 4, 2),
            shape::rect(0, 0, 4, 2),
        ];
        let error = expect_error(
            &mut client,
            &mut server,
            &shape::rectangles(
                order,
                major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                shape::ORDERING_YSORTED,
                window,
                0,
                0,
                &descending,
            ),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} false YSorted claim returned {}",
            error.code
        );
        ensure!(
            query_extents(&mut client, &mut server, order, major, window).bounding
                == shape::rect(0, 0, 10, 10),
            "{order:?} rejected ordering changed the region"
        );
        let reply = sync_reply(&mut listener, &mut server, order);
        ensure!(reply[0] == 1, "{order:?} rejected ordering notified");

        let error = expect_error(
            &mut client,
            &mut server,
            &shape::rectangles(
                order,
                major,
                shape::OP_SET,
                shape::KIND_CLIP,
                shape::ORDERING_UNSORTED,
                input_only,
                0,
                0,
                &[shape::rect(0, 0, 5, 5)],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} clip on InputOnly returned {}",
            error.code
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &shape::combine(
                order,
                major,
                shape::OP_UNION,
                shape::KIND_BOUNDING,
                shape::KIND_CLIP,
                shaped,
                0,
                0,
                input_only,
            ),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} Clip source on InputOnly returned {}",
            error.code
        );
        ensure!(
            !query_extents(&mut client, &mut server, order, major, input_only).clip_shaped,
            "{order:?} InputOnly clip changed after rejection"
        );
        ensure!(
            !query_extents(&mut client, &mut server, order, major, shaped).bounding_shaped,
            "{order:?} destination changed after rejected combine"
        );
    }
    Ok(())
}

/// TC-74 and TC-75: a missing window and a freed bitmap report their own
/// protocol errors and leave the connection and shape intact (AC-46).
pub fn missing_window_and_pixmap_errors_keep_the_session() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = shape_server();
        let (mut client, major, _) = attach(&mut server, order);
        let (mut listener, _, _) = attach(&mut server, order);
        let window = client.xid(1);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        let source = client.xid(2);
        let gc = client.xid(3);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, source, client.root, 8, 8),
        );
        paint_bitmap(&mut client, &mut server, order, source, gc, &[(0, 0, 4, 4)]);
        client.send_and_pump(&mut server, &core_wire::destroy_window(order, window));
        let error = expect_error(
            &mut client,
            &mut server,
            &shape::mask(
                order,
                major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                window,
                0,
                0,
                source,
            ),
        );
        ensure!(
            error.code == ERROR_BAD_WINDOW,
            "{order:?} mask to destroyed window returned {}",
            error.code
        );
        let reply = client.roundtrip(&mut server, &shape::query_version(order, major));
        ensure!(
            shape::parse_version(order, &reply) == shape::Version { major: 1, minor: 1 },
            "{order:?} connection unusable after BadWindow"
        );

        let shaped = client.xid(4);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                shaped,
                client.root,
                0,
                0,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        set_regions(
            &mut client,
            &mut server,
            order,
            major,
            shaped,
            shape::KIND_BOUNDING,
            &[shape::rect(0, 0, 10, 10)],
        );
        listener.send_and_pump(&mut server, &shape::select_input(order, major, shaped, 1));
        client.send_and_pump(&mut server, &core_wire::free_pixmap(order, source));
        let error = expect_error(
            &mut client,
            &mut server,
            &shape::mask(
                order,
                major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                shaped,
                0,
                0,
                source,
            ),
        );
        ensure!(
            error.code == ERROR_BAD_PIXMAP,
            "{order:?} freed mask source returned {}",
            error.code
        );
        ensure!(
            query_extents(&mut client, &mut server, order, major, shaped).bounding
                == shape::rect(0, 0, 10, 10),
            "{order:?} freed source changed extents"
        );
        let reply = sync_reply(&mut listener, &mut server, order);
        ensure!(reply[0] == 1, "{order:?} freed source notified");
    }
    Ok(())
}

/// TC-76: a valid root bounding edit completes without changing the root or
/// notifying (AC-47).
pub fn root_bounding_edits_leave_the_root_unshaped() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = shape_server();
        let (mut client, major, _) = attach(&mut server, order);
        let (mut listener, _, _) = attach(&mut server, order);
        let root = client.root;
        let before = query_extents(&mut client, &mut server, order, major, root);
        ensure!(
            !before.bounding_shaped && before.bounding == shape::rect(0, 0, 640, 480),
            "{order:?} root extents before are {before:?}"
        );
        listener.send_and_pump(
            &mut server,
            &shape::select_input(order, major, client.root, 1),
        );
        client.send_and_pump(
            &mut server,
            &shape::rectangles(
                order,
                major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                shape::ORDERING_UNSORTED,
                client.root,
                0,
                0,
                &[shape::rect(0, 0, 10, 10)],
            ),
        );
        let after = query_extents(&mut client, &mut server, order, major, root);
        ensure!(
            after == before,
            "{order:?} root bounding edit changed extents: {after:?}"
        );
        let reply = sync_reply(&mut listener, &mut server, order);
        ensure!(
            reply[0] == 1,
            "{order:?} root no-op produced a notification"
        );
    }
    Ok(())
}

/// TC-77: `Combine` falls back to the source window's default region,
/// including its border, even outside the destination (AC-48).
pub fn combine_uses_the_source_default_region() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = shape_server();
        let (mut client, major, _) = attach(&mut server, order);
        let destination = client.xid(1);
        let source = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                destination,
                client.root,
                0,
                0,
                6,
                6,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                source,
                client.root,
                0,
                0,
                10,
                8,
                2,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        client.send_and_pump(
            &mut server,
            &shape::combine(
                order,
                major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                shape::KIND_BOUNDING,
                destination,
                3,
                4,
                source,
            ),
        );
        let extents = query_extents(&mut client, &mut server, order, major, destination);
        ensure!(
            extents.bounding_shaped && extents.bounding == shape::rect(1, 2, 14, 12),
            "{order:?} combined default extents are {extents:?}"
        );
        let reply = client.roundtrip(
            &mut server,
            &shape::get_rectangles(order, major, destination, shape::KIND_BOUNDING),
        );
        let (_, rectangles) = shape::parse_get_rectangles(order, &reply);
        ensure!(
            shape::covered_intervals(&rectangles, 2) == vec![(1, 15)]
                && shape::covered_intervals(&rectangles, 13) == vec![(1, 15)],
            "{order:?} default-region coverage is {rectangles:?}"
        );
    }
    Ok(())
}
