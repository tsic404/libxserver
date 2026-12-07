//! Core `CreateWindow` save-under hint (C-161, AC-165).
//!
//! Requests and replies are assembled and decoded from fixed byte offsets;
//! the tests never call the library's own codecs.

use xserver_core::Server;

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{self, parse_error, Client};
use crate::wirebytes::{Order, Raw};

const WIDTH: u16 = 32;
const HEIGHT: u16 = 24;

/// `CreateWindow` for a depth-24 `InputOutput` child that keeps an exposure
/// subscription on the new window. A raw `SaveUnder` slot is added when the
/// caller supplies one, so an out-of-range boolean can be sent as-is; value
/// slots follow the mask bit order (SaveUnder bit 10 before EventMask 11).
fn create(order: Order, wid: u32, parent: u32, save_under: Option<u32>) -> Vec<u8> {
    let mut mask = core_wire::CW_EVENT_MASK;
    let mut values = vec![core_wire::EVENT_MASK_EXPOSURE];
    if let Some(value) = save_under {
        mask |= core_wire::CW_SAVE_UNDER;
        values.insert(0, value);
    }
    let mut raw = Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 8 + values.len() as u16)
        .u32(order, wid)
        .u32(order, parent)
        .i16(order, 0)
        .i16(order, 0)
        .u16(order, WIDTH)
        .u16(order, HEIGHT)
        .u16(order, 0)
        .u16(order, core_wire::INPUT_OUTPUT)
        .u32(order, 0)
        .u32(order, mask);
    for value in values {
        raw = raw.u32(order, value);
    }
    raw.done()
}

/// One connection plus the request sequence its next request will carry, so
/// every reply and error can be checked against the wire order.
struct Wire {
    client: Client,
    next_sequence: u16,
}

impl Wire {
    fn connect(server: &mut Server, order: Order) -> Result<Self, String> {
        let client = Client::open(server, order, session::COOKIE)?;
        let mut wire = Self {
            client,
            next_sequence: 0,
        };
        let root = wire.client.root;
        let reply = wire.exchange(server, &core_wire::get_window_attributes(order, root));
        ensure!(reply[0] == 1, "{order:?}: setup sync failed");
        Ok(wire)
    }

    fn order(&self) -> Order {
        self.client.order
    }

    /// Send one request and return its single reply or error, checking the
    /// envelope sequence against the connection's request order.
    fn exchange(&mut self, server: &mut Server, request: &[u8]) -> Vec<u8> {
        let expected = self.next_sequence.wrapping_add(1);
        self.next_sequence = expected;
        let packet = self.client.roundtrip_reply(server, request);
        let sequence = self.order().u16(&packet[2..4]);
        assert_eq!(sequence, expected, "{:?}: envelope sequence", self.order());
        packet
    }

    /// Send a request with no reply and no expected packet, remembering the
    /// request sequence for the next exchange.
    fn send(&mut self, server: &mut Server, request: &[u8], context: &str) -> Result<(), String> {
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.client.send_and_pump(server, request);
        ensure!(
            !self.client.has_pending(),
            "{context}: request produced an unexpected packet"
        );
        Ok(())
    }

    /// Send a request whose expected delivery is an event, not a reply.
    fn send_eventful(&mut self, server: &mut Server, request: &[u8]) {
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.client.send_and_pump(server, request);
    }

    fn error(&mut self, server: &mut Server, request: &[u8]) -> session::ErrorPacket {
        let packet = self.exchange(server, request);
        parse_error(self.order(), &packet)
    }

    fn attributes(
        &mut self,
        server: &mut Server,
        window: u32,
    ) -> Result<core_wire::WindowAttributeReply, String> {
        let order = self.order();
        let reply = self.exchange(server, &core_wire::get_window_attributes(order, window));
        ensure!(
            reply[0] == 1,
            "{order:?}: GetWindowAttributes on {window:#x} failed with code {}",
            reply[1]
        );
        Ok(core_wire::parse_window_attributes(order, &reply))
    }
}

