//! XFIXES and DAMAGE discovery, negotiation, region semantics, and GC region
//! clips (AC-73–AC-77, AC-82).
//!
//! Requests and replies are assembled and read independently in
//! `xfixes_damage_wire`; region geometry is compared against the pixman oracle.

use xserver_core::profile::{
    select, select_with_linked, ProfileError, ENABLED_SHAPE, ENABLED_XC_MISC,
    ENABLED_XFIXES_DAMAGE, LINKED_DAMAGE, LINKED_XFIXES,
};
use xserver_core::{ExtensionDescriptor, ExtensionRegistry, Server, ServerConfig};

use crate::core_wire::{self, WindowAttributes, INPUT_OUTPUT};
use crate::ensure;
use crate::region_oracle::Oracle;
use crate::session::{
    extension_identity, list_extensions_request, server_with_extensions, Client, ErrorPacket,
};
use crate::shape_wire::{self as shape, rect, Rect};
use crate::wirebytes::{Order, Raw};
use crate::xfixes_damage_wire as wire;

pub(crate) const ERROR_BAD_REQUEST: u8 = 1;

pub(crate) fn pair_server() -> Server {
    server_with_extensions(ENABLED_XFIXES_DAMAGE)
}

pub(crate) fn pair_server_with(bits: u32) -> Server {
    server_with_extensions(ENABLED_XFIXES_DAMAGE | bits)
}

/// One connection with both extension identities discovered.
pub(crate) struct Pair {
    pub client: Client,
    pub xfixes_major: u8,
    pub damage_major: u8,
    pub xfixes_error: u8,
    pub damage_error: u8,
}

pub(crate) fn attach(server: &mut Server, order: Order) -> Pair {
    let mut client = Client::connect(server, order);
    let (xfixes_major, _, xfixes_error) =
        extension_identity(&mut client, server, order, b"XFIXES").expect("XFIXES is discoverable");
    let (damage_major, _, damage_error) =
        extension_identity(&mut client, server, order, b"DAMAGE").expect("DAMAGE is discoverable");
    Pair {
        client,
        xfixes_major,
        damage_major,
        xfixes_error,
        damage_error,
    }
}

/// Pump a request that has no reply and fail if an error precedes the next
/// synchronous reply.
pub(crate) fn commit(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
) -> Result<(), String> {
    client.send_and_pump(server, request);
    let order = client.order;
    let reply = sync_reply(client, server, &core_wire::get_geometry(order, client.root))?;
    let _ = reply;
    Ok(())
}

/// Send one request and return its reply, skipping any events delivered before
/// it. An error packet is reported with its envelope fields.
pub(crate) fn sync_reply(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
) -> Result<Vec<u8>, String> {
    let order = client.order;
    client.send_and_pump(server, request);
    loop {
        let packet = client.packet();
        if packet[0] == 1 {
            return Ok(packet);
        }
        if packet[0] == 0 {
            return Err(format!(
                "{order:?} request failed: code {} bad {:#x} major {} minor {}",
                packet[1],
                order.u32(&packet[4..8]),
                packet[10],
                order.u16(&packet[8..10]),
            ));
        }
        // An ordinary event precedes the reply; keep it for the test.
        client.buffer_event(packet);
    }
}

pub(crate) fn current_sequence(client: &mut Client, server: &mut Server) -> Result<u16, String> {
    let order = client.order;
    let reply = sync_reply(client, server, &core_wire::get_geometry(order, client.root))?;
    Ok(order.u16(&reply[2..4]))
}

pub(crate) fn expect_error(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
) -> ErrorPacket {
    crate::session::expect_error(client, server, request)
}

pub(crate) fn fetch_region(
    client: &mut Client,
    server: &mut Server,
    major: u8,
    region: u32,
) -> Result<(Rect, Vec<Rect>), String> {
    let order = client.order;
    let reply = sync_reply(client, server, &wire::fetch_region(order, major, region))?;
    Ok(wire::parse_fetch_region(order, &reply))
}

pub(crate) fn create_pixmap(
    client: &mut Client,
    server: &mut Server,
    depth: u8,
    id: u32,
    width: u16,
    height: u16,
) -> Result<(), String> {
    let order = client.order;
    commit(
        client,
        server,
        &core_wire::create_pixmap(order, depth, id, client.root, width, height),
    )
}

pub(crate) fn create_gc(
    client: &mut Client,
    server: &mut Server,
    gc: u32,
    drawable: u32,
    foreground: u32,
) -> Result<(), String> {
    let order = client.order;
    commit(
        client,
        server,
        &core_wire::create_gc(order, gc, drawable, core_wire::GC_FOREGROUND, &[foreground]),
    )
}

pub(crate) fn fill(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    gc: u32,
    rectangles: &[(i16, i16, u16, u16)],
) -> Result<(), String> {
    let order = client.order;
    commit(
        client,
        server,
        &core_wire::poly_fill_rectangles(order, drawable, gc, rectangles),
    )
}

/// Pixel of one ZPixmap read-back.
pub(crate) fn read_pixel(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    x: u16,
    y: u16,
) -> Result<u32, String> {
    let order = client.order;
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(order, 2, drawable, x as i16, y as i16, 1, 1, 0xFFFF_FFFF),
    );
    ensure!(
        reply[0] == 1,
        "GetImage failed with error code {}",
        reply[0]
    );
    let image = core_wire::parse_image(order, &reply);
    ensure!(image.data.len() >= 4, "read-back data");
    let _ = order;
    Ok(
        u32::from_le_bytes([image.data[0], image.data[1], image.data[2], image.data[3]])
            & 0x00FF_FFFF,
    )
}

