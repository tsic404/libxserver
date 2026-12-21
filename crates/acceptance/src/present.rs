//! Present 1.0 software copies and Generic Events (AC-100–AC-111, C-100–C-113).
//!
//! Requests, replies and events are assembled and read independently here;
//! the generated codecs are the subject under test, never the oracle.

use std::thread::sleep;
use std::time::{Duration, Instant};

use xserver_core::profile::{
    select, select_with_linked, ProfileError, ENABLED_PRESENT, ENABLED_XFIXES_DAMAGE,
    LINKED_DAMAGE, LINKED_GENERIC_EVENT, LINKED_PRESENT, LINKED_XFIXES,
};
use xserver_core::{HostEvent, Server, Status};

use crate::core_wire::{self, WindowAttributes, GC_FOREGROUND, INPUT_ONLY, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{
    extension_identity, list_extensions_request, server_with_extensions_embedded, Client,
    ErrorPacket,
};
use crate::wirebytes::{Order, Raw};
use crate::xfixes_damage_wire as xfixes;

pub const MASK_CONFIGURE: u32 = 1;
pub const MASK_COMPLETE: u32 = 2;
pub const MASK_IDLE: u32 = 4;

pub const COMPLETE_KIND_PIXMAP: u8 = 0;
pub const COMPLETE_KIND_NOTIFY_MSC: u8 = 1;
pub const COMPLETE_MODE_COPY: u8 = 0;

const ERROR_REQUEST: u8 = 1;
const ERROR_VALUE: u8 = 2;
const ERROR_WINDOW: u8 = 3;
const ERROR_PIXMAP: u8 = 4;
const ERROR_MATCH: u8 = 8;
const ERROR_ALLOC: u8 = 11;
const ERROR_IDCHOICE: u8 = 14;
const ERROR_ACCESS: u8 = 10;

fn pair_server() -> Server {
    server_with_extensions_embedded(ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE, false)
}

fn pair_server_embedded() -> Server {
    server_with_extensions_embedded(ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE, true)
}

pub struct PresentPair {
    pub client: Client,
    pub present: u8,
    pub generic: u8,
    pub xfixes: u8,
    pub damage: u8,
    pub xfixes_error: u8,
}

pub fn attach(server: &mut Server, order: Order) -> PresentPair {
    let mut client = Client::connect(server, order);
    let (present, _, present_error) = extension_identity(&mut client, server, order, b"Present")
        .expect("Present is discoverable");
    let (generic, _, generic_error) =
        extension_identity(&mut client, server, order, b"Generic Event Extension")
            .expect("Generic Event Extension is discoverable");
    let (xfixes_major, _, xfixes_error) =
        extension_identity(&mut client, server, order, b"XFIXES").expect("XFIXES");
    let (damage, _, _) = extension_identity(&mut client, server, order, b"DAMAGE").expect("DAMAGE");
    assert!(
        present_error == 0 && generic_error == 0,
        "{order:?} the Present pair reported an error base"
    );
    PresentPair {
        client,
        present,
        generic,
        xfixes: xfixes_major,
        damage,
        xfixes_error,
    }
}

fn negotiate(server: &mut Server, pair: &mut PresentPair) {
    let order = pair.client.order;
    pair.client
        .roundtrip(server, &query_version(order, pair.generic, 1, 0));
    pair.client
        .roundtrip(server, &present_query_version(order, pair.present, 1, 0));
    pair.client
        .roundtrip(server, &xfixes::query_version(order, pair.xfixes, 0, 2, 0));
    pair.client.roundtrip(
        server,
        &xfixes::damage_query_version(order, pair.damage, 1, 1),
    );
}

// ------------------------------------------------------------------- builders

pub fn query_version(order: Order, major: u8, major_version: u16, minor_version: u16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(0)
        .u16(order, 2)
        .u16(order, major_version)
        .u16(order, minor_version)
        .done()
}

pub fn present_query_version(
    order: Order,
    major: u8,
    major_version: u32,
    minor_version: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(0)
        .u16(order, 3)
        .u32(order, major_version)
        .u32(order, minor_version)
        .done()
}

pub fn select_input(order: Order, major: u8, eid: u32, window: u32, mask: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(3)
        .u16(order, 4)
        .u32(order, eid)
        .u32(order, window)
        .u32(order, mask)
        .done()
}

pub fn query_capabilities(order: Order, major: u8, target: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(4)
        .u16(order, 2)
        .u32(order, target)
        .done()
}

#[allow(clippy::too_many_arguments)]
pub fn notify_msc(
    order: Order,
    major: u8,
    window: u32,
    serial: u32,
    target_msc: u64,
    divisor: u64,
    remainder: u64,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(2)
        .u16(order, 10)
        .u32(order, window)
        .u32(order, serial)
        .pad(4)
        .u64(order, target_msc)
        .u64(order, divisor)
        .u64(order, remainder)
        .done()
}

#[allow(clippy::too_many_arguments)]
pub fn present_pixmap(
    order: Order,
    major: u8,
    window: u32,
    pixmap: u32,
    serial: u32,
    valid: u32,
    update: u32,
    x_off: i16,
    y_off: i16,
    target_crtc: u32,
    wait_fence: u32,
    idle_fence: u32,
    options: u32,
    target_msc: u64,
    divisor: u64,
    remainder: u64,
    notifies: &[(u32, u32)],
) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(major)
        .u8(1)
        .u16(order, 18 + 2 * notifies.len() as u16)
        .u32(order, window)
        .u32(order, pixmap)
        .u32(order, serial)
        .u32(order, valid)
        .u32(order, update)
        .i16(order, x_off)
        .i16(order, y_off)
        .u32(order, target_crtc)
        .u32(order, wait_fence)
        .u32(order, idle_fence)
        .u32(order, options)
        .pad(4);
    raw = raw
        .u64(order, target_msc)
        .u64(order, divisor)
        .u64(order, remainder);
    for (notify_window, notify_serial) in notifies {
        raw = raw.u32(order, *notify_window).u32(order, *notify_serial);
    }
    raw.done()
}

// ------------------------------------------------------------------- readers

fn ge_version(order: Order, reply: &[u8]) -> (u16, u16) {
    (order.u16(&reply[8..10]), order.u16(&reply[10..12]))
}

fn present_version(order: Order, reply: &[u8]) -> (u32, u32) {
    (order.u32(&reply[8..12]), order.u32(&reply[12..16]))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresentRecord {
    Configure {
        event: u32,
        window: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        off_x: i16,
        off_y: i16,
        pixmap_width: u16,
        pixmap_height: u16,
        pixmap_flags: u32,
        bytes: Vec<u8>,
    },
    Complete {
        kind: u8,
        mode: u8,
        event: u32,
        window: u32,
        serial: u32,
        ust: u64,
        msc: u64,
    },
    Idle {
        event: u32,
        window: u32,
        serial: u32,
        pixmap: u32,
        idle_fence: u32,
    },
}

/// Parse one Generic Event from a Present connection without the library
/// codecs. The record's own length must be exact for its subtype.
pub fn parse_event(order: Order, major: u8, bytes: &[u8]) -> Result<PresentRecord, String> {
    ensure!(bytes.len() >= 32, "generic event shorter than 32 bytes");
    ensure!(
        bytes[0] == 35,
        "event type {} is not GenericEvent",
        bytes[0]
    );
    ensure!(
        bytes[1] == major,
        "extension opcode {} is not Present",
        bytes[1]
    );
    let units = order.u32(&bytes[4..8]) as usize;
    ensure!(
        bytes.len() == 32 + units * 4,
        "length {} does not match {} bytes",
        units,
        bytes.len()
    );
    match order.u16(&bytes[8..10]) {
        0 => {
            ensure!(bytes.len() == 40, "ConfigureNotify is not 40 bytes");
            Ok(PresentRecord::Configure {
                event: order.u32(&bytes[12..16]),
                window: order.u32(&bytes[16..20]),
                x: order.u16(&bytes[20..22]) as i16,
                y: order.u16(&bytes[22..24]) as i16,
                width: order.u16(&bytes[24..26]),
                height: order.u16(&bytes[26..28]),
                off_x: order.u16(&bytes[28..30]) as i16,
                off_y: order.u16(&bytes[30..32]) as i16,
                pixmap_width: order.u16(&bytes[32..34]),
                pixmap_height: order.u16(&bytes[34..36]),
                pixmap_flags: order.u32(&bytes[36..40]),
                bytes: bytes.to_vec(),
            })
        }
        1 => {
            ensure!(bytes.len() == 40, "CompleteNotify is not 40 bytes");
            Ok(PresentRecord::Complete {
                kind: bytes[10],
                mode: bytes[11],
                event: order.u32(&bytes[12..16]),
                window: order.u32(&bytes[16..20]),
                serial: order.u32(&bytes[20..24]),
                ust: order.u64(&bytes[24..32]),
                msc: order.u64(&bytes[32..40]),
            })
        }
        2 => {
            ensure!(bytes.len() == 32, "IdleNotify is not 32 bytes");
            Ok(PresentRecord::Idle {
                event: order.u32(&bytes[12..16]),
                window: order.u32(&bytes[16..20]),
                serial: order.u32(&bytes[20..24]),
                pixmap: order.u32(&bytes[24..28]),
                idle_fence: order.u32(&bytes[28..32]),
            })
        }
        other => Err(format!("unknown Present subtype {other}")),
    }
}

// ------------------------------------------------------------------ fixtures

fn create_window(
    client: &mut Client,
    server: &mut Server,
    parent: u32,
    window: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    class: u16,
    attributes: &WindowAttributes,
) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order, window, parent, x, y, width, height, 0, class, attributes,
        ),
    );
}

fn map(client: &mut Client, server: &mut Server, window: u32) {
    let order = client.order;
    client.send_and_pump(server, &core_wire::map_window(order, window));
}

fn create_pixmap(client: &mut Client, server: &mut Server, pixmap: u32, width: u16, height: u16) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::create_pixmap(order, 24, pixmap, client.root, width, height),
    );
}

fn fill(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    gc: u32,
    color: u32,
    rectangles: &[(i16, i16, u16, u16)],
) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::create_gc(order, gc, drawable, GC_FOREGROUND, &[color]),
    );
    client.send_and_pump(
        server,
        &core_wire::poly_fill_rectangles(order, drawable, gc, rectangles),
    );
}

fn read_pixel(client: &mut Client, server: &mut Server, drawable: u32, x: i16, y: i16) -> u32 {
    let order = client.order;
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, drawable, x, y, 1, 1, 0xFFFF_FFFF),
    );
    let image = core_wire::parse_image(order, &reply);
    let bytes = &image.data[..4];
    // Read-back pixel bytes are LSB-first regardless of the connection order
    // (C-4, C-13).
    let _ = order;
    u32::from_le_bytes(bytes.try_into().unwrap()) & 0x00FF_FFFF
}

fn expect_error(client: &mut Client, server: &mut Server, request: &[u8]) -> ErrorPacket {
    crate::session::expect_error(client, server, request)
}

fn drain_until_event(client: &mut Client, server: &mut Server, major: u8) -> PresentRecord {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        server.run_until_idle();
        server.dispatch(4096);
        if client.has_pending() {
            let event = client.generic_event();
            if event[0] == 35 {
                return parse_event(client.order, major, &event).expect("present event");
            }
            continue;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a Present event"
        );
        sleep(Duration::from_millis(1));
    }
}

