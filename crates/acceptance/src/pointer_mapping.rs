//! Core `GetPointerMapping` (117) behavior (C-172, AC-171, TC-278).
//!
//! Requests and replies are assembled from fixed byte offsets; the tests
//! never call the library's own codecs.

use xserver_core::{Server, Status};

use crate::core_wire::{self, WindowAttributes, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{self, Client};
use crate::wirebytes::{Order, Raw};

const GET_POINTER_MAPPING: u8 = 117;
const SET_POINTER_MAPPING: u8 = 116;
const GET_MODIFIER_MAPPING: u8 = 119;
const BAD_REQUEST: u8 = 1;
const BAD_LENGTH: u8 = 16;

const INPUT_MOTION: u32 = 1;
const INPUT_BUTTON_PRESS: u32 = 2;
const INPUT_BUTTON_RELEASE: u32 = 3;
const INPUT_ACTIVATE: u32 = 6;

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

/// The identity X button map: buttons 1 through 5 map to themselves (C-172).
const IDENTITY: [u8; 5] = [1, 2, 3, 4, 5];

/// `GetPointerMapping` (117): no request body, one four-byte unit.
fn request(order: Order) -> Vec<u8> {
    Raw::new()
        .u8(GET_POINTER_MAPPING)
        .u8(0)
        .u16(order, 1)
        .done()
}

/// A complete `GetPointerMapping` frame whose declared size is the caller's.
fn misframed(order: Order, units: u16, body: &[u8]) -> Vec<u8> {
    Raw::new()
        .u8(GET_POINTER_MAPPING)
        .u8(0)
        .u16(order, units)
        .raw(body)
        .done()
}

fn set_input_focus(order: Order, window: u32, time: u32, revert_to: u8) -> Vec<u8> {
    Raw::new()
        .u8(42)
        .u8(revert_to)
        .u16(order, 3)
        .u32(order, window)
        .u32(order, time)
        .done()
}

fn query_pointer(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(38)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

fn get_input_focus(order: Order) -> Vec<u8> {
    Raw::new().u8(43).u8(0).u16(order, 1).done()
}

fn query_keymap(order: Order) -> Vec<u8> {
    Raw::new().u8(44).u8(0).u16(order, 1).done()
}

fn drive(server: &mut Server) {
    for _ in 0..8 {
        server.dispatch(4096);
    }
}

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
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
}

/// Decode the reply of a successful `GetPointerMapping`: a 40-byte, single
/// packet reply whose data byte is `map_len` 5 and whose map runs 1 through 5
/// in wire order, padded with zeros, with one 8-byte list block.
fn expect_identity(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    context: &str,
) -> Result<Vec<u8>, String> {
    let reply = client.roundtrip(server, &request(order));
    ensure!(
        reply[0] == 1,
        "{context}: GetPointerMapping failed with type {} code {} major {}",
        reply[0],
        reply[1],
        reply.get(10).copied().unwrap_or(0)
    );
    ensure!(reply.len() == 40, "{context}: reply length {}", reply.len());
    ensure!(
        reply[1] as usize == IDENTITY.len(),
        "{context}: map_len {}",
        reply[1]
    );
    ensure!(
        order.u32(&reply[4..8]) == 2,
        "{context}: reply extra length {}",
        order.u32(&reply[4..8])
    );
    ensure!(
        reply[8..32].iter().all(|byte| *byte == 0),
        "{context}: reply padding is not zero"
    );
    ensure!(
        reply[32..37] == IDENTITY,
        "{context}: map {:?}",
        &reply[32..37]
    );
    ensure!(
        reply[37..40].iter().all(|byte| *byte == 0),
        "{context}: map padding is not zero"
    );
    ensure!(
        !client.has_pending(),
        "{context}: one read produced more than one packet"
    );
    Ok(reply)
}

fn expect_error(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
    major: u8,
    code: u8,
    context: &str,
) -> Result<(), String> {
    client.send_and_pump(server, request);
    let packet = client.packet();
    let error = session::parse_error(client.order, &packet);
    ensure!(
        error.code == code,
        "{context}: error code {}, expected {code}",
        error.code
    );
    ensure!(
        error.major == major && error.minor == 0,
        "{context}: error major {} minor {}",
        error.major,
        error.minor
    );
    Ok(())
}

/// AC-171 / C-172: every profile and both wire orders report the single
/// seat's identity button map as one 40-byte reply.
pub fn pointer_mapping__reports_the_identity_buttons() -> Result<(), String> {
    let cases = [
        ("core-only", 0u32, false),
        ("embedded seat active", 0, true),
        ("xkb", xserver_core::ENABLED_XKB, false),
    ];
    for (name, enabled, embedded) in cases {
        for order in ORDERS {
            let mut server = session::server_with_extensions_embedded(enabled, embedded);
            let mut client = Client::connect(&mut server, order);
            if embedded {
                ensure!(
                    server.inject_input(INPUT_ACTIVATE, 0, 0, 0, 0, 1) == Status::Ok,
                    "{name} {order:?}: seat activation rejected"
                );
                drive(&mut server);
            }
            expect_identity(
                &mut client,
                &mut server,
                order,
                &format!("{name} {order:?}"),
            )?;
        }
    }
    Ok(())
}

/// TC-278 / AC-171: the identity mapping read before and after nested focus
/// and pointer activity is the same, and no mapping change event is emitted.
pub fn pointer_mapping__survives_focus_and_pointer_activity() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::server_with_extensions_embedded(0, true);
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let window = client.xid(1);
        create_window(&mut client, &mut server, order, root, window, 0, 0, 40, 40);
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));

        let before = expect_identity(&mut client, &mut server, order, "before activity")?;

        ensure!(
            server.inject_input(INPUT_ACTIVATE, 10, 10, 0, 0, 1) == Status::Ok,
            "{order:?}: seat activation rejected"
        );
        drive(&mut server);
        let status = server.inject_input(INPUT_MOTION, 12, 12, 0, 0, 2);
        ensure!(
            status == Status::Ok,
            "{order:?}: motion returned {status:?}"
        );
        drive(&mut server);
        // Nested focus: no client selects FocusChange, so nothing is queued.
        client.send_and_pump(&mut server, &set_input_focus(order, window, 0, 0));
        let status = server.inject_input(INPUT_BUTTON_PRESS, 14, 14, 0, 1, 3);
        ensure!(
            status == Status::Ok,
            "{order:?}: button press returned {status:?}"
        );
        drive(&mut server);
        let status = server.inject_input(INPUT_BUTTON_RELEASE, 14, 14, 0, 1, 4);
        ensure!(
            status == Status::Ok,
            "{order:?}: button release returned {status:?}"
        );
        drive(&mut server);

        let after = expect_identity(&mut client, &mut server, order, "after activity")?;
        // Each reply carries its own request sequence in bytes 2..4; the
        // mapping and its length are the observable payload.
        ensure!(
            before[1] == after[1] && before[8..] == after[8..],
            "{order:?}: the mapping changed across focus and pointer activity"
        );
        ensure!(
            !client.has_pending(),
            "{order:?}: activity emitted a mapping change event"
        );
    }
    Ok(())
}

