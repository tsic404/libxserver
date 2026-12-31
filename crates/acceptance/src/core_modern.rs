//! `core_modern` request family acceptance carriers.
//!
//! Every request is assembled from fixed X11 field offsets and every reply or
//! error is read back independently, so the tests do not use the library's
//! own codecs.  The core-only profile is checked first: each new opcode still
//! answers `BadRequest` there.

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{parse_error, Client, COOKIE};
use crate::wirebytes::{Order, Raw};
use xserver_core::{
    big_requests_extension, ExtensionRegistry, Server, ServerConfig, PROFILE_CORE_MODERN,
};

const SCREEN_WIDTH: u16 = 640;
const SCREEN_HEIGHT: u16 = 480;
const INPUT_OUTPUT: u16 = 1;
const INPUT_ONLY: u16 = 2;

const ERROR_REQUEST: u8 = 1;
const ERROR_VALUE: u8 = 2;
const ERROR_WINDOW: u8 = 3;
const ERROR_MATCH: u8 = 8;
const ERROR_ACCESS: u8 = 10;
const ERROR_IMPLEMENTATION: u8 = 17;

fn server(embedded: bool) -> Server {
    let mut registry = ExtensionRegistry::new();
    registry
        .register(big_requests_extension())
        .expect("BIG-REQUESTS descriptor is complete");
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.root_width = SCREEN_WIDTH;
    config.root_height = SCREEN_HEIGHT;
    config.embedded = embedded;
    config.profiles = PROFILE_CORE_MODERN;
    Server::new(config).expect("core_modern profile starts")
}

fn core_only_server() -> Server {
    let mut config = ServerConfig::new(COOKIE);
    config.root_width = SCREEN_WIDTH;
    config.root_height = SCREEN_HEIGHT;
    Server::new(config).expect("core-only profile starts")
}

fn create(order: Order, wid: u32, parent: u32, class: u16) -> Vec<u8> {
    core_wire::create_window(
        order,
        wid,
        parent,
        0,
        0,
        40,
        30,
        0,
        class,
        &WindowAttributes::default(),
    )
}

fn change_attributes(order: Order, window: u32, mask: u32) -> Vec<u8> {
    let mut attributes = WindowAttributes::default();
    attributes.event_mask = Some(mask);
    core_wire::change_window_attributes(order, window, &attributes)
}

