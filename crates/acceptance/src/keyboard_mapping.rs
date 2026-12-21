//! Core `GetKeyboardMapping` (101) and `GetModifierMapping` (119) behavior
//! (C-179, C-180, AC-187, AC-188).
//!
//! Requests and replies are assembled and inspected from fixed byte offsets;
//! the tests never call the library's own codecs.

use xserver_core::Server;

use crate::core_wire;
use crate::ensure;
use crate::session::{self, Client};
use crate::wirebytes::{Order, Raw};
use crate::xkb_wire;

const GET_KEYBOARD_MAPPING: u8 = 101;
const GET_MODIFIER_MAPPING: u8 = 119;
const CHANGE_KEYBOARD_MAPPING: u8 = 100;
const SET_MODIFIER_MAPPING: u8 = 118;
const BAD_REQUEST: u8 = 1;
const BAD_VALUE: u8 = 2;
const BAD_LENGTH: u8 = 16;

const NO_SYMBOL: u32 = 0;
const KEY_ESCAPE: u32 = 0xFF1B;
const KEY_SHIFT_L: u32 = 0xFFE1;

const INPUT_KEY_PRESS: u32 = 4;
const INPUT_KEY_RELEASE: u32 = 5;
const INPUT_ACTIVATE: u32 = 6;
const KEY_PRESS_MASK: u32 = 1 << 0;
const KEY_RELEASE_MASK: u32 = 1 << 1;

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

/// The fixed C-89 rows in Shift, Lock, Control, Mod1 through Mod5 order,
/// each padded to the two-key width (C-179).
const MODIFIER_ROWS: [u8; 16] = [
    50, 62, // Shift
    66, 0, // Lock
    37, 105, // Control
    64, 113, // Mod1
    77, 0, // Mod2
    78, 0, // Mod3
    133, 134, // Mod4
    79, 0, // Mod5
];

/// The C-91 symbol for each keycode the fixed modifier rows name.  The table
/// is the design value, not a read of the product map.
fn modifier_reference_symbol(keycode: u8) -> Option<u32> {
    match keycode {
        50 => Some(0xFFE1),  // Shift_L
        62 => Some(0xFFE2),  // Shift_R
        66 => Some(0xFFE5),  // Caps_Lock
        37 => Some(0xFFE3),  // Control_L
        105 => Some(0xFFE4), // Control_R
        64 => Some(0xFFE9),  // Alt_L
        113 => Some(0xFFEA), // Alt_R
        77 => Some(0xFF7F),  // Num_Lock
        78 => Some(0xFF14),  // Scroll_Lock
        133 => Some(0xFFEB), // Super_L
        134 => Some(0xFFEC), // Super_R
        79 => Some(0xFF95),  // KP_Home
        _ => None,
    }
}

/// `GetKeyboardMapping` (101): two four-byte units, one keycode span.
fn request(order: Order, first: u8, count: u8) -> Vec<u8> {
    Raw::new()
        .u8(GET_KEYBOARD_MAPPING)
        .u8(0)
        .u16(order, 2)
        .u8(first)
        .u8(count)
        .pad(2)
        .done()
}

/// `GetModifierMapping` (119): no request body, one four-byte unit.
fn modifier_request(order: Order) -> Vec<u8> {
    Raw::new()
        .u8(GET_MODIFIER_MAPPING)
        .u8(0)
        .u16(order, 1)
        .done()
}

/// A complete frame whose declared size and body are the caller's.
fn misframed(opcode: u8, order: Order, units: u16, body: &[u8]) -> Vec<u8> {
    Raw::new()
        .u8(opcode)
        .u8(0)
        .u16(order, units)
        .raw(body)
        .done()
}

fn drive(server: &mut Server) {
    for _ in 0..8 {
        server.dispatch(4096);
    }
}