fn drain_events(client: &mut Client, server: &mut Server, major: u8) -> Vec<PresentRecord> {
    let mut records = Vec::new();
    server.run_until_idle();
    server.dispatch(4096);
    while client.has_pending() {
        let event = client.generic_event();
        if event[0] == 35 {
            records.push(parse_event(client.order, major, &event).expect("present event"));
        }
    }
    records
}

fn wait_until(
    client: &mut Client,
    server: &mut Server,
    major: u8,
    count: usize,
) -> Vec<PresentRecord> {
    let mut records = Vec::new();
    while records.len() < count {
        records.push(drain_until_event(client, server, major));
    }
    records
}

fn asleep_until_due(server: &Server, target_msc: u64) {
    let (_, now) = server.present_clock();
    let ticks = target_msc.saturating_sub(now) as u128 + 1;
    let micros = ticks * 1_000_000 / 60 + 2_000;
    sleep(Duration::from_micros(micros as u64));
}

fn redirect_wire(order: Order, sequence: u16, entries: &[(u32, u32)]) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(35)
        .u8(200)
        .u16(order, sequence)
        .u32(order, 18 + 2 * entries.len() as u32)
        .u16(order, 3)
        .u8(1)
        .u8(0)
        .u32(order, 1)
        .u32(order, 2)
        .u32(order, 3)
        .u32(order, 4)
        .u32(order, 5)
        .u32(order, 6)
        .u32(order, 7)
        .i16(order, 1)
        .i16(order, 2)
        .u16(order, 3)
        .u16(order, 4)
        .i16(order, 5)
        .i16(order, 6)
        .u16(order, 7)
        .u16(order, 8)
        .i16(order, -9)
        .i16(order, 10)
        .u32(order, 0)
        .u32(order, 0)
        .u32(order, 0)
        .u32(order, 0)
        .pad(4)
        .u64(order, 11)
        .u64(order, 0)
        .u64(order, 0);
    for (window, serial) in entries {
        raw = raw.u32(order, *window).u32(order, *serial);
    }
    raw.done()
}

// -------------------------------------------------------------------- tests

/// AC-100 / TC-162, TC-163: only a complete Present pair selected with its
/// XFIXES dependency is advertised.
pub fn pair_selection__requires_the_complete_dependency_chain() -> Result<(), String> {
    let names = |selected: Vec<xserver_core::ExtensionDescriptor>| {
        let mut names: Vec<String> = selected.into_iter().map(|item| item.name).collect();
        names.sort();
        names
    };
    ensure!(
        names(select(ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE).unwrap())
            == ["DAMAGE", "Generic Event Extension", "Present", "XFIXES"],
        "the selected pair did not advertise the four names"
    );
    ensure!(
        matches!(
            select(ENABLED_PRESENT),
            Err(ProfileError::Unavailable("Present"))
        ),
        "Present without XFIXES/DAMAGE was accepted"
    );
    ensure!(
        names(select(ENABLED_XFIXES_DAMAGE).unwrap()) == ["DAMAGE", "XFIXES"],
        "the dependency alone selected Present"
    );
    ensure!(
        names(select(0).unwrap()).is_empty(),
        "the default selection advertised an extension"
    );
    // A build missing either half refuses the pair.
    ensure!(
        matches!(
            select_with_linked(
                ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE,
                LINKED_XFIXES | LINKED_DAMAGE | LINKED_GENERIC_EVENT
            ),
            Err(ProfileError::Unavailable("Present"))
        ),
        "a build without the Present request set was accepted"
    );
    ensure!(
        matches!(
            select_with_linked(
                ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE,
                LINKED_XFIXES | LINKED_DAMAGE | LINKED_PRESENT
            ),
            Err(ProfileError::Unavailable("Generic Event Extension"))
        ),
        "a build without Generic Events was accepted"
    );

    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let mut pair = attach(&mut server, order);
        let list = pair
            .client
            .roundtrip(&mut server, &list_extensions_request(order));
        let names = list[1] as usize;
        let mut offset = 32;
        let mut listed = Vec::new();
        for _ in 0..names {
            let length = list[offset] as usize;
            listed
                .push(String::from_utf8_lossy(&list[offset + 1..offset + 1 + length]).into_owned());
            offset += 1 + length;
        }
        ensure!(
            listed == ["DAMAGE", "Generic Event Extension", "Present", "XFIXES"],
            "{order:?} ListExtensions order {listed:?}"
        );
        for absent in [b"XInputExtension".as_slice(), b"DPMS", b"SYNC", b"DRI3"] {
            ensure!(
                extension_identity(&mut pair.client, &mut server, order, absent).is_none(),
                "{order:?} {} was advertised",
                String::from_utf8_lossy(absent)
            );
        }
        ensure!(
            extension_identity(
                &mut pair.client,
                &mut server,
                order,
                b"Generic Event Extension"
            )
            .map(|(_, event, error)| (event, error))
                == Some((0, 0)),
            "{order:?} the Generic Event pair reported bases"
        );
    }
    Ok(())
}

/// AC-101 / TC-164: both version queries cap at 1.0, and the request set stays
/// gated per connection.
pub fn version_queries__cap_per_connection_and_gate_minors() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let mut pair = attach(&mut server, order);
        let present = pair.present;
        let generic = pair.generic;
        for (offered_major, offered_minor, expected) in
            [(0u16, 9u16, (0u16, 9u16)), (1, 0, (1, 0)), (2, 5, (1, 0))]
        {
            let reply = pair.client.roundtrip(
                &mut server,
                &query_version(order, generic, offered_major, offered_minor),
            );
            ensure!(
                ge_version(order, &reply) == expected,
                "{order:?} GE {offered_major}.{offered_minor} replied {:?}",
                ge_version(order, &reply)
            );
        }
        for (offered_major, offered_minor, expected) in
            [(0u32, 9u32, (0u32, 9u32)), (1, 0, (1, 0)), (3, 2, (1, 0))]
        {
            let reply = pair.client.roundtrip(
                &mut server,
                &present_query_version(order, present, offered_major, offered_minor),
            );
            ensure!(
                present_version(order, &reply) == expected,
                "{order:?} Present {offered_major}.{offered_minor} replied {:?}",
                present_version(order, &reply)
            );
        }
        // Minor 1 on a connection without its own 1.0 negotiation is a framed
        // BadRequest, even after another connection negotiated.
        let window = pair.client.xid(0x100);
        let pixmap = pair.client.xid(0x101);
        let root = pair.client.root;
        let mut fresh = Client::connect(&mut server, order);
        let (fresh_present, _, _) =
            extension_identity(&mut fresh, &mut server, order, b"Present").unwrap();
        let error = expect_error(
            &mut fresh,
            &mut server,
            &present_pixmap(
                order,
                fresh_present,
                window,
                pixmap,
                1,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_REQUEST && error.major == fresh_present && error.minor == 1,
            "{order:?} unnegotiated PresentPixmap reported {} major {} minor {}",
            error.code,
            error.major,
            error.minor
        );
        create_window(
            &mut pair.client,
            &mut server,
            root,
            window,
            0,
            0,
            8,
            8,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        // Minor 5 and unknown GE minors stay BadRequest.
        let request = Raw::new()
            .u8(present)
            .u8(5)
            .u16(order, 2)
            .u32(order, window)
            .done();
        let error = expect_error(&mut pair.client, &mut server, &request);
        ensure!(
            error.code == ERROR_REQUEST && error.minor == 5,
            "{order:?} PresentPixmapSynced reported {} minor {}",
            error.code,
            error.minor
        );
        let request = Raw::new().u8(generic).u8(1).u16(order, 1).done();
        let error = expect_error(&mut pair.client, &mut server, &request);
        ensure!(
            error.code == ERROR_REQUEST && error.minor == 1,
            "{order:?} unknown GE minor reported {} minor {}",
            error.code,
            error.minor
        );
        // Capabilities answer for a window and reject a pixmap.
        create_pixmap(&mut pair.client, &mut server, pixmap, 4, 4);
        let reply = pair
            .client
            .roundtrip(&mut server, &query_capabilities(order, present, window));
        ensure!(
            reply[0] == 1 && order.u32(&reply[8..12]) == 0,
            "{order:?} window capabilities were not zero"
        );
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &query_capabilities(order, present, pixmap),
        );
        ensure!(
            error.code == ERROR_WINDOW && error.bad_value == pixmap,
            "{order:?} pixmap capabilities reported {} bad {:#x}",
            error.code,
            error.bad_value
        );
        // A second connection has its own negotiation state.
        let mut second = Client::connect(&mut server, order);
        let (second_present, _, _) =
            extension_identity(&mut second, &mut server, order, b"Present").unwrap();
        let error = expect_error(
            &mut second,
            &mut server,
            &notify_msc(order, second_present, window, 1, 0, 0, 0),
        );
        ensure!(
            error.code == ERROR_REQUEST,
            "{order:?} a second connection inherited a negotiation"
        );
    }
    Ok(())
}

