//! XWM policy and instance quota acceptance carriers (`core_modern`, XWM, ABI v2).
//!
//! The XWM role is adopted through the public `adopt_role_stream` entry, and
//! every reply, error, property byte and v2 event is read back from its own
//! wire bytes.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{parse_error, Client, COOKIE};
use crate::wirebytes::{Order, Raw};
use xserver_core::wm::{QueuedV2Event, ResolveWindow, V2Event, ROLE_XWM, V2_OK};
use xserver_core::{
    big_requests_extension, ExtensionRegistry, Server, ServerConfig, PROFILE_CORE_MODERN,
    PROFILE_XWM_ICCCM_EWMH,
};

const INPUT_OUTPUT: u16 = 1;
const ERROR_ALLOC: u8 = 11;
const ERROR_ACCESS: u8 = 10;
const SUBSTRUCTURE_REDIRECT: u32 = 1 << 20;
const SUBSTRUCTURE_MASK: u32 = SUBSTRUCTURE_REDIRECT | (1 << 19);

const SCREEN_WIDTH: u16 = 320;
const SCREEN_HEIGHT: u16 = 240;

fn config_with(profiles: u64) -> ServerConfig {
    let mut registry = ExtensionRegistry::new();
    registry
        .register(big_requests_extension())
        .expect("BIG-REQUESTS descriptor is complete");
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.root_width = SCREEN_WIDTH;
    config.root_height = SCREEN_HEIGHT;
    config.profiles = profiles;
    config
}

fn xwm_server() -> Server {
    Server::new(config_with(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH))
        .expect("XWM profile starts")
}

fn core_modern_server(root_width: u16, root_height: u16) -> Server {
    let mut config = config_with(PROFILE_CORE_MODERN);
    config.root_width = root_width;
    config.root_height = root_height;
    // A screen above the eager pixel limit also needs the instance byte
    // budget to cover its logical pixels.
    config.limits.max_pixmap_bytes = 512 * 1024 * 1024;
    Server::new(config).expect("core_modern profile starts")
}

/// Standard 11.0 Setup with explicit auth name and data bytes.
fn setup_request(order: Order, name: &[u8], data: &[u8]) -> Vec<u8> {
    let mut bytes = vec![b'l', 0];
    bytes.extend_from_slice(&order.put_u16(11));
    bytes.extend_from_slice(&order.put_u16(0));
    bytes.extend_from_slice(&order.put_u16(name.len() as u16));
    bytes.extend_from_slice(&order.put_u16(data.len() as u16));
    bytes.extend_from_slice(&order.put_u16(0));
    bytes.extend_from_slice(name);
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
    bytes.extend_from_slice(data);
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
    bytes
}

/// Adopt one role connection through the public role entry point.
fn adopt_role(server: &mut Server, role: u32) -> UnixStream {
    let (server_end, client_end) = UnixStream::pair().expect("socketpair");
    server
        .adopt_role_stream(server_end, role)
        .expect("role adoption succeeds");
    client_end
}

/// Complete Setup on a role stream; an XWM sends empty auth name and data.
fn setup_role(server: &mut Server, stream: &mut UnixStream, empty_auth: bool) -> u32 {
    let request = if empty_auth {
        setup_request(Order::Le, b"", b"")
    } else {
        setup_request(Order::Le, b"MIT-MAGIC-COOKIE-1", COOKIE)
    };
    stream.write_all(&request).expect("write setup");
    crate::session::pump(server);
    let mut head = [0u8; 8];
    stream.read_exact(&mut head).expect("setup header");
    assert_eq!(head[0], 1, "role setup failed");
    let units = Order::Le.u16(&head[6..8]) as usize;
    let mut body = vec![0u8; units * 4];
    stream.read_exact(&mut body).expect("setup body");
    Order::Le.u32(&body[4..8])
}