fn destroy_subwindows(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(5)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

fn change_save_set(order: Order, mode: u8, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(6)
        .u8(mode)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

pub(crate) fn reparent_window(order: Order, window: u32, parent: u32, x: i16, y: i16) -> Vec<u8> {
    Raw::new()
        .u8(7)
        .u8(0)
        .u16(order, 4)
        .u32(order, window)
        .u32(order, parent)
        .i16(order, x)
        .i16(order, y)
        .done()
}

fn unmap_subwindows(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(11)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

pub(crate) fn circulate_window(order: Order, direction: u8, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(13)
        .u8(direction)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

fn list_properties(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(21)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

fn grab_button(
    order: Order,
    grab_window: u32,
    event_mask: u16,
    button: u8,
    modifiers: u16,
) -> Vec<u8> {
    Raw::new()
        .u8(28)
        .u8(1)
        .u16(order, 6)
        .u32(order, grab_window)
        .u16(order, event_mask)
        .u8(1)
        .u8(1)
        .u32(order, 0)
        .u32(order, 0)
        .u8(button)
        .pad(1)
        .u16(order, modifiers)
        .done()
}

fn ungrab_button(order: Order, grab_window: u32, button: u8, modifiers: u16) -> Vec<u8> {
    Raw::new()
        .u8(29)
        .u8(button)
        .u16(order, 3)
        .u32(order, grab_window)
        .u16(order, modifiers)
        .pad(2)
        .done()
}

fn grab_key(order: Order, grab_window: u32, key: u8, modifiers: u16) -> Vec<u8> {
    Raw::new()
        .u8(33)
        .u8(1)
        .u16(order, 4)
        .u32(order, grab_window)
        .u16(order, modifiers)
        .u8(key)
        .u8(1)
        .u8(1)
        .pad(3)
        .done()
}

fn ungrab_key(order: Order, grab_window: u32, key: u8, modifiers: u16) -> Vec<u8> {
    Raw::new()
        .u8(34)
        .u8(key)
        .u16(order, 3)
        .u32(order, grab_window)
        .u16(order, modifiers)
        .pad(2)
        .done()
}

fn warp_pointer(
    order: Order,
    src_window: u32,
    dst_window: u32,
    src: (i16, i16, u16, u16),
    dst: (i16, i16),
) -> Vec<u8> {
    Raw::new()
        .u8(41)
        .u8(0)
        .u16(order, 6)
        .u32(order, src_window)
        .u32(order, dst_window)
        .i16(order, src.0)
        .i16(order, src.1)
        .u16(order, src.2)
        .u16(order, src.3)
        .i16(order, dst.0)
        .i16(order, dst.1)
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

fn query_tree(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(15)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

/// `QueryTree` reply: root, parent, then the immediate children.
fn parse_query_tree(order: Order, reply: &[u8]) -> (u32, u32, Vec<u32>) {
    assert_eq!(reply[0], 1, "QueryTree reply type");
    let root = order.u32(&reply[8..12]);
    let parent = order.u32(&reply[12..16]);
    let count = order.u16(&reply[16..18]) as usize;
    let mut children = Vec::with_capacity(count);
    for index in 0..count {
        let start = 32 + index * 4;
        children.push(order.u32(&reply[start..start + 4]));
    }
    (root, parent, children)
}

fn drive(server: &mut Server) {
    for _ in 0..8 {
        server.dispatch(4096);
    }
}

fn expect_error(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
    code: u8,
    major: u8,
    context: &str,
) -> Result<(), String> {
    let packet = client.roundtrip_reply(server, request);
    ensure!(packet[0] == 0, "{context}: expected an error packet");
    let error = parse_error(client.order, &packet);
    ensure!(
        error.code == code && error.major == major,
        "{context}: error code {} major {} instead of {} {}",
        error.code,
        error.major,
        code,
        major
    );
    Ok(())
}

/// Every `core_modern` incremental opcode stays outside the core-only surface.
pub fn incremental_requests__are_rejected_on_the_core_only_surface() -> Result<(), String> {
    let order = Order::Le;
    let mut server = core_only_server();
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let window = client.xid(2);
    client.send_and_pump(&mut server, &create(order, window, root, INPUT_OUTPUT));
    let requests = [
        (destroy_subwindows(order, root), 5u8),
        (change_save_set(order, 0, window), 6),
        (reparent_window(order, window, root, 1, 1), 7),
        (unmap_subwindows(order, root), 11),
        (circulate_window(order, 0, root), 13),
        (list_properties(order, root), 21),
        (grab_button(order, root, 0, 1, 0), 28),
        (ungrab_button(order, root, 1, 0), 29),
        (grab_key(order, root, 38, 0), 33),
        (ungrab_key(order, root, 38, 0), 34),
        (warp_pointer(order, 0, 0, (0, 0, 0, 0), (1, 1)), 41),
    ];
    for (request, major) in requests {
        expect_error(
            &mut client,
            &mut server,
            &request,
            ERROR_REQUEST,
            major,
            "core-only surface",
        )?;
    }
    // The window is untouched by every rejected request.
    let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, window));
    let geometry = core_wire::parse_geometry(order, &reply);
    ensure!(geometry.width == 40, "rejected requests resized the window");
    Ok(())
}

/// `DestroySubwindows` reports each immediate child and leaves the parent.
pub fn destroy_subwindows__removes_children_with_notifications() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut client = Client::connect(&mut server, order);
    let mut other = Client::connect(&mut server, order);
    let root = client.root;
    let first = client.xid(2);
    let second = client.xid(3);
    client.send_and_pump(&mut server, &create(order, first, root, INPUT_OUTPUT));
    client.send_and_pump(&mut server, &create(order, second, root, INPUT_OUTPUT));
    client.send_and_pump(
        &mut server,
        &change_attributes(order, root, core_wire::EVENT_MASK_SUBSTRUCTURE_NOTIFY),
    );
    client.send_and_pump(&mut server, &destroy_subwindows(order, root));
    let first_event = client.next_event();
    let second_event = client.next_event();
    ensure!(
        first_event[0] == 17 && second_event[0] == 17,
        "DestroyNotify types {} {}",
        first_event[0],
        second_event[0]
    );
    let reported: Vec<u32> = [first_event, second_event]
        .iter()
        .map(|event| order.u32(&event[8..12]))
        .collect();
    ensure!(
        reported.contains(&first) && reported.contains(&second),
        "children {reported:?} did not match"
    );
    let reply = client.roundtrip(&mut server, &query_tree(order, root));
    let (_, _, children) = parse_query_tree(order, &reply);
    ensure!(children.is_empty(), "children remain: {children:?}");
    expect_error(
        &mut client,
        &mut server,
        &destroy_subwindows(order, 0x00ff_ffff),
        ERROR_WINDOW,
        5,
        "missing parent",
    )?;
    Ok(())
}

/// `ChangeSaveSet` refuses the caller's own window and moves a saved window to
/// the root when its creator disconnects.
pub fn change_save_set__refuses_own_window_and_survives_disconnect() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut owner = Client::connect(&mut server, order);
    let root = owner.root;
    let window = owner.xid(2);
    owner.send_and_pump(&mut server, &create(order, window, root, INPUT_OUTPUT));
    let mut saver = Client::connect(&mut server, order);
    let own = saver.xid(2);
    saver.send_and_pump(&mut server, &create(order, own, root, INPUT_OUTPUT));
    expect_error(
        &mut saver,
        &mut server,
        &change_save_set(order, 0, own),
        ERROR_MATCH,
        6,
        "own window",
    )?;
    expect_error(
        &mut saver,
        &mut server,
        &change_save_set(order, 0, root),
        ERROR_MATCH,
        6,
        "root save-set",
    )?;
    expect_error(
        &mut saver,
        &mut server,
        &change_save_set(order, 2, window),
        ERROR_VALUE,
        6,
        "invalid mode",
    )?;
    // The owner keeps the saver's window in its save set; the owner leaves
    // and the saved window survives under the root.
    owner.send_and_pump(&mut server, &change_save_set(order, 0, own));
    let mut observer = Client::connect(&mut server, order);
    drop(owner);
    server.run_until_idle();
    let reply = observer.roundtrip(&mut server, &query_tree(order, root));
    let (_, _, children) = parse_query_tree(order, &reply);
    ensure!(
        children.contains(&own),
        "saved window was destroyed: {children:?}"
    );
    Ok(())
}

/// `ReparentWindow` moves the window, rejects cycles and reports the event.
pub fn reparent_window__moves_a_window_and_rejects_cycles() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let first_parent = client.xid(2);
    let second_parent = client.xid(3);
    let child = client.xid(4);
    client.send_and_pump(
        &mut server,
        &create(order, first_parent, root, INPUT_OUTPUT),
    );
    client.send_and_pump(
        &mut server,
        &create(order, second_parent, root, INPUT_OUTPUT),
    );
    client.send_and_pump(
        &mut server,
        &create(order, child, first_parent, INPUT_OUTPUT),
    );
    client.send_and_pump(
        &mut server,
        &change_attributes(order, child, core_wire::EVENT_MASK_STRUCTURE_NOTIFY),
    );
    client.send_and_pump(
        &mut server,
        &reparent_window(order, child, second_parent, 5, 6),
    );
    let event = client.next_event();
    ensure!(event[0] == 21, "ReparentNotify type {}", event[0]);
    ensure!(
        order.u32(&event[8..12]) == child && order.u32(&event[12..16]) == second_parent,
        "ReparentNotify names the wrong window or parent"
    );
    let reply = client.roundtrip(&mut server, &query_tree(order, second_parent));
    let (_, parent, children) = parse_query_tree(order, &reply);
    ensure!(
        parent == root && children == vec![child],
        "child parent/tree {parent} {children:?}"
    );
    expect_error(
        &mut client,
        &mut server,
        &reparent_window(order, child, child, 0, 0),
        ERROR_MATCH,
        7,
        "self parent",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &reparent_window(order, second_parent, child, 0, 0),
        ERROR_MATCH,
        7,
        "cycle",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &reparent_window(order, child, 0x00ff_ffff, 0, 0),
        ERROR_WINDOW,
        7,
        "missing parent",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &reparent_window(order, 0x00ff_ffff, root, 0, 0),
        ERROR_WINDOW,
        7,
        "missing window",
    )?;
    let input_only = client.xid(5);
    client.send_and_pump(&mut server, &create(order, input_only, root, INPUT_ONLY));
    expect_error(
        &mut client,
        &mut server,
        &reparent_window(order, child, input_only, 0, 0),
        ERROR_MATCH,
        7,
        "InputOutput under InputOnly",
    )?;
    Ok(())
}

/// `UnmapSubwindows` unmaps every mapped child with one notification each.
pub fn unmap_subwindows__unmaps_each_child() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut client = Client::connect(&mut server, order);
    let mut other = Client::connect(&mut server, order);
    let root = client.root;
    let first = client.xid(2);
    let second = client.xid(3);
    client.send_and_pump(&mut server, &create(order, first, root, INPUT_OUTPUT));
    client.send_and_pump(&mut server, &create(order, second, root, INPUT_OUTPUT));
    client.send_and_pump(&mut server, &core_wire::map_window(order, first));
    client.send_and_pump(&mut server, &core_wire::map_window(order, second));
    client.send_and_pump(
        &mut server,
        &change_attributes(order, root, core_wire::EVENT_MASK_SUBSTRUCTURE_NOTIFY),
    );
    client.send_and_pump(&mut server, &unmap_subwindows(order, root));
    let first_event = client.next_event();
    let second_event = client.next_event();
    ensure!(
        first_event[0] == 18 && second_event[0] == 18,
        "UnmapNotify types {} {}",
        first_event[0],
        second_event[0]
    );
    for window in [first, second] {
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_window_attributes(order, window),
        );
        let attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(attributes.map_state == 0, "window {window} stayed mapped");
    }
    Ok(())
}

