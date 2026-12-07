//! G9 core startup requests: window attributes, property deletion, selection
//! owner lookup and the void server-grab pair (C-138–C-141, AC-138–AC-142,
//! TC-230–TC-236).
//!
//! Wire bytes are built and inspected independently in `core_wire`, so an
//! assertion fails when the served bytes stop matching the frozen X11 layouts.

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{self, parse_error, Client};
use crate::wirebytes::{Order, Raw};

const WM_NAME_ATOM: u32 = 39;
const WM_CLASS_ATOM: u32 = 67;
const STRING_ATOM: u32 = 31;
const PRIMARY_ATOM: u32 = 1;
const UNDEFINED_ATOM: u32 = 0x00FF_FF00;
const ROOT_VISUAL: u32 = 0x0000_0021;
const CLASS_INPUT_OUTPUT: u16 = 1;
const MAP_STATE_UNMAPPED: u8 = 0;
const MAP_STATE_UNVIEWABLE: u8 = 1;
const MAP_STATE_VIEWABLE: u8 = 2;
const PROPERTY_DELETED: u8 = core_wire::PROPERTY_DELETE;

fn create_window(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    wid: u32,
    parent: u32,
    attributes: &WindowAttributes,
) {
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            wid,
            parent,
            10,
            10,
            100,
            80,
            0,
            core_wire::INPUT_OUTPUT,
            attributes,
        ),
    );
}

fn create_input_only(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    wid: u32,
    parent: u32,
) {
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            wid,
            parent,
            3,
            4,
            50,
            40,
            0,
            core_wire::INPUT_ONLY,
            &WindowAttributes::default(),
        ),
    );
}

