//! Seat focus refusals and retired-window attribute errors (C-212, AC-214).
//!
//! Both rules already held before this change; these checks pin the exact wire
//! shapes a named application's close interval depends on (C-213).

use xserver_core::{Server, Status};

use crate::core_wire;
use crate::ensure;
use crate::session::{default_server, expect_error, Client};
use crate::wirebytes::{Order, Raw};

const ORDERS: [Order; 2] = [Order::Le, Order::Be];
const ERROR_BAD_WINDOW: u8 = 3;
const ERROR_BAD_VALUE: u8 = 2;
const ERROR_BAD_LENGTH: u8 = 16;
const ERROR_BAD_IMPLEMENTATION: u8 = 17;

const KEY_PRESS_MASK: u32 = 1 << 0;
const KEY_RELEASE_MASK: u32 = 1 << 1;
const KEY_PRESS: u8 = 2;
const KEY_RELEASE: u8 = 3;

const SEAT_ACTIVATE: u32 = 6;
const SEAT_DEACTIVATE: u32 = 7;
const INPUT_KEY_PRESS: u32 = 4;
const INPUT_KEY_RELEASE: u32 = 5;

/// Commit pending seat transitions, which only the host drive loop applies.
fn drive(server: &mut Server) {
    for _ in 0..8 {
        server.dispatch(4096);
    }
}

/// `SetInputFocus` (42) naming a window and a revert policy.
fn set_input_focus(order: Order, window: u32, revert_to: u8) -> Vec<u8> {
    Raw::new()
        .u8(42)
        .u8(revert_to)
        .u16(order, 3)
        .u32(order, window)
        .u32(order, 0)
        .done()
}

/// `GetInputFocus` (43); the reply carries revert at byte 1 and focus at 8.
fn get_input_focus(order: Order) -> Vec<u8> {
    Raw::new().u8(43).u8(0).u16(order, 1).done()
}

fn query_keymap(order: Order) -> Vec<u8> {
    Raw::new().u8(44).u8(0).u16(order, 1).done()
}

fn change_event_mask(order: Order, window: u32, mask: u32) -> Vec<u8> {
    Raw::new()
        .u8(2)
        .u8(0)
        .u16(order, 4)
        .u32(order, window)
        .u32(order, core_wire::CW_EVENT_MASK)
        .u32(order, mask)
        .done()
}

fn attributes(
    client: &mut Client,
    server: &mut Server,
    window: u32,
) -> core_wire::WindowAttributeReply {
    let order = client.order;
    let reply = client.roundtrip(server, &core_wire::get_window_attributes(order, window));
    core_wire::parse_window_attributes(order, &reply)
}

fn focus(client: &mut Client, server: &mut Server) -> (u8, u32) {
    let order = client.order;
    let reply = client.roundtrip(server, &get_input_focus(order));
    (reply[1], order.u32(&reply[8..12]))
}

/// One delivered core key event, checked against the focused window.
fn key_event(client: &mut Client, window: u32, kind: u8) -> Result<(), String> {
    let event = client.packet();
    let order = client.order;
    let target = order.u32(&event[12..16]);
    ensure!(
        event[0] == kind && target == window,
        "key event {} for {target:#x} instead of {kind} for {window:#x}",
        event[0]
    );
    Ok(())
}

fn key_down(client: &mut Client, server: &mut Server, keycode: u8) -> bool {
    let order = client.order;
    let reply = client.roundtrip(server, &query_keymap(order));
    reply[8 + usize::from(keycode) / 8] & (1 << (keycode % 8)) != 0
}