/// AC-102 / TC-165: the four records match independent bytes in both orders,
/// and malformed records are not Present events.
pub fn generic_event_records__match_independent_bytes() -> Result<(), String> {
    use xserver_wire::present::{
        decode_event, encode_complete, encode_configure, encode_idle, encode_redirect,
        CompleteNotify, ConfigureNotify, IdleNotify, Notify, PresentEvent, RedirectNotify,
    };
    for order in [Order::Le, Order::Be] {
        let wire = order.wire();
        let configure = ConfigureNotify {
            event: 0x1234_5678,
            window: 0x2222_3333,
            x: -4,
            y: 6,
            width: 20,
            height: 30,
            off_x: 0,
            off_y: 0,
            pixmap_width: 20,
            pixmap_height: 30,
            pixmap_flags: 0,
        };
        let encoded = encode_configure(wire, 9, 200, &configure);
        let expected = Raw::new()
            .u8(35)
            .u8(200)
            .u16(order, 9)
            .u32(order, 2)
            .u16(order, 0)
            .pad(2)
            .u32(order, 0x1234_5678)
            .u32(order, 0x2222_3333)
            .i16(order, -4)
            .i16(order, 6)
            .u16(order, 20)
            .u16(order, 30)
            .i16(order, 0)
            .i16(order, 0)
            .u16(order, 20)
            .u16(order, 30)
            .u32(order, 0)
            .done();
        ensure!(
            encoded == expected,
            "{order:?} ConfigureNotify bytes differ from the record layout"
        );
        ensure!(
            decode_event(wire, 200, &encoded) == Ok(PresentEvent::Configure(configure)),
            "{order:?} ConfigureNotify did not round-trip"
        );
        ensure!(
            decode_event(wire, 200, &encoded[..36]).is_err(),
            "{order:?} a partial ConfigureNotify decoded"
        );
        ensure!(
            decode_event(wire, 201, &encoded).is_err(),
            "{order:?} another extension opcode decoded as Present"
        );
        let mut unknown = encoded.clone();
        unknown[8..10].copy_from_slice(&order.wire().put_u16(7));
        ensure!(
            decode_event(wire, 200, &unknown).is_err(),
            "{order:?} an unknown subtype decoded"
        );

        let complete = CompleteNotify {
            kind: 0,
            mode: 0,
            event: 0x11,
            window: 0x22,
            serial: 0x33,
            ust: 0x0102_0304_0506_0708,
            msc: 0x1112_1314_1516_1718,
        };
        let encoded = encode_complete(wire, 3, 200, &complete);
        let expected = Raw::new()
            .u8(35)
            .u8(200)
            .u16(order, 3)
            .u32(order, 2)
            .u16(order, 1)
            .u8(0)
            .u8(0)
            .u32(order, 0x11)
            .u32(order, 0x22)
            .u32(order, 0x33)
            .u64(order, 0x0102_0304_0506_0708)
            .u64(order, 0x1112_1314_1516_1718)
            .done();
        ensure!(encoded == expected, "{order:?} CompleteNotify bytes differ");

        let idle = IdleNotify {
            event: 1,
            window: 2,
            serial: 3,
            pixmap: 4,
            idle_fence: 0,
        };
        let encoded = encode_idle(wire, 1, 200, &idle);
        let expected = Raw::new()
            .u8(35)
            .u8(200)
            .u16(order, 1)
            .u32(order, 0)
            .u16(order, 2)
            .pad(2)
            .u32(order, 1)
            .u32(order, 2)
            .u32(order, 3)
            .u32(order, 4)
            .u32(order, 0)
            .done();
        ensure!(
            encoded == expected && encoded.len() == 32,
            "{order:?} IdleNotify bytes differ from the record layout"
        );
        ensure!(
            encoded[10] == 0 && encoded[11] == 0,
            "{order:?} IdleNotify header pad is not zero"
        );
        ensure!(
            decode_event(wire, 200, &encoded) == Ok(PresentEvent::Idle(idle)),
            "{order:?} IdleNotify did not round-trip"
        );

        let redirect = RedirectNotify {
            update_window: true,
            event: 1,
            event_window: 2,
            window: 3,
            pixmap: 4,
            serial: 5,
            valid_region: 6,
            update_region: 7,
            valid_rect: (1, 2, 3, 4),
            update_rect: (5, 6, 7, 8),
            x_off: -9,
            y_off: 10,
            target_crtc: 0,
            wait_fence: 0,
            idle_fence: 0,
            options: 0,
            target_msc: 11,
            divisor: 0,
            remainder: 0,
            notifies: vec![
                Notify {
                    window: 0xAA,
                    serial: 0xBB,
                },
                Notify {
                    window: 0xCC,
                    serial: 0xDD,
                },
            ],
        };
        let encoded = encode_redirect(wire, 2, 200, &redirect);
        let expected = redirect_wire(order, 2, &[(0xAA, 0xBB), (0xCC, 0xDD)]);
        ensure!(
            encoded == expected,
            "{order:?} RedirectNotify bytes differ from the record layout"
        );
        ensure!(
            encoded.len() == 120 && order.u32(&encoded[4..8]) == 22,
            "{order:?} RedirectNotify with two entries is {} bytes with length {}",
            encoded.len(),
            order.u32(&encoded[4..8])
        );
        ensure!(
            decode_event(wire, 200, &encoded) == Ok(PresentEvent::Redirect(redirect.clone())),
            "{order:?} RedirectNotify did not round-trip"
        );
        ensure!(
            decode_event(wire, 200, &encoded[..116]).is_err(),
            "{order:?} a partial Redirect entry decoded"
        );
        // A truncated frame cannot match the declared record length.
        ensure!(
            decode_event(wire, 200, &encoded[..112]).is_err(),
            "{order:?} a truncated Redirect record decoded"
        );
        // An empty tail is the 104-byte record with length 18.
        let mut empty_redirect = redirect.clone();
        empty_redirect.notifies.clear();
        let encoded = encode_redirect(wire, 2, 200, &empty_redirect);
        let expected = redirect_wire(order, 2, &[]);
        ensure!(
            encoded == expected && encoded.len() == 104,
            "{order:?} empty RedirectNotify bytes differ from the record layout"
        );
        ensure!(
            decode_event(wire, 200, &encoded) == Ok(PresentEvent::Redirect(empty_redirect)),
            "{order:?} empty RedirectNotify did not round-trip"
        );
    }
    Ok(())
}

fn configure_window(order: Order, window: u32, x: Option<i16>, y: Option<i16>) -> Vec<u8> {
    let mut mask = 0u32;
    let mut values = Vec::new();
    if let Some(x) = x {
        mask |= 1;
        values.push(x as u32);
    }
    if let Some(y) = y {
        mask |= 2;
        values.push(y as u32);
    }
    let mut raw = Raw::new()
        .u8(12)
        .u8(0)
        .u16(order, 3 + values.len() as u16)
        .u32(order, window)
        .u16(order, mask as u16)
        .pad(2);
    for value in values {
        raw = raw.u32(order, value);
    }
    raw.done()
}

fn configure_size(order: Order, window: u32, width: u16, height: u16) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(12)
        .u8(0)
        .u16(order, 5)
        .u32(order, window)
        .u16(order, (4 | 8) as u16)
        .pad(2);
    raw = raw
        .u32(order, u32::from(width))
        .u32(order, u32::from(height));
    raw.done()
}

/// AC-103 / TC-166–TC-170: only live subscriptions see committed geometry and
/// the selection operands keep the contracted errors.
pub fn event_selection__follows_live_contexts_and_reports_operands() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let mut pair = attach(&mut server, order);
        negotiate(&mut server, &mut pair);
        let present = pair.present;
        let window = pair.client.xid(0x200);
        let other = pair.client.xid(0x201);
        let root = pair.client.root;
        let attrs = WindowAttributes {
            background_pixel: Some(0),
            ..WindowAttributes::default()
        };
        create_window(
            &mut pair.client,
            &mut server,
            root,
            window,
            5,
            7,
            10,
            12,
            INPUT_OUTPUT,
            &attrs,
        );
        create_window(
            &mut pair.client,
            &mut server,
            root,
            other,
            9,
            9,
            4,
            4,
            INPUT_OUTPUT,
            &attrs,
        );
        map(&mut pair.client, &mut server, window);
        let first_ctx = pair.client.xid(0x210);
        let second_ctx = pair.client.xid(0x211);
        let mut silent = Client::connect(&mut server, order);
        let (_silent_present, _, _) =
            extension_identity(&mut silent, &mut server, order, b"Present").unwrap();
        let mut owner = Client::connect(&mut server, order);
        let (owner_present, _, _) =
            extension_identity(&mut owner, &mut server, order, b"Present").unwrap();
        let owner_ctx = owner.xid(0x220);
        owner.roundtrip(
            &mut server,
            &present_query_version(order, owner_present, 1, 0),
        );
        owner.send_and_pump(
            &mut server,
            &select_input(order, owner_present, owner_ctx, window, MASK_CONFIGURE),
        );
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, first_ctx, window, MASK_CONFIGURE),
        );
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, second_ctx, window, MASK_CONFIGURE),
        );
        let owner_sync = owner.roundtrip(
            &mut server,
            &core_wire::get_geometry(order, pair.client.root),
        );
        let owner_sequence = order.u16(&owner_sync[2..4]);
        let sync = pair.client.roundtrip(
            &mut server,
            &core_wire::get_geometry(order, pair.client.root),
        );
        let configure_sequence = order.u16(&sync[2..4]).wrapping_add(1);
        pair.client.send_and_pump(
            &mut server,
            &configure_window(order, window, Some(8), Some(9)),
        );
        let events = wait_until(&mut pair.client, &mut server, present, 2);
        let mut contexts = Vec::new();
        for event in &events {
            let PresentRecord::Configure {
                event,
                window: target,
                x,
                y,
                width,
                height,
                off_x,
                off_y,
                pixmap_width,
                pixmap_height,
                pixmap_flags,
                bytes,
            } = event
            else {
                return Err(format!("{order:?} a non-configure record was delivered"));
            };
            ensure!(
                *target == window && *x == 8 && *y == 9 && *width == 10 && *height == 12,
                "{order:?} ConfigureNotify carried the wrong geometry"
            );
            ensure!(
                *off_x == 0
                    && *off_y == 0
                    && *pixmap_width == 10
                    && *pixmap_height == 12
                    && *pixmap_flags == 0,
                "{order:?} software backing fields are wrong"
            );
            ensure!(
                bytes[10] == 0 && bytes[11] == 0,
                "{order:?} ConfigureNotify padding is not zero"
            );
            ensure!(
                order.u16(&bytes[2..4]) == configure_sequence,
                "{order:?} ConfigureNotify sequence {} != {configure_sequence}",
                order.u16(&bytes[2..4])
            );
            contexts.push(*event);
        }
        contexts.sort_unstable();
        ensure!(
            contexts == [first_ctx, second_ctx],
            "{order:?} ConfigureNotify contexts {contexts:?}"
        );
        let owner_event = owner.generic_event();
        ensure!(
            owner_event[0] == 35 && order.u16(&owner_event[2..4]) == owner_sequence,
            "{order:?} the owner ConfigureNotify sequence {} != {owner_sequence}",
            order.u16(&owner_event[2..4])
        );
        ensure!(
            !silent.has_pending(),
            "{order:?} a silent client received ConfigureNotify"
        );
        // A resize reports the new interior size and preserves old pixels.
        let before = read_pixel(&mut pair.client, &mut server, window, 0, 0);
        pair.client
            .send_and_pump(&mut server, &configure_size(order, window, 12, 14));
        let events = wait_until(&mut pair.client, &mut server, present, 2);
        for event in &events {
            let PresentRecord::Configure {
                width,
                height,
                pixmap_width,
                pixmap_height,
                ..
            } = event
            else {
                return Err(format!(
                    "{order:?} a resize delivered a non-configure record"
                ));
            };
            ensure!(
                *width == 12 && *height == 14 && *pixmap_width == 12 && *pixmap_height == 14,
                "{order:?} resize ConfigureNotify carried {width}x{height}"
            );
        }
        let _ = drain_events(&mut owner, &mut server, owner_present);
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 0, 0) == before,
            "{order:?} a resize discarded the preserved pixels"
        );
        // No-op configuration sends nothing.
        pair.client.send_and_pump(
            &mut server,
            &configure_window(order, window, Some(8), Some(9)),
        );
        ensure!(
            !pair.client.has_pending(),
            "{order:?} a no-op configuration delivered an event"
        );
        // Replacing a mask and deleting a context end their deliveries.
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, first_ctx, window, MASK_COMPLETE),
        );
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, second_ctx, window, 0),
        );
        pair.client.send_and_pump(
            &mut server,
            &configure_window(order, window, Some(4), Some(4)),
        );
        ensure!(
            !pair.client.has_pending(),
            "{order:?} a replaced or deleted context still saw geometry"
        );
        // Operand errors leave the selection unchanged.
        let foreign = owner_ctx;
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &select_input(order, present, foreign, window, MASK_CONFIGURE),
        );
        ensure!(
            error.code == ERROR_ACCESS,
            "{order:?} a foreign context reported {}",
            error.code
        );
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &select_input(order, present, first_ctx, other, MASK_CONFIGURE),
        );
        ensure!(
            error.code == ERROR_MATCH,
            "{order:?} a mismatched window reported {}",
            error.code
        );
        let missing = pair.client.xid(0x2F0);
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &select_input(order, present, first_ctx, missing, MASK_CONFIGURE),
        );
        ensure!(
            error.code == ERROR_WINDOW && error.bad_value == missing,
            "{order:?} an absent window reported {} bad {:#x}",
            error.code,
            error.bad_value
        );
        let occupied = window;
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &select_input(order, present, occupied, other, MASK_CONFIGURE),
        );
        ensure!(
            error.code == ERROR_IDCHOICE,
            "{order:?} an occupied ID reported {}",
            error.code
        );
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &select_input(order, present, first_ctx, window, 8),
        );
        ensure!(
            error.code == ERROR_VALUE && error.bad_value == 8,
            "{order:?} Redirect selection reported {} bad {:#x}",
            error.code,
            error.bad_value
        );
        ensure!(
            !pair.client.has_pending(),
            "{order:?} rejected selections changed the mask"
        );
        // The still-live first context has no Configure bit.
        pair.client.send_and_pump(
            &mut server,
            &configure_window(order, window, Some(2), Some(2)),
        );
        ensure!(
            !pair.client.has_pending(),
            "{order:?} a rejected Redirect selection left Configure enabled"
        );
        // Disconnecting an owner removes its contexts; only live matches see
        // later geometry changes (C-104, TC-168).
        while owner.has_pending() {
            let _ = owner.generic_event();
        }
        let owner_base = owner.base;
        drop(owner);
        server.run_until_idle();
        let mut reborn = Client::connect(&mut server, order);
        ensure!(
            reborn.base == owner_base,
            "{order:?} the freed allocation was not reused by the next connection"
        );
        let (reborn_present, _, _) =
            extension_identity(&mut reborn, &mut server, order, b"Present").unwrap();
        reborn.roundtrip(
            &mut server,
            &present_query_version(order, reborn_present, 1, 0),
        );
        // The old context XID is free again; an existing context would make
        // this a BadAccess reply.
        reborn.send_and_pump(
            &mut server,
            &select_input(order, reborn_present, owner_ctx, window, MASK_CONFIGURE),
        );
        ensure!(
            !reborn.has_pending(),
            "{order:?} a disconnected owner's context survived"
        );
        pair.client.send_and_pump(
            &mut server,
            &configure_window(order, window, Some(1), Some(1)),
        );
        let records = wait_until(&mut reborn, &mut server, reborn_present, 1);
        ensure!(
            matches!(records[0], PresentRecord::Configure { .. }),
            "{order:?} the new live context missed a geometry change"
        );
        ensure!(
            !pair.client.has_pending(),
            "{order:?} a disconnected owner still received geometry"
        );
        // An ordinary event and a reply keep their place around Present
        // records on the same stream (TC-166).
        let ordered = pair.client.xid(0x240);
        let structure = WindowAttributes {
            event_mask: Some(1 << 17),
            ..WindowAttributes::default()
        };
        create_window(
            &mut pair.client,
            &mut server,
            root,
            ordered,
            3,
            4,
            6,
            7,
            INPUT_OUTPUT,
            &structure,
        );
        map(&mut pair.client, &mut server, ordered);
        while pair.client.has_pending() {
            let _ = pair.client.packet();
        }
        let ordered_ctx = pair.client.xid(0x241);
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, ordered_ctx, ordered, MASK_CONFIGURE),
        );
        let sync = pair.client.roundtrip(
            &mut server,
            &core_wire::get_geometry(order, pair.client.root),
        );
        let expected_sequence = order.u16(&sync[2..4]).wrapping_add(1);
        pair.client.send_and_pump(
            &mut server,
            &configure_window(order, ordered, Some(2), Some(3)),
        );
        let ordinary = pair.client.packet();
        ensure!(
            ordinary[0] == 22 && order.u16(&ordinary[2..4]) == expected_sequence,
            "{order:?} the ordinary ConfigureNotify lost its sequence"
        );
        let present_event = pair.client.generic_event();
        ensure!(
            present_event[0] == 35 && order.u16(&present_event[2..4]) == expected_sequence,
            "{order:?} the Present ConfigureNotify lost its sequence"
        );
        let reply = pair.client.roundtrip(
            &mut server,
            &core_wire::get_geometry(order, pair.client.root),
        );
        ensure!(
            reply[0] == 1 && order.u16(&reply[2..4]) == expected_sequence.wrapping_add(1),
            "{order:?} the reply after Present records was reordered"
        );
    }
    Ok(())
}