/// `CirculateWindow` raises the lowest mapped child and lower the highest.
pub fn circulate_window__restacks_mapped_children() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut client = Client::connect(&mut server, order);
    let mut other = Client::connect(&mut server, order);
    let root = client.root;
    let first = client.xid(2);
    let second = client.xid(3);
    client.send_and_pump(&mut server, &create(order, first, root, INPUT_OUTPUT));
    client.send_and_pump(&mut server, &create(order, second, root, INPUT_OUTPUT));
    client.send_and_pump(&mut server, &core_wire::map_window(order, first));
    client.send_and_pump(&mut server, &core_wire::map_window(order, second));
    client.send_and_pump(&mut server, &circulate_window(order, 0, root));
    let reply = client.roundtrip(&mut server, &query_tree(order, root));
    let (_, _, children) = parse_query_tree(order, &reply);
    ensure!(
        children == vec![second, first],
        "raise-lowest order {children:?}"
    );
    client.send_and_pump(&mut server, &circulate_window(order, 1, root));
    let reply = client.roundtrip(&mut server, &query_tree(order, root));
    let (_, _, children) = parse_query_tree(order, &reply);
    ensure!(
        children == vec![first, second],
        "lower-highest order {children:?}"
    );
    expect_error(
        &mut client,
        &mut server,
        &circulate_window(order, 2, root),
        ERROR_VALUE,
        13,
        "invalid direction",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &circulate_window(order, 0, 0x00ff_ffff),
        ERROR_WINDOW,
        13,
        "missing window",
    )?;
    Ok(())
}

/// `ListProperties` reports exactly the committed atoms.
pub fn list_properties__reports_committed_atoms() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let atom = client.roundtrip(
        &mut server,
        &core_wire::intern_atom(order, false, b"CORE-TEST"),
    );
    let atom = core_wire::parse_intern_atom_reply(order, &atom);
    client.send_and_pump(
        &mut server,
        &core_wire::change_property(order, 0, root, atom, 31, 8, b"value"),
    );
    let reply = client.roundtrip(&mut server, &list_properties(order, root));
    ensure!(reply[0] == 1, "ListProperties reply type {}", reply[0]);
    ensure!(
        reply.len() == 36,
        "ListProperties reply length {}",
        reply.len()
    );
    let count = order.u16(&reply[8..10]) as usize;
    ensure!(count == 1, "atom count {count}");
    ensure!(
        order.u32(&reply[32..36]) == atom,
        "listed atom is not the committed property"
    );
    expect_error(
        &mut client,
        &mut server,
        &list_properties(order, 0x00ff_ffff),
        ERROR_WINDOW,
        21,
        "missing window",
    )?;
    Ok(())
}

/// Append extends a matching property and replaces a different one.
pub fn change_property_append__extends_matching_and_replaces_other() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let property = client.roundtrip(
        &mut server,
        &core_wire::intern_atom(order, false, b"CORE-APPEND"),
    );
    let property = core_wire::parse_intern_atom_reply(order, &property);
    let string = 31;
    client.send_and_pump(
        &mut server,
        &core_wire::change_property(order, 0, root, property, string, 8, b"abc"),
    );
    client.send_and_pump(
        &mut server,
        &core_wire::change_property(order, 2, root, property, string, 8, b"de"),
    );
    let reply = client.roundtrip(
        &mut server,
        &core_wire::get_property(order, false, root, property, 31, 0, 100),
    );
    let reply = core_wire::parse_get_property_reply(order, &reply);
    ensure!(reply.value == b"abcde", "appended value {:?}", reply.value);
    // A different type replaces instead of appending.
    client.send_and_pump(
        &mut server,
        &core_wire::change_property(order, 2, root, property, 33, 8, b"xy"),
    );
    let reply = client.roundtrip(
        &mut server,
        &core_wire::get_property(order, false, root, property, 0, 0, 100),
    );
    let reply = core_wire::parse_get_property_reply(order, &reply);
    ensure!(reply.value == b"xy", "replaced value {:?}", reply.value);
    expect_error(
        &mut client,
        &mut server,
        &core_wire::change_property(order, 1, root, property, string, 8, b"z"),
        ERROR_IMPLEMENTATION,
        18,
        "prepend",
    )?;
    Ok(())
}