/// One reply or error packet on a raw role stream.
fn read_packet(stream: &mut UnixStream, order: Order) -> Vec<u8> {
    let mut head = [0u8; 8];
    stream.read_exact(&mut head).expect("packet header");
    // A reply carries the remaining 24 bytes of its fixed header plus the
    // declared data units; events and errors are a flat 32 bytes.
    let extra = if head[0] == 1 {
        24 + order.u32(&head[4..8]) as usize * 4
    } else {
        24
    };
    let mut packet = head.to_vec();
    if extra > 0 {
        let mut body = vec![0u8; extra];
        stream.read_exact(&mut body).expect("packet body");
        packet.extend_from_slice(&body);
    }
    packet
}

/// Send one request on a raw role stream, then drive the server until idle.
fn role_send(stream: &mut UnixStream, server: &mut Server, bytes: &[u8]) {
    stream.write_all(bytes).expect("write request");
    server.run_until_idle();
}

/// Send one request and read exactly one reply or error packet.
fn role_reply(stream: &mut UnixStream, server: &mut Server, order: Order, bytes: &[u8]) -> Vec<u8> {
    role_send(stream, server, bytes);
    read_packet(stream, order)
}

fn intern_atom(stream: &mut UnixStream, server: &mut Server, order: Order, name: &[u8]) -> u32 {
    let reply = role_reply(
        stream,
        server,
        order,
        &core_wire::intern_atom(order, false, name),
    );
    assert_eq!(
        reply[0],
        1,
        "InternAtom failed: {:?}",
        &reply[..reply.len().min(16)]
    );
    order.u32(&reply[8..12])
}