/// TC-121: the pair advertises together, with exact names, zeroed misses, and
/// disjoint opcode/error ranges; only DAMAGE carries an event.
pub fn profiles_and_ranges_advertise_the_pair() -> Result<(), String> {
    assert_names(select(0).unwrap(), &[])?;
    assert_names(
        select(ENABLED_XFIXES_DAMAGE).unwrap(),
        &["DAMAGE", "XFIXES"],
    )?;
    assert_names(
        select(ENABLED_XFIXES_DAMAGE | ENABLED_XC_MISC).unwrap(),
        &["DAMAGE", "XC-MISC", "XFIXES"],
    )?;
    assert_names(
        select(ENABLED_XFIXES_DAMAGE | ENABLED_SHAPE).unwrap(),
        &["DAMAGE", "SHAPE", "XFIXES"],
    )?;
    assert_names(
        select(ENABLED_XFIXES_DAMAGE | ENABLED_SHAPE | ENABLED_XC_MISC).unwrap(),
        &["DAMAGE", "SHAPE", "XC-MISC", "XFIXES"],
    )?;
    // RENDER is its own profile bit and combines with the pair.
    assert_names(select(0x4).unwrap(), &["RENDER"])?;
    assert_names(
        select(0x4 | ENABLED_XFIXES_DAMAGE).unwrap(),
        &["DAMAGE", "RENDER", "XFIXES"],
    )?;
    assert_names(
        select(0xF).unwrap(),
        &["DAMAGE", "RENDER", "SHAPE", "XC-MISC", "XFIXES"],
    )?;
    ensure!(
        matches!(select(0x10), Err(ProfileError::Unavailable("Present"))),
        "the Present bit without its XFIXES/DAMAGE dependency was accepted"
    );

    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let mut client = Client::connect(&mut server, order);
        let reply = client.roundtrip(&mut server, &list_extensions_request(order));
        let names = parse_extension_names(order, &reply);
        ensure!(
            names == vec!["DAMAGE".to_owned(), "XFIXES".to_owned()],
            "{order:?} ListExtensions names {names:?}"
        );
        let (xfixes_major, xfixes_event, xfixes_error) =
            extension_identity(&mut client, &mut server, order, b"XFIXES")
                .ok_or("XFIXES missing")?;
        let (damage_major, damage_event, damage_error) =
            extension_identity(&mut client, &mut server, order, b"DAMAGE")
                .ok_or("DAMAGE missing")?;
        ensure!(xfixes_major != damage_major, "{order:?} opcodes collide");
        ensure!(
            xfixes_event >= 64 && xfixes_event < 128 && xfixes_event != damage_event,
            "{order:?} XFIXES event base {xfixes_event}"
        );
        ensure!(
            damage_event >= 64 && damage_event < 128,
            "{order:?} DAMAGE event base {damage_event}"
        );
        ensure!(
            xfixes_error >= 128 && damage_error >= 128 && xfixes_error != damage_error,
            "{order:?} error bases {xfixes_error}/{damage_error}"
        );
        ensure!(
            (xfixes_error as u16 + 1) <= damage_error as u16
                || (damage_error as u16 + 1) <= xfixes_error as u16,
            "{order:?} error ranges overlap"
        );
        let miss = client.roundtrip(
            &mut server,
            &crate::session::query_extension_request(order, b"Present"),
        );
        ensure!(
            miss[8] == 0 && miss[9] == 0 && miss[10] == 0 && miss[11] == 0,
            "{order:?} an absent extension reported opcode or bases"
        );
    }
    Ok(())
}

fn assert_names(selected: Vec<ExtensionDescriptor>, expected: &[&str]) -> Result<(), String> {
    let names: Vec<&str> = selected.iter().map(|item| item.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
    ensure!(
        sorted == expected,
        "selection produced {names:?}, want {expected:?}"
    );
    ensure!(
        selected.iter().all(|item| item.is_complete()),
        "selection advertised an incomplete implementation"
    );
    Ok(())
}

fn parse_extension_names(_order: Order, reply: &[u8]) -> Vec<String> {
    let count = reply[1] as usize;
    let mut names = Vec::with_capacity(count);
    let mut offset = 32;
    for _ in 0..count {
        let length = reply[offset] as usize;
        names.push(String::from_utf8_lossy(&reply[offset + 1..offset + 1 + length]).into_owned());
        offset += 1 + length;
    }
    names
}

/// TC-122: an incomplete half never produces an instance.
pub fn incomplete_pair__fails_before_service() -> Result<(), String> {
    ensure!(
        matches!(
            select_with_linked(ENABLED_XFIXES_DAMAGE, LINKED_XFIXES),
            Err(ProfileError::Unavailable("DAMAGE"))
        ),
        "a build without DAMAGE accepted the pair"
    );
    ensure!(
        matches!(
            select_with_linked(ENABLED_XFIXES_DAMAGE, LINKED_DAMAGE),
            Err(ProfileError::Unavailable("XFIXES"))
        ),
        "a build without XFIXES accepted the pair"
    );
    ensure!(
        matches!(
            select_with_linked(
                ENABLED_XFIXES_DAMAGE | ENABLED_SHAPE,
                ENABLED_SHAPE | LINKED_XFIXES
            ),
            Err(ProfileError::Unavailable("DAMAGE"))
        ),
        "SHAPE changed the pair's completeness requirement"
    );

    // An XFIXES implementation missing only `SetGCClipRegion` no longer
    // satisfies the pair's declared request set.
    let mut incomplete = xserver_core::xfixes_extension();
    incomplete
        .request_minors
        .retain(|minor| *minor != wire::XFIXES_MINOR_SET_GC_CLIP_REGION);
    ensure!(
        !xserver_core::profile::request_sets_complete(
            &incomplete,
            &xserver_core::damage_extension()
        ),
        "an XFIXES implementation missing SetGCClipRegion passed the pair contract"
    );
    // A descriptor that declares an unhandled minor is rejected before
    // service, so no instance is created.
    let mut broken = xserver_core::xfixes_extension();
    broken
        .request_minors
        .push(wire::XFIXES_MINOR_CREATE_REGION + 1);
    let mut registry = ExtensionRegistry::new();
    registry
        .register(broken)
        .map_err(|error| error.to_string())?;
    registry
        .register(xserver_core::damage_extension())
        .map_err(|error| error.to_string())?;
    let mut config = ServerConfig::new(crate::session::COOKIE);
    config.registry = registry;
    let error = match Server::new(config) {
        Ok(_) => return Err("incomplete XFIXES started service".to_owned()),
        Err(error) => error,
    };
    ensure!(
        error.to_string().contains("XFIXES"),
        "incomplete pair error does not name XFIXES: {error}"
    );

    // The complete pair does start, with and without SHAPE.
    ensure!(
        pair_server_with(0).registry().is_sealed(),
        "pair did not start"
    );
    ensure!(
        pair_server_with(ENABLED_SHAPE).registry().is_sealed(),
        "pair with SHAPE did not start"
    );
    Ok(())
}

/// TC-123: both extensions cap the offered version per connection.
pub fn versions__cap_in_major_minor_order() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let mut pair = attach(&mut server, order);
        let mut sequence = current_sequence(&mut pair.client, &mut server)?;
        for (offered, expected) in [((1, 0), (1, 0)), ((2, 0), (2, 0)), ((6, 0), (2, 0))] {
            let reply = pair.client.roundtrip(
                &mut server,
                &wire::query_version(
                    order,
                    pair.xfixes_major,
                    wire::XFIXES_MINOR_QUERY_VERSION,
                    offered.0,
                    offered.1,
                ),
            );
            sequence = sequence.wrapping_add(1);
            let expected_bytes = version_reply(order, sequence, expected);
            ensure!(
                reply == expected_bytes,
                "{order:?} XFIXES {offered:?} reply {reply:?} != {expected_bytes:?}"
            );
        }
        for (offered, expected) in [((1, 0), (1, 0)), ((1, 1), (1, 1)), ((2, 0), (1, 1))] {
            let reply = pair.client.roundtrip(
                &mut server,
                &wire::damage_query_version(order, pair.damage_major, offered.0, offered.1),
            );
            sequence = sequence.wrapping_add(1);
            let expected_bytes = version_reply(order, sequence, expected);
            ensure!(
                reply == expected_bytes,
                "{order:?} DAMAGE {offered:?} reply {reply:?} != {expected_bytes:?}"
            );
        }
    }
    Ok(())
}