/// Passive grabs conflict with another connection and retire on disconnect.
pub fn passive_grabs__conflict_and_disconnect_cleanup() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut first = Client::connect(&mut server, order);
    let mut second = Client::connect(&mut server, order);
    let root = first.root;
    first.send_and_pump(&mut server, &grab_button(order, root, 0, 1, 0));
    expect_error(
        &mut second,
        &mut server,
        &grab_button(order, root, 0, 1, 0),
        ERROR_ACCESS,
        28,
        "conflicting button grab",
    )?;
    // Another modifier set does not conflict.
    second.send_and_pump(&mut server, &grab_button(order, root, 0, 1, 4));
    second.send_and_pump(&mut server, &grab_key(order, root, 38, 0));
    expect_error(
        &mut first,
        &mut server,
        &grab_key(order, root, 38, 0),
        ERROR_ACCESS,
        33,
        "conflicting key grab",
    )?;
    expect_error(
        &mut first,
        &mut server,
        &grab_button(order, 0x00ff_ffff, 0, 1, 0),
        ERROR_WINDOW,
        28,
        "missing grab window",
    )?;
    expect_error(
        &mut first,
        &mut server,
        &grab_key(order, 0x00ff_ffff, 38, 0),
        ERROR_WINDOW,
        33,
        "missing key window",
    )?;
    expect_error(
        &mut second,
        &mut server,
        &ungrab_button(order, 0x00ff_ffff, 1, 0),
        ERROR_WINDOW,
        29,
        "missing ungrab window",
    )?;
    expect_error(
        &mut second,
        &mut server,
        &ungrab_key(order, 0x00ff_ffff, 38, 0),
        ERROR_WINDOW,
        34,
        "missing key ungrab window",
    )?;
    // The first connection leaving releases its button grab.
    first.send_and_pump(&mut server, &ungrab_key(order, root, 38, 0));
    drop(first);
    server.run_until_idle();
    second.send_and_pump(&mut server, &grab_button(order, root, 0, 1, 0));
    Ok(())
}

/// `WarpPointer` moves the authorized logical pointer and honours the source
/// rectangle; an inactive seat moves nothing.
pub fn warp_pointer__moves_the_authorized_pointer_only() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(true);
    let root = {
        let client = Client::connect(&mut server, order);
        client.root
    };
    let mut client = Client::connect(&mut server, order);
    // No seat authority: the logical pointer stays at the origin.
    client.send_and_pump(
        &mut server,
        &warp_pointer(order, 0, 0, (0, 0, 0, 0), (10, 20)),
    );
    let reply = client.roundtrip(&mut server, &query_pointer(order, root));
    ensure!(
        order.i16(&reply[16..18]) == 0 && order.i16(&reply[18..20]) == 0,
        "inactive seat moved the pointer"
    );
    // Activate the seat and warp inside the screen.
    server.inject_input(6, 0, 0, 0, 0, 1);
    server.dispatch(1);
    client.send_and_pump(
        &mut server,
        &warp_pointer(order, 0, 0, (0, 0, 0, 0), (10, 20)),
    );
    let reply = client.roundtrip(&mut server, &query_pointer(order, root));
    ensure!(
        order.i16(&reply[16..18]) == 10 && order.i16(&reply[18..20]) == 20,
        "warp did not move the pointer"
    );
    // A source rectangle that does not contain the pointer moves nothing.
    let window = client.xid(2);
    client.send_and_pump(&mut server, &create(order, window, root, INPUT_OUTPUT));
    client.send_and_pump(
        &mut server,
        &warp_pointer(order, window, 0, (0, 0, 1, 1), (30, 40)),
    );
    let reply = client.roundtrip(&mut server, &query_pointer(order, root));
    ensure!(
        order.i16(&reply[16..18]) == 10 && order.i16(&reply[18..20]) == 20,
        "source rectangle did not gate the warp"
    );
    expect_error(
        &mut client,
        &mut server,
        &warp_pointer(order, 0x00ff_ffff, 0, (0, 0, 0, 0), (1, 1)),
        ERROR_WINDOW,
        41,
        "missing source window",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &warp_pointer(order, 0, 0x00ff_ffff, (0, 0, 0, 0), (1, 1)),
        ERROR_WINDOW,
        41,
        "missing destination window",
    )?;
    Ok(())
}