fn select_mask(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    window: u32,
    mask: u32,
) {
    client.send_and_pump(
        server,
        &core_wire::change_window_attributes(
            order,
            window,
            &WindowAttributes {
                event_mask: Some(mask),
                ..WindowAttributes::default()
            },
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

fn set_property(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    window: u32,
    property: u32,
    value: &[u8],
) {
    client.send_and_pump(
        server,
        &core_wire::change_property(order, 0, window, property, STRING_ATOM, 8, value),
    );
}

/// Send exactly one request and decode its first packet as an error, so an
/// event emitted before the error fails the assertion instead of being
/// buffered out of sight.
fn exchange_error(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    request: &[u8],
) -> crate::session::ErrorPacket {
    client.send_and_pump(server, request);
    parse_error(order, &client.packet())
}

fn expect_bad_length(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    request: &[u8],
    sequence: u16,
    major: u8,
) -> Result<(), String> {
    let error = exchange_error(client, server, order, request);
    ensure!(
        error.code == core_wire::ERROR_LENGTH,
        "{order:?} opcode {major}: expected BadLength, got error {}",
        error.code
    );
    ensure!(
        error.sequence == sequence,
        "{order:?} opcode {major}: BadLength sequence {}, expected {sequence}",
        error.sequence
    );
    ensure!(
        error.major == major && error.minor == 0,
        "{order:?} opcode {major}: error names {}/{}",
        error.major,
        error.minor
    );
    Ok(())
}

/// One word too long, declared length included: a complete but misframed
/// request (TC-236).
fn one_word_too_long(order: Order, opcode: u8, units: u16, operands: &[u32]) -> Vec<u8> {
    let mut raw = Raw::new().u8(opcode).u8(0).u16(order, units + 1);
    for operand in operands {
        raw = raw.u32(order, *operand);
    }
    raw.pad(4).done()
}

/// TC-230: replies describe the committed root and C-53 window state, the
/// caller's own mask and the union over both clients.
pub fn window_attribute_replies_reflect_committed_state() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut a = Client::connect(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let root = a.root;

        let reply = a.roundtrip(&mut server, &core_wire::get_window_attributes(order, root));
        let root_attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            root_attributes.class == CLASS_INPUT_OUTPUT && root_attributes.visual == ROOT_VISUAL,
            "{order:?} root class/visual {:?}",
            root_attributes
        );
        ensure!(
            root_attributes.map_state == MAP_STATE_VIEWABLE
                && root_attributes.map_is_installed == 1,
            "{order:?} root map state/installed {}/{}",
            root_attributes.map_state,
            root_attributes.map_is_installed
        );
        ensure!(
            root_attributes.colormap == a.default_colormap,
            "{order:?} root colormap {:#x}",
            root_attributes.colormap
        );
        ensure!(
            root_attributes.bit_gravity == 0
                && root_attributes.win_gravity == 1
                && root_attributes.backing_store == 0
                && root_attributes.backing_planes == 0xFFFF_FFFF
                && root_attributes.backing_pixel == 0
                && root_attributes.save_under == 0,
            "{order:?} root defaults {:?}",
            root_attributes
        );
        ensure!(
            root_attributes.override_redirect == 0
                && root_attributes.all_event_masks == 0
                && root_attributes.your_event_mask == 0
                && root_attributes.do_not_propagate_mask == 0,
            "{order:?} root masks/flags {:?}",
            root_attributes
        );

        // Distinct selections on two connections: the union and each caller's
        // own mask.
        let a_mask = core_wire::EVENT_MASK_EXPOSURE | core_wire::EVENT_MASK_PROPERTY_CHANGE;
        let b_mask = core_wire::EVENT_MASK_STRUCTURE_NOTIFY;
        let parent = a.xid(1);
        let child = a.xid(2);
        create_window(
            &mut a,
            &mut server,
            order,
            parent,
            root,
            &WindowAttributes::default(),
        );
        create_window(
            &mut a,
            &mut server,
            order,
            child,
            parent,
            &WindowAttributes {
                event_mask: Some(a_mask),
                ..WindowAttributes::default()
            },
        );
        select_mask(&mut b, &mut server, order, child, b_mask);

        let union = a_mask | b_mask;
        let reply = a.roundtrip(&mut server, &core_wire::get_window_attributes(order, child));
        let child_attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            child_attributes.all_event_masks == union,
            "{order:?} A union {:#x}, expected {union:#x}",
            child_attributes.all_event_masks
        );
        ensure!(
            child_attributes.your_event_mask == a_mask,
            "{order:?} A own mask {:#x}",
            child_attributes.your_event_mask
        );
        let reply = b.roundtrip(&mut server, &core_wire::get_window_attributes(order, child));
        let child_attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            child_attributes.all_event_masks == union,
            "{order:?} B union {:#x}, expected {union:#x}",
            child_attributes.all_event_masks
        );
        ensure!(
            child_attributes.your_event_mask == b_mask,
            "{order:?} B own mask {:#x}",
            child_attributes.your_event_mask
        );

        // Creation geometry stays the parent-relative one from GetGeometry.
        let geometry = core_wire::parse_geometry(
            order,
            &a.roundtrip(&mut server, &core_wire::get_geometry(order, child)),
        );
        ensure!(
            (
                geometry.x,
                geometry.y,
                geometry.width,
                geometry.height,
                geometry.border_width
            ) == (10, 10, 100, 80, 0),
            "{order:?} child geometry {geometry:?}"
        );

        // Unmapped, then mapped under an unmapped parent, then viewable.
        let reply = a.roundtrip_reply(&mut server, &core_wire::get_window_attributes(order, child));
        ensure!(
            reply[0] == 1
                && core_wire::parse_window_attributes(order, &reply).map_state
                    == MAP_STATE_UNMAPPED,
            "{order:?} child starts unmapped"
        );
        a.send_and_pump(&mut server, &core_wire::map_window(order, child));
        let reply = a.roundtrip_reply(&mut server, &core_wire::get_window_attributes(order, child));
        ensure!(
            reply[0] == 1
                && core_wire::parse_window_attributes(order, &reply).map_state
                    == MAP_STATE_UNVIEWABLE,
            "{order:?} child under unmapped parent is unviewable"
        );
        a.send_and_pump(&mut server, &core_wire::map_window(order, parent));
        let reply = a.roundtrip_reply(&mut server, &core_wire::get_window_attributes(order, child));
        ensure!(
            reply[0] == 1
                && core_wire::parse_window_attributes(order, &reply).map_state
                    == MAP_STATE_VIEWABLE,
            "{order:?} child under mapped parent is viewable"
        );

        // Non-default committed attributes: explicit BitGravity=NorthWest and
        // OverrideRedirect must round-trip, and InputOnly has no colormap or
        // backing store.
        let overridden = a.xid(3);
        create_window(
            &mut a,
            &mut server,
            order,
            overridden,
            root,
            &WindowAttributes {
                bit_gravity: Some(1),
                override_redirect: Some(true),
                ..WindowAttributes::default()
            },
        );
        let reply = a.roundtrip_reply(
            &mut server,
            &core_wire::get_window_attributes(order, overridden),
        );
        let overridden_attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            overridden_attributes.class == CLASS_INPUT_OUTPUT
                && overridden_attributes.bit_gravity == 1
                && overridden_attributes.override_redirect == 1
                && overridden_attributes.colormap == a.default_colormap
                && overridden_attributes.map_is_installed == 1,
            "{order:?} overridden window attributes {overridden_attributes:?}"
        );

        let input_only = a.xid(4);
        create_input_only(&mut a, &mut server, order, input_only, root);
        let reply = a.roundtrip_reply(
            &mut server,
            &core_wire::get_window_attributes(order, input_only),
        );
        let input_only_attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            input_only_attributes.class == 2
                && input_only_attributes.visual == ROOT_VISUAL
                && input_only_attributes.colormap == 0
                && input_only_attributes.map_is_installed == 0,
            "{order:?} InputOnly attributes {input_only_attributes:?}"
        );
    }
    Ok(())
}

