//! Core `QueryTree` (15) behavior (C-171, AC-171, TC-277).
//!
//! Requests and replies are assembled and decoded from fixed byte offsets;
//! the tests never call the library's own codecs.

use xserver_core::Server;

use crate::core_wire::{self, WindowAttributes, INPUT_ONLY, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{default_server, parse_error, Client};
use crate::wirebytes::{Order, Raw};

/// `QueryTree` (15): one WINDOW id.
pub fn request(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(15)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

/// A frame that declares fewer units than the fixed request body needs.
fn truncated(order: Order) -> Vec<u8> {
    Raw::new().u8(15).u8(0).u16(order, 1).done()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Tree {
    pub root: u32,
    pub parent: u32,
    pub children: Vec<u32>,
}

/// Decode one successful `QueryTree` reply; envelope violations fail here.
pub fn parse_tree(order: Order, reply: &[u8]) -> Tree {
    assert_eq!(reply[0], 1, "QueryTree reply type");
    assert_eq!(reply[1], 0, "QueryTree reply data byte");
    assert!(reply.len() >= 32, "short QueryTree reply");
    let children_len = order.u16(&reply[16..18]) as usize;
    assert_eq!(
        reply.len(),
        32 + children_len * 4,
        "QueryTree reply size for {children_len} children"
    );
    assert_eq!(
        order.u32(&reply[4..8]) as usize,
        children_len,
        "QueryTree reply extra length"
    );
    assert!(
        reply[18..32].iter().all(|byte| *byte == 0),
        "QueryTree reply padding is not zero"
    );
    let mut children = Vec::with_capacity(children_len);
    for index in 0..children_len {
        children.push(order.u32(&reply[32 + index * 4..36 + index * 4]));
    }
    Tree {
        root: order.u32(&reply[8..12]),
        parent: order.u32(&reply[12..16]),
        children,
    }
}

fn create(
    client: &mut Client,
    server: &mut Server,
    window: u32,
    parent: u32,
    width: u16,
    height: u16,
    class: u16,
) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            window,
            parent,
            0,
            0,
            width,
            height,
            0,
            class,
            &WindowAttributes::default(),
        ),
    );
}

fn map(client: &mut Client, server: &mut Server, window: u32) {
    let order = client.order;
    client.send_and_pump(server, &core_wire::map_window(order, window));
}

fn destroy(client: &mut Client, server: &mut Server, window: u32) {
    let order = client.order;
    client.send_and_pump(server, &core_wire::destroy_window(order, window));
}

fn restack(client: &mut Client, server: &mut Server, window: u32, sibling: Option<u32>, mode: u32) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::configure_window_stack(order, window, sibling, Some(mode)),
    );
}

/// One successful query, parsed after checking that it produced one packet.
fn query(client: &mut Client, server: &mut Server, window: u32) -> Tree {
    let order = client.order;
    let reply = client.roundtrip_reply(server, &request(order, window));
    assert_eq!(reply[0], 1, "QueryTree on {window:#x} was an error");
    let tree = parse_tree(order, &reply);
    assert!(
        !client.has_pending(),
        "QueryTree on {window:#x} produced more than one packet"
    );
    tree
}

/// One expected `BadWindow` with this request's own major and minor.
fn expect_bad_window(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
    bad_value: u32,
    context: &str,
) {
    let order = client.order;
    let packet = client.roundtrip_reply(server, request);
    assert_eq!(packet[0], 0, "{context}: QueryTree did not fail");
    let error = parse_error(order, &packet);
    assert_eq!(error.code, core_wire::ERROR_WINDOW, "{context}: error code");
    assert_eq!(error.bad_value, bad_value, "{context}: error value");
    assert_eq!(error.major, 15, "{context}: error major");
    assert_eq!(error.minor, 0, "{context}: error minor");
}

/// `GetWindowAttributes` state used to prove the queried windows are really
/// unmapped and `InputOnly` where the expectations say so.
fn attributes(
    client: &mut Client,
    server: &mut Server,
    window: u32,
) -> core_wire::WindowAttributeReply {
    let order = client.order;
    let reply = client.roundtrip_reply(server, &core_wire::get_window_attributes(order, window));
    assert_eq!(reply[0], 1, "GetWindowAttributes on {window:#x} failed");
    core_wire::parse_window_attributes(order, &reply)
}

const ABOVE: u32 = 0;