/// Decode a successful `GetKeyboardMapping` reply and return its two levels
/// per keycode in request order (C-180).
fn expect_keysyms(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    first: u8,
    count: u8,
    context: &str,
) -> Result<Vec<u32>, String> {
    let reply = client.roundtrip(server, &request(order, first, count));
    ensure!(
        reply[0] == 1,
        "{context}: GetKeyboardMapping failed with type {} code {} major {}",
        reply[0],
        reply[1],
        reply.get(10).copied().unwrap_or(0)
    );
    ensure!(
        reply.len() == 32 + count as usize * 8,
        "{context}: reply length {}",
        reply.len()
    );
    ensure!(reply[1] == 2, "{context}: keysyms_per_keycode {}", reply[1]);
    ensure!(
        order.u32(&reply[4..8]) == count as u32 * 2,
        "{context}: reply extra length {}",
        order.u32(&reply[4..8])
    );
    ensure!(
        reply[8..32].iter().all(|byte| *byte == 0),
        "{context}: reply padding is not zero"
    );
    let mut keysyms = Vec::with_capacity(count as usize * 2);
    for index in 0..count as usize {
        let offset = 32 + index * 8;
        keysyms.push(order.u32(&reply[offset..offset + 4]));
        keysyms.push(order.u32(&reply[offset + 4..offset + 8]));
    }
    ensure!(
        !client.has_pending(),
        "{context}: one read produced more than one packet"
    );
    Ok(keysyms)
}

/// Read and validate a successful `GetModifierMapping` reply: a 48-byte reply
/// with `keycodes_per_modifier` 2, length 4 and the fixed rows (C-179).
/// Returns the raw reply so a caller can compare two reads.
fn modifier_reply(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    context: &str,
) -> Result<Vec<u8>, String> {
    let reply = client.roundtrip(server, &modifier_request(order));
    ensure!(
        reply[0] == 1,
        "{context}: GetModifierMapping failed with type {} code {} major {}",
        reply[0],
        reply[1],
        reply.get(10).copied().unwrap_or(0)
    );
    ensure!(reply.len() == 48, "{context}: reply length {}", reply.len());
    ensure!(
        reply[1] == 2,
        "{context}: keycodes_per_modifier {}",
        reply[1]
    );
    ensure!(
        order.u32(&reply[4..8]) == 4,
        "{context}: reply extra length {}",
        order.u32(&reply[4..8])
    );
    ensure!(
        reply[8..32].iter().all(|byte| *byte == 0),
        "{context}: reply padding is not zero"
    );
    ensure!(
        reply[32..48] == MODIFIER_ROWS,
        "{context}: modifier rows {:?}",
        &reply[32..48]
    );
    ensure!(
        !client.has_pending(),
        "{context}: one read produced more than one packet"
    );
    Ok(reply)
}

fn expect_modifier_rows(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    context: &str,
) -> Result<(), String> {
    modifier_reply(client, server, order, context).map(|_| ())
}

/// `QueryKeymap` (44): one 40-byte reply whose bytes 8-40 carry the pressed
/// key bits (C-2).
fn query_keymap(client: &mut Client, server: &mut Server, order: Order) -> Vec<u8> {
    client.roundtrip(server, &Raw::new().u8(44).u8(0).u16(order, 1).done())
}

fn key_held(reply: &[u8], keycode: u8) -> bool {
    reply[8 + keycode as usize / 8] & (1 << (keycode % 8)) != 0
}

/// Core `SetInputFocus` (42) to a row's window so injected key records reach
/// this connection.
fn set_input_focus(order: Order, window: u32, time: u32, revert_to: u8) -> Vec<u8> {
    Raw::new()
        .u8(42)
        .u8(revert_to)
        .u16(order, 3)
        .u32(order, window)
        .u32(order, time)
        .done()
}