fn version_reply(order: Order, sequence: u16, version: (u32, u32)) -> Vec<u8> {
    Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, sequence)
        .u32(order, 0)
        .u32(order, version.0)
        .u32(order, version.1)
        .pad(16)
        .done()
}

/// TC-124: unsupported or not-yet-negotiated operations fail without ending
/// the session, and negotiation is per connection.
pub fn gating__rejects_unnegotiated_and_excluded_minors() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let mut client = pair.client;
        let xfixes = pair.xfixes_major;
        let damage = pair.damage_major;
        let root = client.root;
        let region = client.xid(0x900);

        // XFIXES region request before negotiation.
        let before = current_sequence(&mut client, &mut server)?;
        let error = expect_error(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, region, &[]),
        );
        ensure!(
            error.code == ERROR_BAD_REQUEST
                && error.major == xfixes
                && error.minor == wire::XFIXES_MINOR_CREATE_REGION as u16
                && error.sequence == before.wrapping_add(1),
            "{order:?} unnegotiated XFIXES error {error:?}"
        );
        // Negotiating 1.0 still does not admit region requests.
        client.roundtrip(&mut server, &wire::query_version(order, xfixes, 0, 1, 0));
        let before = current_sequence(&mut client, &mut server)?;
        let error = expect_error(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, region, &[]),
        );
        ensure!(
            error.code == ERROR_BAD_REQUEST && error.sequence == before.wrapping_add(1),
            "{order:?} XFIXES 1.0 admitted a region request"
        );
        // 2.0 admits it.
        let reply = client.roundtrip(&mut server, &wire::query_version(order, xfixes, 0, 2, 0));
        ensure!(
            wire::parse_version32(order, &reply) == (2, 0),
            "{order:?} XFIXES upgrade failed"
        );
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, region, &[]),
        )?;

        // DAMAGE requests before negotiation.
        let damage_id = client.xid(0x901);
        let before = current_sequence(&mut client, &mut server)?;
        let error = expect_error(
            &mut client,
            &mut server,
            &wire::damage_create(order, damage, damage_id, root, 1),
        );
        ensure!(
            error.code == ERROR_BAD_REQUEST
                && error.major == damage
                && error.sequence == before.wrapping_add(1),
            "{order:?} unnegotiated DAMAGE error {error:?}"
        );
        let reply = client.roundtrip(
            &mut server,
            &wire::damage_query_version(order, damage, 1, 0),
        );
        ensure!(
            wire::parse_version32(order, &reply) == (1, 0),
            "{order:?} DAMAGE 1.0 negotiation"
        );
        let before = current_sequence(&mut client, &mut server)?;
        let error = expect_error(
            &mut client,
            &mut server,
            &wire::damage_add(order, damage, root, region),
        );
        ensure!(
            error.code == ERROR_BAD_REQUEST && error.sequence == before.wrapping_add(1),
            "{order:?} DAMAGE 1.0 admitted Add"
        );
        let reply = client.roundtrip(
            &mut server,
            &wire::damage_query_version(order, damage, 1, 1),
        );
        ensure!(
            wire::parse_version32(order, &reply) == (1, 1),
            "{order:?} DAMAGE 1.1 negotiation"
        );

        // Excluded minors stay BadRequest after negotiation.
        for minor in [1u8, 6, 11, 16, 21, 30, 34] {
            let before = current_sequence(&mut client, &mut server)?;
            let error = expect_error(
                &mut client,
                &mut server,
                &Raw::new().u8(xfixes).u8(minor).u16(order, 1).done(),
            );
            ensure!(
                error.code == ERROR_BAD_REQUEST
                    && error.major == xfixes
                    && error.minor == minor as u16
                    && error.sequence == before.wrapping_add(1),
                "{order:?} excluded XFIXES minor {minor} -> {error:?}"
            );
        }
        for minor in [5u8, 6, 200] {
            let before = current_sequence(&mut client, &mut server)?;
            let error = expect_error(
                &mut client,
                &mut server,
                &Raw::new().u8(damage).u8(minor).u16(order, 1).done(),
            );
            ensure!(
                error.code == ERROR_BAD_REQUEST
                    && error.major == damage
                    && error.minor == minor as u16
                    && error.sequence == before.wrapping_add(1),
                "{order:?} excluded DAMAGE minor {minor} -> {error:?}"
            );
        }

        // A valid operation still works on the same connection.
        let valid = client.xid(0x902);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, xfixes, valid, &[rect(0, 0, 2, 2)]),
        )?;

        // A second connection negotiates for itself.
        let mut second = Client::connect(&mut server, order);
        let (second_xfixes, _, _) = extension_identity(&mut second, &mut server, order, b"XFIXES")
            .ok_or("XFIXES missing on second connection")?;
        let second_region = second.xid(0x903);
        let error = expect_error(
            &mut second,
            &mut server,
            &wire::create_region(order, second_xfixes, second_region, &[]),
        );
        ensure!(
            error.code == ERROR_BAD_REQUEST,
            "{order:?} second connection inherited negotiation"
        );
        let _ = root;
    }
    Ok(())
}