/// TC-331 / AC-214: an inactive seat refuses an otherwise valid focus request
/// with `BadImplementation`, leaving neutral focus and revert policy.
pub fn seat_focus__refuses_while_the_seat_is_inactive() -> Result<(), String> {
    for order in ORDERS {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                8,
                8,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes {
                    background_pixel: Some(0),
                    event_mask: Some(KEY_PRESS_MASK | KEY_RELEASE_MASK),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        assert_eq!(
            server.inject_input(SEAT_ACTIVATE, 2, 2, 0, 0, 1),
            Status::Ok
        );
        drive(&mut server);

        // A live viewable window takes focus while the seat is active.
        client.send_and_pump(&mut server, &set_input_focus(order, window, 1));
        ensure!(
            !client.has_pending(),
            "{order:?} the active-seat focus request answered"
        );
        let (revert, focused) = focus(&mut client, &mut server);
        ensure!(
            focused == window && revert == 1,
            "{order:?} the active seat focused {focused:#x} with revert {revert}"
        );
        assert_eq!(
            server.inject_input(INPUT_KEY_PRESS, 2, 2, 38, 0, 2),
            Status::Ok
        );
        drive(&mut server);
        key_event(&mut client, window, KEY_PRESS)?;
        ensure!(
            key_down(&mut client, &mut server, 38),
            "{order:?} the active seat lost a key press"
        );
        assert_eq!(
            server.inject_input(INPUT_KEY_RELEASE, 2, 2, 38, 0, 3),
            Status::Ok
        );
        drive(&mut server);
        key_event(&mut client, window, KEY_RELEASE)?;
        ensure!(
            !key_down(&mut client, &mut server, 38),
            "{order:?} the released key is still down"
        );

        // Deactivation commits on the live window: focus and revert go neutral.
        assert_eq!(
            server.inject_input(SEAT_DEACTIVATE, 0, 0, 0, 0, 4),
            Status::Ok
        );
        drive(&mut server);
        let (revert, focused) = focus(&mut client, &mut server);
        ensure!(
            focused == 0 && revert == 0,
            "{order:?} deactivation left focus {focused:#x} revert {revert}"
        );
        // The same otherwise valid request now reports `BadImplementation`.
        let error = expect_error(&mut client, &mut server, &set_input_focus(order, window, 1));
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION && error.major == 42 && error.minor == 0,
            "{order:?} the inactive-seat focus answered code {} opcode {}",
            error.code,
            error.major
        );
        // The rejection did not queue focus for activation, and the seat
        // refuses input until it is active again.
        let (revert, focused) = focus(&mut client, &mut server);
        ensure!(
            focused == 0 && revert == 0,
            "{order:?} the refusal set focus {focused:#x} revert {revert}"
        );
        ensure!(
            server.inject_input(INPUT_KEY_PRESS, 2, 2, 38, 0, 5) != Status::Ok,
            "{order:?} the inactive seat accepted input"
        );
        drive(&mut server);
        ensure!(
            !client.has_pending(),
            "{order:?} the inactive seat delivered stale input"
        );

        // Reactivation requires a fresh request; real input then works.
        assert_eq!(
            server.inject_input(SEAT_ACTIVATE, 2, 2, 0, 0, 6),
            Status::Ok
        );
        drive(&mut server);
        // Reactivation restores the seat but not a focus target: input applies
        // and is delivered to nobody until a fresh request arrives.
        assert_eq!(
            server.inject_input(INPUT_KEY_PRESS, 2, 2, 38, 0, 7),
            Status::Ok
        );
        drive(&mut server);
        ensure!(
            !client.has_pending(),
            "{order:?} input was delivered without a focus target"
        );
        assert_eq!(
            server.inject_input(INPUT_KEY_RELEASE, 2, 2, 38, 0, 8),
            Status::Ok
        );
        drive(&mut server);
        client.send_and_pump(&mut server, &set_input_focus(order, window, 1));
        ensure!(
            !client.has_pending(),
            "{order:?} the reactivated focus request answered"
        );
        assert_eq!(
            server.inject_input(INPUT_KEY_PRESS, 2, 2, 38, 0, 9),
            Status::Ok
        );
        drive(&mut server);
        key_event(&mut client, window, KEY_PRESS)?;
        ensure!(
            key_down(&mut client, &mut server, 38),
            "{order:?} the reactivated seat lost a key press"
        );
    }
    Ok(())
}