/// TC-231: `None`, a pixmap and a destroyed window are all `BadWindow`, and a
/// live query still succeeds afterwards.
pub fn window_attribute_queries_reject_non_windows() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let pixmap = client.xid(1);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, pixmap, root, 16, 16),
        );
        let destroyed = client.xid(2);
        create_window(
            &mut client,
            &mut server,
            order,
            destroyed,
            root,
            &WindowAttributes::default(),
        );
        client.send_and_pump(&mut server, &core_wire::destroy_window(order, destroyed));

        for bad in [0, pixmap, destroyed] {
            let error = exchange_error(
                &mut client,
                &mut server,
                order,
                &core_wire::get_window_attributes(order, bad),
            );
            ensure!(
                error.code == core_wire::ERROR_WINDOW && error.bad_value == bad && error.major == 3,
                "{order:?} attributes of {bad:#x}: {error:?}"
            );
        }

        let live = client.xid(3);
        create_window(
            &mut client,
            &mut server,
            order,
            live,
            root,
            &WindowAttributes::default(),
        );
        let reply =
            client.roundtrip_reply(&mut server, &core_wire::get_window_attributes(order, live));
        ensure!(
            reply[0] == 1
                && core_wire::parse_window_attributes(order, &reply).class == CLASS_INPUT_OUTPUT,
            "{order:?} live query after failures"
        );
    }
    Ok(())
}