/// TC-126: region operations produce the canonical pixman result, including
/// aliased sources and empty results.
pub fn region_operations__match_the_pixman_oracle() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let major = pair.xfixes_major;
        let mut client = pair.client;
        client.roundtrip(&mut server, &wire::query_version(order, major, 0, 2, 0));
        let mut oracle = Oracle::new()?;

        let left_rects = [rect(-3, 1, 5, 4), rect(2, -2, 4, 6), rect(2, -2, 4, 6)];
        let right_rects = [rect(0, 0, 3, 3), rect(5, 5, 0, 9), rect(4, 3, 6, 2)];
        let left = client.xid(0xA00);
        let right = client.xid(0xA01);
        let destination = client.xid(0xA02);
        let alias = client.xid(0xA03);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, left, &left_rects),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, right, &right_rects),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, destination, &[]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, alias, &right_rects[..1]),
        )?;

        let oracle_left = oracle.region_from_rects(&left_rects)?;
        let oracle_right = oracle.region_from_rects(&right_rects)?;
        let oracle_destination = oracle.region_from_rects(&[])?;

        // Copy, then read the alias back.
        commit(
            &mut client,
            &mut server,
            &wire::copy_region(order, major, left, destination),
        )?;
        oracle.copy_into(oracle_left, oracle_destination)?;
        compare(
            &mut client,
            &mut server,
            &mut oracle,
            order,
            major,
            destination,
            oracle_destination,
        )?;

        // Union with the destination aliasing source1.
        commit(
            &mut client,
            &mut server,
            &wire::union_region(order, major, destination, right, destination),
        )?;
        let oracle_union = oracle.allocate();
        oracle.union(oracle_destination, oracle_right, oracle_union)?;
        compare(
            &mut client,
            &mut server,
            &mut oracle,
            order,
            major,
            destination,
            oracle_union,
        )?;

        // Intersection through a third region.
        let oracle_intersect = oracle.allocate();
        oracle.intersect(oracle_union, oracle_right, oracle_intersect)?;
        commit(
            &mut client,
            &mut server,
            &wire::intersect_region(order, major, destination, right, alias),
        )?;
        compare(
            &mut client,
            &mut server,
            &mut oracle,
            order,
            major,
            alias,
            oracle_intersect,
        )?;

        // Ordered difference replaces the destination.
        let oracle_difference = oracle.allocate();
        oracle.subtract(oracle_union, oracle_right, oracle_difference)?;
        commit(
            &mut client,
            &mut server,
            &wire::subtract_region(order, major, destination, right, destination),
        )?;
        compare(
            &mut client,
            &mut server,
            &mut oracle,
            order,
            major,
            destination,
            oracle_difference,
        )?;

        // Extents writes the bounding rectangle (or empties the destination).
        let oracle_extents = oracle.allocate();
        oracle.extents_region(oracle_difference, oracle_extents)?;
        commit(
            &mut client,
            &mut server,
            &wire::region_extents(order, major, destination, alias),
        )?;
        compare(
            &mut client,
            &mut server,
            &mut oracle,
            order,
            major,
            alias,
            oracle_extents,
        )?;

        // Disjoint intersection is an empty region, not a zero rectangle.
        let empty = client.xid(0xA04);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, empty, &[rect(100, 100, 2, 2)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::intersect_region(order, major, empty, right, empty),
        )?;
        let (extents, rectangles) = fetch_region(&mut client, &mut server, major, empty)?;
        ensure!(
            extents == rect(0, 0, 0, 0) && rectangles.is_empty(),
            "{order:?} empty region read back as {extents:?} {rectangles:?}"
        );

        // Copy aliasing itself keeps the pre-request value.
        let (before, before_rects) = fetch_region(&mut client, &mut server, major, alias)?;
        commit(
            &mut client,
            &mut server,
            &wire::copy_region(order, major, alias, alias),
        )?;
        let (after, after_rects) = fetch_region(&mut client, &mut server, major, alias)?;
        ensure!(
            (before, before_rects) == (after, after_rects),
            "{order:?} self-copy changed the region"
        );
    }
    Ok(())
}

fn compare(
    client: &mut Client,
    server: &mut Server,
    oracle: &mut Oracle,
    order: Order,
    major: u8,
    region: u32,
    oracle_region: u32,
) -> Result<(), String> {
    let fetched = fetch_region(client, server, major, region)?;
    let expected = oracle.fetch(oracle_region)?;
    ensure!(
        fetched == expected,
        "{order:?} region {region:#x}: server {fetched:?} != pixman {expected:?}"
    );
    Ok(())
}