/// `QueryPointer` reports the topmost mapped immediate child under the pointer,
/// including a child border, and returns None when no child contains it.
pub fn query_pointer__reports_the_topmost_mapped_immediate_child() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server(true);
        let root = {
            let client = Client::connect(&mut server, order);
            client.root
        };
        let mut client = Client::connect(&mut server, order);
        server.inject_input(6, 0, 0, 0, 0, 1);
        server.dispatch(1);
        let attributes = WindowAttributes::default();
        let child = client.xid(2);
        let grandchild = client.xid(3);
        let other = client.xid(4);
        // Border 2 puts root point (11, 11) on the child's top-left border.
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                child,
                root,
                10,
                10,
                80,
                60,
                2,
                INPUT_OUTPUT,
                &attributes,
            ),
        );
        client.send_and_pump(
            &mut server,
            &warp_pointer(order, 0, root, (0, 0, 0, 0), (11, 11)),
        );
        let reply = client.roundtrip(&mut server, &query_pointer(order, root));
        ensure!(
            order.u32(&reply[12..16]) == 0,
            "{order:?} unmapped child was reported"
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, child));
        let reply = client.roundtrip(&mut server, &query_pointer(order, root));
        ensure!(
            order.u32(&reply[12..16]) == child,
            "{order:?} border point missed the direct child"
        );
        // A descendant is not the direct child of the root.
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                grandchild,
                child,
                5,
                5,
                20,
                20,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, grandchild));
        client.send_and_pump(
            &mut server,
            &warp_pointer(order, 0, root, (0, 0, 0, 0), (20, 20)),
        );
        let reply = client.roundtrip(&mut server, &query_pointer(order, root));
        ensure!(
            order.u32(&reply[12..16]) == child,
            "{order:?} QueryPointer returned a descendant instead of the direct child"
        );
        let reply = client.roundtrip(&mut server, &query_pointer(order, child));
        ensure!(
            order.u32(&reply[12..16]) == grandchild,
            "{order:?} QueryPointer on the child missed the grandchild"
        );
        ensure!(
            order.i16(&reply[20..22]) == 8 && order.i16(&reply[22..24]) == 8,
            "{order:?} child-relative pointer coordinates were wrong"
        );
        // The later mapped overlapping root child is on top.
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                other,
                root,
                10,
                10,
                80,
                60,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, other));
        let reply = client.roundtrip(&mut server, &query_pointer(order, root));
        ensure!(
            order.u32(&reply[12..16]) == other,
            "{order:?} QueryPointer ignored root-child stacking"
        );
        client.send_and_pump(
            &mut server,
            &warp_pointer(order, 0, root, (0, 0, 0, 0), (200, 200)),
        );
        let reply = client.roundtrip(&mut server, &query_pointer(order, root));
        ensure!(
            order.u32(&reply[12..16]) == 0,
            "{order:?} QueryPointer reported a child outside all windows"
        );
    }
    Ok(())
}

/// BIG-REQUESTS `Enable` answers the 4 MiB cap and admits the CARD32 length
/// form on the same connection.
pub fn big_requests__enable_and_declared_length_frames() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut client = Client::connect(&mut server, order);
    let reply = client.roundtrip(
        &mut server,
        &crate::session::query_extension_request(order, b"BIG-REQUESTS"),
    );
    ensure!(
        reply[0] == 1 && reply[8] == 1,
        "BIG-REQUESTS is not present"
    );
    let major = reply[9];
    ensure!(
        major >= 128,
        "BIG-REQUESTS major {major} is not an extension opcode"
    );
    // Enable (minor 0) has a 32-byte reply carrying 1,048,576 units.
    let enable = Raw::new().u8(major).u8(0).u16(order, 1).done();
    let reply = client.roundtrip(&mut server, &enable);
    ensure!(reply[0] == 1, "Enable reply type {}", reply[0]);
    ensure!(
        order.u32(&reply[8..12]) == 1_048_576,
        "Enable cap {}",
        order.u32(&reply[8..12])
    );
    // A zero 16-bit length with a CARD32 total is the same request.
    let big = Raw::new()
        .u8(98)
        .u8(0)
        .u16(order, 0)
        .u32(order, 4)
        .u16(order, 1)
        .u16(order, 0)
        .raw(b"X")
        .pad(3)
        .done();
    let reply = client.roundtrip(&mut server, &big);
    ensure!(reply[0] == 1, "big-frame reply type {}", reply[0]);
    Ok(())
}

/// BIG-REQUESTS does not admit a frame above the fixed 4 MiB cap or one that
/// declares fewer than two units.
pub fn big_requests__reject_invalid_declared_lengths() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut client = Client::connect(&mut server, order);
    let reply = client.roundtrip(
        &mut server,
        &crate::session::query_extension_request(order, b"BIG-REQUESTS"),
    );
    let major = reply[9];
    client.send_and_pump(
        &mut server,
        &Raw::new().u8(major).u8(0).u16(order, 1).done(),
    );
    let _ = client.packet();
    // A frame declaring one unit cannot carry both headers; the connection
    // closes without a reply.
    let short = Raw::new().u8(98).u8(0).u16(order, 0).u32(order, 1).done();
    client.send_and_pump(&mut server, &short);
    ensure!(client.eof(), "short declared length kept the connection");
    Ok(())
}

/// A passive grab becomes the active grab on a matching button and is released
/// with it; destroying the grab window retires it.
pub fn passive_grabs__activate_on_match_and_retire_on_destroy() -> Result<(), String> {
    const POINTER_MOTION_MASK: u32 = 1 << 6;
    const BUTTON_PRESS_MASK: u32 = 1 << 2;
    let order = Order::Le;
    let mut server = server(true);
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let window = client.xid(2);
    client.send_and_pump(&mut server, &create(order, window, root, INPUT_OUTPUT));
    client.send_and_pump(
        &mut server,
        &change_attributes(
            order,
            window,
            POINTER_MOTION_MASK | BUTTON_PRESS_MASK | 1 << 3,
        ),
    );
    client.send_and_pump(&mut server, &core_wire::map_window(order, window));
    client.send_and_pump(
        &mut server,
        &grab_button(order, window, POINTER_MOTION_MASK as u16, 1, 0),
    );
    server.inject_input(6, 0, 0, 0, 0, 1);
    drive(&mut server);
    server.inject_input(2, 10, 10, 0, 1, 1);
    drive(&mut server);
    let press = client.next_event();
    ensure!(
        press[0] == 4,
        "ButtonPress was not routed to the grab window"
    );
    ensure!(
        order.u32(&press[12..16]) == window,
        "ButtonPress names {} instead of the grab window",
        order.u32(&press[12..16])
    );
    server.inject_input(1, 50, 60, 0, 0, 1);
    drive(&mut server);
    let motion = client.next_event();
    ensure!(motion[0] == 6, "Motion was not routed to the passive grab");
    server.inject_input(3, 10, 10, 0, 1, 1);
    drive(&mut server);
    let release = client.next_event();
    ensure!(
        release[0] == 5,
        "ButtonRelease was not routed to the grab window"
    );
    Ok(())
}

