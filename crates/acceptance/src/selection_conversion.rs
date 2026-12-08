//! Selection conversion routing (C-164; AC-168, TC-273).
//!
//! Two authenticated clients exchange `TARGETS` and short UTF-8 text through
//! `ConvertSelection` and ordinary properties.  Requests, replies and events
//! are built and read independently in `core_wire`, so an assertion fails when
//! the routed bytes stop matching the frozen X11 layouts.

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{self, Client};
use crate::wirebytes::Order;

const SECONDARY_ATOM: u32 = 2;
const ATOM_TYPE: u32 = 4;
const UNDEFINED_ATOM: u32 = 0x00FF_FF00;
const CONVERT_SELECTION: u8 = 24;

fn create_window(client: &mut Client, server: &mut xserver_core::Server, order: Order, wid: u32) {
    let root = client.root;
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            wid,
            root,
            0,
            0,
            60,
            40,
            0,
            core_wire::INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
}

fn intern(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    name: &[u8],
) -> u32 {
    let reply = client.roundtrip(server, &core_wire::intern_atom(order, false, name));
    core_wire::parse_intern_atom_reply(order, &reply)
}

fn set_owner(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    owner: u32,
    selection: u32,
) {
    client.send_and_pump(
        server,
        &core_wire::set_selection_owner(order, owner, selection, 0),
    );
}

fn convert(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    requestor: u32,
    selection: u32,
    target: u32,
    property: u32,
) {
    client.send_and_pump(
        server,
        &core_wire::convert_selection(order, requestor, selection, target, property, 0),
    );
}

fn write_property(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    window: u32,
    property: u32,
    type_: u32,
    format: u8,
    data: &[u8],
) {
    client.send_and_pump(
        server,
        &core_wire::change_property(order, 0, window, property, type_, format, data),
    );
}

fn notify_owner_answer(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    request: &core_wire::SelectionRequest,
    requestor: u32,
    selection: u32,
    target: u32,
    property: u32,
) {
    let event =
        core_wire::selection_notify(order, request.time, requestor, selection, target, property);
    client.send_and_pump(
        server,
        &core_wire::send_event(order, 0, requestor, 0, &event),
    );
}

fn read_property(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    window: u32,
    property: u32,
) -> core_wire::PropertyReply {
    let reply = client.roundtrip(
        server,
        &core_wire::get_property(order, false, window, property, 0, 0, u32::MAX),
    );
    core_wire::parse_get_property_reply(order, &reply)
}

/// TC-273: `TARGETS` and short UTF-8 text travel from the owner to the
/// requestor through routed `SelectionRequest` events, the requestor's
/// property and a synthetic `SelectionNotify`.
pub fn conversion_exchange__carries_targets_and_utf8_text_through_properties() -> Result<(), String>
{
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut owner = Client::connect(&mut server, order);
        let mut requestor = Client::connect(&mut server, order);
        let owner_window = owner.xid(1);
        let requestor_window = requestor.xid(1);
        create_window(&mut owner, &mut server, order, owner_window);
        create_window(&mut requestor, &mut server, order, requestor_window);

        let clipboard = intern(&mut owner, &mut server, order, b"CLIPBOARD");
        let targets = intern(&mut owner, &mut server, order, b"TARGETS");
        let utf8 = intern(&mut owner, &mut server, order, b"UTF8_STRING");
        let property = intern(&mut requestor, &mut server, order, b"XSEL_DATA");
        set_owner(&mut owner, &mut server, order, owner_window, clipboard);

        // `TARGETS`: the owner answers with an ATOM list in the requestor's
        // property.
        convert(
            &mut requestor,
            &mut server,
            order,
            requestor_window,
            clipboard,
            targets,
            property,
        );
        ensure!(
            owner.has_pending(),
            "{order:?} ConvertSelection did not route a SelectionRequest to the owner"
        );
        let request = core_wire::parse_selection_request(order, &owner.event());
        ensure!(
            !request.synthetic,
            "{order:?} routed SelectionRequest was marked synthetic"
        );
        ensure!(
            request.owner == owner_window
                && request.requestor == requestor_window
                && request.selection == clipboard
                && request.target == targets
                && request.property == property,
            "{order:?} SelectionRequest named owner {:#x} requestor {:#x} target {} property {}",
            request.owner,
            request.requestor,
            request.target,
            request.property
        );

        let mut atoms = Vec::new();
        for atom in [targets, utf8] {
            atoms.extend_from_slice(&order.put_u32(atom));
        }
        write_property(
            &mut owner,
            &mut server,
            order,
            requestor_window,
            property,
            ATOM_TYPE,
            32,
            &atoms,
        );
        notify_owner_answer(
            &mut owner,
            &mut server,
            order,
            &request,
            requestor_window,
            clipboard,
            targets,
            property,
        );
        ensure!(
            requestor.has_pending(),
            "{order:?} the owner's SelectionNotify did not reach the requestor"
        );
        let notification = core_wire::parse_selection_notify(order, &requestor.event());
        ensure!(
            notification.synthetic,
            "{order:?} SelectionNotify lost the synthetic bit"
        );
        ensure!(
            notification.requestor == requestor_window
                && notification.selection == clipboard
                && notification.target == targets
                && notification.property == property,
            "{order:?} SelectionNotify named requestor {:#x} target {} property {}",
            notification.requestor,
            notification.target,
            notification.property
        );

        let value = read_property(
            &mut requestor,
            &mut server,
            order,
            requestor_window,
            property,
        );
        ensure!(
            value.type_atom == ATOM_TYPE && value.format == 32,
            "{order:?} TARGETS arrived as type {} format {}",
            value.type_atom,
            value.format
        );
        let offered: Vec<u32> = value
            .value
            .chunks_exact(4)
            .map(|bytes| order.u32(bytes))
            .collect();
        ensure!(
            offered == [targets, utf8],
            "{order:?} TARGETS offered {offered:?}"
        );

        // `UTF8_STRING`: opaque short text round-trips byte for byte.
        let text = b"selection text";
        convert(
            &mut requestor,
            &mut server,
            order,
            requestor_window,
            clipboard,
            utf8,
            property,
        );
        ensure!(
            owner.has_pending(),
            "{order:?} UTF8_STRING conversion did not reach the owner"
        );
        let request = core_wire::parse_selection_request(order, &owner.event());
        ensure!(
            request.target == utf8 && request.property == property,
            "{order:?} UTF8_STRING request named target {}",
            request.target
        );
        write_property(
            &mut owner,
            &mut server,
            order,
            requestor_window,
            property,
            utf8,
            8,
            text,
        );
        notify_owner_answer(
            &mut owner,
            &mut server,
            order,
            &request,
            requestor_window,
            clipboard,
            utf8,
            property,
        );
        ensure!(
            requestor.has_pending(),
            "{order:?} the UTF8_STRING notify did not reach the requestor"
        );
        let notification = core_wire::parse_selection_notify(order, &requestor.event());
        ensure!(
            notification.selection == clipboard
                && notification.target == utf8
                && notification.property == property,
            "{order:?} UTF8_STRING notify named target {} property {}",
            notification.target,
            notification.property
        );
        let value = read_property(
            &mut requestor,
            &mut server,
            order,
            requestor_window,
            property,
        );
        ensure!(
            value.type_atom == utf8 && value.format == 8 && value.value == text,
            "{order:?} UTF8_STRING arrived as type {} format {} bytes {:?}",
            value.type_atom,
            value.format,
            value.value
        );
    }
    Ok(())
}