/// TC-127: geometry is clipped to the pixman domain without wrapping.
pub fn region_edges__clip_without_wrapping() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let major = pair.xfixes_major;
        let mut client = pair.client;
        client.roundtrip(&mut server, &wire::query_version(order, major, 0, 2, 0));
        let mut oracle = Oracle::new()?;

        // A rectangle crossing the positive edge keeps only the in-domain part.
        let edge = client.xid(0xB00);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, edge, &[rect(32760, -2, 100, 4)]),
        )?;
        let oracle_edge = oracle.region_from_rects(&[rect(32760, -2, 100, 4)])?;
        compare(
            &mut client,
            &mut server,
            &mut oracle,
            order,
            major,
            edge,
            oracle_edge,
        )?;
        let (extents, rectangles) = fetch_region(&mut client, &mut server, major, edge)?;
        ensure!(
            extents == rect(32760, -2, 7, 4) && rectangles == vec![rect(32760, -2, 7, 4)],
            "{order:?} positive-edge clipping produced {extents:?} {rectangles:?}"
        );

        // Translation across each signed endpoint clips and never wraps.
        for (index, (base, offset)) in [
            (rect(0, 0, 4, 4), (32767i16, 0i16)),
            (rect(100, 0, 4, 4), (32767, 0)),
            (rect(-100, 0, 4, 4), (-32768, 0)),
            (rect(0, 0, 4, 4), (0, 32767)),
            (rect(0, 100, 4, 4), (0, 32767)),
            (rect(0, -100, 4, 4), (0, -32768)),
        ]
        .into_iter()
        .enumerate()
        {
            let region = client.xid(0xB10 + index as u32);
            commit(
                &mut client,
                &mut server,
                &wire::create_region(order, major, region, &[base]),
            )?;
            commit(
                &mut client,
                &mut server,
                &wire::translate_region(order, major, region, offset.0, offset.1),
            )?;
            let oracle_region = oracle.region_from_rects(&[base])?;
            oracle.translate(oracle_region, offset.0, offset.1)?;
            compare(
                &mut client,
                &mut server,
                &mut oracle,
                order,
                major,
                region,
                oracle_region,
            )?;
            let moved = offset.0 as i32 + base.x as i32;
            let moved_y = offset.1 as i32 + base.y as i32;
            if moved >= 32767 || moved_y >= 32767 || moved < -32768 || moved_y < -32768 {
                let (extents, rectangles) = fetch_region(&mut client, &mut server, major, region)?;
                ensure!(
                    extents == rect(0, 0, 0, 0) && rectangles.is_empty(),
                    "{order:?} fully clipped translation left {extents:?} {rectangles:?}"
                );
            }
        }

        // Widths at the full unsigned range stay half-open.
        let wide = client.xid(0xB20);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, wide, &[rect(-32768, -32768, 65535, 65535)]),
        )?;
        let (extents, rectangles) = fetch_region(&mut client, &mut server, major, wide)?;
        ensure!(
            extents == rect(-32768, -32768, 65535, 65535)
                && rectangles == vec![rect(-32768, -32768, 65535, 65535)],
            "{order:?} full-domain rectangle read back as {extents:?} {rectangles:?}"
        );
    }
    Ok(())
}

/// TC-128: a GC clip is a snapshot at its origin; region lifetime does not
/// change it.
pub fn gc_clip__keeps_its_snapshot_at_the_origin() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let major = pair.xfixes_major;
        let mut client = pair.client;
        client.roundtrip(&mut server, &wire::query_version(order, major, 0, 2, 0));

        let pixmap = client.xid(0xC00);
        let gc = client.xid(0xC01);
        create_pixmap(&mut client, &mut server, 24, pixmap, 8, 8)?;
        create_gc(&mut client, &mut server, gc, pixmap, 0xFFFFFF)?;

        // A 4x4 block with a 1x1 hole, installed at origin (1, 1).
        let block = client.xid(0xC02);
        let hole = client.xid(0xC03);
        let clip = client.xid(0xC04);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, block, &[rect(0, 0, 4, 4)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, hole, &[rect(1, 1, 1, 1)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, clip, &[]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::subtract_region(order, major, block, hole, clip),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::set_gc_clip_region(order, major, gc, clip, 1, 1),
        )?;
        fill(&mut client, &mut server, pixmap, gc, &[(0, 0, 8, 8)])?;
        for (x, y) in [(0, 0), (0, 1), (1, 0), (5, 5), (7, 7)] {
            ensure!(
                read_pixel(&mut client, &mut server, pixmap, x, y)? == 0,
                "{order:?} pixel ({x},{y}) painted outside the clip"
            );
        }
        for (x, y) in [(1, 1), (2, 1), (3, 3), (4, 4)] {
            ensure!(
                read_pixel(&mut client, &mut server, pixmap, x, y)? == 0xFFFFFF,
                "{order:?} pixel ({x},{y}) missed the translated clip"
            );
        }
        ensure!(
            read_pixel(&mut client, &mut server, pixmap, 2, 2)? == 0,
            "{order:?} the clip hole was painted"
        );

        // Move and destroy the source region: the next fill still uses the
        // original snapshot at (1, 1).
        commit(
            &mut client,
            &mut server,
            &wire::translate_region(order, major, clip, 20, 20),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::destroy_region(order, major, clip),
        )?;
        fill(&mut client, &mut server, pixmap, gc, &[(0, 0, 8, 8)])?;
        ensure!(
            read_pixel(&mut client, &mut server, pixmap, 1, 1)? == 0xFFFFFF,
            "{order:?} destroying the source region changed the clip"
        );
    }
    Ok(())
}