fn query_tree(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(15)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

fn parse_query_tree(order: Order, reply: &[u8]) -> Vec<u32> {
    assert_eq!(reply[0], 1, "QueryTree reply");
    let count = order.u16(&reply[16..18]) as usize;
    (0..count)
        .map(|index| {
            let start = 32 + index * 4;
            order.u32(&reply[start..start + 4])
        })
        .collect()
}

fn get_property(order: Order, window: u32, property: u32) -> Vec<u8> {
    core_wire::get_property(order, false, window, property, 0, 0, 1024)
}

fn send_client_message(order: Order, destination: u32, mask: u32, event: &[u8; 32]) -> Vec<u8> {
    core_wire::send_event(order, 0, destination, mask, event)
}

fn client_message(order: Order, window: u32, type_atom: u32, data: [u32; 5]) -> [u8; 32] {
    let mut event = [0u8; 32];
    event[0] = 33;
    event[1] = 32;
    for (index, value) in [window, type_atom].into_iter().chain(data).enumerate() {
        let start = 4 + index * 4;
        event[start..start + 4].copy_from_slice(&order.put_u32(value));
    }
    event
}

fn next_policy_event(server: &mut Server) -> QueuedV2Event {
    loop {
        let event = server.peek_v2_event().expect("queued v2 event");
        match &event.event {
            V2Event::WindowRequest(_) | V2Event::WindowCloseRequest(_) => return event,
            _ => {
                server.pop_v2_event();
            }
        }
    }
}

fn resolve_map(server: &mut Server, wid: u32) -> u32 {
    let queued = next_policy_event(server);
    let V2Event::WindowRequest(request) = &queued.event else {
        panic!("queued map became a close request");
    };
    let request = request.clone();
    let request = &request;
    server.pop_v2_event();
    assert_eq!(request.request_kind, 1, "expected a map request");
    let result = ResolveWindow {
        decision: 1,
        state_mask: 0,
        instance_generation: request.instance_generation,
        request_id: request.request_id,
        window_generation: request.window_generation,
        xid: wid,
        x: 0,
        y: 0,
        width: 40,
        height: 30,
        state: 0,
        focus: 0,
    };
    server.resolve_window_v2(&result)
}

/// `ClearArea`, `CopyArea` and `GetImage` on a root far above the eager
/// pixel allocation limit.
pub fn large_root__clears_copies_and_reads_back() -> Result<(), String> {
    let order = Order::Le;
    let mut server = core_modern_server(5_000, 4_000);
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let window = client.xid(2);
    let gc = client.xid(3);
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(0x00ab_cdef);
    client.send_and_pump(
        &mut server,
        &core_wire::create_window(
            order,
            window,
            root,
            0,
            0,
            8,
            8,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    );
    client.send_and_pump(&mut server, &core_wire::map_window(order, window));
    client.send_and_pump(&mut server, &core_wire::create_gc(order, gc, root, 0, &[]));
    client.send_and_pump(
        &mut server,
        &core_wire::copy_area(order, window, root, gc, 0, 0, 300, 200, 8, 8),
    );
    let reply = client.roundtrip_reply(
        &mut server,
        &core_wire::get_image(order, 2, root, 300, 200, 4, 4, u32::MAX),
    );
    ensure!(
        reply[0] == 1,
        "first GetImage failed: {:?}",
        &reply[..reply.len().min(12)]
    );
    let image = core_wire::parse_image(order, &reply);
    ensure!(image.data.len() >= 64, "read-back image is short");
    for chunk in image.data.chunks_exact(4) {
        ensure!(
            chunk == order.put_u32(0x00ab_cdef),
            "copied root pixel {chunk:?} is not the window background"
        );
    }
    client.send_and_pump(
        &mut server,
        &core_wire::copy_area(order, root, root, gc, 300, 200, 700, 900, 4, 4),
    );
    let reply = client.roundtrip_reply(
        &mut server,
        &core_wire::get_image(order, 2, root, 700, 900, 4, 4, u32::MAX),
    );
    let image = core_wire::parse_image(order, &reply);
    ensure!(
        image
            .data
            .chunks_exact(4)
            .all(|chunk| chunk == order.put_u32(0x00ab_cdef)),
        "second copy did not land on the sparse root"
    );
    client.send_and_pump(
        &mut server,
        &core_wire::clear_area(order, false, root, 700, 900, 4, 4),
    );
    let reply = client.roundtrip_reply(
        &mut server,
        &core_wire::get_image(order, 2, root, 700, 900, 4, 4, u32::MAX),
    );
    let image = core_wire::parse_image(order, &reply);
    ensure!(
        image
            .data
            .chunks_exact(4)
            .all(|chunk| chunk == order.put_u32(0)),
        "ClearArea did not reset the sparse root"
    );
    Ok(())
}

/// A BIG-REQUESTS frame declaring more than the fixed cap closes the
/// connection once and never re-enters the same bytes.
pub fn big_requests__oversize_declaration_closes_once() -> Result<(), String> {
    let order = Order::Le;
    let mut server = core_modern_server(SCREEN_WIDTH, SCREEN_HEIGHT);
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
    let oversize = Raw::new()
        .u8(98)
        .u8(0)
        .u16(order, 0)
        .u32(order, 1_048_577)
        .done();
    client.send(&oversize);
    // One dispatch closes and consumes the frame; a second finds nothing to
    // re-enter.
    server.dispatch(4096);
    server.dispatch(4096);
    ensure!(
        client.eof(),
        "oversize declaration kept the connection open"
    );
    Ok(())
}

/// The root `SubstructureRedirect` selection belongs to the unique XWM role.
pub fn root_redirect__is_owned_by_the_xwm_role() -> Result<(), String> {
    let order = Order::Le;
    let mut server = xwm_server();
    let mut xwm = adopt_role(&mut server, ROLE_XWM);
    let _ = setup_role(&mut server, &mut xwm, true);
    let mut app = Client::connect(&mut server, order);
    let root = app.root;
    let mut attributes = WindowAttributes::default();
    attributes.event_mask = Some(SUBSTRUCTURE_REDIRECT);
    let request = core_wire::change_window_attributes(order, root, &attributes);
    role_send(&mut xwm, &mut server, &request);
    let reply = role_reply(
        &mut xwm,
        &mut server,
        order,
        &core_wire::get_window_attributes(order, root),
    );
    let attributes_reply = core_wire::parse_window_attributes(order, &reply);
    ensure!(
        attributes_reply.your_event_mask == SUBSTRUCTURE_REDIRECT,
        "XWM root redirect was not recorded: {:?}",
        attributes_reply
    );
    app.send_and_pump(
        &mut server,
        &core_wire::change_window_attributes(order, root, &attributes),
    );
    let error = parse_error(order, &app.packet());
    ensure!(
        error.code == ERROR_ACCESS,
        "ordinary redirect selection got {}",
        error.code
    );
    let reply = role_reply(
        &mut xwm,
        &mut server,
        order,
        &core_wire::get_window_attributes(order, root),
    );
    let attributes_reply = core_wire::parse_window_attributes(order, &reply);
    ensure!(
        attributes_reply.your_event_mask == SUBSTRUCTURE_REDIRECT,
        "denied selection changed the root redirect mask"
    );
    drop(xwm);
    server.run_until_idle();
    let mut next = adopt_role(&mut server, ROLE_XWM);
    let _ = setup_role(&mut server, &mut next, true);
    role_send(&mut next, &mut server, &request);
    let reply = role_reply(
        &mut next,
        &mut server,
        order,
        &core_wire::get_window_attributes(order, root),
    );
    let attributes_reply = core_wire::parse_window_attributes(order, &reply);
    ensure!(
        attributes_reply.your_event_mask == SUBSTRUCTURE_REDIRECT,
        "new XWM could not reclaim the root redirect"
    );
    Ok(())
}

/// An XWM that leaves removes its root management properties and policy state.
pub fn xwm_disconnect__clears_root_properties() -> Result<(), String> {
    let order = Order::Le;
    let mut server = xwm_server();
    let mut xwm = adopt_role(&mut server, ROLE_XWM);
    let _ = setup_role(&mut server, &mut xwm, true);
    let mut app = Client::connect(&mut server, order);
    let root = app.root;
    let supported = intern_atom(&mut xwm, &mut server, order, b"_NET_SUPPORTED");
    let atom_type = intern_atom(&mut xwm, &mut server, order, b"ATOM");
    role_send(
        &mut xwm,
        &mut server,
        &core_wire::change_property(order, 0, root, supported, atom_type, 32, &[7, 0, 0, 0]),
    );
    let reply = role_reply(
        &mut xwm,
        &mut server,
        order,
        &get_property(order, root, supported),
    );
    ensure!(
        order.u32(&reply[8..12]) == atom_type,
        "property was not committed"
    );

    let wid = app.xid(2);
    app.send_and_pump(
        &mut server,
        &core_wire::create_window(
            order,
            wid,
            root,
            0,
            0,
            40,
            30,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
    app.send_and_pump(&mut server, &core_wire::map_window(order, wid));
    ensure!(
        resolve_map(&mut server, wid) == V2_OK,
        "resolve before disconnect failed"
    );

    drop(xwm);
    server.run_until_idle();
    let mut next = adopt_role(&mut server, ROLE_XWM);
    let _ = setup_role(&mut server, &mut next, true);
    let reply = role_reply(
        &mut next,
        &mut server,
        order,
        &get_property(order, root, supported),
    );
    ensure!(
        reply[1] == 0,
        "root management property survived the XWM disconnect"
    );
    // The new XWM starts from a fresh policy version.
    let state_atom = intern_atom(&mut next, &mut server, order, b"_NET_WM_STATE");
    let fullscreen = intern_atom(&mut next, &mut server, order, b"_NET_WM_STATE_FULLSCREEN");
    let event = client_message(order, wid, state_atom, [1, fullscreen, 0, 1, 0]);
    role_send(
        &mut next,
        &mut server,
        &send_client_message(order, root, SUBSTRUCTURE_MASK, &event),
    );
    let queued = next_policy_event(&mut server);
    let V2Event::WindowRequest(request) = &queued.event else {
        panic!("state message became a close request");
    };
    ensure!(
        request.expected_state_version == 0,
        "policy state survived the XWM disconnect"
    );
    Ok(())
}

/// Consecutive close requests carry distinct non-zero request ids.
pub fn close_requests__carry_distinct_ids() -> Result<(), String> {
    let order = Order::Le;
    let mut server = xwm_server();
    let mut xwm = adopt_role(&mut server, ROLE_XWM);
    let _ = setup_role(&mut server, &mut xwm, true);
    let mut app = Client::connect(&mut server, order);
    let root = app.root;
    let wid = app.xid(2);
    app.send_and_pump(
        &mut server,
        &core_wire::create_window(
            order,
            wid,
            root,
            0,
            0,
            40,
            30,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
    app.send_and_pump(&mut server, &core_wire::map_window(order, wid));
    ensure!(resolve_map(&mut server, wid) == V2_OK, "map resolve failed");
    let close_atom = intern_atom(&mut xwm, &mut server, order, b"_NET_CLOSE_WINDOW");
    let mut previous: Option<(u64, u64)> = None;
    for index in 0..2 {
        let event = client_message(order, wid, close_atom, [0, 0, 0, 0, 0]);
        role_send(
            &mut xwm,
            &mut server,
            &send_client_message(order, root, SUBSTRUCTURE_MASK, &event),
        );
        let queued = next_policy_event(&mut server);
        let V2Event::WindowCloseRequest(close) = &queued.event else {
            panic!("expected a close request");
        };
        let close = close.clone();
        let close = &close;
        server.pop_v2_event();
        ensure!(
            close.request_id != 0,
            "close request {index} carried a zero id"
        );
        if let Some((prev_id, prev_time)) = previous {
            ensure!(
                close.request_id != prev_id,
                "close request ids were not distinct"
            );
            ensure!(
                close.monotonic_ns >= prev_time,
                "close timestamp went backwards"
            );
        }
        previous = Some((close.request_id, close.monotonic_ns));
    }
    Ok(())
}

/// `max_windows` and `max_pixmaps` bound the next creation with `BadAlloc`.
pub fn instance_quotas__reject_the_next_window_and_pixmap() -> Result<(), String> {
    let order = Order::Le;
    let mut config = config_with(PROFILE_CORE_MODERN);
    config.max_windows = 1;
    config.max_pixmaps = 1;
    let mut server = Server::new(config).expect("quota profile starts");
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let first = client.xid(2);
    client.send_and_pump(
        &mut server,
        &core_wire::create_window(
            order,
            first,
            root,
            0,
            0,
            10,
            10,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
    let error = parse_error(
        order,
        &client.roundtrip_reply(
            &mut server,
            &core_wire::create_window(
                order,
                client.xid(3),
                root,
                0,
                0,
                10,
                10,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        ),
    );
    ensure!(
        error.code == ERROR_ALLOC,
        "second window got {}",
        error.code
    );
    let reply = client.roundtrip(&mut server, &query_tree(order, root));
    let children = parse_query_tree(order, &reply);
    ensure!(
        children == vec![first],
        "over-quota window changed the tree: {children:?}"
    );
    client.send_and_pump(
        &mut server,
        &core_wire::create_pixmap(order, 24, client.xid(4), root, 1, 1),
    );
    let error = parse_error(
        order,
        &client.roundtrip_reply(
            &mut server,
            &core_wire::create_pixmap(order, 24, client.xid(5), root, 1, 1),
        ),
    );
    ensure!(
        error.code == ERROR_ALLOC,
        "second pixmap got {}",
        error.code
    );
    Ok(())
}

/// The XWM sub-quota counts every family the role creates, not only windows.
fn create_cursor(order: Order, cid: u32, source: u32, mask: u32) -> Vec<u8> {
    Raw::new()
        .u8(93)
        .u8(0)
        .u16(order, 8)
        .u32(order, cid)
        .u32(order, source)
        .u32(order, mask)
        .u16(order, 0xffff)
        .u16(order, 0xffff)
        .u16(order, 0xffff)
        .u16(order, 0)
        .u16(order, 0)
        .u16(order, 0)
        .u16(order, 0)
        .u16(order, 0)
        .done()
}

fn quota_fixture(limit: usize) -> (Server, UnixStream, u32) {
    let mut config = config_with(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH);
    config.xwm_max_resources = limit;
    config.max_clients = 4;
    let mut server = Server::new(config).expect("XWM quota profile starts");
    let mut xwm = adopt_role(&mut server, ROLE_XWM);
    let base = setup_role(&mut server, &mut xwm, true);
    (server, xwm, base)
}

fn expect_alloc(
    server: &mut Server,
    xwm: &mut UnixStream,
    order: Order,
    request: &[u8],
    context: &str,
) -> Result<(), String> {
    let error = parse_error(order, &role_reply(xwm, server, order, request));
    ensure!(
        error.code == ERROR_ALLOC,
        "{context} got {} instead of BadAlloc",
        error.code
    );
    Ok(())
}

/// The XWM sub-quota counts each reachable resource family.
pub fn xwm_quota__counts_every_family() -> Result<(), String> {
    let order = Order::Le;
    let root = 0x0000_0025u32;

    // Window family.
    let (mut server, mut xwm, base) = quota_fixture(1);
    role_send(
        &mut xwm,
        &mut server,
        &core_wire::create_window(
            order,
            base | 2,
            root,
            0,
            0,
            10,
            10,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
    expect_alloc(
        &mut server,
        &mut xwm,
        order,
        &core_wire::create_window(
            order,
            base | 3,
            root,
            0,
            0,
            10,
            10,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
        "second Window",
    )?;
    drop(server);
    drop(xwm);

    // Pixmap family.
    let (mut server, mut xwm, base) = quota_fixture(1);
    role_send(
        &mut xwm,
        &mut server,
        &core_wire::create_pixmap(order, 24, base | 2, root, 4, 4),
    );
    expect_alloc(
        &mut server,
        &mut xwm,
        order,
        &core_wire::create_pixmap(order, 24, base | 3, root, 4, 4),
        "second Pixmap",
    )?;
    drop(server);
    drop(xwm);

    // GC family.
    let (mut server, mut xwm, base) = quota_fixture(1);
    role_send(
        &mut xwm,
        &mut server,
        &core_wire::create_gc(order, base | 2, root, 0, &[]),
    );
    expect_alloc(
        &mut server,
        &mut xwm,
        order,
        &core_wire::create_gc(order, base | 3, root, 0, &[]),
        "second GC",
    )?;
    drop(server);
    drop(xwm);

    // Colormap family.
    let (mut server, mut xwm, base) = quota_fixture(1);
    role_send(
        &mut xwm,
        &mut server,
        &core_wire::create_colormap(order, 0, base | 2, root, 0x21),
    );
    expect_alloc(
        &mut server,
        &mut xwm,
        order,
        &core_wire::create_colormap(order, 0, base | 3, root, 0x21),
        "second Colormap",
    )?;
    drop(server);
    drop(xwm);

    // Font family.
    let (mut server, mut xwm, base) = quota_fixture(1);
    role_send(
        &mut xwm,
        &mut server,
        &crate::core_fonts::open_font(order, base | 2, b"fixed"),
    );
    expect_alloc(
        &mut server,
        &mut xwm,
        order,
        &crate::core_fonts::open_font(order, base | 3, b"fixed"),
        "second Font",
    )?;
    drop(server);
    drop(xwm);

    // CreateCursor family: two depth-1 Pixmaps plus the first Cursor fill a
    // quota of three, so the second Cursor is refused.
    let (mut server, mut xwm, base) = quota_fixture(3);
    role_send(
        &mut xwm,
        &mut server,
        &core_wire::create_pixmap(order, 1, base | 2, root, 4, 4),
    );
    role_send(
        &mut xwm,
        &mut server,
        &core_wire::create_pixmap(order, 1, base | 3, root, 4, 4),
    );
    role_send(
        &mut xwm,
        &mut server,
        &create_cursor(order, base | 4, base | 2, 0),
    );
    expect_alloc(
        &mut server,
        &mut xwm,
        order,
        &create_cursor(order, base | 5, base | 2, 0),
        "second CreateCursor",
    )?;
    drop(server);
    drop(xwm);

    // CreateGlyphCursor family: the Font plus the first glyph cursor fill a
    // quota of two.
    let (mut server, mut xwm, base) = quota_fixture(2);
    role_send(
        &mut xwm,
        &mut server,
        &crate::core_fonts::open_font(order, base | 2, b"fixed"),
    );
    role_send(
        &mut xwm,
        &mut server,
        &crate::core_fonts::create_glyph_cursor(order, base | 3, base | 2, 0, 60, 0),
    );
    expect_alloc(
        &mut server,
        &mut xwm,
        order,
        &crate::core_fonts::create_glyph_cursor(order, base | 4, base | 2, 0, 60, 0),
        "second CreateGlyphCursor",
    )?;
    Ok(())
}