/// AC-104 / TC-171, TC-172: a copy touches only the translated intersection
/// and preserves everything else, including child coverage.
pub fn present_copy__touches_only_the_translated_clip() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let mut pair = attach(&mut server, order);
        negotiate(&mut server, &mut pair);
        let present = pair.present;
        let xfixes = pair.xfixes;
        let window = pair.client.xid(0x300);
        let pixmap = pair.client.xid(0x301);
        let root = pair.client.root;
        let attrs = WindowAttributes {
            background_pixel: Some(0x0011_2233),
            ..WindowAttributes::default()
        };
        create_window(
            &mut pair.client,
            &mut server,
            root,
            window,
            3,
            2,
            16,
            16,
            INPUT_OUTPUT,
            &attrs,
        );
        map(&mut pair.client, &mut server, window);
        let ctx = pair.client.xid(0x2F1);
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, ctx, window, MASK_COMPLETE),
        );
        create_pixmap(&mut pair.client, &mut server, pixmap, 8, 8);
        // Pattern: each quadrant a distinct color.
        let red_gc = pair.client.xid(0x310);
        let green_gc = pair.client.xid(0x311);
        fill(
            &mut pair.client,
            &mut server,
            pixmap,
            red_gc,
            0x00FF_0000,
            &[(0, 0, 4, 4), (0, 4, 8, 4)],
        );
        fill(
            &mut pair.client,
            &mut server,
            pixmap,
            green_gc,
            0x0000_FF00,
            &[(4, 0, 4, 8)],
        );
        let valid = pair.client.xid(0x320);
        let update = pair.client.xid(0x321);
        pair.client.send_and_pump(
            &mut server,
            &xfixes::create_region(order, xfixes, valid, &[crate::shape_wire::rect(1, 1, 4, 4)]),
        );
        pair.client.send_and_pump(
            &mut server,
            &xfixes::create_region(
                order,
                xfixes,
                update,
                &[crate::shape_wire::rect(2, 2, 6, 6)],
            ),
        );
        // Signed offset, then mutate and free both regions before the tick.
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                1,
                valid,
                update,
                3,
                2,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        pair.client
            .send_and_pump(&mut server, &xfixes::destroy_region(order, xfixes, valid));
        pair.client
            .send_and_pump(&mut server, &xfixes::destroy_region(order, xfixes, update));
        asleep_until_due(&server, 1);
        drain_events(&mut pair.client, &mut server, present);
        // Intersection (2,2,3,3) translates to (5,4,3,3); the rest keeps the
        // window background.
        for (x, y) in [(5, 4), (6, 5)] {
            ensure!(
                read_pixel(&mut pair.client, &mut server, window, x, y) == 0x00FF_0000,
                "{order:?} copied quadrant at ({x},{y}) is wrong"
            );
        }
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 7, 6) == 0x0000_FF00,
            "{order:?} the copied green source pixel is wrong"
        );
        for (x, y) in [(4, 4), (8, 6), (5, 7)] {
            ensure!(
                read_pixel(&mut pair.client, &mut server, window, x, y) == 0x0011_2233,
                "{order:?} preserved pixel at ({x},{y}) was written"
            );
        }
        // Both regions None copies the whole pixmap.
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                2,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        asleep_until_due(&server, 1);
        drain_events(&mut pair.client, &mut server, present);
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 7, 7) == 0x0000_FF00,
            "{order:?} a whole-pixmap copy missed a pixel"
        );
        // An empty update region copies nothing and still completes.
        let empty = pair.client.xid(0x322);
        pair.client.send_and_pump(
            &mut server,
            &xfixes::create_region(order, xfixes, empty, &[]),
        );
        let before = read_pixel(&mut pair.client, &mut server, window, 1, 1);
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                3,
                0,
                empty,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        asleep_until_due(&server, 1);
        let records = wait_until(&mut pair.client, &mut server, present, 1);
        ensure!(
            records
                .iter()
                .any(|record| matches!(record, PresentRecord::Complete { serial: 3, .. })),
            "{order:?} an empty copy did not complete"
        );
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 1, 1) == before,
            "{order:?} an empty update changed pixels"
        );
        // A mapped child clips the parent copy; its backing stays preserved.
        // Reset the parent backing first so earlier whole-pixmap copies do not
        // mask what this copy wrote.
        let reset_gc = pair.client.xid(0x340);
        fill(
            &mut pair.client,
            &mut server,
            window,
            reset_gc,
            0x0011_2233,
            &[(0, 0, 16, 16)],
        );
        let child = pair.client.xid(0x330);
        create_window(
            &mut pair.client,
            &mut server,
            window,
            child,
            4,
            4,
            4,
            4,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0x0000_00FF),
                ..WindowAttributes::default()
            },
        );
        map(&mut pair.client, &mut server, child);
        let (_, now) = server.present_clock();
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                4,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                now + 3,
                0,
                0,
                &[],
            ),
        );
        asleep_until_due(&server, now + 3);
        drain_events(&mut pair.client, &mut server, present);
        // Read the parent with the child unmapped: the child area kept its
        // background while the rest of the copy landed.
        pair.client.send_and_pump(
            &mut server,
            &Raw::new()
                .u8(10)
                .u8(0)
                .u16(order, 2)
                .u32(order, child)
                .done(),
        );
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 0, 0) == 0x00FF_0000,
            "{order:?} the copy did not reach the unclipped area"
        );
        let child_area = read_pixel(&mut pair.client, &mut server, window, 4, 4);
        ensure!(
            child_area == 0x0011_2233,
            "{order:?} a present write bypassed child clipping: {child_area:#x}"
        );
    }
    Ok(())
}

// ------------------------------------------------------------- host helpers

fn pop_frame(
    server: &mut Server,
) -> Option<(
    xserver_core::SurfaceId,
    u64,
    u32,
    u32,
    Vec<xserver_core::Damage>,
)> {
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame {
            surface,
            token,
            width,
            height,
            damage,
            ..
        } = event
        {
            return Some((surface, token.0, width, height, damage));
        }
    }
    None
}

fn frame_pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let offset = ((y * width + x) * 4) as usize;
    [pixels[offset + 2], pixels[offset + 1], pixels[offset]]
}

fn damage_covers(damage: &[xserver_core::Damage], x: u32, y: u32) -> bool {
    damage.iter().any(|rect| {
        x as i64 >= rect.x as i64
            && y as i64 >= rect.y as i64
            && (x as i64) < rect.x as i64 + rect.width as i64
            && (y as i64) < rect.y as i64 + rect.height as i64
    })
}

fn embedded_server(credit: usize, max_leases: usize) -> Server {
    let descriptors = select(ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE).unwrap();
    let mut registry = xserver_core::ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).unwrap();
    }
    let mut config = xserver_core::ServerConfig::new(crate::session::COOKIE);
    config.registry = registry;
    config.embedded = true;
    config.limits.frame_credit = credit;
    config.limits.max_leases = max_leases;
    Server::new(config).expect("present profile starts")
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

extern "C" {
    fn poll(fds: *mut PollFd, count: u64, timeout: i32) -> i32;
}