/// TC-277 / AC-171: root and child queries report the live parent and
/// bottom-to-top immediate children across map, restack and destroy.
pub fn reports_parent_and_bottom_to_top_children() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let bottom = client.xid(0x0D00);
        let middle = client.xid(0x0D01);
        let top = client.xid(0x0D02);
        let leaf = client.xid(0x0D03);
        create(&mut client, &mut server, bottom, root, 16, 16, INPUT_OUTPUT);
        create(&mut client, &mut server, middle, root, 16, 16, INPUT_OUTPUT);
        create(&mut client, &mut server, top, root, 16, 16, INPUT_OUTPUT);
        create(&mut client, &mut server, leaf, bottom, 8, 8, INPUT_OUTPUT);

        let tree = query(&mut client, &mut server, root);
        ensure!(
            tree.root == root && tree.parent == 0,
            "{order:?}: root query reported root {:#x} parent {:#x}",
            tree.root,
            tree.parent
        );
        ensure!(
            tree.children == [bottom, middle, top],
            "{order:?}: creation order children {:?}",
            tree.children
        );

        let tree = query(&mut client, &mut server, bottom);
        ensure!(
            tree.root == root && tree.parent == root,
            "{order:?}: child query reported root {:#x} parent {:#x}",
            tree.root,
            tree.parent
        );
        ensure!(
            tree.children == [leaf],
            "{order:?}: immediate children of a child {:?}",
            tree.children
        );
        let tree = query(&mut client, &mut server, leaf);
        ensure!(
            tree.parent == bottom && tree.children.is_empty(),
            "{order:?}: leaf query reported parent {:#x} children {:?}",
            tree.parent,
            tree.children
        );

        // Mapping does not reorder the tree; the unmapped middle child stays
        // listed and remains queryable.
        map(&mut client, &mut server, bottom);
        map(&mut client, &mut server, top);
        let tree = query(&mut client, &mut server, root);
        ensure!(
            tree.children == [bottom, middle, top],
            "{order:?}: map reordered children {:?}",
            tree.children
        );
        let tree = query(&mut client, &mut server, middle);
        ensure!(
            tree.parent == root && tree.children.is_empty(),
            "{order:?}: unmapped child query reported parent {:#x} children {:?}",
            tree.parent,
            tree.children
        );

        // Stacking moves follow the bottom-to-top order the reply reports.
        restack(&mut client, &mut server, bottom, Some(top), ABOVE);
        let tree = query(&mut client, &mut server, root);
        ensure!(
            tree.children == [middle, top, bottom],
            "{order:?}: restacked children {:?}",
            tree.children
        );
        let tree = query(&mut client, &mut server, top);
        ensure!(
            tree.parent == root && tree.children.is_empty(),
            "{order:?}: restacked child query reported parent {:#x} children {:?}",
            tree.parent,
            tree.children
        );

        // Destruction retires the subtree from every query.
        destroy(&mut client, &mut server, top);
        let tree = query(&mut client, &mut server, root);
        ensure!(
            tree.children == [middle, bottom],
            "{order:?}: children after destroy {:?}",
            tree.children
        );
        expect_bad_window(
            &mut client,
            &mut server,
            &request(order, top),
            top,
            "destroyed top child",
        );
        destroy(&mut client, &mut server, bottom);
        let tree = query(&mut client, &mut server, root);
        ensure!(
            tree.children == [middle],
            "{order:?}: children after subtree destroy {:?}",
            tree.children
        );
        expect_bad_window(
            &mut client,
            &mut server,
            &request(order, leaf),
            leaf,
            "destroyed descendant",
        );

        // Repeating the read reports the same tree.
        let again = query(&mut client, &mut server, root);
        ensure!(
            again == tree,
            "{order:?}: repeated read changed the tree {:?} != {tree:?}",
            again.children
        );
    }
    Ok(())
}

/// TC-277 / AC-171: unmapped and `InputOnly` children stay in the live tree
/// and report their own empty child lists.
pub fn includes_unmapped_and_input_only_children() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let input_only = client.xid(0x0D10);
        let unmapped = client.xid(0x0D11);
        create(&mut client, &mut server, input_only, root, 8, 8, INPUT_ONLY);
        create(&mut client, &mut server, unmapped, root, 8, 8, INPUT_OUTPUT);

        let tree = query(&mut client, &mut server, root);
        ensure!(
            tree.parent == 0 && tree.children == [input_only, unmapped],
            "{order:?}: unmapped children {:?}",
            tree.children
        );

        let tree = query(&mut client, &mut server, input_only);
        ensure!(
            tree.parent == root && tree.children.is_empty(),
            "{order:?}: InputOnly query reported parent {:#x} children {:?}",
            tree.parent,
            tree.children
        );

        let attrs = attributes(&mut client, &mut server, input_only);
        ensure!(
            attrs.class == 2 && attrs.map_state == 0,
            "{order:?}: InputOnly query attributes class {} map state {}",
            attrs.class,
            attrs.map_state
        );
        let attrs = attributes(&mut client, &mut server, unmapped);
        ensure!(
            attrs.class == 1 && attrs.map_state == 0,
            "{order:?}: unmapped query attributes class {} map state {}",
            attrs.class,
            attrs.map_state
        );
    }
    Ok(())
}

/// TC-277 / AC-171: non-windows give `BadWindow` and neither the rejected
/// reads nor a truncated frame change the tree or the stream.
pub fn rejects_non_windows_and_malformed_frames() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let child = client.xid(0x0D20);
        let pixmap = client.xid(0x0D21);
        let unused = client.xid(0x0D22);
        create(&mut client, &mut server, child, root, 8, 8, INPUT_OUTPUT);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, pixmap, root, 8, 8),
        );
        let tree = query(&mut client, &mut server, root);
        ensure!(
            tree.children == [child],
            "{order:?}: initial children {:?}",
            tree.children
        );

        expect_bad_window(
            &mut client,
            &mut server,
            &request(order, unused),
            unused,
            "unused XID",
        );
        expect_bad_window(
            &mut client,
            &mut server,
            &request(order, pixmap),
            pixmap,
            "pixmap drawable",
        );

        let packet = client.roundtrip_reply(&mut server, &truncated(order));
        let error = parse_error(order, &packet);
        ensure!(
            packet[0] == 0
                && error.code == core_wire::ERROR_LENGTH
                && error.major == 15
                && error.minor == 0,
            "{order:?}: truncated QueryTree error code {} major {} minor {}",
            error.code,
            error.major,
            error.minor
        );

        let after = query(&mut client, &mut server, root);
        ensure!(
            after == tree,
            "{order:?}: rejected reads changed the tree {:?}",
            after.children
        );
        let attrs = attributes(&mut client, &mut server, child);
        ensure!(
            attrs.class == 1 && attrs.map_state == 0,
            "{order:?}: rejected reads changed the child class {} map state {}",
            attrs.class,
            attrs.map_state
        );
        ensure!(
            !client.has_pending(),
            "{order:?}: rejected reads left an unread packet"
        );
    }
    Ok(())
}