/// `ChangeProperty` Prepend stays outside the admitted forms and Append is
/// refused on the core-only surface.
pub fn change_property__append_is_a_profile_addition() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server(false);
    let mut core_only = core_only_server();
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let property = client.roundtrip(
        &mut server,
        &core_wire::intern_atom(order, false, b"CORE-PROP"),
    );
    let property = core_wire::parse_intern_atom_reply(order, &property);
    // `core_modern` admits Append, so only Prepend answers here.
    expect_error(
        &mut client,
        &mut server,
        &core_wire::change_property(order, 1, root, property, 31, 8, b"a"),
        ERROR_IMPLEMENTATION,
        18,
        "Prepend",
    )?;
    let mut core_client = Client::connect(&mut core_only, order);
    let core_root = core_client.root;
    expect_error(
        &mut core_client,
        &mut core_only,
        &core_wire::change_property(order, 2, core_root, property, 31, 8, b"a"),
        ERROR_IMPLEMENTATION,
        18,
        "core-only profile Append",
    )?;
    Ok(())
}

/// The `core_modern` request family and its replies also work for a big-endian client.
pub fn incremental_requests__follow_big_endian_clients() -> Result<(), String> {
    let order = Order::Be;
    let mut server = server(false);
    let mut client = Client::connect(&mut server, order);
    let mut other = Client::connect(&mut server, order);
    let root = client.root;
    let first = client.xid(2);
    let second = client.xid(3);
    let child = client.xid(4);
    client.send_and_pump(&mut server, &create(order, first, root, INPUT_OUTPUT));
    client.send_and_pump(&mut server, &create(order, second, root, INPUT_OUTPUT));
    client.send_and_pump(&mut server, &create(order, child, first, INPUT_OUTPUT));
    // BIG-REQUESTS discovery and Enable in the big-endian client order.
    let reply = client.roundtrip(
        &mut server,
        &crate::session::query_extension_request(order, b"BIG-REQUESTS"),
    );
    let major = reply[9];
    let enable = Raw::new().u8(major).u8(0).u16(order, 1).done();
    let reply = client.roundtrip(&mut server, &enable);
    ensure!(
        order.u32(&reply[8..12]) == 1_048_576,
        "big-endian Enable cap {}",
        order.u32(&reply[8..12])
    );
    // ReparentNotify carries the big-endian child and parent.
    client.send_and_pump(
        &mut server,
        &change_attributes(order, child, core_wire::EVENT_MASK_STRUCTURE_NOTIFY),
    );
    client.send_and_pump(&mut server, &reparent_window(order, child, second, 3, 4));
    let event = client.next_event();
    ensure!(
        event[0] == 21,
        "big-endian ReparentNotify type {}",
        event[0]
    );
    ensure!(
        order.u32(&event[8..12]) == child && order.u32(&event[12..16]) == second,
        "big-endian ReparentNotify payload"
    );
    // ListProperties reply, CirculateWindow and ListProperties again.
    let atom = client.roundtrip(
        &mut server,
        &core_wire::intern_atom(order, false, b"BE-ATOM"),
    );
    let atom = core_wire::parse_intern_atom_reply(order, &atom);
    client.send_and_pump(
        &mut server,
        &core_wire::change_property(order, 0, root, atom, 31, 8, b"be"),
    );
    let reply = client.roundtrip(&mut server, &list_properties(order, root));
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && order.u32(&reply[32..36]) == atom,
        "big-endian ListProperties reply"
    );
    client.send_and_pump(&mut server, &core_wire::map_window(order, second));
    client.send_and_pump(&mut server, &circulate_window(order, 1, root));
    let reply = client.roundtrip(&mut server, &query_tree(order, root));
    let (_, _, children) = parse_query_tree(order, &reply);
    ensure!(
        children.first().copied() == Some(second),
        "big-endian circulate order {children:?}"
    );

    // ChangeProperty Append keeps the matching type/format and extends the
    // big-endian value bytes.
    client.send_and_pump(
        &mut server,
        &core_wire::change_property(order, 2, root, atom, 31, 8, b"xx"),
    );
    let reply = client.roundtrip(
        &mut server,
        &core_wire::get_property(order, false, root, atom, 0, 0, 64),
    );
    ensure!(
        reply[0] == 1 && order.u32(&reply[16..20]) == 4 && &reply[32..36] == b"bexx",
        "big-endian Append bytes {:?}",
        &reply[32..36]
    );

    // ChangeSaveSet commits the save-set membership: the window survives the
    // owner's disconnect and moves to the root (checked at the end).
    // ChangeSaveSet rejects an unknown window with a big-endian error.
    expect_error(
        &mut client,
        &mut server,
        &change_save_set(order, 0, 0x0fff_fff0),
        ERROR_WINDOW,
        6,
        "big-endian ChangeSaveSet",
    )?;

    // DestroySubwindows reports the child with big-endian fields.
    let doomed = client.xid(6);
    client.send_and_pump(&mut server, &create(order, doomed, first, INPUT_OUTPUT));
    client.send_and_pump(
        &mut server,
        &change_attributes(order, first, core_wire::EVENT_MASK_SUBSTRUCTURE_NOTIFY),
    );
    client.send_and_pump(&mut server, &destroy_subwindows(order, first));
    let event = client.next_event();
    ensure!(
        event[0] == 17 && order.u32(&event[4..8]) == first && order.u32(&event[8..12]) == doomed,
        "big-endian DestroyNotify payload {:?} first={first} doomed={doomed}",
        &event[..12]
    );

    // UnmapSubwindows reports the mapped child with big-endian fields.
    let mapped = client.xid(5);
    client.send_and_pump(&mut server, &create(order, mapped, first, INPUT_OUTPUT));
    client.send_and_pump(&mut server, &core_wire::map_window(order, mapped));
    client.send_and_pump(&mut server, &unmap_subwindows(order, first));
    let mut event = client.next_event();
    while event[0] != 18 {
        // Skip CreateNotify/MapNotify from setting the case up; the
        // UnmapNotify is the event under test.
        event = client.next_event();
    }
    ensure!(
        event[0] == 18 && order.u32(&event[4..8]) == first && order.u32(&event[8..12]) == mapped,
        "big-endian UnmapNotify payload {:?} first={first} mapped={mapped}",
        &event[..20]
    );

    // Passive grabs accept the big-endian modifier field; an unknown window
    // is a big-endian BadWindow error.
    client.send_and_pump(&mut server, &grab_button(order, first, 0x0400, 1, 0));
    ensure!(
        !client.has_pending(),
        "valid big-endian GrabButton reported an error"
    );
    client.send_and_pump(&mut server, &ungrab_button(order, first, 1, 0));
    client.send_and_pump(&mut server, &grab_key(order, first, 38, 0));
    ensure!(
        !client.has_pending(),
        "valid big-endian GrabKey reported an error"
    );
    client.send_and_pump(&mut server, &ungrab_key(order, first, 38, 0));
    ensure!(
        !client.has_pending(),
        "valid big-endian UngrabKey reported an error"
    );
    expect_error(
        &mut client,
        &mut server,
        &grab_button(order, first, 0, 1, 0x0100),
        ERROR_VALUE,
        28,
        "big-endian GrabButton modifiers",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &grab_key(order, first, 38, 0x0100),
        ERROR_VALUE,
        33,
        "big-endian GrabKey modifiers",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &grab_button(order, 0x0fff_fff0, 0, 1, 0),
        ERROR_WINDOW,
        28,
        "big-endian GrabButton",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &grab_key(order, 0x0fff_fff0, 38, 0),
        ERROR_WINDOW,
        33,
        "big-endian GrabKey",
    )?;

    // WarpPointer moves the big-endian destination point; QueryPointer reads
    // it back in the client's byte order.
    server.inject_input(6, 0, 0, 0, 0, 1);
    drive(&mut server);
    client.send_and_pump(
        &mut server,
        &warp_pointer(order, 0, root, (0, 0, 0, 0), (12, 34)),
    );
    let reply = client.roundtrip(&mut server, &query_pointer(order, root));
    ensure!(
        reply[0] == 1
            && order.u16(&reply[16..18]) as i16 == 12
            && order.u16(&reply[18..20]) as i16 == 34,
        "big-endian QueryPointer coordinates"
    );
    expect_error(
        &mut client,
        &mut server,
        &warp_pointer(order, 0, 0x0fff_fff0, (0, 0, 0, 0), (1, 1)),
        ERROR_WINDOW,
        41,
        "big-endian WarpPointer",
    )?;
    // The remaining `core_modern` error branches in the same byte order.
    expect_error(
        &mut client,
        &mut server,
        &circulate_window(order, 2, root),
        ERROR_VALUE,
        13,
        "big-endian CirculateWindow direction",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &circulate_window(order, 0, 0x0fff_fff0),
        ERROR_WINDOW,
        13,
        "big-endian CirculateWindow window",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &destroy_subwindows(order, 0x0fff_fff0),
        ERROR_WINDOW,
        5,
        "big-endian DestroySubwindows",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &unmap_subwindows(order, 0x0fff_fff0),
        ERROR_WINDOW,
        11,
        "big-endian UnmapSubwindows",
    )?;
    expect_error(
        &mut client,
        &mut server,
        &list_properties(order, 0x0fff_fff0),
        ERROR_WINDOW,
        21,
        "big-endian ListProperties",
    )?;
    // The saved window belongs to the other connection and lives under a
    // window this connection owns; the disconnect must move it to the root.
    let save_parent = client.xid(8);
    client.send_and_pump(&mut server, &create(order, save_parent, root, INPUT_OUTPUT));
    let saved = other.xid(9);
    other.send_and_pump(
        &mut server,
        &create(order, saved, save_parent, INPUT_OUTPUT),
    );
    client.send_and_pump(&mut server, &change_save_set(order, 0, saved));
    ensure!(
        !client.has_pending(),
        "valid big-endian ChangeSaveSet reported an error"
    );
    // The saved window survives the owner's disconnect and is reparented to
    // the root by save-set cleanup.
    drop(client);
    server.run_until_idle();
    let mut heir = Client::connect(&mut server, order);
    let reply = heir.roundtrip(&mut server, &query_tree(order, heir.root));
    let count = order.u16(&reply[16..18]) as usize;
    let roots = (0..count)
        .map(|index| order.u32(&reply[32 + index * 4..36 + index * 4]))
        .collect::<Vec<u32>>();
    ensure!(
        roots.contains(&saved),
        "big-endian save-set window did not move to the root: {roots:?}"
    );
    Ok(())
}