fn descriptor_ready(server: &Server, timeout_ms: i32) -> bool {
    let mut fd = PollFd {
        fd: server.poll_descriptor(),
        events: 1,
        revents: 0,
    };
    // SAFETY: one live pollfd record for the duration of the call.
    unsafe { poll(&mut fd, 1, timeout_ms) > 0 && fd.revents != 0 }
}

/// AC-105 / TC-173, TC-174: scheduled work runs on the software clock, wakes
/// the descriptor without host frames, and reports late execution.
pub fn software_clock__wakes_the_descriptor_without_host_frames() -> Result<(), String> {
    let mut server = pair_server_embedded();
    let mut pair = attach(&mut server, Order::Le);
    negotiate(&mut server, &mut pair);
    let order = Order::Le;
    let present = pair.present;
    let window = pair.client.xid(0x400);
    let pixmap = pair.client.xid(0x401);
    let root = pair.client.root;
    create_window(
        &mut pair.client,
        &mut server,
        root,
        window,
        0,
        0,
        8,
        8,
        INPUT_OUTPUT,
        &WindowAttributes::default(),
    );
    create_pixmap(&mut pair.client, &mut server, pixmap, 4, 4);
    let ctx = pair.client.xid(0x402);
    pair.client.send_and_pump(
        &mut server,
        &select_input(order, present, ctx, window, MASK_COMPLETE),
    );
    let (_, now) = server.present_clock();
    let target = now + 2;
    pair.client.send_and_pump(
        &mut server,
        &present_pixmap(
            order,
            present,
            window,
            pixmap,
            11,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            target,
            0,
            0,
            &[],
        ),
    );
    // Neither an immediate dispatch nor a zero-timeout poll may complete it.
    for _ in 0..8 {
        server.dispatch(4096);
    }
    ensure!(
        !pair.client.has_pending(),
        "the copy completed before its target tick"
    );
    ensure!(
        !descriptor_ready(&server, 0),
        "the descriptor was readable before the target tick"
    );
    // One tick early the clock is still in the future; the descriptor wakes
    // when due without any host frame input.
    asleep_until_due(&server, target);
    ensure!(
        descriptor_ready(&server, 1000),
        "the descriptor did not wake for the due tick"
    );
    let records = wait_until(&mut pair.client, &mut server, present, 1);
    let PresentRecord::Complete {
        kind,
        mode,
        serial,
        msc,
        ..
    } = &records[0]
    else {
        return Err("a non-complete record arrived first".into());
    };
    ensure!(
        *kind == COMPLETE_KIND_PIXMAP
            && *mode == COMPLETE_MODE_COPY
            && *serial == 11
            && *msc >= target,
        "late completion did not report its later clock pair: {records:?}"
    );

    // Request order breaks ties for the same due tick.
    let second = pair.client.xid(0x403);
    pair.client.send_and_pump(
        &mut server,
        &select_input(order, present, second, window, MASK_COMPLETE),
    );
    let (_, now) = server.present_clock();
    let target = now + 2;
    pair.client.send_and_pump(
        &mut server,
        &notify_msc(order, present, window, 21, target, 0, 0),
    );
    pair.client.send_and_pump(
        &mut server,
        &present_pixmap(
            order,
            present,
            window,
            pixmap,
            22,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            target,
            0,
            0,
            &[],
        ),
    );
    asleep_until_due(&server, target);
    let serials: Vec<u32> = wait_until(&mut pair.client, &mut server, present, 4)
        .into_iter()
        .filter_map(|record| match record {
            PresentRecord::Complete { serial, .. } => Some(serial),
            _ => None,
        })
        .collect();
    ensure!(
        serials == [21, 21, 22, 22],
        "same-tick work did not run in request order: {serials:?}"
    );

    // A modulo schedule lands on the next matching tick, not earlier.
    let (_, now) = server.present_clock();
    let divisor = 4;
    let remainder = (now + 3) % divisor;
    pair.client.send_and_pump(
        &mut server,
        &notify_msc(order, present, window, 31, 0, divisor, remainder),
    );
    let records = wait_until(&mut pair.client, &mut server, present, 1);
    let PresentRecord::Complete { serial, msc, .. } = &records[0] else {
        return Err("a modulo schedule sent a non-complete record".into());
    };
    ensure!(
        *serial == 31 && msc % divisor == remainder && *msc > now,
        "modulo schedule completed at msc {msc} for remainder {remainder}"
    );
    Ok(())
}

/// AC-106 / TC-175, TC-176: Idle precedes Complete for the target, auxiliary
/// windows get their own serial, and NotifyMSC changes nothing.
pub fn completion__identifies_the_operation_and_auxiliary_windows() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let mut pair = attach(&mut server, order);
        negotiate(&mut server, &mut pair);
        let present = pair.present;
        let window = pair.client.xid(0x500);
        let auxiliary_window = pair.client.xid(0x501);
        let second_auxiliary_window = pair.client.xid(0x502);
        let pixmap = pair.client.xid(0x503);
        let root = pair.client.root;
        for id in [window, auxiliary_window, second_auxiliary_window] {
            create_window(
                &mut pair.client,
                &mut server,
                root,
                id,
                0,
                0,
                8,
                8,
                INPUT_OUTPUT,
                &WindowAttributes {
                    background_pixel: Some(0x0000_1122),
                    ..WindowAttributes::default()
                },
            );
        }
        create_pixmap(&mut pair.client, &mut server, pixmap, 4, 4);
        map(&mut pair.client, &mut server, window);
        let ctx = pair.client.xid(0x510);
        let auxiliary_context = pair.client.xid(0x511);
        let second_auxiliary_context = pair.client.xid(0x512);
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, ctx, window, MASK_COMPLETE | MASK_IDLE),
        );
        pair.client.send_and_pump(
            &mut server,
            &select_input(
                order,
                present,
                auxiliary_context,
                auxiliary_window,
                MASK_COMPLETE,
            ),
        );
        pair.client.send_and_pump(
            &mut server,
            &select_input(
                order,
                present,
                second_auxiliary_context,
                second_auxiliary_window,
                MASK_COMPLETE,
            ),
        );
        let mentions = [(auxiliary_window, 77u32), (second_auxiliary_window, 78)];
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order, present, window, pixmap, 55, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, &mentions,
            ),
        );
        asleep_until_due(&server, 1);
        let records = wait_until(&mut pair.client, &mut server, present, 4);
        let PresentRecord::Idle {
            event,
            window: idle_window,
            serial: idle_serial,
            pixmap: idle_pixmap,
            ..
        } = &records[0]
        else {
            return Err(format!("{order:?} Complete preceded Idle: {records:?}"));
        };
        ensure!(
            *event == ctx && *idle_window == window && *idle_serial == 55 && *idle_pixmap == pixmap,
            "{order:?} Idle did not identify the operation"
        );
        let completes: Vec<(u32, u32, u32)> = records[1..]
            .iter()
            .filter_map(|record| match record {
                PresentRecord::Complete {
                    kind,
                    mode,
                    event,
                    window,
                    serial,
                    ..
                } => {
                    assert_eq!((*kind, *mode), (COMPLETE_KIND_PIXMAP, COMPLETE_MODE_COPY));
                    Some((*event, *window, *serial))
                }
                _ => None,
            })
            .collect();
        ensure!(
            completes.contains(&(ctx, window, 55))
                && completes.contains(&(auxiliary_context, auxiliary_window, 77))
                && completes.contains(&(second_auxiliary_context, second_auxiliary_window, 78)),
            "{order:?} auxiliary completions were {completes:?}"
        );
        // An empty intersection still completes without writing pixels.
        let before = read_pixel(&mut pair.client, &mut server, window, 1, 1);
        let empty = pair.client.xid(0x520);
        pair.client.send_and_pump(
            &mut server,
            &xfixes::create_region(order, pair.xfixes, empty, &[]),
        );
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                56,
                0,
                empty,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        asleep_until_due(&server, 1);
        let records = wait_until(&mut pair.client, &mut server, present, 2);
        ensure!(
            records
                .iter()
                .any(|record| matches!(record, PresentRecord::Complete { serial: 56, .. })),
            "{order:?} an empty copy did not complete"
        );
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 1, 1) == before,
            "{order:?} an empty copy changed pixels"
        );
        // NotifyMSC sends only Complete and leaves pixels and frames alone.
        let before = read_pixel(&mut pair.client, &mut server, window, 0, 0);
        pair.client.send_and_pump(
            &mut server,
            &notify_msc(order, present, window, 57, 0, 0, 0),
        );
        asleep_until_due(&server, 1);
        let records = wait_until(&mut pair.client, &mut server, present, 1);
        let PresentRecord::Complete {
            kind, mode, serial, ..
        } = &records[0]
        else {
            return Err(format!("{order:?} NotifyMSC sent a non-complete record"));
        };
        ensure!(
            *kind == COMPLETE_KIND_NOTIFY_MSC && *mode == COMPLETE_MODE_COPY && *serial == 57,
            "{order:?} NotifyMSC Complete fields are wrong"
        );
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 0, 0) == before,
            "{order:?} NotifyMSC changed pixels"
        );
        ensure!(
            !pair.client.has_pending(),
            "{order:?} NotifyMSC delivered more than one record"
        );
    }
    Ok(())
}