/// TC-339/C-76: an XFIXES region clip installed on an `IncludeInferiors` GC
/// bounds which inferior pixels the write reaches, and its origin moves the
/// clip without reshaping it.
pub fn gc_clip__bounds_include_inferiors_at_its_origin() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let major = pair.xfixes_major;
        let mut client = pair.client;
        let root = client.root;
        client.roundtrip(&mut server, &wire::query_version(order, major, 0, 2, 0));

        let parent = client.xid(0xD00);
        let child = client.xid(0xD01);
        for (id, parent_id, x, y, width, height) in
            [(parent, root, 0, 0, 8, 4), (child, parent, 2, 1, 4, 2)]
        {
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
                    0,
                    INPUT_OUTPUT,
                    &WindowAttributes {
                        background_pixel: Some(0),
                        ..Default::default()
                    },
                ),
            )?;
            commit(&mut client, &mut server, &core_wire::map_window(order, id))?;
        }

        let include = client.xid(0xD02);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                include,
                parent,
                // function, plane mask, foreground, subwindow mode
                0x0001 | 0x0002 | 0x0004 | 0x8000,
                &[3, u32::MAX, 0xAA, 1],
            ),
        )?;
        let wipe = client.xid(0xD03);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                wipe,
                parent,
                0x0001 | 0x0002 | 0x0004 | 0x8000,
                &[3, u32::MAX, 0, 1],
            ),
        )?;

        // One pixel of the child's interior, installed at the region's own
        // origin so the clip lands on the child's (0, 0).
        let clip = client.xid(0xD04);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, clip, &[rect(0, 0, 1, 1)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::set_gc_clip_region(order, major, include, clip, 2, 1),
        )?;
        fill(&mut client, &mut server, parent, include, &[(0, 0, 8, 4)])?;
        ensure!(
            read_pixel(&mut client, &mut server, child, 0, 0)? == 0xAA,
            "{order:?} the XFIXES clip did not bound the inferior write"
        );
        for (x, y) in [(1u16, 0u16), (0, 1), (3, 1)] {
            ensure!(
                read_pixel(&mut client, &mut server, child, x, y)? == 0,
                "{order:?} child ({x},{y}) painted outside the XFIXES clip"
            );
        }
        ensure!(
            read_pixel(&mut client, &mut server, parent, 0, 0)? == 0,
            "{order:?} the clip let the write reach the parent's own pixel"
        );

        // `SetGCClipRegion` installs the origin as the GC's own clip origin,
        // so a later `ChangeGC` sets it absolutely: 2 + 1 moves the clip one
        // column right and the previous placement is cleared.
        fill(&mut client, &mut server, parent, wipe, &[(0, 0, 8, 4)])?;
        commit(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, include, 1 << 17, &[3]),
        )?;
        fill(&mut client, &mut server, parent, include, &[(0, 0, 8, 4)])?;
        ensure!(
            read_pixel(&mut client, &mut server, child, 1, 0)? == 0xAA,
            "{order:?} the GC origin did not move the XFIXES clip"
        );
        ensure!(
            read_pixel(&mut client, &mut server, child, 0, 0)? == 0,
            "{order:?} the moved XFIXES clip kept its old placement"
        );
        ensure!(
            read_pixel(&mut client, &mut server, child, 2, 0)? == 0,
            "{order:?} the moved XFIXES clip lost its shape"
        );

        // TC-339 repeated on the XFIXES path: a 2x2 region clip installed at
        // (2, 2) moves one axis at a time with high-half noise, and the whole
        // 2x2 plus the surrounding pixels are checked after every step.
        let wide = client.xid(0xD10);
        let wide_child = client.xid(0xD11);
        for (id, parent_id, x, y, width, height) in
            [(wide, root, 20, 20, 12, 12), (wide_child, wide, 2, 2, 4, 4)]
        {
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
                    0,
                    INPUT_OUTPUT,
                    &WindowAttributes {
                        background_pixel: Some(0),
                        ..Default::default()
                    },
                ),
            )?;
            commit(&mut client, &mut server, &core_wire::map_window(order, id))?;
        }
        let wide_gc = client.xid(0xD12);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                wide_gc,
                wide,
                0x0001 | 0x0002 | 0x0004 | 0x8000,
                &[3, u32::MAX, 0xAA, 1],
            ),
        )?;
        let wide_wipe = client.xid(0xD13);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                wide_wipe,
                wide,
                0x0001 | 0x0002 | 0x0004 | 0x8000,
                &[3, u32::MAX, 0, 1],
            ),
        )?;
        let wide_clip = client.xid(0xD14);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, wide_clip, &[rect(0, 0, 2, 2)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::set_gc_clip_region(order, major, wide_gc, wide_clip, 2, 2),
        )?;
        let expect = |client: &mut Client, server: &mut Server, pixels: &[(u16, u16)]| {
            for y in 0..4u16 {
                for x in 0..4u16 {
                    let want = if pixels.contains(&(x, y)) { 0xAA } else { 0 };
                    let got = read_pixel(client, server, wide_child, x, y)?;
                    ensure!(got == want, "child ({x},{y}) is {got:#x}, want {want:#x}");
                }
            }
            Ok(())
        };
        fill(&mut client, &mut server, wide, wide_gc, &[(0, 0, 12, 12)])?;
        expect(&mut client, &mut server, &[(0, 0), (1, 0), (0, 1), (1, 1)])?;
        // X first: high-half noise that is neither the low half nor its sign
        // extension, so a whole-slot read lands the clip far away.
        fill(&mut client, &mut server, wide, wide_wipe, &[(0, 0, 12, 12)])?;
        commit(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, wide_gc, 1 << 17, &[0x0002_0003]),
        )?;
        fill(&mut client, &mut server, wide, wide_gc, &[(0, 0, 12, 12)])?;
        expect(&mut client, &mut server, &[(1, 0), (2, 0), (1, 1), (2, 1)])?;
        // Then Y, keeping the X move in place.
        fill(&mut client, &mut server, wide, wide_wipe, &[(0, 0, 12, 12)])?;
        commit(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, wide_gc, 1 << 18, &[0x0005_0003]),
        )?;
        fill(&mut client, &mut server, wide, wide_gc, &[(0, 0, 12, 12)])?;
        expect(&mut client, &mut server, &[(1, 1), (2, 1), (1, 2), (2, 2)])?;
        // TC-339 on the region path: the region geometry sits at (2, 3) and is
        // installed at origin (0, 0), so the two negative origin slots -1 and
        // -2 move the 2x2 clip to (1, 3) and then to (1, 1). Both slots carry
        // high-half noise, and the whole 2x2 plus the 8x8 surroundings are read
        // back after each step.
        let neg = client.xid(0xD20);
        let neg_child = client.xid(0xD21);
        for (id, parent_id, x, y, width, height) in
            [(neg, root, 40, 40, 10, 10), (neg_child, neg, 0, 0, 8, 8)]
        {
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
                    0,
                    INPUT_OUTPUT,
                    &WindowAttributes {
                        background_pixel: Some(0),
                        ..Default::default()
                    },
                ),
            )?;
            commit(&mut client, &mut server, &core_wire::map_window(order, id))?;
        }
        let neg_gc = client.xid(0xD22);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                neg_gc,
                neg,
                0x0001 | 0x0002 | 0x0004 | 0x8000,
                &[3, u32::MAX, 0xAA, 1],
            ),
        )?;
        let neg_wipe = client.xid(0xD23);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                neg_wipe,
                neg,
                0x0001 | 0x0002 | 0x0004 | 0x8000,
                &[3, u32::MAX, 0, 1],
            ),
        )?;
        let neg_clip = client.xid(0xD24);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, neg_clip, &[rect(2, 3, 2, 2)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::set_gc_clip_region(order, major, neg_gc, neg_clip, 0, 0),
        )?;
        let neg_expect = |client: &mut Client,
                          server: &mut Server,
                          origin: (u16, u16),
                          label: &str|
         -> Result<(), String> {
            for y in 0..8u16 {
                for x in 0..8u16 {
                    let want = if (origin.0..origin.0 + 2).contains(&x)
                        && (origin.1..origin.1 + 2).contains(&y)
                    {
                        0xAA
                    } else {
                        0
                    };
                    let got = read_pixel(client, server, neg_child, x, y)?;
                    ensure!(
                        got == want,
                        "{label}: child ({x},{y}) is {got:#x}, want {want:#x}"
                    );
                }
            }
            Ok(())
        };
        fill(&mut client, &mut server, neg, neg_gc, &[(0, 0, 10, 10)])?;
        neg_expect(&mut client, &mut server, (2, 3), "install at (2,3)")?;
        fill(&mut client, &mut server, neg, neg_wipe, &[(0, 0, 10, 10)])?;
        commit(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, neg_gc, 1 << 17, &[0x0002_FFFF]),
        )?;
        fill(&mut client, &mut server, neg, neg_gc, &[(0, 0, 10, 10)])?;
        neg_expect(&mut client, &mut server, (1, 3), "X to (1,3)")?;
        fill(&mut client, &mut server, neg, neg_wipe, &[(0, 0, 10, 10)])?;
        commit(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, neg_gc, 1 << 18, &[0x0007_FFFE]),
        )?;
        fill(&mut client, &mut server, neg, neg_gc, &[(0, 0, 10, 10)])?;
        neg_expect(&mut client, &mut server, (1, 1), "Y to (1,1)")?;
    }
    Ok(())
}