/// TC-273: an unowned selection answers the requestor with property `None`
/// instead of an X error or a request to a stale owner.
pub fn unowned_selection__answers_with_none_property_and_no_error() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut requestor = Client::connect(&mut server, order);
        let requestor_window = requestor.xid(1);
        create_window(&mut requestor, &mut server, order, requestor_window);
        let utf8 = intern(&mut requestor, &mut server, order, b"UTF8_STRING");
        let property = intern(&mut requestor, &mut server, order, b"XSEL_DATA");

        convert(
            &mut requestor,
            &mut server,
            order,
            requestor_window,
            SECONDARY_ATOM,
            utf8,
            property,
        );
        ensure!(
            requestor.has_pending(),
            "{order:?} an unowned conversion produced no SelectionNotify"
        );
        let packet = requestor.packet();
        ensure!(
            packet[0] == core_wire::SELECTION_NOTIFY_EVENT,
            "{order:?} an unowned conversion answered with packet type {}",
            packet[0]
        );
        let notification = core_wire::parse_selection_notify(order, &packet);
        ensure!(
            notification.property == 0
                && notification.requestor == requestor_window
                && notification.selection == SECONDARY_ATOM
                && notification.target == utf8,
            "{order:?} unowned SelectionNotify named requestor {:#x} target {} property {}",
            notification.requestor,
            notification.target,
            notification.property
        );
        ensure!(
            !notification.synthetic,
            "{order:?} the server answered with a synthetic SelectionNotify"
        );
    }
    Ok(())
}

/// TC-273: malformed conversion operands are rejected before any owner is
/// contacted.
pub fn conversion_operands__reject_unknown_atoms_and_windows() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut owner = Client::connect(&mut server, order);
        let mut requestor = Client::connect(&mut server, order);
        let owner_window = owner.xid(1);
        let requestor_window = requestor.xid(1);
        create_window(&mut owner, &mut server, order, owner_window);
        create_window(&mut requestor, &mut server, order, requestor_window);
        let clipboard = intern(&mut owner, &mut server, order, b"CLIPBOARD");
        let utf8 = intern(&mut owner, &mut server, order, b"UTF8_STRING");
        let property = intern(&mut requestor, &mut server, order, b"XSEL_DATA");
        set_owner(&mut owner, &mut server, order, owner_window, clipboard);

        let error = session::expect_error(
            &mut requestor,
            &mut server,
            &core_wire::convert_selection(
                order,
                requestor_window,
                UNDEFINED_ATOM,
                utf8,
                property,
                0,
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_ATOM
                && error.bad_value == UNDEFINED_ATOM
                && error.major == CONVERT_SELECTION,
            "{order:?} ConvertSelection with an unknown selection: {error:?}"
        );

        let error = session::expect_error(
            &mut requestor,
            &mut server,
            &core_wire::convert_selection(
                order,
                requestor_window,
                clipboard,
                UNDEFINED_ATOM,
                property,
                0,
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_ATOM
                && error.bad_value == UNDEFINED_ATOM
                && error.major == CONVERT_SELECTION,
            "{order:?} ConvertSelection with an unknown target: {error:?}"
        );

        let missing = requestor.xid(0x0123);
        let error = session::expect_error(
            &mut requestor,
            &mut server,
            &core_wire::convert_selection(order, missing, clipboard, utf8, property, 0),
        );
        ensure!(
            error.code == core_wire::ERROR_WINDOW
                && error.bad_value == missing
                && error.major == CONVERT_SELECTION,
            "{order:?} ConvertSelection with a missing requestor: {error:?}"
        );

        ensure!(
            !owner.has_pending(),
            "{order:?} rejected conversions reached the owner"
        );
        ensure!(
            !requestor.has_pending(),
            "{order:?} rejected conversions produced events"
        );
    }
    Ok(())
}
