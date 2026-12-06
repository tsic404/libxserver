//! Core `CreateWindow` class resolution (C-154, AC-155, AC-156).

use acceptance::core_wire::{self, WindowAttributes, INPUT_ONLY, INPUT_OUTPUT};
use acceptance::session::{self, Client};
use acceptance::wirebytes::Order;
use xserver_core::Server;

fn void(client: &mut Client, server: &mut Server, request: &[u8]) {
    client.send_and_pump(server, request);
    assert!(!client.has_pending(), "void request produced a packet");
}

fn create(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    wid: u32,
    parent: u32,
    class: u16,
) {
    void(
        client,
        server,
        &core_wire::create_window(
            order,
            wid,
            parent,
            0,
            0,
            8,
            8,
            0,
            class,
            &WindowAttributes::default(),
        ),
    );
}

fn attributes(client: &mut Client, server: &mut Server, order: Order, window: u32) -> u16 {
    let reply = client.roundtrip(server, &core_wire::get_window_attributes(order, window));
    core_wire::parse_window_attributes(order, &reply).class
}

fn geometry(client: &mut Client, server: &mut Server, order: Order, window: u32) -> (u8, u16) {
    let reply = client.roundtrip(server, &core_wire::get_geometry(order, window));
    let geometry = core_wire::parse_geometry(order, &reply);
    (geometry.depth, geometry.border_width)
}

#[test]
fn create_window__copy_from_parent_inherits_class() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let depth_child = client.xid(0x900);
        create(
            &mut client,
            &mut server,
            order,
            depth_child,
            root,
            INPUT_OUTPUT,
        );
        let input_only = client.xid(0x901);
        create(
            &mut client,
            &mut server,
            order,
            input_only,
            root,
            INPUT_ONLY,
        );

        // Root, depth-24 child and InputOnly parent; class, depth, visual and
        // border width are all zero in these requests.
        let parents = [(root, 1u16, 24u8), (depth_child, 1, 24), (input_only, 2, 0)];
        for (index, (parent, expected_class, expected_depth)) in parents.into_iter().enumerate() {
            let inherited = client.xid(0x910 + index as u32 * 2);
            create(&mut client, &mut server, order, inherited, parent, 0);
            assert_eq!(
                attributes(&mut client, &mut server, order, inherited),
                expected_class,
                "{order:?} inherited class from parent {parent:#x}"
            );
            let (depth, border) = geometry(&mut client, &mut server, order, inherited);
            assert_eq!(
                (depth, border),
                (expected_depth, 0),
                "{order:?} inherited geometry from parent {parent:#x}"
            );

            // The same parent with the matching explicit class gives the same
            // observable result.
            let explicit = client.xid(0x911 + index as u32 * 2);
            create(
                &mut client,
                &mut server,
                order,
                explicit,
                parent,
                expected_class,
            );
            assert_eq!(
                attributes(&mut client, &mut server, order, explicit),
                expected_class,
                "{order:?} explicit class on parent {parent:#x}"
            );
            let (explicit_depth, explicit_border) =
                geometry(&mut client, &mut server, order, explicit);
            assert_eq!(
                (explicit_depth, explicit_border),
                (depth, border),
                "{order:?} explicit and inherited geometry on parent {parent:#x}"
            );
        }
    }
}

#[test]
fn create_window__undefined_class_leaves_the_xid_free() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let wid = client.xid(0x930);

        // Learn the request sequence from a preceding reply.
        let reply = client.roundtrip(&mut server, &core_wire::get_window_attributes(order, root));
        let next_sequence = order.u16(&reply[2..4]).wrapping_add(1);

        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                wid,
                root,
                0,
                0,
                8,
                8,
                0,
                3,
                &WindowAttributes::default(),
            ),
        );
        assert_eq!(error.code, 2, "{order:?} undefined class is BadValue");
        assert_eq!(error.bad_value, 3, "{order:?} error keeps the class value");
        assert_eq!(error.sequence, next_sequence, "{order:?} error sequence");
        assert_eq!((error.major, error.minor), (1, 0), "{order:?} opcode");

        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::get_window_attributes(order, wid),
        );
        assert_eq!(error.code, 3, "{order:?} rejected XID is not a window");
        assert_eq!(error.bad_value, wid, "{order:?} BadWindow names the XID");

        // The freed XID creates normally through CopyFromParent.
        create(&mut client, &mut server, order, wid, root, 0);
        assert_eq!(
            attributes(&mut client, &mut server, order, wid),
            1,
            "{order:?} retried CopyFromParent child"
        );
    }
}