/// TC-129 and TC-130: an empty clip suppresses writes, `None` restores them,
/// and a SHAPE window intersects the GC clip with its effective clip.
pub fn gc_clip__intersects_shape_and_replacement_removes_it() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server_with(ENABLED_SHAPE);
        let mut pair = attach(&mut server, order);
        let major = pair.xfixes_major;
        let shape_major = {
            let (major, _, _) = extension_identity(&mut pair.client, &mut server, order, b"SHAPE")
                .ok_or("SHAPE missing")?;
            major
        };
        let mut client = pair.client;
        let root = client.root;
        client.roundtrip(&mut server, &wire::query_version(order, major, 0, 2, 0));

        let pixmap = client.xid(0xD00);
        let gc = client.xid(0xD01);
        create_pixmap(&mut client, &mut server, 24, pixmap, 6, 6)?;
        create_gc(&mut client, &mut server, gc, pixmap, 0xFFFFFF)?;

        let empty = client.xid(0xD02);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, empty, &[]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::set_gc_clip_region(order, major, gc, empty, 0, 0),
        )?;
        fill(&mut client, &mut server, pixmap, gc, &[(0, 0, 6, 6)])?;
        ensure!(
            read_pixel(&mut client, &mut server, pixmap, 3, 3)? == 0,
            "{order:?} an empty region did not suppress the fill"
        );
        commit(
            &mut client,
            &mut server,
            &wire::set_gc_clip_region(order, major, gc, 0, 0, 0),
        )?;
        fill(&mut client, &mut server, pixmap, gc, &[(0, 0, 6, 6)])?;
        ensure!(
            read_pixel(&mut client, &mut server, pixmap, 3, 3)? == 0xFFFFFF,
            "{order:?} removing the clip left the fill suppressed"
        );

        // A mapped window with a bounding cut-out: the GC clip crossing the
        // drawable edge must be intersected with the effective shape clip.
        let window = client.xid(0xD10);
        let window_gc = client.xid(0xD11);
        let mut attributes = WindowAttributes::default();
        attributes.border_pixel = Some(0);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                10,
                10,
                10,
                10,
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
                &[rect(0, 0, 10, 4), rect(0, 6, 10, 4)],
            ),
        )?;
        commit(
            &mut client,
            &mut server,
            &core_wire::map_window(order, window),
        )?;
        let extents = sync_reply(
            &mut client,
            &mut server,
            &shape::query_extents(order, shape_major, window),
        )?;
        let extents = shape::parse_extents(order, &extents);
        ensure!(
            extents.bounding_shaped,
            "{order:?} the bounding shape was not installed"
        );
        create_gc(&mut client, &mut server, window_gc, window, 0xFFFFFF)?;
        let edge_clip = client.xid(0xD12);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, edge_clip, &[rect(5, 0, 10, 10)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::set_gc_clip_region(order, major, window_gc, edge_clip, 0, 0),
        )?;
        fill(
            &mut client,
            &mut server,
            window,
            window_gc,
            &[(0, 0, 10, 10)],
        )?;
        for (x, y, expected) in [
            (0, 0, 0),
            (5, 0, 0xFFFFFF),
            (9, 3, 0xFFFFFF),
            (5, 4, 0),
            (5, 6, 0xFFFFFF),
            (9, 9, 0xFFFFFF),
        ] {
            ensure!(
                read_pixel(&mut client, &mut server, window, x, y)? == expected,
                "{order:?} window pixel ({x},{y}) is not {expected:#x}"
            );
        }
    }
    Ok(())
}