/// TC-232: the first deletion notifies each subscriber once, keeps the atom
/// and the other property, and a repeated deletion is a silent no-op.
pub fn deleted_properties_notify_once_and_keep_the_atom() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut a = Client::connect(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let mut c = Client::connect(&mut server, order);
        let root = a.root;
        let window = a.xid(1);
        create_window(
            &mut a,
            &mut server,
            order,
            window,
            root,
            &WindowAttributes::default(),
        );
        set_property(&mut a, &mut server, order, window, WM_NAME_ATOM, b"wm");
        set_property(&mut a, &mut server, order, window, WM_CLASS_ATOM, b"cls");

        select_mask(
            &mut a,
            &mut server,
            order,
            window,
            core_wire::EVENT_MASK_PROPERTY_CHANGE,
        );
        select_mask(
            &mut b,
            &mut server,
            order,
            window,
            core_wire::EVENT_MASK_PROPERTY_CHANGE,
        );

        a.send_and_pump(
            &mut server,
            &core_wire::delete_property(order, window, WM_NAME_ATOM),
        );
        for (name, client) in [("A", &mut a), ("B", &mut b)] {
            let notice = core_wire::parse_property_notify(order, &client.event());
            ensure!(
                notice.window == window
                    && notice.atom == WM_NAME_ATOM
                    && notice.state == PROPERTY_DELETED
                    && notice.time > 0,
                "{order:?} {name} delete notice {notice:?}"
            );
        }

        // The unsubscribed connection observes no event before its reply.
        let reply = c.roundtrip(&mut server, &core_wire::get_geometry(order, window));
        ensure!(
            reply[0] == 1,
            "{order:?} unsubscribed client saw an event before its reply"
        );

        // No success reply: the next request is answered by its own reply.
        let reply = a.roundtrip(
            &mut server,
            &core_wire::get_property(order, false, window, WM_NAME_ATOM, 0, 0, 0xFFFF_FFFF),
        );
        let property = core_wire::parse_get_property_reply(order, &reply);
        ensure!(
            property.value_len == 0 && property.bytes_after == 0,
            "{order:?} deleted property read back {property:?}"
        );
        let atom = intern(&mut a, &mut server, order, b"WM_NAME");
        ensure!(
            atom == WM_NAME_ATOM,
            "{order:?} WM_NAME atom kept as {atom}"
        );
        let reply = a.roundtrip(
            &mut server,
            &core_wire::get_property(order, false, window, WM_CLASS_ATOM, 0, 0, 0xFFFF_FFFF),
        );
        let property = core_wire::parse_get_property_reply(order, &reply);
        ensure!(
            property.type_atom == STRING_ATOM && property.value == b"cls",
            "{order:?} WM_CLASS changed by the deletion: {property:?}"
        );

        a.send_and_pump(
            &mut server,
            &core_wire::delete_property(order, window, WM_NAME_ATOM),
        );
        for (name, client) in [("A", &mut a), ("B", &mut b)] {
            let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, window));
            ensure!(
                reply[0] == 1,
                "{order:?} {name} saw an event for the repeated deletion"
            );
        }
    }
    Ok(())
}

/// TC-233: a non-window target is `BadWindow`; `None` or an undefined atom is
/// `BadAtom`; a present property is left untouched with no event.
pub fn property_deletion_rejects_bad_window_and_atom() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let window = client.xid(1);
        let pixmap = client.xid(2);
        create_window(
            &mut client,
            &mut server,
            order,
            window,
            root,
            &WindowAttributes::default(),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, pixmap, root, 16, 16),
        );
        set_property(&mut client, &mut server, order, window, WM_NAME_ATOM, b"wm");
        select_mask(
            &mut client,
            &mut server,
            order,
            window,
            core_wire::EVENT_MASK_PROPERTY_CHANGE,
        );

        let error = exchange_error(
            &mut client,
            &mut server,
            order,
            &core_wire::delete_property(order, pixmap, WM_NAME_ATOM),
        );
        ensure!(
            error.code == core_wire::ERROR_WINDOW && error.bad_value == pixmap && error.major == 19,
            "{order:?} non-window deletion: {error:?}"
        );

        for bad_atom in [0, UNDEFINED_ATOM] {
            let error = exchange_error(
                &mut client,
                &mut server,
                order,
                &core_wire::delete_property(order, window, bad_atom),
            );
            ensure!(
                error.code == core_wire::ERROR_ATOM
                    && error.bad_value == bad_atom
                    && error.major == 19,
                "{order:?} atom {bad_atom:#x} deletion: {error:?}"
            );
        }

        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_property(order, false, window, WM_NAME_ATOM, 0, 0, 0xFFFF_FFFF),
        );
        ensure!(reply[0] == 1, "{order:?} rejected deletion raised an event");
        let property = core_wire::parse_get_property_reply(order, &reply);
        ensure!(
            property.type_atom == STRING_ATOM && property.value == b"wm",
            "{order:?} rejected deletion changed the property: {property:?}"
        );
    }
    Ok(())
}