/// AC-165 / C-161: `True`, `False` and an omitted hint are all accepted,
/// reported back by `GetWindowAttributes`, and still map and expose normally.
pub fn reports_the_hint_and_exposes_normally() -> Result<(), String> {
    let cases = [
        ("on", Some(1u32), 1u8),
        ("off", Some(0), 0),
        ("omitted", None, 0),
    ];
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut wire = Wire::connect(&mut server, order)?;
        let root = wire.client.root;

        let root_attributes = wire.attributes(&mut server, root)?;
        ensure!(
            root_attributes.save_under == 0,
            "{order:?}: the root reports save-under {}",
            root_attributes.save_under
        );

        for (index, (name, hint, expected)) in cases.into_iter().enumerate() {
            let wid = wire.client.xid(0x510 + index as u32);
            wire.send(
                &mut server,
                &create(order, wid, root, hint),
                &format!("{order:?} {name} create"),
            )?;

            let before = wire.attributes(&mut server, wid)?;
            ensure!(
                before.save_under == expected,
                "{order:?} {name}: unmapped window reports save-under {}, expected {expected}",
                before.save_under
            );
            ensure!(
                before.map_state == 0,
                "{order:?} {name}: new window map state {}",
                before.map_state
            );

            wire.send_eventful(&mut server, &core_wire::map_window(order, wid));
            let event = wire.client.wait_event(&mut server);
            let expose = core_wire::parse_expose(order, &event);
            ensure!(
                expose.window == wid,
                "{order:?} {name}: Expose named {:#x}, expected {wid:#x}",
                expose.window
            );
            ensure!(
                expose.count == 0,
                "{order:?} {name}: exposure batch ended with count {}",
                expose.count
            );
            ensure!(
                expose.width == WIDTH && expose.height == HEIGHT && expose.x == 0 && expose.y == 0,
                "{order:?} {name}: exposure rectangle {expose:?} does not cover the window"
            );

            let after = wire.attributes(&mut server, wid)?;
            ensure!(
                after.save_under == expected,
                "{order:?} {name}: mapped window reports save-under {}, expected {expected}",
                after.save_under
            );
            ensure!(
                after.map_state == 2,
                "{order:?} {name}: mapped window map state {}",
                after.map_state
            );
            ensure!(
                !wire.client.has_pending(),
                "{order:?} {name}: extra events followed the exposure"
            );
        }
    }
    Ok(())
}

/// AC-165 / C-161: an out-of-range boolean is `BadValue` carrying the supplied
/// value; it creates no window, keeps the XID free and emits no `CreateNotify`.
pub fn rejects_an_invalid_boolean_without_creating_a_window() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut owner = Wire::connect(&mut server, order)?;
        let mut watcher = Wire::connect(&mut server, order)?;
        let root = owner.client.root;

        watcher.send(
            &mut server,
            &core_wire::change_window_attributes(
                order,
                root,
                &WindowAttributes {
                    event_mask: Some(core_wire::EVENT_MASK_SUBSTRUCTURE_NOTIFY),
                    ..WindowAttributes::default()
                },
            ),
            "substructure subscription",
        )?;

        for (index, invalid) in [2u32, 0xFFFF_FFFF].into_iter().enumerate() {
            let wid = owner.client.xid(0x520 + index as u32);
            let error = owner.error(&mut server, &create(order, wid, root, Some(invalid)));
            ensure!(
                error.code == 2,
                "{order:?} save-under {invalid:#x}: error code {}, expected BadValue",
                error.code
            );
            ensure!(
                error.bad_value == invalid,
                "{order:?}: BadValue reports {:#x}, expected {invalid:#x}",
                error.bad_value
            );
            ensure!(
                (error.major, error.minor) == (1, 0),
                "{order:?}: error major {} minor {}, expected CreateWindow",
                error.major,
                error.minor
            );
            ensure!(
                !watcher.client.has_pending(),
                "{order:?} save-under {invalid:#x}: the rejected creation delivered an event"
            );

            let gone = owner.error(&mut server, &core_wire::get_window_attributes(order, wid));
            ensure!(
                gone.code == 3 && gone.bad_value == wid,
                "{order:?} save-under {invalid:#x}: rejected XID reports code {} value {:#x}",
                gone.code,
                gone.bad_value
            );

            // The rejected request consumed neither the XID nor the parent's
            // notification path.
            owner.send(
                &mut server,
                &create(order, wid, root, None),
                &format!("{order:?} save-under {invalid:#x} retry"),
            )?;
            let event = watcher.client.wait_event(&mut server);
            ensure!(
                event[0] == 16,
                "{order:?} save-under {invalid:#x}: retry notify type {} instead of CreateNotify",
                event[0]
            );
            ensure!(
                order.u32(&event[8..12]) == wid,
                "{order:?} save-under {invalid:#x}: CreateNotify names {:#x}, expected {wid:#x}",
                order.u32(&event[8..12])
            );
            ensure!(
                !watcher.client.has_pending(),
                "{order:?} save-under {invalid:#x}: extra events followed CreateNotify"
            );
        }
    }
    Ok(())
}