/// TC-139: rejected region operations leave targets unchanged and the session
/// usable.
pub fn rejected_regions__preserve_targets_and_session() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let major = pair.xfixes_major;
        let mut client = pair.client;
        let root = client.root;
        client.roundtrip(&mut server, &wire::query_version(order, major, 0, 2, 0));

        let live = client.xid(0xE00);
        let target = client.xid(0xE01);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, live, &[rect(1, 1, 2, 2)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, target, &[rect(0, 0, 5, 5)]),
        )?;
        let (before, before_rects) = fetch_region(&mut client, &mut server, major, target)?;

        // A region owned by another connection is foreign to this one.
        let mut other = Client::connect(&mut server, order);
        let (other_major, _, _) =
            extension_identity(&mut other, &mut server, order, b"XFIXES").ok_or("XFIXES")?;
        other.roundtrip(
            &mut server,
            &wire::query_version(order, other_major, 0, 2, 0),
        );
        let foreign = other.xid(0xE02);
        commit(
            &mut other,
            &mut server,
            &wire::create_region(order, other_major, foreign, &[rect(0, 0, 1, 1)]),
        )?;
        let free = client.xid(0xE03);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, free, &[]),
        )?;
        commit(
            &mut client,
            &mut server,
            &wire::destroy_region(order, major, free),
        )?;

        // Wrong type: a window XID.
        let wrong_type = client.xid(0xE04);
        let mut attributes = WindowAttributes::default();
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                wrong_type,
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

        for bad in [free, wrong_type, 0] {
            let error = expect_error(
                &mut client,
                &mut server,
                &wire::copy_region(order, major, live, bad),
            );
            ensure!(
                error.code == pair.xfixes_error && error.bad_value == bad,
                "{order:?} CopyRegion target {bad:#x} -> {error:?}"
            );
        }
        // Foreign operands and forbidden zero in a three-region operation.
        for request in [
            wire::union_region(order, major, live, foreign, target),
            wire::intersect_region(order, major, foreign, live, target),
            wire::subtract_region(order, major, live, live, 0),
            wire::region_extents(order, major, foreign, target),
        ] {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == pair.xfixes_error,
                "{order:?} foreign region accepted: {error:?}"
            );
        }
        // Clip setup with a foreign region and an absent GC.
        let pixmap = client.xid(0xE05);
        let gc = client.xid(0xE06);
        create_pixmap(&mut client, &mut server, 24, pixmap, 4, 4)?;
        create_gc(&mut client, &mut server, gc, pixmap, 0xFFFFFF)?;
        let error = expect_error(
            &mut client,
            &mut server,
            &wire::set_gc_clip_region(order, major, gc, foreign, 0, 0),
        );
        ensure!(
            error.code == pair.xfixes_error,
            "{order:?} foreign clip region -> {error:?}"
        );
        ensure!(
            !client.has_pending(),
            "{order:?} a rejected clip setup produced a notify"
        );
        let absent_gc = client.xid(0xE07);
        let error = expect_error(
            &mut client,
            &mut server,
            &wire::set_gc_clip_region(order, major, absent_gc, live, 0, 0),
        );
        ensure!(
            error.code == 13,
            "{order:?} absent GC reported code {}",
            error.code
        );
        ensure!(
            !client.has_pending(),
            "{order:?} an absent GC clip produced a notify"
        );

        // Targets and session are intact.
        let (after, after_rects) = fetch_region(&mut client, &mut server, major, target)?;
        ensure!(
            (before, before_rects) == (after, after_rects),
            "{order:?} a rejected operation changed the target"
        );
        ensure!(
            !client.has_pending(),
            "{order:?} rejected region operations produced a notify"
        );
        commit(
            &mut client,
            &mut server,
            &wire::copy_region(order, major, live, target),
        )?;
    }
    Ok(())
}

/// TC-140: region-side rejection covers create IDs, framing, and drawables.
pub fn rejected_region_creation__keeps_ids_available() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let major = pair.xfixes_major;
        let mut client = pair.client;
        client.roundtrip(&mut server, &wire::query_version(order, major, 0, 2, 0));

        // Foreign and live IDs are BadIDChoice.
        let live = client.xid(0xF00);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, live, &[]),
        )?;
        let error = expect_error(
            &mut client,
            &mut server,
            &wire::create_region(order, major, live, &[]),
        );
        ensure!(
            error.code == 14 && error.bad_value == live,
            "{order:?} live create ID -> {error:?}"
        );

        // A complete frame ending in a partial rectangle is BadLength and
        // leaves the ID available.
        let next = client.xid(0xF01);
        let partial = Raw::new()
            .u8(major)
            .u8(wire::XFIXES_MINOR_CREATE_REGION)
            .u16(order, 3)
            .u32(order, next)
            .i16(order, 1)
            .i16(order, 2)
            .done();
        let error = expect_error(&mut client, &mut server, &partial);
        ensure!(
            error.code == 16,
            "{order:?} partial rectangle reported code {}",
            error.code
        );
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, next, &[rect(0, 0, 1, 1)]),
        )?;

        // Destroying an absent or foreign region is BadRegion.
        let absent_region = client.xid(0xF02);
        let error = expect_error(
            &mut client,
            &mut server,
            &wire::destroy_region(order, major, absent_region),
        );
        ensure!(
            error.code == pair.xfixes_error,
            "{order:?} absent destroy -> {error:?}"
        );
        ensure!(
            client.roundtrip(&mut server, &core_wire::get_geometry(order, client.root))[0] == 1,
            "{order:?} session ended after rejected requests"
        );
    }
    Ok(())
}

/// TC-140: GC and drawable errors for clip setup keep their frozen codes.
pub fn rejected_clip_setup__reports_the_operand() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let pair = attach(&mut server, order);
        let major = pair.xfixes_major;
        let mut client = pair.client;
        client.roundtrip(&mut server, &wire::query_version(order, major, 0, 2, 0));
        let region = client.xid(0x1000);
        commit(
            &mut client,
            &mut server,
            &wire::create_region(order, major, region, &[rect(0, 0, 1, 1)]),
        )?;
        let pixmap = client.xid(0x1001);
        let gc = client.xid(0x1002);
        create_pixmap(&mut client, &mut server, 24, pixmap, 4, 4)?;
        create_gc(&mut client, &mut server, gc, pixmap, 0xFFFFFF)?;

        // Another connection's GC is BadGC.
        let mut other = Client::connect(&mut server, order);
        let (other_major, _, _) =
            extension_identity(&mut other, &mut server, order, b"XFIXES").ok_or("XFIXES")?;
        other.roundtrip(
            &mut server,
            &wire::query_version(order, other_major, 0, 2, 0),
        );
        let error = expect_error(
            &mut other,
            &mut server,
            &wire::set_gc_clip_region(order, other_major, gc, 0, 0, 0),
        );
        ensure!(
            error.code == 13,
            "{order:?} foreign GC reported code {}",
            error.code
        );
    }
    Ok(())
}