/// TC-332 / AC-214: a valid attribute update on a destroyed window reports
/// `BadWindow` with that XID in both seat cases, changing nothing.
pub fn retired_windows__reject_attribute_updates() -> Result<(), String> {
    for order in ORDERS {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                8,
                8,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        // The live window accepts the update.
        client.send_and_pump(
            &mut server,
            &change_event_mask(order, window, KEY_PRESS_MASK),
        );
        ensure!(!client.has_pending(), "{order:?} the live update answered");
        let live = attributes(&mut client, &mut server, window);
        ensure!(
            live.your_event_mask == KEY_PRESS_MASK,
            "{order:?} the live window selected {:#x}",
            live.your_event_mask
        );
        client.send_and_pump(&mut server, &core_wire::destroy_window(order, window));
        ensure!(!client.has_pending(), "{order:?} DestroyWindow answered");

        // Repeat the same valid update on the retired XID while the seat is
        // active and again while it is inactive.
        for (seat, time) in [(true, 1u64), (false, 2)] {
            if seat {
                assert_eq!(
                    server.inject_input(SEAT_ACTIVATE, 0, 0, 0, 0, time),
                    Status::Ok
                );
            } else {
                assert_eq!(
                    server.inject_input(SEAT_DEACTIVATE, 0, 0, 0, 0, time),
                    Status::Ok
                );
            }
            drive(&mut server);
            // Both the plain update and the close-interval shape — a sole
            // `CWEventMask=0` clear — name the retired window.
            for mask in [KEY_RELEASE_MASK, 0] {
                let error = expect_error(
                    &mut client,
                    &mut server,
                    &change_event_mask(order, window, mask),
                );
                ensure!(
                    error.code == ERROR_BAD_WINDOW
                        && error.bad_value == window
                        && error.major == 2
                        && error.minor == 0,
                    "{order:?} seat {seat}: the retired update answered code {} value {:#x}",
                    error.code,
                    error.bad_value
                );
                ensure!(
                    !client.has_pending(),
                    "{order:?} seat {seat}: the rejection emitted an event"
                );
                // A valid request after each rejection proves recovery.
                let (revert, focused) = focus(&mut client, &mut server);
                ensure!(
                    revert == 0 && focused == 0,
                    "{order:?} seat {seat}: the connection stopped answering after a rejection: revert {revert} focus {focused:#x}"
                );
            }
            ensure!(
                !client.has_pending(),
                "{order:?} seat {seat}: the rejection emitted an event"
            );
            // A destroyed XID is not a drawable or attribute target either.
            let error = expect_error(
                &mut client,
                &mut server,
                &core_wire::get_window_attributes(order, window),
            );
            ensure!(
                error.code == ERROR_BAD_WINDOW && error.bad_value == window,
                "{order:?} seat {seat}: the retired XID still answered attributes"
            );
            // ... and the next request on the same connection still answers.
            let (revert, focused) = focus(&mut client, &mut server);
            ensure!(
                revert == 0 && focused == 0,
                "{order:?} seat {seat}: the connection stopped answering after the attribute rejection: revert {revert} focus {focused:#x}"
            );
        }

        // The replacement reuses the retired XID: a subscription left behind
        // on that XID would show up here (C-11, C-12).
        let replacement = window;
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                replacement,
                client.root,
                0,
                0,
                8,
                8,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the reused XID was not free"
        );
        let fresh = attributes(&mut client, &mut server, replacement);
        ensure!(
            fresh.your_event_mask == 0,
            "{order:?} the replacement inherited {:#x}",
            fresh.your_event_mask
        );
        // Framing and mask errors still follow C-7 before the window is read.
        let undefined = Raw::new()
            .u8(2)
            .u8(0)
            .u16(order, 4)
            .u32(order, replacement)
            .u32(order, 1 << 30)
            .u32(order, 0)
            .done();
        let error = expect_error(&mut client, &mut server, &undefined);
        ensure!(
            error.code == ERROR_BAD_VALUE && error.major == 2 && error.minor == 0,
            "{order:?} an undefined mask bit answered code {} major {} minor {}",
            error.code,
            error.major,
            error.minor
        );
        // The rejection leaves the connection answering (C-6).
        let (revert, focused) = focus(&mut client, &mut server);
        ensure!(
            revert == 0 && focused == 0,
            "{order:?} the connection stopped answering after the mask rejection: revert {revert} focus {focused:#x}"
        );
        let short = Raw::new()
            .u8(2)
            .u8(0)
            .u16(order, 3)
            .u32(order, replacement)
            .u32(order, core_wire::CW_EVENT_MASK)
            .done();
        let error = expect_error(&mut client, &mut server, &short);
        ensure!(
            error.code == ERROR_BAD_LENGTH && error.major == 2 && error.minor == 0,
            "{order:?} the short update answered code {} major {} minor {}",
            error.code,
            error.major,
            error.minor
        );
        let (revert, focused) = focus(&mut client, &mut server);
        ensure!(
            revert == 0 && focused == 0,
            "{order:?} the connection stopped answering after the short update: revert {revert} focus {focused:#x}"
        );
        // The same connection still updates the replacement.
        client.send_and_pump(
            &mut server,
            &change_event_mask(order, replacement, KEY_PRESS_MASK),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the replacement update answered"
        );
        let updated = attributes(&mut client, &mut server, replacement);
        ensure!(
            updated.your_event_mask == KEY_PRESS_MASK,
            "{order:?} the replacement selected {:#x}",
            updated.your_event_mask
        );
    }
    Ok(())
}