/// AC-107 / TC-177, TC-178: queued work reads the admitted allocation, and
/// destroyed targets or owners cancel it.
pub fn queued_work__stays_bound_to_the_admitted_pixmap() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let mut pair = attach(&mut server, order);
        negotiate(&mut server, &mut pair);
        let present = pair.present;
        let window = pair.client.xid(0x600);
        let pixmap = pair.client.xid(0x601);
        let root = pair.client.root;
        create_window(
            &mut pair.client,
            &mut server,
            root,
            window,
            0,
            0,
            8,
            8,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0),
                ..WindowAttributes::default()
            },
        );
        create_pixmap(&mut pair.client, &mut server, pixmap, 4, 4);
        map(&mut pair.client, &mut server, window);
        let ctx = pair.client.xid(0x615);
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, ctx, window, MASK_COMPLETE),
        );
        let red = pair.client.xid(0x610);
        let blue = pair.client.xid(0x611);
        let green = pair.client.xid(0x612);
        fill(
            &mut pair.client,
            &mut server,
            pixmap,
            red,
            0x00FF_0000,
            &[(0, 0, 4, 4)],
        );
        let (_, now) = server.present_clock();
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                61,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                now + 2,
                0,
                0,
                &[],
            ),
        );
        // Alter the admitted pixels, then free the XID and reuse it for a
        // different pixmap before the due tick.
        fill(
            &mut pair.client,
            &mut server,
            pixmap,
            blue,
            0x0000_00FF,
            &[(0, 0, 4, 4)],
        );
        pair.client
            .send_and_pump(&mut server, &core_wire::free_pixmap(order, pixmap));
        create_pixmap(&mut pair.client, &mut server, pixmap, 4, 4);
        fill(
            &mut pair.client,
            &mut server,
            pixmap,
            green,
            0x0000_FF00,
            &[(0, 0, 4, 4)],
        );
        asleep_until_due(&server, now + 2);
        drain_events(&mut pair.client, &mut server, present);
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 0, 0) == 0x0000_00FF,
            "{order:?} the queued copy read the replacement pixmap"
        );

        // Target destruction cancels the copy and its events.
        let victim = pair.client.xid(0x620);
        let other_pixmap = pair.client.xid(0x621);
        create_window(
            &mut pair.client,
            &mut server,
            root,
            victim,
            0,
            0,
            4,
            4,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        create_pixmap(&mut pair.client, &mut server, other_pixmap, 2, 2);
        let (_, now) = server.present_clock();
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                victim,
                other_pixmap,
                62,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                now + 2,
                0,
                0,
                &[],
            ),
        );
        pair.client
            .send_and_pump(&mut server, &core_wire::destroy_window(order, victim));
        asleep_until_due(&server, now + 2);
        ensure!(
            drain_events(&mut pair.client, &mut server, present).is_empty(),
            "{order:?} a destroyed target still completed"
        );
        // An auxiliary window destroyed before the tick loses only its
        // delivery.
        let aux = pair.client.xid(0x630);
        create_window(
            &mut pair.client,
            &mut server,
            root,
            aux,
            0,
            0,
            4,
            4,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        let aux_ctx = pair.client.xid(0x631);
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, aux_ctx, aux, MASK_COMPLETE),
        );
        let (_, now) = server.present_clock();
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                63,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                now + 2,
                0,
                0,
                &[(aux, 99)],
            ),
        );
        pair.client
            .send_and_pump(&mut server, &core_wire::destroy_window(order, aux));
        // Reusing the XID before the tick must not revive the old delivery.
        create_window(
            &mut pair.client,
            &mut server,
            root,
            aux,
            0,
            0,
            4,
            4,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, aux_ctx, aux, MASK_COMPLETE),
        );
        asleep_until_due(&server, now + 2);
        let records = drain_events(&mut pair.client, &mut server, present);
        ensure!(
            records
                .iter()
                .any(|record| matches!(record, PresentRecord::Complete { serial: 63, window: w, .. } if *w == window))
                && !records.iter().any(|record| matches!(record, PresentRecord::Complete { window: w, .. } if *w == aux)),
            "{order:?} an auxiliary destruction or XID reuse revived a delivery: {records:?}"
        );
        // The replacement window still receives a new operation's Complete.
        let (_, now) = server.present_clock();
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                now + 2,
                0,
                0,
                &[(aux, 101)],
            ),
        );
        asleep_until_due(&server, now + 2);
        let records = drain_events(&mut pair.client, &mut server, present);
        ensure!(
            records.iter().any(|record| matches!(
                record,
                PresentRecord::Complete { window: w, serial: 101, .. } if *w == aux
            )),
            "{order:?} the replacement auxiliary window missed its own Complete: {records:?}"
        );
        // Disconnecting the requester cancels its queued work.
        let mut quitter = Client::connect(&mut server, order);
        let (quitter_present, _, _) =
            extension_identity(&mut quitter, &mut server, order, b"Present").unwrap();
        quitter.send_and_pump(
            &mut server,
            &present_query_version(order, quitter_present, 1, 0),
        );
        let (_, now) = server.present_clock();
        quitter.send_and_pump(
            &mut server,
            &notify_msc(order, quitter_present, window, 64, now + 2, 0, 0),
        );
        drop(quitter);
        server.run_until_idle();
        asleep_until_due(&server, now + 2);
        ensure!(
            drain_events(&mut pair.client, &mut server, present)
                .iter()
                .all(|record| !matches!(record, PresentRecord::Complete { serial: 64, .. })),
            "{order:?} a disconnected requester still completed"
        );
    }
    Ok(())
}

/// AC-108 / TC-179, TC-180: frame credit never delays or repeats the X11
/// copy, and a hidden window keeps its backing without a visible frame.
pub fn frame_credit__cannot_delay_or_repeat_the_copy() -> Result<(), String> {
    let order = Order::Le;
    let mut server = embedded_server(1, 1);
    let mut pair = attach(&mut server, order);
    negotiate(&mut server, &mut pair);
    let present = pair.present;
    let window = pair.client.xid(0x700);
    let pixmap = pair.client.xid(0x701);
    let red = pair.client.xid(0x702);
    let green = pair.client.xid(0x703);
    let root = pair.client.root;
    create_window(
        &mut pair.client,
        &mut server,
        root,
        window,
        0,
        0,
        8,
        8,
        INPUT_OUTPUT,
        &WindowAttributes {
            background_pixel: Some(0),
            ..WindowAttributes::default()
        },
    );
    create_pixmap(&mut pair.client, &mut server, pixmap, 8, 8);
    fill(
        &mut pair.client,
        &mut server,
        pixmap,
        red,
        0x00FF_0000,
        &[(0, 0, 8, 8)],
    );
    map(&mut pair.client, &mut server, window);
    let Some((surface, held, width, _, _)) = pop_frame(&mut server) else {
        return Err("mapping did not publish a frame".into());
    };
    let held_bytes = server
        .frame_pixels(held)
        .ok_or_else(|| "held lease has no pixels".to_string())?
        .to_vec();
    ensure!(
        pixel(&held_bytes, width, 1, 1) == [0, 0, 0],
        "the initial lease is not the window background"
    );
    let ctx = pair.client.xid(0x710);
    pair.client.send_and_pump(
        &mut server,
        &select_input(order, present, ctx, window, MASK_COMPLETE | MASK_IDLE),
    );
    let (_, now) = server.present_clock();
    pair.client.send_and_pump(
        &mut server,
        &present_pixmap(
            order,
            present,
            window,
            pixmap,
            71,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            now + 1,
            0,
            0,
            &[],
        ),
    );
    asleep_until_due(&server, now + 1);
    for _ in 0..16 {
        server.dispatch(4096);
    }
    // Pixels and both events arrive while the only credit is the held lease.
    ensure!(
        read_pixel(&mut pair.client, &mut server, window, 0, 0) == 0x00FF_0000,
        "the copy waited for frame credit"
    );
    let records = wait_until(&mut pair.client, &mut server, present, 2);
    ensure!(
        matches!(records[0], PresentRecord::Idle { .. })
            && matches!(records[1], PresentRecord::Complete { serial: 71, .. }),
        "the copy did not report Idle then Complete under held credit"
    );
    // Reusing the source after Idle cannot change the held frame bytes.
    fill(
        &mut pair.client,
        &mut server,
        pixmap,
        green,
        0x0000_FF00,
        &[(0, 0, 8, 8)],
    );
    ensure!(
        server.frame_pixels(held).unwrap() == held_bytes.as_slice(),
        "reusing the source changed a leased frame"
    );
    // Releasing the credit publishes the pending damage without a new copy
    // or notification.
    ensure!(
        server.finish_frame(held) == Status::Ok,
        "returning the lease failed"
    );
    let Some((_, token, width, _, damage)) = pop_frame(&mut server) else {
        return Err("released credit published no frame".into());
    };
    let bytes = server
        .frame_pixels(token)
        .ok_or_else(|| "published lease has no pixels".to_string())?
        .to_vec();
    ensure!(
        pixel(&bytes, width, 3, 3) == [255, 0, 0],
        "the published frame missed the copied pixels"
    );
    ensure!(
        damage_covers(&damage, 3, 3),
        "the published frame omitted the copied damage"
    );
    ensure!(
        !pair.client.has_pending(),
        "releasing credit repeated an X notification"
    );
    let _ = surface;
    ensure!(
        server.finish_frame(token) == Status::Ok,
        "the second lease did not return"
    );

    // A copy due while the window is unmapped still completes and updates the
    // backing; remapping shows it without a new copy.
    let (_, now) = server.present_clock();
    pair.client.send_and_pump(
        &mut server,
        &present_pixmap(
            order,
            present,
            window,
            pixmap,
            72,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            now + 2,
            0,
            0,
            &[],
        ),
    );
    pair.client.send_and_pump(
        &mut server,
        &Raw::new()
            .u8(10)
            .u8(0)
            .u16(order, 2)
            .u32(order, window)
            .done(),
    );
    while server.pop_host_event().is_some() {}
    asleep_until_due(&server, now + 2);
    let records = wait_until(&mut pair.client, &mut server, present, 2);
    ensure!(
        records
            .iter()
            .any(|record| matches!(record, PresentRecord::Complete { serial: 72, .. })),
        "a hidden copy did not complete"
    );
    ensure!(
        server.pop_host_event().is_none(),
        "a hidden copy published a host frame"
    );
    map(&mut pair.client, &mut server, window);
    let Some((_, token, width, _, _)) = pop_frame(&mut server) else {
        return Err("remapping published no frame".into());
    };
    let bytes = server
        .frame_pixels(token)
        .ok_or_else(|| "remapped lease has no pixels".to_string())?
        .to_vec();
    ensure!(
        pixel(&bytes, width, 0, 0) == [0, 255, 0],
        "remapping did not show the committed backing"
    );
    ensure!(
        server.finish_frame(token) == Status::Ok,
        "the remap lease did not return"
    );

    // NotifyMSC sends only Complete and publishes no frame or pixel write.
    let (_, now) = server.present_clock();
    pair.client.send_and_pump(
        &mut server,
        &notify_msc(order, present, window, 73, now + 1, 0, 0),
    );
    asleep_until_due(&server, now + 1);
    let records = wait_until(&mut pair.client, &mut server, present, 1);
    ensure!(
        matches!(
            &records[0],
            PresentRecord::Complete {
                kind: COMPLETE_KIND_NOTIFY_MSC,
                ..
            }
        ),
        "NotifyMSC sent a non-complete record"
    );
    ensure!(
        server.pop_host_event().is_none(),
        "NotifyMSC published a host frame"
    );
    Ok(())
}

fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    frame_pixel(pixels, width, x, y)
}