/// Discover XKEYBOARD, negotiate 1.0 and select the full state notification
/// set (C-94).  Returns the extension's first event code so the test can
/// distinguish the injection's own notifications from read-time ones.
fn subscribe_xkb_state(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    context: &str,
) -> Result<u8, String> {
    let reply = client.roundtrip(
        server,
        &session::query_extension_request(order, b"XKEYBOARD"),
    );
    ensure!(
        reply[0] == 1 && reply[8] == 1,
        "{context}: XKEYBOARD is not present"
    );
    let major = reply[9];
    let event_base = reply[10];
    let reply = client.roundtrip(server, &xkb_wire::use_extension(order, major, 1, 0));
    ensure!(
        reply[0] == 1 && reply[1] == 1,
        "{context}: XKB UseExtension(1.0) was refused"
    );
    client.send_and_pump(
        server,
        &xkb_wire::select_events(
            order,
            major,
            xkb_wire::CORE_KEYBOARD,
            xkb_wire::EV_STATE,
            0,
            xkb_wire::EV_STATE,
            0,
            0,
            &[],
        ),
    );
    Ok(event_base)
}

/// Consume exactly the notifications one key injection produces, so any
/// later packet is attributable to the mapping read.
fn drain_events(client: &mut Client, expected: &[u8], context: &str) -> Result<(), String> {
    for (index, kind) in expected.iter().enumerate() {
        let event = client.next_event();
        ensure!(
            event[0] == *kind,
            "{context}: event {index} has type {} but {kind} was expected",
            event[0]
        );
    }
    Ok(())
}

fn expect_error(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
    major: u8,
    code: u8,
    bad_value: Option<u32>,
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
    if let Some(expected) = bad_value {
        ensure!(
            error.bad_value == expected,
            "{context}: bad value {}, expected {expected}",
            error.bad_value
        );
    }
    Ok(())
}

/// AC-188 / C-180: a span in the fixed range reports two levels per keycode,
/// `NoSymbol` in absent slots, and the C-90-C-91 symbols in level order.
pub fn keyboard_mapping__reports_two_levels_for_a_span() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::server_with_extensions(0);
        let mut client = Client::connect(&mut server, order);
        let keysyms = expect_keysyms(&mut client, &mut server, order, 8, 3, &format!("{order:?}"))?;
        // Keycode 8 is unmapped; 9 is Escape with no second level; 10 is the
        // digit row with its shifted level.
        ensure!(
            keysyms == [NO_SYMBOL, NO_SYMBOL, KEY_ESCAPE, NO_SYMBOL, 0x31, 0x21],
            "{order:?}: symbols {:?}",
            keysyms
        );
    }
    Ok(())
}

/// AC-188 / C-180: the full 8-255 range and slices ending at 255 keep the
/// two-level width, and a zero count returns no symbols.
pub fn keyboard_mapping__reads_the_full_range_and_empty_span() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::server_with_extensions(0);
        let mut client = Client::connect(&mut server, order);
        let full = expect_keysyms(
            &mut client,
            &mut server,
            order,
            8,
            248,
            &format!("{order:?}"),
        )?;
        ensure!(
            full.len() == 496,
            "{order:?}: full span symbols {}",
            full.len()
        );
        let levels = |keycode: u8| {
            let index = (keycode - 8) as usize * 2;
            [full[index], full[index + 1]]
        };
        ensure!(levels(8) == [NO_SYMBOL, NO_SYMBOL], "{order:?}: keycode 8");
        ensure!(levels(9) == [KEY_ESCAPE, NO_SYMBOL], "{order:?}: keycode 9");
        ensure!(levels(10) == [0x31, 0x21], "{order:?}: keycode 10");
        ensure!(levels(24) == [0x71, 0x51], "{order:?}: keycode 24");
        ensure!(
            levels(50) == [KEY_SHIFT_L, NO_SYMBOL],
            "{order:?}: keycode 50"
        );
        ensure!(
            levels(255) == [NO_SYMBOL, NO_SYMBOL],
            "{order:?}: keycode 255"
        );

        let tail = expect_keysyms(
            &mut client,
            &mut server,
            order,
            254,
            2,
            &format!("{order:?}"),
        )?;
        ensure!(
            tail == [NO_SYMBOL, NO_SYMBOL, NO_SYMBOL, NO_SYMBOL],
            "{order:?}: slice ending at 255 {:?}",
            tail
        );

        let empty = client.roundtrip(&mut server, &request(order, 24, 0));
        ensure!(empty[0] == 1, "{order:?}: empty read failed");
        ensure!(
            empty.len() == 32,
            "{order:?}: empty read length {}",
            empty.len()
        );
        ensure!(empty[1] == 2, "{order:?}: empty read width {}", empty[1]);
        ensure!(
            order.u32(&empty[4..8]) == 0,
            "{order:?}: empty read extra length {}",
            order.u32(&empty[4..8])
        );
        ensure!(
            !client.has_pending(),
            "{order:?}: empty read produced extra packets"
        );
    }
    Ok(())
}