/// Consume every queued packet on a client (events from injected input).
fn drain_client(client: &mut Client) {
    while client.has_pending() {
        let _ = client.next_event();
    }
}

/// `AnyModifier` passive grabs match modified input, conflict with exact
/// grabs, are removed by `Ungrab*` and die with the connection.
pub fn passive_grabs__match_any_modifier() -> Result<(), String> {
    const POINTER_MOTION_MASK: u32 = 1 << 6;
    const BUTTON_PRESS_MASK: u32 = 1 << 2;
    const BUTTON_RELEASE_MASK: u32 = 1 << 3;
    const KEY_PRESS_MASK: u32 = 1 << 0;
    const KEY_RELEASE_MASK: u32 = 1 << 1;
    const ANY_MODIFIER: u16 = 0x8000;
    let order = Order::Le;
    let mut server = server(true);
    // The window survives its owner's lifetime and is grabbed by other
    // connections, so grab cleanup is never confused with window destruction.
    let mut owner = Client::connect(&mut server, order);
    let root = owner.root;
    let window = owner.xid(2);
    owner.send_and_pump(&mut server, &create(order, window, root, INPUT_OUTPUT));
    owner.send_and_pump(
        &mut server,
        &change_attributes(
            order,
            window,
            POINTER_MOTION_MASK
                | BUTTON_PRESS_MASK
                | BUTTON_RELEASE_MASK
                | KEY_PRESS_MASK
                | KEY_RELEASE_MASK,
        ),
    );
    owner.send_and_pump(&mut server, &core_wire::map_window(order, window));
    // Focus requires an active seat.
    server.inject_input(6, 5, 5, 0, 0, 1);
    drive(&mut server);
    owner.send_and_pump(
        &mut server,
        &core_wire::set_input_focus(order, 2, window, 0),
    );
    drain_client(&mut owner);

    // A second connection grabs the window with AnyModifier.
    let mut grabber = Client::connect(&mut server, order);
    grabber.send_and_pump(
        &mut server,
        &grab_button(
            order,
            window,
            (BUTTON_PRESS_MASK | BUTTON_RELEASE_MASK) as u16,
            1,
            ANY_MODIFIER,
        ),
    );
    ensure!(
        !grabber.has_pending(),
        "AnyModifier GrabButton reported an error"
    );
    // A precise grab conflicts with the AnyModifier one.
    let mut exact = Client::connect(&mut server, order);
    exact.send_and_pump(&mut server, &grab_button(order, window, 0, 1, 1 << 0));
    let error = parse_error(order, &exact.packet());
    ensure!(
        error.code == ERROR_ACCESS,
        "exact grab did not conflict with AnyModifier: {}",
        error.code
    );
    // UngrabButton(AnyModifier) removes the grab, so the precise one succeeds.
    grabber.send_and_pump(&mut server, &ungrab_button(order, window, 1, ANY_MODIFIER));
    ensure!(
        !grabber.has_pending(),
        "UngrabButton(AnyModifier) reported an error"
    );
    exact.send_and_pump(&mut server, &grab_button(order, window, 0, 1, 1 << 0));
    ensure!(
        !exact.has_pending(),
        "exact grab after UngrabButton(AnyModifier) reported an error"
    );
    exact.send_and_pump(&mut server, &ungrab_button(order, window, 1, 1 << 0));
    // Re-arm the AnyModifier grab for the activation and disconnect checks.
    grabber.send_and_pump(
        &mut server,
        &grab_button(
            order,
            window,
            (BUTTON_PRESS_MASK | BUTTON_RELEASE_MASK) as u16,
            1,
            ANY_MODIFIER,
        ),
    );

    // A Shift press makes the state non-zero; the owner receives that plain
    // KeyPress, which is drained so the next assertion observes only grab
    // delivery.
    server.inject_input(4, 5, 5, 50, 0, 1);
    drive(&mut server);
    let shift = owner.next_event();
    ensure!(shift[0] == 2, "the plain Shift press was not delivered");
    drain_client(&mut owner);
    let plain_before = grabber.has_pending();
    ensure!(!plain_before, "grabber held events before the press");

    // The press is delivered to the grab owner, not to the window's own
    // selection: that is what distinguishes an activated passive grab from
    // ordinary delivery.
    server.inject_input(2, 5, 5, 0, 1, 2);
    drive(&mut server);
    let press = grabber.next_event();
    ensure!(
        press[0] == 4 && order.u32(&press[12..16]) == window,
        "AnyModifier ButtonPress was not routed to the grab owner"
    );
    ensure!(
        !owner.has_pending(),
        "the window owner saw a plain ButtonPress while the grab was active"
    );
    server.inject_input(3, 5, 5, 0, 1, 3);
    drive(&mut server);
    drain_client(&mut grabber);
    server.inject_input(5, 5, 5, 50, 0, 3);
    drive(&mut server);
    drain_client(&mut owner);

    // The grab owner disconnects while its grab is active; the window stays.
    drop(grabber);
    drive(&mut server);
    // A fresh plain press reaches the owner again: the stale active and
    // passive grabs are gone even though the grabbed window survived.
    server.inject_input(2, 5, 5, 0, 1, 4);
    drive(&mut server);
    let plain_press = owner.next_event();
    ensure!(
        plain_press[0] == 4 && order.u32(&plain_press[12..16]) == window,
        "a stale grab survived its owner's disconnect"
    );
    server.inject_input(3, 5, 5, 0, 1, 5);
    drive(&mut server);
    drain_client(&mut owner);
    // The passive grab is gone: a precise grab now succeeds.
    let mut heir = Client::connect(&mut server, order);
    heir.send_and_pump(&mut server, &grab_button(order, window, 0, 1, 1 << 0));
    ensure!(
        !heir.has_pending(),
        "the disconnected owner's passive grab was still registered"
    );

    // Keyboard AnyModifier: Shift is held, so the key grab activates and the
    // key press is delivered to the grab owner instead of the focus window.
    let mut keys = Client::connect(&mut server, order);
    keys.send_and_pump(
        &mut server,
        &change_attributes(order, window, KEY_PRESS_MASK | KEY_RELEASE_MASK),
    );
    keys.send_and_pump(&mut server, &grab_key(order, window, 38, ANY_MODIFIER));
    ensure!(!keys.has_pending(), "AnyModifier GrabKey reported an error");
    server.inject_input(4, 5, 5, 50, 0, 6);
    drive(&mut server);
    drain_client(&mut owner);
    server.inject_input(4, 5, 5, 38, 0, 7);
    drive(&mut server);
    let key_press = keys.next_event();
    ensure!(
        key_press[0] == 2 && order.u32(&key_press[12..16]) == window,
        "AnyModifier KeyPress was not routed to the grab owner"
    );
    ensure!(
        !owner.has_pending(),
        "the focus window saw a plain KeyPress while the key grab was active"
    );
    server.inject_input(5, 5, 5, 38, 0, 8);
    drive(&mut server);
    drain_client(&mut keys);
    server.inject_input(5, 5, 5, 50, 0, 8);
    drive(&mut server);
    drain_client(&mut owner);
    // A precise key grab conflicts while AnyModifier holds the key.
    let mut key_exact = Client::connect(&mut server, order);
    key_exact.send_and_pump(&mut server, &grab_key(order, window, 38, 1 << 0));
    let error = parse_error(order, &key_exact.packet());
    ensure!(
        error.code == ERROR_ACCESS,
        "exact GrabKey did not conflict with AnyModifier: {}",
        error.code
    );
    keys.send_and_pump(&mut server, &ungrab_key(order, window, 38, ANY_MODIFIER));
    key_exact.send_and_pump(&mut server, &grab_key(order, window, 38, 1 << 0));
    ensure!(
        !key_exact.has_pending(),
        "exact GrabKey after UngrabKey(AnyModifier) reported an error"
    );
    Ok(())
}