/// AC-109 / TC-181, TC-182: framed rejections name the operand and leave
/// pixels, subscriptions and queued work unchanged.
pub fn rejected_presents__leave_state_unchanged() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let mut pair = attach(&mut server, order);
        negotiate(&mut server, &mut pair);
        let present = pair.present;
        let window = pair.client.xid(0x800);
        let aux = pair.client.xid(0x801);
        let pixmap = pair.client.xid(0x802);
        let bitmap = pair.client.xid(0x803);
        let input_only = pair.client.xid(0x804);
        let root = pair.client.root;
        create_window(
            &mut pair.client,
            &mut server,
            root,
            window,
            0,
            0,
            8,
            8,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0x00AA_BBCC),
                ..WindowAttributes::default()
            },
        );
        create_window(
            &mut pair.client,
            &mut server,
            root,
            aux,
            0,
            0,
            4,
            4,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        create_window(
            &mut pair.client,
            &mut server,
            root,
            input_only,
            0,
            0,
            4,
            4,
            INPUT_ONLY,
            &WindowAttributes::default(),
        );
        create_pixmap(&mut pair.client, &mut server, pixmap, 4, 4);
        pair.client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, bitmap, root, 4, 4),
        );
        map(&mut pair.client, &mut server, window);
        let ctx = pair.client.xid(0x810);
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, ctx, window, MASK_COMPLETE),
        );
        let before = read_pixel(&mut pair.client, &mut server, window, 0, 0);

        // A partial Notify entry is a BadLength frame.
        let mut partial = present_pixmap(
            order,
            present,
            window,
            pixmap,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            &[(aux, 1)],
        );
        partial[2..4].copy_from_slice(&order.put_u16(21));
        partial.extend_from_slice(&[0u8; 4]);
        let error = expect_error(&mut pair.client, &mut server, &partial);
        ensure!(
            error.code == ERROR_REQUEST || error.code == 16,
            "{order:?} a partial Notify list reported {}",
            error.code
        );
        // Invalid schedules.
        let (_, clock) = server.present_clock();
        for (target, divisor, remainder) in [(0, 0, 5), (0, 2, 2), (clock + 10, 3, 7)] {
            let error = expect_error(
                &mut pair.client,
                &mut server,
                &present_pixmap(
                    order,
                    present,
                    window,
                    pixmap,
                    2,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    target,
                    divisor,
                    remainder,
                    &[],
                ),
            );
            ensure!(
                error.code == ERROR_VALUE,
                "{order:?} schedule {target}/{divisor}/{remainder} reported {}",
                error.code
            );
        }
        // Unsupported options and hardware operands.
        for (crtc, wait, idle, options, bad) in [
            (0u32, 0u32, 0u32, 1u32, 1u32),
            (0, 0, 0, 4, 4),
            (3, 0, 0, 0, 3),
            (0, 5, 0, 0, 5),
            (0, 0, 6, 0, 6),
        ] {
            let error = expect_error(
                &mut pair.client,
                &mut server,
                &present_pixmap(
                    order,
                    present,
                    window,
                    pixmap,
                    3,
                    0,
                    0,
                    0,
                    0,
                    crtc,
                    wait,
                    idle,
                    options,
                    0,
                    0,
                    0,
                    &[],
                ),
            );
            ensure!(
                error.code == ERROR_VALUE && error.bad_value == bad,
                "{order:?} hardware operand reported {} bad {:#x}, want {bad:#x}",
                error.code,
                error.bad_value
            );
        }
        // A foreign region is BadRegion.
        let mut other = Client::connect(&mut server, order);
        let (other_present, _, _) =
            extension_identity(&mut other, &mut server, order, b"Present").unwrap();
        other.send_and_pump(
            &mut server,
            &present_query_version(order, other_present, 1, 0),
        );
        let foreign = other.xid(0x820);
        other.send_and_pump(
            &mut server,
            &xfixes::create_region(
                order,
                pair.xfixes,
                foreign,
                &[crate::shape_wire::rect(0, 0, 1, 1)],
            ),
        );
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                4,
                foreign,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == pair.xfixes_error && error.bad_value == foreign,
            "{order:?} a foreign region reported {} bad {:#x}",
            error.code,
            error.bad_value
        );
        // Missing and wrong-type operands.
        let missing = pair.client.xid(0x8F0);
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &present_pixmap(
                order,
                present,
                missing,
                pixmap,
                5,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_WINDOW && error.bad_value == missing,
            "{order:?} an absent window reported {}",
            error.code
        );
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &present_pixmap(
                order,
                present,
                pixmap,
                pixmap,
                6,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_WINDOW,
            "{order:?} a pixmap used as a window reported {}",
            error.code
        );
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                missing,
                7,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_PIXMAP && error.bad_value == missing,
            "{order:?} an absent pixmap reported {}",
            error.code
        );
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                bitmap,
                8,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_MATCH,
            "{order:?} a depth mismatch reported {}",
            error.code
        );
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &present_pixmap(
                order,
                present,
                input_only,
                pixmap,
                9,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_MATCH,
            "{order:?} InputOnly reported {}",
            error.code
        );
        // A missing auxiliary window rejects the whole request.
        let error = expect_error(
            &mut pair.client,
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                10,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[(missing, 1)],
            ),
        );
        ensure!(
            error.code == ERROR_WINDOW && error.bad_value == missing,
            "{order:?} an absent Notify window reported {}",
            error.code
        );
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 0, 0) == before,
            "{order:?} a rejected request changed pixels"
        );
        ensure!(
            !pair.client.has_pending(),
            "{order:?} a rejected request queued an event"
        );
        // A valid retry still works after every rejection.
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                11,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        asleep_until_due(&server, 1);
        let records = drain_events(&mut pair.client, &mut server, present);
        ensure!(
            records
                .iter()
                .any(|record| matches!(record, PresentRecord::Complete { serial: 11, .. })),
            "{order:?} a valid retry did not complete"
        );
        // Exhausted pending work rejects further admission with BadAlloc.
        let (_, now) = server.present_clock();
        let mut exhausted = None;
        for _ in 0..400 {
            pair.client.send_and_pump(
                &mut server,
                &notify_msc(order, present, window, 900, now + 100_000, 0, 0),
            );
            if pair.client.has_pending() {
                let packet = pair.client.packet();
                exhausted = Some(crate::session::parse_error(order, &packet));
                break;
            }
        }
        let error = exhausted
            .ok_or_else(|| format!("{order:?} pending present work never reached its bound"))?;
        ensure!(
            error.code == ERROR_ALLOC,
            "{order:?} exhausted pending work reported {}",
            error.code
        );
    }
    Ok(())
}

/// AC-110 / TC-183: DAMAGE follows the committed pixel write, not a frame or
/// a lease return.
pub fn damage__tracks_the_present_write_not_display_feedback() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = embedded_server(1, 1);
        let mut pair = attach(&mut server, order);
        negotiate(&mut server, &mut pair);
        let present = pair.present;
        let damage = pair.damage;
        let window = pair.client.xid(0x900);
        let pixmap = pair.client.xid(0x901);
        let root = pair.client.root;
        create_window(
            &mut pair.client,
            &mut server,
            root,
            window,
            0,
            0,
            8,
            8,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0),
                ..WindowAttributes::default()
            },
        );
        create_pixmap(&mut pair.client, &mut server, pixmap, 4, 4);
        map(&mut pair.client, &mut server, window);
        // Hold the only credit so no frame is published during the copy.
        let Some((_, held, _, _, _)) = pop_frame(&mut server) else {
            return Err(format!("{order:?} mapping published no frame"));
        };
        let monitor = pair.client.xid(0x910);
        pair.client.send_and_pump(
            &mut server,
            &xfixes::damage_create(order, damage, monitor, window, 1),
        );
        while pair.client.has_pending() {
            let _ = pair.client.event();
        }
        // Clear the initial coverage before the Present write.
        pair.client.send_and_pump(
            &mut server,
            &xfixes::damage_subtract(order, damage, monitor, 0, 0),
        );
        while pair.client.has_pending() {
            let _ = pair.client.event();
        }
        let update = pair.client.xid(0x920);
        pair.client.send_and_pump(
            &mut server,
            &xfixes::create_region(
                order,
                pair.xfixes,
                update,
                &[crate::shape_wire::rect(1, 1, 2, 2)],
            ),
        );
        let (_, now) = server.present_clock();
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                91,
                0,
                update,
                0,
                0,
                0,
                0,
                0,
                0,
                now + 1,
                0,
                0,
                &[],
            ),
        );
        asleep_until_due(&server, now + 1);
        for _ in 0..8 {
            server.dispatch(4096);
        }
        assert!(
            pair.client.has_pending(),
            "{order:?} no DAMAGE before the token return"
        );
        let event = pair.client.event();
        let report = xfixes::parse_damage_event(order, &event);
        ensure!(
            report.level == 1
                && report.damage == monitor
                && report.area == crate::shape_wire::rect(1, 1, 2, 2),
            "{order:?} present DAMAGE area is {:?}",
            report.area
        );
        // An empty copy writes no pixels and adds no DAMAGE.
        let empty = pair.client.xid(0x921);
        pair.client.send_and_pump(
            &mut server,
            &xfixes::create_region(order, pair.xfixes, empty, &[]),
        );
        let (_, now) = server.present_clock();
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                92,
                0,
                empty,
                0,
                0,
                0,
                0,
                0,
                0,
                now + 1,
                0,
                0,
                &[],
            ),
        );
        asleep_until_due(&server, now + 1);
        for _ in 0..8 {
            server.dispatch(4096);
        }
        ensure!(
            !pair.client.has_pending(),
            "{order:?} an empty copy added DAMAGE"
        );
        // The lease return alone adds nothing either.
        ensure!(
            server.finish_frame(held) == Status::Ok,
            "{order:?} the held lease did not return"
        );
        ensure!(
            !pair.client.has_pending(),
            "{order:?} a lease return produced DAMAGE"
        );
        while let Some(event) = server.pop_host_event() {
            if let HostEvent::Frame { token, .. } = event {
                let _ = server.finish_frame(token.0);
            }
        }
    }
    Ok(())
}