/// C-180: bad keycodes and spans are `BadValue` naming the offending
/// operand, misframes are `BadLength`, and `ChangeKeyboardMapping` stays out.
pub fn keyboard_mapping__rejects_bad_spans_and_misframes() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::server_with_extensions(0);
        let mut client = Client::connect(&mut server, order);

        expect_error(
            &mut client,
            &mut server,
            &request(order, 7, 1),
            GET_KEYBOARD_MAPPING,
            BAD_VALUE,
            Some(7),
            &format!("{order:?} first keycode"),
        )?;
        expect_error(
            &mut client,
            &mut server,
            &request(order, 251, 6),
            GET_KEYBOARD_MAPPING,
            BAD_VALUE,
            Some(6),
            &format!("{order:?} span"),
        )?;
        // A span ending at 255 stays legal.
        expect_keysyms(
            &mut client,
            &mut server,
            order,
            251,
            5,
            &format!("{order:?} tail"),
        )?;

        for units in [1u16, 3] {
            let body = vec![0u8; (units as usize - 1) * 4];
            expect_error(
                &mut client,
                &mut server,
                &misframed(GET_KEYBOARD_MAPPING, order, units, &body),
                GET_KEYBOARD_MAPPING,
                BAD_LENGTH,
                None,
                &format!("{order:?} misframed {units}"),
            )?;
        }
        expect_keysyms(
            &mut client,
            &mut server,
            order,
            8,
            1,
            &format!("{order:?} after misframe"),
        )?;

        let change = Raw::new()
            .u8(CHANGE_KEYBOARD_MAPPING)
            .u8(0)
            .u16(order, 2)
            .u32(order, 0)
            .done();
        expect_error(
            &mut client,
            &mut server,
            &change,
            CHANGE_KEYBOARD_MAPPING,
            BAD_REQUEST,
            Some(CHANGE_KEYBOARD_MAPPING as u32),
            &format!("{order:?} ChangeKeyboardMapping"),
        )?;
        expect_keysyms(
            &mut client,
            &mut server,
            order,
            8,
            1,
            &format!("{order:?} after excluded"),
        )?;
    }
    Ok(())
}

/// AC-187 / TC-294 / C-179: core-only and opted-in instances report the same
/// eight fixed rows, before and after seat activation, in both wire orders.
pub fn modifier_mapping__reports_the_fixed_rows() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::server_with_extensions(0);
        let mut client = Client::connect(&mut server, order);
        expect_modifier_rows(
            &mut client,
            &mut server,
            order,
            &format!("core-only {order:?}"),
        )?;

        let mut server = session::server_with_extensions(xserver_core::ENABLED_XKB);
        let mut client = Client::connect(&mut server, order);
        expect_modifier_rows(&mut client, &mut server, order, &format!("xkb {order:?}"))?;

        let mut server = session::server_with_extensions_embedded(0, true);
        let mut client = Client::connect(&mut server, order);
        expect_modifier_rows(
            &mut client,
            &mut server,
            order,
            &format!("inactive {order:?}"),
        )?;
        ensure!(
            server.inject_input(INPUT_ACTIVATE, 0, 0, 0, 0, 1) == xserver_core::Status::Ok,
            "{order:?}: seat activation rejected"
        );
        drive(&mut server);
        expect_modifier_rows(
            &mut client,
            &mut server,
            order,
            &format!("active {order:?}"),
        )?;
    }
    Ok(())
}

