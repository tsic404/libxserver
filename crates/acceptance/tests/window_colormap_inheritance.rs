//! `CreateWindow` with an explicit `CWColormap=CopyFromParent` (AC-166, C-162).
//!
//! Wire value 0 means "use the parent window's colormap"; a missing live
//! parent map and an `InputOnly` child are match errors before the window
//! exists.

use acceptance::core_wire::{self, WindowAttributes, INPUT_ONLY, INPUT_OUTPUT};
use acceptance::session::{self, parse_error, Client};
use acceptance::wirebytes::Order;
use xserver_core::Server;

const ROOT_VISUAL: u32 = 0x0000_0021;
const ERROR_MATCH: u8 = 8;
const ERROR_IMPLEMENTATION: u8 = 17;
const ERROR_WINDOW: u8 = 3;

fn create_window(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    wid: u32,
    parent: u32,
    class: u16,
    attributes: &WindowAttributes,
) {
    client.send_and_pump(
        server,
        &core_wire::create_window(order, wid, parent, 0, 0, 8, 8, 0, class, attributes),
    );
}

fn attributes(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    window: u32,
) -> core_wire::WindowAttributeReply {
    let reply = client.roundtrip_reply(server, &core_wire::get_window_attributes(order, window));
    assert_eq!(reply[0], 1, "GetWindowAttributes reply type");
    core_wire::parse_window_attributes(order, &reply)
}

fn expect_error(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
    code: u8,
) -> acceptance::session::ErrorPacket {
    client.send_and_pump(server, request);
    let error = parse_error(client.order, &client.packet());
    assert_eq!(error.code, code, "unexpected error packet");
    error
}

#[test]
fn copy_from_parent__inherits_the_roots_installed_default_map() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let child = client.xid(0x0A00);
        create_window(
            &mut client,
            &mut server,
            order,
            child,
            root,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(0),
                ..WindowAttributes::default()
            },
        );

        let reply = attributes(&mut client, &mut server, order, child);
        assert_eq!(
            reply.colormap, client.default_colormap,
            "{order:?} root child inherited {:?}",
            reply.colormap
        );
        assert_eq!(reply.map_is_installed, 1, "{order:?} default map install");
        assert_eq!(reply.class, 1, "{order:?} inherited class");
        assert_eq!(reply.visual, ROOT_VISUAL, "{order:?} inherited visual");
    }
}

#[test]
fn copy_from_parent__inherits_a_live_client_map_and_retires_with_it() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let map = client.xid(0x0A10);
        client.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, map, root, ROOT_VISUAL),
        );
        let parent = client.xid(0x0A11);
        create_window(
            &mut client,
            &mut server,
            order,
            parent,
            root,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(map),
                ..WindowAttributes::default()
            },
        );

        let child = client.xid(0x0A12);
        create_window(
            &mut client,
            &mut server,
            order,
            child,
            parent,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(0),
                ..WindowAttributes::default()
            },
        );
        let reply = attributes(&mut client, &mut server, order, child);
        assert_eq!(
            reply.colormap, map,
            "{order:?} child did not inherit the parent map"
        );
        assert_eq!(reply.map_is_installed, 0, "{order:?} client map install");
        assert_eq!(reply.class, 1, "{order:?} inherited class");
        assert_eq!(reply.visual, ROOT_VISUAL, "{order:?} inherited visual");

        // Inheritance binds the map, so C-153 retirement clears the child
        // alongside the parent that named it.
        client.send_and_pump(&mut server, &core_wire::free_colormap(order, map));
        let reply = attributes(&mut client, &mut server, order, child);
        assert_eq!(
            reply.colormap, 0,
            "{order:?} retired inherited map stayed bound"
        );
        assert_eq!(reply.map_is_installed, 0, "{order:?} retired map install");
    }
}

#[test]
fn copy_from_parent__rejects_a_parent_without_a_live_map() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let map = client.xid(0x0A20);
        client.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, map, root, ROOT_VISUAL),
        );
        let parent = client.xid(0x0A21);
        create_window(
            &mut client,
            &mut server,
            order,
            parent,
            root,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(map),
                ..WindowAttributes::default()
            },
        );
        // Freeing the map leaves the parent with no live map (C-153).
        client.send_and_pump(&mut server, &core_wire::free_colormap(order, map));

        let child = client.xid(0x0A22);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                child,
                parent,
                0,
                0,
                8,
                8,
                0,
                INPUT_OUTPUT,
                &WindowAttributes {
                    colormap: Some(0),
                    ..WindowAttributes::default()
                },
            ),
            ERROR_MATCH,
        );
        assert_eq!(error.major, 1, "{order:?} rejecting request major");
        let missing = expect_error(
            &mut client,
            &mut server,
            &core_wire::get_window_attributes(order, child),
            ERROR_WINDOW,
        );
        assert_eq!(missing.bad_value, child, "{order:?} rejected child exists");
    }
}

#[test]
fn copy_from_parent__rejects_an_input_only_child_without_creating_it() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let child = client.xid(0x0A30);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                child,
                root,
                0,
                0,
                8,
                8,
                0,
                INPUT_ONLY,
                &WindowAttributes {
                    colormap: Some(0),
                    ..WindowAttributes::default()
                },
            ),
            ERROR_MATCH,
        );
        assert_eq!(error.major, 1, "{order:?} rejecting request major");
        let missing = expect_error(
            &mut client,
            &mut server,
            &core_wire::get_window_attributes(order, child),
            ERROR_WINDOW,
        );
        assert_eq!(missing.bad_value, child, "{order:?} rejected child exists");
    }
}

#[test]
fn explicit_map_slot__still_binds_without_changing_installed_state() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let map = client.xid(0x0A40);
        client.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, map, root, ROOT_VISUAL),
        );
        let window = client.xid(0x0A41);
        create_window(
            &mut client,
            &mut server,
            order,
            window,
            root,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(map),
                ..WindowAttributes::default()
            },
        );
        let reply = attributes(&mut client, &mut server, order, window);
        assert_eq!(reply.colormap, map, "{order:?} explicit map identity");
        assert_eq!(reply.map_is_installed, 0, "{order:?} explicit map install");

        // The change path keeps C-151's rejection, including wire value 0.
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(
                order,
                window,
                &WindowAttributes {
                    colormap: Some(0),
                    ..WindowAttributes::default()
                },
            ),
            ERROR_IMPLEMENTATION,
        );
        assert_eq!(error.major, 2, "{order:?} rejecting change major");
        let reply = attributes(&mut client, &mut server, order, window);
        assert_eq!(reply.colormap, map, "{order:?} rejected change altered map");
    }
}