/// AC-111 / TC-184: present frames belong to the existing surface identity,
/// damage is surface-local, and retirement keeps leases immutable.
pub fn surface_identity__frames_follow_present_and_retire() -> Result<(), String> {
    let order = Order::Le;
    let mut server = embedded_server(4, 8);
    let mut pair = attach(&mut server, order);
    negotiate(&mut server, &mut pair);
    let present = pair.present;
    let top = pair.client.xid(0xA00);
    let child = pair.client.xid(0xA01);
    let pixmap = pair.client.xid(0xA02);
    let root = pair.client.root;
    create_window(
        &mut pair.client,
        &mut server,
        root,
        top,
        0,
        0,
        20,
        20,
        INPUT_OUTPUT,
        &WindowAttributes {
            background_pixel: Some(0),
            ..WindowAttributes::default()
        },
    );
    create_window(
        &mut pair.client,
        &mut server,
        top,
        child,
        5,
        5,
        4,
        4,
        INPUT_OUTPUT,
        &WindowAttributes {
            background_pixel: Some(0),
            ..WindowAttributes::default()
        },
    );
    create_pixmap(&mut pair.client, &mut server, pixmap, 4, 4);
    let red = pair.client.xid(0xA03);
    fill(
        &mut pair.client,
        &mut server,
        pixmap,
        red,
        0x00FF_0000,
        &[(0, 0, 4, 4)],
    );
    map(&mut pair.client, &mut server, top);
    let mut surface = None;
    while let Some(event) = server.pop_host_event() {
        match event {
            HostEvent::Frame { token, .. } => {
                let _ = server.finish_frame(token.0);
            }
            HostEvent::Upsert { surface: id, .. } => surface = Some(id),
            _ => {}
        }
    }
    let surface = surface.ok_or_else(|| "mapping published no surface".to_string())?;
    map(&mut pair.client, &mut server, child);
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame { token, .. } = event {
            let _ = server.finish_frame(token.0);
        }
    }
    let ctx = pair.client.xid(0xA10);
    pair.client.send_and_pump(
        &mut server,
        &select_input(order, present, ctx, child, MASK_COMPLETE),
    );
    let (_, now) = server.present_clock();
    pair.client.send_and_pump(
        &mut server,
        &present_pixmap(
            order,
            present,
            child,
            pixmap,
            101,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            now + 1,
            0,
            0,
            &[],
        ),
    );
    asleep_until_due(&server, now + 1);
    for _ in 0..8 {
        server.dispatch(4096);
    }
    let Some((frame_surface, token, width, _, damage)) = pop_frame(&mut server) else {
        return Err("a present into a child published no frame".into());
    };
    ensure!(
        frame_surface == surface,
        "Present created a second surface for the child"
    );
    ensure!(
        damage_covers(&damage, 5, 5) && damage_covers(&damage, 8, 8),
        "damage is not in surface coordinates: {damage:?}"
    );
    let bytes = server
        .frame_pixels(token)
        .ok_or_else(|| "surface lease has no pixels".to_string())?
        .to_vec();
    ensure!(
        frame_pixel(&bytes, width, 6, 6) == [255, 0, 0],
        "the surface frame missed the child's copied pixels"
    );
    let records = drain_events(&mut pair.client, &mut server, present);
    ensure!(
        records
            .iter()
            .any(|record| matches!(record, PresentRecord::Complete { serial: 101, .. })),
        "the child copy did not complete"
    );
    // Retire the surface with both a delivered lease and a due operation.
    let lease = token;
    let (_, now) = server.present_clock();
    pair.client.send_and_pump(
        &mut server,
        &present_pixmap(
            order,
            present,
            child,
            pixmap,
            102,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            now + 3,
            0,
            0,
            &[],
        ),
    );
    pair.client
        .send_and_pump(&mut server, &core_wire::destroy_window(order, top));
    let mut destroyed = false;
    let mut stale_lease = false;
    while let Some(event) = server.pop_host_event() {
        match event {
            HostEvent::Destroy { surface: id } => {
                destroyed = surface == id;
            }
            HostEvent::Frame { token, .. } => {
                if server.finish_frame(token.0) == Status::Stale {
                    stale_lease = true;
                }
            }
            _ => {}
        }
    }
    ensure!(destroyed, "retiring the surface published no DESTROY");
    ensure!(
        server.finish_frame(lease) == Status::Stale,
        "retiring the surface did not make the lease stale"
    );
    let _ = stale_lease;
    asleep_until_due(&server, 1);
    for _ in 0..8 {
        server.dispatch(4096);
    }
    ensure!(
        server.pop_host_event().is_none(),
        "a retired surface published a late frame"
    );
    // A replacement with the same XID gets its own identity and pixels.
    create_window(
        &mut pair.client,
        &mut server,
        root,
        top,
        0,
        0,
        20,
        20,
        INPUT_OUTPUT,
        &WindowAttributes {
            background_pixel: Some(0x0000_FFFF),
            ..WindowAttributes::default()
        },
    );
    map(&mut pair.client, &mut server, top);
    let mut replacement = None;
    while let Some(event) = server.pop_host_event() {
        match event {
            HostEvent::Upsert { surface: id, .. } => replacement = Some(id),
            HostEvent::Frame { token, .. } => {
                let bytes = server
                    .frame_pixels(token.0)
                    .ok_or_else(|| "replacement lease has no pixels".to_string())?
                    .to_vec();
                ensure!(
                    frame_pixel(&bytes, 20, 6, 6) == [0, 255, 255],
                    "the replacement surface inherited old pixels"
                );
                let _ = server.finish_frame(token.0);
            }
            _ => {}
        }
    }
    ensure!(
        replacement.is_some() && replacement != Some(surface),
        "the replacement reused the retired surface identity"
    );
    ensure!(
        !pair.client.has_pending(),
        "a late operation published an event on the replacement"
    );
    Ok(())
}

/// AC-104 / TC-172: an edge-crossing update on a SHAPE window with a child
/// clips to the shape and preserves every pixel outside the copy.
pub fn present_copy__shape_clip_preserves_pixels_outside() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions_embedded(
            ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE | xserver_core::ENABLED_SHAPE,
            false,
        );
        let mut pair = attach(&mut server, order);
        negotiate(&mut server, &mut pair);
        let (shape_major, _, _) =
            extension_identity(&mut pair.client, &mut server, order, b"SHAPE").expect("SHAPE");
        let present = pair.present;
        let window = pair.client.xid(0xB00);
        let child = pair.client.xid(0xB01);
        let pixmap = pair.client.xid(0xB02);
        let root = pair.client.root;
        create_window(
            &mut pair.client,
            &mut server,
            root,
            window,
            0,
            0,
            16,
            16,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0x0011_2233),
                ..WindowAttributes::default()
            },
        );
        create_window(
            &mut pair.client,
            &mut server,
            window,
            child,
            6,
            2,
            4,
            4,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0x0000_00AA),
                ..WindowAttributes::default()
            },
        );
        map(&mut pair.client, &mut server, child);
        map(&mut pair.client, &mut server, window);
        pair.client.send_and_pump(
            &mut server,
            &crate::shape_wire::rectangles(
                order,
                shape_major,
                crate::shape_wire::OP_SET,
                crate::shape_wire::KIND_BOUNDING,
                crate::shape_wire::ORDERING_UNSORTED,
                window,
                0,
                0,
                &[crate::shape_wire::rect(0, 0, 8, 16)],
            ),
        );
        create_pixmap(&mut pair.client, &mut server, pixmap, 16, 16);
        let red = pair.client.xid(0xB03);
        fill(
            &mut pair.client,
            &mut server,
            pixmap,
            red,
            0x00FF_0000,
            &[(0, 0, 16, 16)],
        );
        let update = pair.client.xid(0xB04);
        pair.client.send_and_pump(
            &mut server,
            &xfixes::create_region(
                order,
                pair.xfixes,
                update,
                &[crate::shape_wire::rect(6, -2, 20, 20)],
            ),
        );
        let ctx = pair.client.xid(0xB05);
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, ctx, window, MASK_COMPLETE),
        );
        let (_, now) = server.present_clock();
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                111,
                0,
                update,
                0,
                0,
                0,
                0,
                0,
                0,
                now + 2,
                0,
                0,
                &[],
            ),
        );
        asleep_until_due(&server, now + 2);
        let records = drain_events(&mut pair.client, &mut server, present);
        ensure!(
            records
                .iter()
                .any(|record| matches!(record, PresentRecord::Complete { serial: 111, .. })),
            "{order:?} the shaped copy did not complete"
        );
        // Inside the shape and update: copied. Over the child: its pixels.
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 7, 1) == 0x00FF_0000,
            "{order:?} the shaped copy missed an inside pixel"
        );
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 7, 3) == 0x0000_00AA,
            "{order:?} the copy overwrote the child"
        );
        // Outside the update keeps the backing; outside the effective
        // bounding reads as the shape cut-out.
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 2, 2) == 0x0011_2233,
            "{order:?} the shaped copy wrote outside its update"
        );
        for (x, y) in [(8, 5), (15, 15)] {
            ensure!(
                read_pixel(&mut pair.client, &mut server, window, x, y) == 0,
                "{order:?} the shaped copy wrote ({x},{y}) outside its shape"
            );
        }
        // The child's backing was preserved under the copied area.
        pair.client.send_and_pump(
            &mut server,
            &Raw::new()
                .u8(10)
                .u8(0)
                .u16(order, 2)
                .u32(order, child)
                .done(),
        );
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 7, 3) == 0x0011_2233,
            "{order:?} the shaped copy bypassed child clipping"
        );
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 7, 8) == 0x00FF_0000,
            "{order:?} the shaped copy missed the lower inside area"
        );
        // Remove the shape so the backing outside the former bounding is
        // readable; a copy that ignored the SHAPE clip would have written red
        // into it.
        pair.client.send_and_pump(
            &mut server,
            &crate::shape_wire::mask(
                order,
                shape_major,
                crate::shape_wire::OP_SET,
                crate::shape_wire::KIND_BOUNDING,
                window,
                0,
                0,
                0,
            ),
        );
        for (x, y) in [(8, 5), (15, 15)] {
            ensure!(
                read_pixel(&mut pair.client, &mut server, window, x, y) == 0x0011_2233,
                "{order:?} the copy wrote ({x},{y}) beyond the SHAPE clip"
            );
        }
        ensure!(
            read_pixel(&mut pair.client, &mut server, window, 7, 1) == 0x00FF_0000,
            "{order:?} removing the shape lost the copied pixels"
        );
    }
    Ok(())
}

fn logical_present_server() -> Server {
    let descriptors = select(ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE).unwrap();
    let mut registry = xserver_core::ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).unwrap();
    }
    let mut config = xserver_core::ServerConfig::new(crate::session::COOKIE);
    config.registry = registry;
    config.root_width = 640;
    config.root_height = 480;
    config.root_width_mm = 160;
    config.root_height_mm = 120;
    config.profiles = xserver_core::PROFILE_RANDR_LOGICAL;
    config.embedded = true;
    let mut server = Server::new(config).expect("logical present server starts");
    // No active logical output: PresentPixmap must complete as Skip, keeping
    // pixels and returning the Idle ticket (C-X06-COMMIT).
    assert_eq!(
        server.submit_topology_v2(2, [640, 480, 160, 120], Vec::new()),
        0,
        "no-active topology commits"
    );
    server
}

/// C-X06-COMMIT: without active outputs a Present pixmap completes with the
/// Skip mode and normal Idle, leaving the destination pixels unchanged.
pub fn no_active_output__present_pixmap_completes_as_skip() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = logical_present_server();
        let mut pair = attach(&mut server, order);
        negotiate(&mut server, &mut pair);
        let present = pair.present;
        let window = pair.client.xid(0x340);
        let pixmap = pair.client.xid(0x341);
        let context = pair.client.xid(0x342);
        let attrs = WindowAttributes {
            background_pixel: Some(0x0000_00FF),
            ..WindowAttributes::default()
        };
        let root = pair.client.root;
        create_window(
            &mut pair.client,
            &mut server,
            root,
            window,
            0,
            0,
            8,
            8,
            INPUT_OUTPUT,
            &attrs,
        );
        map(&mut pair.client, &mut server, window);
        create_pixmap(&mut pair.client, &mut server, pixmap, 8, 8);
        let gc = pair.client.xid(0x343);
        fill(
            &mut pair.client,
            &mut server,
            pixmap,
            gc,
            0x00FF_0000,
            &[(0, 0, 8, 8)],
        );
        let before = read_pixel(&mut pair.client, &mut server, window, 0, 0);
        ensure!(
            before == 0x0000_00FF,
            "{order:?} window background was not blue"
        );
        pair.client.send_and_pump(
            &mut server,
            &select_input(order, present, context, window, MASK_COMPLETE | MASK_IDLE),
        );
        pair.client.send_and_pump(
            &mut server,
            &present_pixmap(
                order,
                present,
                window,
                pixmap,
                7,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &[],
            ),
        );
        asleep_until_due(&server, 1);
        let records = wait_until(&mut pair.client, &mut server, present, 2);
        let skipped = records.iter().any(|record| {
            matches!(
                record,
                PresentRecord::Complete {
                    kind: COMPLETE_KIND_PIXMAP,
                    mode: 2,
                    window: w,
                    serial: 7,
                    ..
                } if *w == window
            )
        });
        ensure!(
            skipped,
            "{order:?} PresentPixmap did not complete with Skip: {records:?}"
        );
        let idle = records.iter().any(|record| {
            matches!(
                record,
                PresentRecord::Idle { window: w, serial: 7, pixmap: p, .. }
                    if *w == window && *p == pixmap
            )
        });
        ensure!(
            idle,
            "{order:?} PresentPixmap did not return its Idle ticket: {records:?}"
        );
        let after = read_pixel(&mut pair.client, &mut server, window, 0, 0);
        ensure!(
            after == before,
            "{order:?} Skip mode changed the destination pixels ({before:#08x} -> {after:#08x})"
        );
    }
    Ok(())
}