/// C-179: the reads change no state and emit no event, a misframe is
/// `BadLength`, and `SetModifierMapping` stays out.
pub fn modifier_mapping__is_read_only_and_rejects_misframes() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::server_with_extensions(0);
        let mut client = Client::connect(&mut server, order);

        let keymap = client.roundtrip(&mut server, &Raw::new().u8(44).u8(0).u16(order, 1).done());
        let focus = client.roundtrip(&mut server, &Raw::new().u8(43).u8(0).u16(order, 1).done());
        expect_modifier_rows(&mut client, &mut server, order, &format!("{order:?}"))?;
        expect_keysyms(&mut client, &mut server, order, 8, 2, &format!("{order:?}"))?;
        let keymap_after =
            client.roundtrip(&mut server, &Raw::new().u8(44).u8(0).u16(order, 1).done());
        let focus_after =
            client.roundtrip(&mut server, &Raw::new().u8(43).u8(0).u16(order, 1).done());
        ensure!(
            keymap[8..40] == keymap_after[8..40],
            "{order:?}: the mapping reads changed the key state"
        );
        ensure!(
            focus[1] == focus_after[1] && focus[8..12] == focus_after[8..12],
            "{order:?}: the mapping reads changed the focus"
        );

        expect_error(
            &mut client,
            &mut server,
            &misframed(GET_MODIFIER_MAPPING, order, 2, &[0u8; 4]),
            GET_MODIFIER_MAPPING,
            BAD_LENGTH,
            None,
            &format!("{order:?} misframed"),
        )?;
        expect_modifier_rows(
            &mut client,
            &mut server,
            order,
            &format!("{order:?} after misframe"),
        )?;

        let set = Raw::new()
            .u8(SET_MODIFIER_MAPPING)
            .u8(0)
            .u16(order, 1)
            .done();
        expect_error(
            &mut client,
            &mut server,
            &set,
            SET_MODIFIER_MAPPING,
            BAD_REQUEST,
            Some(SET_MODIFIER_MAPPING as u32),
            &format!("{order:?} SetModifierMapping"),
        )?;
        expect_modifier_rows(
            &mut client,
            &mut server,
            order,
            &format!("{order:?} after excluded"),
        )?;
    }
    Ok(())
}