/// TC-234: every defined selection atom starts unowned; invalid atoms are
/// `BadAtom`; an unknown owner window is `BadWindow`; a committed owner is
/// read back on another connection and cleared for `None`. `ConvertSelection`
/// is served rather than rejected (C-140, C-163, C-164).
pub fn selection_owner_lookups_report_none() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut a = Client::connect(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let root = a.root;
        let xsettings = intern(&mut a, &mut server, order, b"_XSETTINGS_S0");
        let composite = intern(&mut a, &mut server, order, b"_NET_WM_CM_S0");

        for selection in [xsettings, composite, PRIMARY_ATOM] {
            for (name, client) in [("A", &mut a), ("B", &mut b)] {
                let reply = client.roundtrip(
                    &mut server,
                    &core_wire::get_selection_owner(order, selection),
                );
                ensure!(
                    core_wire::parse_selection_owner(order, &reply) == 0,
                    "{order:?} {name} owner of {selection}"
                );
            }
        }

        for bad_atom in [0, UNDEFINED_ATOM] {
            let error = exchange_error(
                &mut a,
                &mut server,
                order,
                &core_wire::get_selection_owner(order, bad_atom),
            );
            ensure!(
                error.code == core_wire::ERROR_ATOM
                    && error.bad_value == bad_atom
                    && error.major == 23,
                "{order:?} owner lookup of {bad_atom:#x}: {error:?}"
            );
        }

        let missing = a.xid(0x0F00);
        let error = exchange_error(
            &mut a,
            &mut server,
            order,
            &core_wire::set_selection_owner(order, missing, PRIMARY_ATOM, 0),
        );
        ensure!(
            error.code == core_wire::ERROR_WINDOW
                && error.bad_value == missing
                && error.major == 22,
            "{order:?} SetSelectionOwner for a missing window: {error:?}"
        );
        let error = exchange_error(
            &mut a,
            &mut server,
            order,
            &core_wire::set_selection_owner(order, root, UNDEFINED_ATOM, 0),
        );
        ensure!(
            error.code == core_wire::ERROR_ATOM
                && error.bad_value == UNDEFINED_ATOM
                && error.major == 22,
            "{order:?} SetSelectionOwner for an undefined atom: {error:?}"
        );

        // Rejected changes must leave the recorded owner untouched; a later
        // successful write would otherwise hide a wrong commit (C-140, C-163).
        let reply = b.roundtrip(
            &mut server,
            &core_wire::get_selection_owner(order, PRIMARY_ATOM),
        );
        ensure!(
            core_wire::parse_selection_owner(order, &reply) == 0,
            "{order:?} a rejected SetSelectionOwner recorded an owner"
        );

        a.send_and_pump(
            &mut server,
            &core_wire::set_selection_owner(order, root, PRIMARY_ATOM, 0),
        );
        let reply = b.roundtrip(
            &mut server,
            &core_wire::get_selection_owner(order, PRIMARY_ATOM),
        );
        ensure!(
            core_wire::parse_selection_owner(order, &reply) == root,
            "{order:?} committed owner is not readable from B"
        );

        // Clearing ownership from another connection replaces A and reports
        // `SelectionClear` to it (C-163).
        b.send_and_pump(
            &mut server,
            &core_wire::set_selection_owner(order, 0, PRIMARY_ATOM, 0),
        );
        let clear = core_wire::parse_selection_clear(order, &a.wait_event(&mut server));
        ensure!(
            clear.owner == root && clear.selection == PRIMARY_ATOM,
            "{order:?} clear of the replaced owner: {clear:?}"
        );
        let reply = b.roundtrip(
            &mut server,
            &core_wire::get_selection_owner(order, PRIMARY_ATOM),
        );
        ensure!(
            core_wire::parse_selection_owner(order, &reply) == 0,
            "{order:?} cleared owner is still reported"
        );

        // `ConvertSelection` is served, not rejected: with no owner the
        // requestor receives `SelectionNotify` carrying property `None` and
        // no X error (C-164).  The requestor must be a client-created window
        // because the notify goes to its creator, and the root has none.
        let requestor = a.xid(0x0F01);
        create_window(
            &mut a,
            &mut server,
            order,
            requestor,
            root,
            &WindowAttributes::default(),
        );
        a.send_and_pump(
            &mut server,
            &core_wire::convert_selection(
                order,
                requestor,
                PRIMARY_ATOM,
                STRING_ATOM,
                WM_NAME_ATOM,
                0,
            ),
        );
        let notify = core_wire::parse_selection_notify(order, &a.packet());
        ensure!(
            notify.property == 0
                && notify.requestor == requestor
                && notify.selection == PRIMARY_ATOM
                && notify.target == STRING_ATOM,
            "{order:?} unowned conversion notify: {notify:?}"
        );

        // Rejected lookups changed no owner state and raised no event.
        for selection in [xsettings, composite, PRIMARY_ATOM] {
            let reply = b.roundtrip(
                &mut server,
                &core_wire::get_selection_owner(order, selection),
            );
            ensure!(
                core_wire::parse_selection_owner(order, &reply) == 0,
                "{order:?} owner of {selection} after rejected requests"
            );
        }
        let reply = b.roundtrip(&mut server, &core_wire::get_geometry(order, root));
        ensure!(reply[0] == 1, "{order:?} selection request raised an event");
    }
    Ok(())
}