/// AC-171 / C-172: reading the mapping changes no session state, and the
/// read is available in both wire orders on the shared core dispatch.
pub fn pointer_mapping__leaves_session_state_unchanged() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::server_with_extensions_embedded(0, true);
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let window = client.xid(1);
        create_window(&mut client, &mut server, order, root, window, 0, 0, 40, 40);
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        ensure!(
            server.inject_input(INPUT_ACTIVATE, 20, 20, 0, 0, 1) == Status::Ok,
            "{order:?}: seat activation rejected"
        );
        drive(&mut server);
        ensure!(
            server.inject_input(INPUT_MOTION, 21, 22, 0, 0, 2) == Status::Ok,
            "{order:?}: motion rejected"
        );
        drive(&mut server);
        client.send_and_pump(&mut server, &set_input_focus(order, window, 0, 0));
        ensure!(
            server.inject_input(INPUT_BUTTON_PRESS, 0, 0, 0, 2, 3) == Status::Ok,
            "{order:?}: button press rejected"
        );
        drive(&mut server);

        let pointer = client.roundtrip(&mut server, &query_pointer(order, root));
        let focus = client.roundtrip(&mut server, &get_input_focus(order));
        let keymap = client.roundtrip(&mut server, &query_keymap(order));

        expect_identity(&mut client, &mut server, order, "read")?;

        let pointer_after = client.roundtrip(&mut server, &query_pointer(order, root));
        let focus_after = client.roundtrip(&mut server, &get_input_focus(order));
        let keymap_after = client.roundtrip(&mut server, &query_keymap(order));

        // Compare the observable payloads only; each reply carries its own
        // request sequence in bytes 2..4.
        ensure!(
            pointer[8..32] == pointer_after[8..32],
            "{order:?}: GetPointerMapping changed the pointer state"
        );
        ensure!(
            focus[1] == focus_after[1] && focus[8..12] == focus_after[8..12],
            "{order:?}: GetPointerMapping changed the focus"
        );
        ensure!(
            keymap[8..40] == keymap_after[8..40],
            "{order:?}: GetPointerMapping changed the key state"
        );
        ensure!(
            !client.has_pending(),
            "{order:?}: the state comparison left unread packets"
        );
    }
    Ok(())
}

/// C-172 keeps the mapping read-only: `SetPointerMapping` (116) and
/// `GetModifierMapping` (119) stay out, and a misframed read reports
/// `BadLength` without losing the stream.
pub fn pointer_mapping__stays_read_only_and_rejects_misframes() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::server_with_extensions(0);
        let mut client = Client::connect(&mut server, order);

        // A complete frame declaring two units is not this request's shape.
        expect_error(
            &mut client,
            &mut server,
            &misframed(order, 2, &[0u8; 4]),
            GET_POINTER_MAPPING,
            BAD_LENGTH,
            &format!("{order:?} misframed"),
        )?;
        expect_identity(&mut client, &mut server, order, "after misframe")?;

        // Neither pointer remapping nor modifier mapping is added (C-172).
        for opcode in [SET_POINTER_MAPPING, GET_MODIFIER_MAPPING] {
            let request = Raw::new().u8(opcode).u8(0).u16(order, 1).done();
            expect_error(
                &mut client,
                &mut server,
                &request,
                opcode,
                BAD_REQUEST,
                &format!("{order:?} opcode {opcode}"),
            )?;
        }
        expect_identity(&mut client, &mut server, order, "after excluded opcodes")?;
    }
    Ok(())
}