/// AC-187 / C-179: a held modifier key leaves the fixed rows unchanged, the
/// row keycodes resolve to their C-91 symbols, and both reads leave the
/// pressed state and the event queue untouched.  The connection selects the
/// core key records and, on the `xkb` instance, the state notifications, so
/// the no-event assertion observes the class of notification an erroneous
/// read would emit; the injection's own records are drained first.
pub fn modifier_mapping__reads_while_a_modifier_is_held() -> Result<(), String> {
    for (name, enabled) in [("core-only", 0u32), ("xkb", xserver_core::ENABLED_XKB)] {
        for order in ORDERS {
            let context = format!("{name} {order:?}");
            let mut server = session::server_with_extensions_embedded(enabled, true);
            let mut client = Client::connect(&mut server, order);
            let min = client.setup[34];
            let max = client.setup[35];
            ensure!(
                min == 8 && max == 255,
                "{context}: setup keycode range {min}-{max}"
            );
            for row in MODIFIER_ROWS {
                if row != 0 {
                    ensure!(
                        row >= min && row <= max,
                        "{context}: modifier keycode {row} outside setup {min}-{max}"
                    );
                }
            }
            ensure!(
                server.inject_input(INPUT_ACTIVATE, 0, 0, 0, 0, 1) == xserver_core::Status::Ok,
                "{context}: seat activation rejected"
            );
            drive(&mut server);

            // A focused window that selects the core key records: injection
            // reaches only selectors, so a read-time event is now observable.
            let root = client.root;
            let window = client.xid(1);
            client.send_and_pump(
                &mut server,
                &core_wire::create_window(
                    order,
                    window,
                    root,
                    0,
                    0,
                    40,
                    40,
                    0,
                    core_wire::INPUT_OUTPUT,
                    &core_wire::WindowAttributes::default(),
                ),
            );
            client.send_and_pump(&mut server, &core_wire::map_window(order, window));
            client.send_and_pump(
                &mut server,
                &core_wire::change_window_attributes(
                    order,
                    window,
                    &core_wire::WindowAttributes {
                        event_mask: Some(KEY_PRESS_MASK | KEY_RELEASE_MASK),
                        ..Default::default()
                    },
                ),
            );
            client.send_and_pump(&mut server, &set_input_focus(order, window, 0, 0));
            ensure!(
                !client.has_pending(),
                "{context}: focus setup left an unexpected event"
            );

            let xkb_event = if enabled & xserver_core::ENABLED_XKB != 0 {
                Some(subscribe_xkb_state(
                    &mut client,
                    &mut server,
                    order,
                    &context,
                )?)
            } else {
                None
            };
            ensure!(
                !client.has_pending(),
                "{context}: the event subscription left an unexpected event"
            );
            let mut press_events = vec![2u8];
            let mut release_events = vec![3u8];
            if let Some(base) = xkb_event {
                press_events.push(base);
                release_events.push(base);
            }

            let neutral = query_keymap(&mut client, &mut server, order);
            ensure!(
                neutral[8..40].iter().all(|byte| *byte == 0),
                "{context}: the seat was not neutral before the press"
            );
            let reference = modifier_reply(
                &mut client,
                &mut server,
                order,
                &format!("{context} neutral"),
            )?;

            for keycode in MODIFIER_ROWS.into_iter().filter(|keycode| *keycode != 0) {
                ensure!(
                    server.inject_input(INPUT_KEY_PRESS, 0, 0, keycode as u32, 0, 2)
                        == xserver_core::Status::Ok,
                    "{context}: keycode {keycode} press rejected"
                );
                drive(&mut server);
                drain_events(
                    &mut client,
                    &press_events,
                    &format!("{context} press {keycode}"),
                )?;
                let held = query_keymap(&mut client, &mut server, order);
                ensure!(
                    key_held(&held, keycode),
                    "{context}: keycode {keycode} is not held"
                );

                let mapping = modifier_reply(
                    &mut client,
                    &mut server,
                    order,
                    &format!("{context} held {keycode}"),
                )?;
                ensure!(
                    mapping[1] == reference[1] && mapping[8..] == reference[8..],
                    "{context}: the modifier rows changed while keycode {keycode} was held"
                );

                let symbols = expect_keysyms(
                    &mut client,
                    &mut server,
                    order,
                    keycode,
                    1,
                    &format!("{context} held {keycode}"),
                )?;
                let expected = modifier_reference_symbol(keycode)
                    .ok_or_else(|| format!("{context}: keycode {keycode} has no C-91 symbol"))?;
                ensure!(
                    symbols == [expected, NO_SYMBOL],
                    "{context}: keycode {keycode} symbols {symbols:?}, \
                     expected [{expected:#x}, 0]"
                );

                let after = query_keymap(&mut client, &mut server, order);
                ensure!(
                    after[8..40] == held[8..40],
                    "{context}: the mapping reads changed the pressed state \
                     for keycode {keycode}"
                );
                ensure!(
                    !client.has_pending(),
                    "{context}: the mapping reads emitted an event for keycode {keycode}"
                );

                ensure!(
                    server.inject_input(INPUT_KEY_RELEASE, 0, 0, keycode as u32, 0, 3)
                        == xserver_core::Status::Ok,
                    "{context}: keycode {keycode} release rejected"
                );
                drive(&mut server);
                drain_events(
                    &mut client,
                    &release_events,
                    &format!("{context} release {keycode}"),
                )?;
                let released = query_keymap(&mut client, &mut server, order);
                ensure!(
                    !key_held(&released, keycode),
                    "{context}: keycode {keycode} stayed pressed after release"
                );
                ensure!(
                    !client.has_pending(),
                    "{context}: the release left an unexpected event for keycode {keycode}"
                );
            }
        }
    }
    Ok(())
}