/// TC-235: grab and ungrab requests consume sequence numbers but provide no
/// exclusivity, reply or event; another connection proceeds between them.
pub fn server_grabs_leave_other_connections_free() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut a = Client::connect(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let root = a.root;

        a.send(&core_wire::ungrab_server(order));
        a.send(&core_wire::grab_server(order));
        a.send(&core_wire::grab_server(order));
        a.send(&core_wire::get_geometry(order, root));
        session::pump(&mut server);
        let reply = a.packet();
        ensure!(
            reply[0] == 1 && order.u16(&reply[2..4]) == 4,
            "{order:?} A first query after grabs: seq {}",
            order.u16(&reply[2..4])
        );

        let reply = b.roundtrip(&mut server, &core_wire::get_geometry(order, root));
        ensure!(
            reply[0] == 1,
            "{order:?} B could not complete a query between A's grabs"
        );

        a.send(&core_wire::ungrab_server(order));
        a.send(&core_wire::ungrab_server(order));
        a.send(&core_wire::get_geometry(order, root));
        session::pump(&mut server);
        let reply = a.packet();
        ensure!(
            reply[0] == 1 && order.u16(&reply[2..4]) == 7,
            "{order:?} A query after ungrabs: seq {}",
            order.u16(&reply[2..4])
        );
    }
    Ok(())
}

/// TC-236: each startup request one word too long is `BadLength`, changes no
/// state and leaves the stream aligned for the next request.
pub fn misframed_startup_requests_keep_the_stream() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let window = client.xid(1);
        create_window(
            &mut client,
            &mut server,
            order,
            window,
            root,
            &WindowAttributes::default(),
        );
        set_property(
            &mut client,
            &mut server,
            order,
            window,
            WM_NAME_ATOM,
            b"keep",
        );
        select_mask(
            &mut client,
            &mut server,
            order,
            window,
            core_wire::EVENT_MASK_PROPERTY_CHANGE,
        );

        let cases: [(u8, u16, Vec<u32>); 5] = [
            (3, 2, vec![window]),
            (19, 3, vec![window, WM_NAME_ATOM]),
            (23, 2, vec![PRIMARY_ATOM]),
            (36, 1, Vec::new()),
            (37, 1, Vec::new()),
        ];
        // Create, ChangeProperty and ChangeWindowAttributes used 1-3.
        let mut sequence = 4u16;
        for (opcode, units, operands) in cases {
            let request = one_word_too_long(order, opcode, units, &operands);
            expect_bad_length(&mut client, &mut server, order, &request, sequence, opcode)?;
            sequence = sequence.wrapping_add(1);
        }

        let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, root));
        ensure!(
            reply[0] == 1 && order.u16(&reply[2..4]) == 9,
            "{order:?} valid query after misframed requests: seq {}",
            order.u16(&reply[2..4])
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_property(order, false, window, WM_NAME_ATOM, 0, 0, 0xFFFF_FFFF),
        );
        ensure!(
            reply[0] == 1,
            "{order:?} misframed deletion raised an event"
        );
        let property = core_wire::parse_get_property_reply(order, &reply);
        ensure!(
            property.type_atom == STRING_ATOM && property.value == b"keep",
            "{order:?} misframed deletion changed the property: {property:?}"
        );
    }
    Ok(())
}
