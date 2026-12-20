//! ABI major 2 and X02 tests (TC-X01 bounds/adoption, TC-X02 policy).

use super::*;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::io::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use xserver_wire::ByteOrder;

const COOKIE: &[u8] = b"v2-cookie";

fn base_config(cookie: &[u8]) -> XsvConfigV2 {
    XsvConfigV2 {
        size: CONFIG_V2_ABI_BYTES as u32,
        abi_version: 2,
        flags: 0,
        root_width: 320,
        root_height: 240,
        root_width_mm: 0,
        root_height_mm: 0,
        max_clients: 8,
        max_windows: 64,
        max_pixmaps: 64,
        max_bytes: 16 * 1024 * 1024,
        max_pending_events: 64,
        max_fds: 64,
        max_xwm_resources: 64,
        max_request_units: 0,
        max_output_bytes: 0,
        max_queued_input: 0,
        cookie_len: cookie.len() as u32,
        format_count: 0,
        reserved: 0,
        enabled_profiles: 0,
        max_buffer_bytes: 1024 * 1024,
        cookie: cookie.as_ptr(),
        formats: std::ptr::null(),
    }
}

fn try_create(config: &XsvConfigV2) -> Result<*mut XsvInstance, u32> {
    let mut out = std::ptr::null_mut();
    let code = xsv_create_v2(config, &mut out);
    if code == 0 {
        assert!(!out.is_null(), "successful create returned no instance");
        Ok(out)
    } else {
        assert!(out.is_null(), "failed create returned an instance");
        Err(code)
    }
}

fn create(config: &XsvConfigV2) -> *mut XsvInstance {
    try_create(config).expect("v2 config should be accepted")
}

fn teardown(instance: *mut XsvInstance) {
    assert_eq!(xsv_stop(instance), 0, "stop");
    assert_eq!(xsv_destroy(instance), 0, "destroy");
}

fn pump(instance: *mut XsvInstance) {
    for _ in 0..8 {
        assert_eq!(xsv_dispatch(instance, 4096), 0, "dispatch");
    }
}

fn setup_request(order: ByteOrder, name: &[u8], data: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.push(match order {
        ByteOrder::Little => b'l',
        ByteOrder::Big => b'B',
    });
    bytes.push(0);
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

struct SetupReply {
    status: u8,
    bytes: Vec<u8>,
}

fn read_setup(stream: &mut UnixStream, order: ByteOrder) -> Result<SetupReply, String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|error| error.to_string())?;
    let mut head = [0u8; 8];
    stream
        .read_exact(&mut head)
        .map_err(|error| format!("setup header: {error}"))?;
    if head[0] != 1 {
        return Ok(SetupReply {
            status: head[0],
            bytes: head.to_vec(),
        });
    }
    let units = order.u16([head[6], head[7]]) as usize;
    let mut rest = vec![0u8; units * 4];
    stream
        .read_exact(&mut rest)
        .map_err(|error| format!("setup body: {error}"))?;
    let mut bytes = head.to_vec();
    bytes.extend_from_slice(&rest);
    Ok(SetupReply { status: 1, bytes })
}

/// Drain the setup failure envelope's padding and report whether the server
/// closed the connection.  A read timeout means the peer is still open.
fn closes_after_failure(stream: &mut UnixStream) -> bool {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    let mut buffer = [0u8; 64];
    for _ in 0..8 {
        match stream.read(&mut buffer) {
            Ok(0) => return true,
            Ok(_) => continue,
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return false;
            }
            Err(_) => return true,
        }
    }
    false
}

fn setup_info(order: ByteOrder, reply: &SetupReply) -> (u16, u16, u16, u16, u16) {
    assert_eq!(reply.status, 1, "setup failed");
    let bytes = &reply.bytes;
    let max_request_units = order.u16([bytes[26], bytes[27]]);
    let vendor_len = order.u16([bytes[24], bytes[25]]) as usize;
    let formats = bytes[29] as usize;
    let vendor_start = 40;
    let formats_start = vendor_start + vendor_len.div_ceil(4) * 4;
    let screen = formats_start + formats * 8;
    let width = order.u16([bytes[screen + 20], bytes[screen + 21]]);
    let height = order.u16([bytes[screen + 22], bytes[screen + 23]]);
    let width_mm = order.u16([bytes[screen + 24], bytes[screen + 25]]);
    let height_mm = order.u16([bytes[screen + 26], bytes[screen + 27]]);
    (width, height, width_mm, height_mm, max_request_units)
}

fn adopt(instance: *mut XsvInstance, role: u32, order: ByteOrder) -> Result<UnixStream, u32> {
    let (server_end, client_end) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    let code = xsv_adopt_client_v2(instance, fd, role);
    if code == 0 {
        Ok(client_end)
    } else {
        // The caller keeps ownership on failure; the descriptor must still be
        // open.
        assert!(
            unsafe { fcntl(fd, F_GETFD) } >= 0,
            "failed adopt closed the caller's fd"
        );
        // SAFETY: close the retained test descriptor.
        drop(unsafe { UnixStream::from_raw_fd(fd) });
        Err(code)
    }
}

fn open_app(
    instance: *mut XsvInstance,
    role: u32,
    order: ByteOrder,
    cookie: &[u8],
    empty: bool,
) -> Result<(UnixStream, u32), String> {
    adopt_and_setup(instance, role, order, cookie, empty)
}

fn adopt_and_setup(
    instance: *mut XsvInstance,
    role: u32,
    order: ByteOrder,
    cookie: &[u8],
    empty: bool,
) -> Result<(UnixStream, u32), String> {
    let mut stream = adopt(instance, role, order).map_err(|code| format!("adopt failed {code}"))?;
    let (name, data): (&[u8], &[u8]) = if empty {
        (b"", b"")
    } else {
        (b"MIT-MAGIC-COOKIE-1", cookie)
    };
    stream
        .write_all(&setup_request(order, name, data))
        .map_err(|error| error.to_string())?;
    pump(instance);
    let reply = read_setup(&mut stream, order)?;
    if reply.status != 1 {
        return Err(format!("setup failed status {}", reply.status));
    }
    let base = order.u32([
        reply.bytes[12],
        reply.bytes[13],
        reply.bytes[14],
        reply.bytes[15],
    ]);
    Ok((stream, base))
}

fn read_packet(stream: &mut UnixStream, order: ByteOrder) -> Result<Vec<u8>, String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|error| error.to_string())?;
    let mut head = [0u8; 8];
    stream
        .read_exact(&mut head)
        .map_err(|error| format!("packet header: {error}"))?;
    let kind = head[0];
    let body = if kind == 1 {
        let units = order.u32([head[4], head[5], head[6], head[7]]) as usize;
        24 + units * 4
    } else {
        24
    };
    let mut packet = head.to_vec();
    if body > 0 {
        let mut rest = vec![0u8; body];
        stream
            .read_exact(&mut rest)
            .map_err(|error| format!("packet body: {error}"))?;
        packet.extend_from_slice(&rest);
    }
    Ok(packet)
}

fn read_reply(stream: &mut UnixStream, order: ByteOrder) -> Result<Vec<u8>, String> {
    loop {
        let packet = read_packet(stream, order)?;
        if packet[0] == 1 || packet[0] == 0 {
            return Ok(packet);
        }
    }
}

fn read_event(stream: &mut UnixStream, order: ByteOrder) -> Result<Vec<u8>, String> {
    loop {
        let packet = read_packet(stream, order)?;
        if packet[0] != 0 && packet[0] != 1 {
            return Ok(packet);
        }
    }
}

fn wire_request(order: ByteOrder, opcode: u8, data: u8, body: &[u8]) -> Vec<u8> {
    let units = 1 + body.len().div_ceil(4);
    let mut bytes = vec![opcode, data];
    bytes.extend_from_slice(&order.put_u16(units as u16));
    bytes.extend_from_slice(body);
    bytes.resize(units * 4, 0);
    bytes
}

fn send(stream: &mut UnixStream, bytes: &[u8]) {
    stream.write_all(bytes).expect("write request");
}

fn u32_bytes(order: ByteOrder, value: u32) -> [u8; 4] {
    order.put_u32(value)
}

fn u16_bytes(order: ByteOrder, value: u16) -> [u8; 2] {
    order.put_u16(value)
}

fn intern_request(order: ByteOrder, name: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u16_bytes(order, name.len() as u16));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(name);
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    wire_request(order, 16, 0, &body)
}

fn intern(
    instance: *mut XsvInstance,
    stream: &mut UnixStream,
    order: ByteOrder,
    name: &[u8],
) -> u32 {
    send(stream, &intern_request(order, name));
    pump(instance);
    let reply = read_reply(stream, order).expect("InternAtom reply");
    assert_eq!(reply[0], 1, "InternAtom failed");
    order.u32([reply[8], reply[9], reply[10], reply[11]])
}

fn create_window_request(
    order: ByteOrder,
    wid: u32,
    parent: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    event_mask: u32,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, wid));
    body.extend_from_slice(&u32_bytes(order, parent));
    body.extend_from_slice(&order.put_u16(x as u16));
    body.extend_from_slice(&order.put_u16(y as u16));
    body.extend_from_slice(&u16_bytes(order, width));
    body.extend_from_slice(&u16_bytes(order, height));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(&u16_bytes(order, 1));
    body.extend_from_slice(&u32_bytes(order, 0));
    if event_mask != 0 {
        body.extend_from_slice(&u32_bytes(order, 1 << 11));
        body.extend_from_slice(&u32_bytes(order, event_mask));
    } else {
        body.extend_from_slice(&u32_bytes(order, 0));
    }
    wire_request(order, 1, 0, &body)
}

fn map_request(order: ByteOrder, window: u32) -> Vec<u8> {
    wire_request(order, 8, 0, &u32_bytes(order, window))
}

fn destroy_request(order: ByteOrder, window: u32) -> Vec<u8> {
    wire_request(order, 4, 0, &u32_bytes(order, window))
}

fn get_geometry_request(order: ByteOrder, drawable: u32) -> Vec<u8> {
    wire_request(order, 14, 0, &u32_bytes(order, drawable))
}

fn geometry(order: ByteOrder, reply: &[u8]) -> (i16, i16, u16, u16) {
    assert_eq!(reply[0], 1, "GetGeometry reply");
    (
        order.u16([reply[12], reply[13]]) as i16,
        order.u16([reply[14], reply[15]]) as i16,
        order.u16([reply[16], reply[17]]),
        order.u16([reply[18], reply[19]]),
    )
}

fn get_window_attributes_request(order: ByteOrder, window: u32) -> Vec<u8> {
    wire_request(order, 3, 0, &u32_bytes(order, window))
}

fn map_state(order: ByteOrder, reply: &[u8]) -> u8 {
    assert_eq!(reply[0], 1, "GetWindowAttributes reply");
    reply[26]
}

fn change_property_request(
    order: ByteOrder,
    mode: u8,
    window: u32,
    property: u32,
    type_atom: u32,
    format: u8,
    data: &[u8],
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, window));
    body.extend_from_slice(&u32_bytes(order, property));
    body.extend_from_slice(&u32_bytes(order, type_atom));
    body.push(format);
    body.push(0);
    body.push(0);
    body.push(0);
    let count = data.len() / (usize::from(format) / 8);
    body.extend_from_slice(&u32_bytes(order, count as u32));
    body.extend_from_slice(data);
    wire_request(order, 18, mode, &body)
}

fn get_property_request(order: ByteOrder, window: u32, property: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, window));
    body.extend_from_slice(&u32_bytes(order, property));
    body.extend_from_slice(&u32_bytes(order, 0));
    body.extend_from_slice(&u32_bytes(order, 0));
    body.extend_from_slice(&u32_bytes(order, 1024));
    wire_request(order, 20, 0, &body)
}

fn delete_property_request(order: ByteOrder, window: u32, property: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, window));
    body.extend_from_slice(&u32_bytes(order, property));
    wire_request(order, 19, 0, &body)
}

fn set_selection_owner_request(order: ByteOrder, owner: u32, selection: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, owner));
    body.extend_from_slice(&u32_bytes(order, selection));
    body.extend_from_slice(&u32_bytes(order, 0));
    wire_request(order, 22, 0, &body)
}

fn get_selection_owner_request(order: ByteOrder, selection: u32) -> Vec<u8> {
    wire_request(order, 23, 0, &u32_bytes(order, selection))
}

fn approx_eq_event_error(packet: &[u8], order: ByteOrder, code: u8) -> bool {
    packet[0] == 0 && packet[1] == code && {
        let _ = order;
        true
    }
}

fn send_event_request(
    order: ByteOrder,
    destination: u32,
    event_mask: u32,
    event: &[u8; 32],
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, destination));
    body.extend_from_slice(&u32_bytes(order, event_mask));
    body.extend_from_slice(event);
    wire_request(order, 25, 0, &body)
}

fn client_message(order: ByteOrder, window: u32, type_atom: u32, data: [u32; 5]) -> [u8; 32] {
    let mut event = [0u8; 32];
    event[0] = 33;
    event[1] = 32;
    event[4..8].copy_from_slice(&u32_bytes(order, window));
    event[8..12].copy_from_slice(&u32_bytes(order, type_atom));
    for (index, value) in data.into_iter().enumerate() {
        let start = 12 + index * 4;
        event[start..start + 4].copy_from_slice(&u32_bytes(order, value));
    }
    event
}

fn next_policy_event(instance: *mut XsvInstance) -> Option<XsvEventV2> {
    while let Some(event) = next_v2(instance) {
        if event.header.tag == 1 || event.header.tag == 2 {
            return Some(event);
        }
    }
    None
}

/// Settle any delivered software frame the helper dequeued: these X02 tests
/// read window and surface events, while the X04 lease carriers cover returning
/// a `FRAME` token through `xsv_buffer_done_v2`.
fn settle_frame(instance: *mut XsvInstance, event: &XsvEventV2) {
    if event.header.tag != EVENT_V2_FRAME {
        return;
    }
    let token = unsafe { event.payload.frame.token };
    assert_eq!(
        xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1),
        0,
        "frame lease settles"
    );
}

fn next_v2(instance: *mut XsvInstance) -> Option<XsvEventV2> {
    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = std::mem::size_of::<XsvEventV2>() as u32;
    event.header.abi_version = 2;
    let code = xsv_next_event_v2(instance, &mut event);
    if code == 0 {
        settle_frame(instance, &event);
        Some(event)
    } else {
        assert_eq!(code, 1, "unexpected next_event_v2 status {code}");
        None
    }
}

fn resolve(
    instance: *mut XsvInstance,
    decision: u32,
    instance_generation: u64,
    request_id: u64,
    window_generation: u64,
    xid: u32,
    geometry: (i32, i32, u32, u32),
    state_mask: u32,
    state: u32,
    focus: u32,
) -> u32 {
    let result = XsvWindowResultV2 {
        size: WINDOW_RESULT_V2_BYTES as u32,
        abi_version: 2,
        decision,
        state_mask,
        instance_generation,
        request_id,
        window_generation,
        xid,
        x: geometry.0,
        y: geometry.1,
        width: geometry.2,
        height: geometry.3,
        state,
        focus,
        reserved: 0,
    };
    let code = xsv_resolve_window_v2(instance, &result);
    // A committed decision writes wire events; flush them like a dispatch.
    pump(instance);
    code
}

#[test]
fn config_bounds__reject_negative_cases_without_instance() {
    let cookie = COOKIE;
    let base = base_config(cookie);
    let mut cases: Vec<(&str, Box<dyn Fn(&mut XsvConfigV2)>)> = Vec::new();
    cases.push(("root_width 0", Box::new(|c| c.root_width = 0)));
    cases.push(("root_height 0", Box::new(|c| c.root_height = 0)));
    cases.push(("root_width 65536", Box::new(|c| c.root_width = 65_536)));
    cases.push(("root_height 65536", Box::new(|c| c.root_height = 65_536)));
    cases.push((
        "root_width_mm 65536",
        Box::new(|c| c.root_width_mm = 65_536),
    ));
    cases.push((
        "root_height_mm 65536",
        Box::new(|c| c.root_height_mm = 65_536),
    ));
    cases.push(("cookie null", Box::new(|c| c.cookie = std::ptr::null())));
    cases.push(("cookie_len 0", Box::new(|c| c.cookie_len = 0)));
    cases.push(("cookie_len 4097", Box::new(|c| c.cookie_len = 4097)));
    cases.push(("request units 1", Box::new(|c| c.max_request_units = 1)));
    cases.push((
        "request units 4095",
        Box::new(|c| c.max_request_units = 4095),
    ));
    cases.push((
        "request units 65536",
        Box::new(|c| c.max_request_units = 65_536),
    ));
    cases.push((
        "output bytes over",
        Box::new(|c| c.max_output_bytes = 67_108_865),
    ));
    cases.push((
        "queued input over",
        Box::new(|c| c.max_queued_input = 65_537),
    ));
    cases.push(("max_clients 0", Box::new(|c| c.max_clients = 0)));
    cases.push(("max_windows 0", Box::new(|c| c.max_windows = 0)));
    cases.push(("max_pixmaps 0", Box::new(|c| c.max_pixmaps = 0)));
    cases.push(("max_bytes 0", Box::new(|c| c.max_bytes = 0)));
    cases.push((
        "max_pending_events 0",
        Box::new(|c| c.max_pending_events = 0),
    ));
    cases.push(("max_fds 0", Box::new(|c| c.max_fds = 0)));
    cases.push(("max_xwm_resources 0", Box::new(|c| c.max_xwm_resources = 0)));
    cases.push(("max_buffer_bytes 0", Box::new(|c| c.max_buffer_bytes = 0)));
    cases.push(("flags nonzero", Box::new(|c| c.flags = 1)));
    cases.push(("reserved nonzero", Box::new(|c| c.reserved = 1)));
    cases.push((
        "format_count without formats",
        Box::new(|c| c.format_count = 1),
    ));
    cases.push((
        "reserved profile bit",
        Box::new(|c| c.enabled_profiles = 1 << 31),
    ));
    cases.push((
        "xwm without core_modern",
        Box::new(|c| c.enabled_profiles = 1 << 1),
    ));
    cases.push((
        "unsupported profile",
        Box::new(|c| c.enabled_profiles = 1 << 3),
    ));
    for (name, mutate) in cases {
        let mut config = base;
        mutate(&mut config);
        let code = try_create(&config).expect_err(name);
        assert_eq!(code, 3, "{name}: expected XSV_V2_INVALID");
    }
    // X04's `render_argb` and `shm_fd` profiles are implemented: creation
    // succeeds and the instance keeps both the RENDER and MIT-SHM request
    // sets the profile depends on.
    let mut argb = base;
    argb.enabled_profiles = (1 << 2) | (1 << 8);
    let instance = create(&argb);
    teardown(instance);
    // Wrong size/version and a malformed format entry are also invalid.
    let mut short = base;
    short.size = (CONFIG_V2_ABI_BYTES as u32) - 1;
    assert_eq!(try_create(&short).unwrap_err(), 3);
    let mut wrong_abi = base;
    wrong_abi.abi_version = 1;
    assert_eq!(try_create(&wrong_abi).unwrap_err(), 3);
    let bad_format = XsvFormatV2 {
        size: FORMAT_V2_BYTES as u32,
        abi_version: 2,
        fourcc: 1,
        plane_count: 5,
        modifier: 0,
        color_model: 0,
        color_range: 0,
        sync_modes: 0,
        reserved: 0,
    };
    let mut with_format = base;
    with_format.format_count = 1;
    with_format.formats = &bad_format;
    assert_eq!(try_create(&with_format).unwrap_err(), 3);
    assert!(std::ptr::null_mut::<XsvInstance>() == std::ptr::null_mut());
}

#[test]
fn config_bounds__accept_positive_endpoints_and_defaults() {
    let cookie = COOKIE;
    // Defaults: millimetres from floor(pixels/4), request cap 4096.
    let base = base_config(cookie);
    let instance = create(&base);
    let (mut stream, _base) =
        open_app(instance, ROLE_APPLICATION, ByteOrder::Little, cookie, false)
            .expect("default app setup");
    let _ = &mut stream;
    teardown(instance);

    // Lower endpoints: 1x1 root, cookie_len 1, request units 4096.
    let mut low = base_config(b"x");
    low.root_width = 1;
    low.root_height = 1;
    low.max_bytes = 4;
    low.root_width_mm = 0;
    low.root_height_mm = 0;
    low.max_request_units = 4096;
    let instance = create(&low);
    let mut stream = adopt(instance, ROLE_APPLICATION, ByteOrder::Little).expect("minimal adopt");
    send(
        &mut stream,
        &setup_request(ByteOrder::Little, b"MIT-MAGIC-COOKIE-1", b"x"),
    );
    pump(instance);
    let reply = read_setup(&mut stream, ByteOrder::Little).expect("minimal setup");
    let (w, h, wmm, hmm, units) = setup_info(ByteOrder::Little, &reply);
    assert_eq!(
        (w, h, wmm, hmm, units),
        (1, 1, 0, 0, 4096),
        "lower-endpoint Setup screen and request length"
    );
    send(
        &mut stream,
        &query_extension_request(ByteOrder::Little, b"BIG-REQUESTS"),
    );
    pump(instance);
    let reply = read_reply(&mut stream, ByteOrder::Little).expect("query reply");
    assert_eq!(reply[0], 1);
    assert_eq!(
        reply[8], 0,
        "BIG-REQUESTS must not be advertised without core_modern"
    );
    teardown(instance);

    // Upper endpoints: 65535x65535 root, 65535 mm, 4096-byte cookie,
    // request units 65535, output bytes and queue limits at their maxima.
    let big_cookie = vec![b'c'; 4096];
    let mut high = base_config(&big_cookie);
    high.root_width = 65_535;
    high.root_height = 65_535;
    high.root_width_mm = 65_535;
    high.root_height_mm = 65_535;
    high.max_bytes = u32::MAX;
    high.max_request_units = 65_535;
    high.max_output_bytes = 67_108_864;
    high.max_queued_input = 65_536;
    let instance = create(&high);
    let mut stream = adopt(instance, ROLE_APPLICATION, ByteOrder::Big).expect("adopt high");
    send(
        &mut stream,
        &setup_request(ByteOrder::Big, b"MIT-MAGIC-COOKIE-1", &big_cookie),
    );
    pump(instance);
    let reply = read_setup(&mut stream, ByteOrder::Big).expect("high setup");
    let (w, h, wmm, hmm, units) = setup_info(ByteOrder::Big, &reply);
    assert_eq!(
        (w, h, wmm, hmm, units),
        (65_535, 65_535, 65_535, 65_535, 65_535)
    );
    teardown(instance);

    // Defaults observed at Setup: 320x240 root -> 80x60 mm, 4096 units.
    let instance = create(&base);
    let mut stream = adopt(instance, ROLE_APPLICATION, ByteOrder::Little).expect("adopt default");
    send(
        &mut stream,
        &setup_request(ByteOrder::Little, b"MIT-MAGIC-COOKIE-1", cookie),
    );
    pump(instance);
    let reply = read_setup(&mut stream, ByteOrder::Little).expect("default setup");
    let (w, h, wmm, hmm, units) = setup_info(ByteOrder::Little, &reply);
    assert_eq!((w, h, wmm, hmm, units), (320, 240, 80, 60, 4096));
    teardown(instance);

    // `max_output_bytes` at its lower endpoint is accepted.
    let mut tiny_output = base_config(cookie);
    tiny_output.max_output_bytes = 1;
    let instance = create(&tiny_output);
    teardown(instance);

    // A valid format entry is accepted.
    let format = XsvFormatV2 {
        size: FORMAT_V2_BYTES as u32,
        abi_version: 2,
        fourcc: u32::from_le_bytes(*b"AR24"),
        plane_count: 1,
        modifier: 0,
        color_model: 0,
        color_range: 0,
        sync_modes: 0,
        reserved: 0,
    };
    let mut with_format = base_config(cookie);
    with_format.format_count = 1;
    with_format.formats = &format;
    let instance = create(&with_format);
    teardown(instance);
}

fn query_extension_request(order: ByteOrder, name: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u16_bytes(order, name.len() as u16));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(name);
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    wire_request(order, 98, 0, &body)
}

#[test]
fn cookie__is_deep_copied_and_application_setup_rejects_mismatch() {
    let mut cookie = COOKIE.to_vec();
    let mut config = base_config(&cookie);
    config.cookie = cookie.as_ptr();
    let instance = create(&config);
    // Mutate the caller's buffer after create: the library copy stays.
    cookie.iter_mut().for_each(|byte| *byte = 0);
    let (mut ok, _base) = open_app(instance, ROLE_APPLICATION, ByteOrder::Little, COOKIE, false)
        .expect("copied cookie authenticates");
    let _ = &mut ok;
    teardown(instance);

    let instance = create(&base_config(COOKIE));
    // Missing auth name, wrong protocol name and wrong data all fail Setup.
    for (name, data) in [
        (&b""[..], &b""[..]),
        (&b"OTHER"[..], &COOKIE[..]),
        (&b"MIT-MAGIC-COOKIE-1"[..], &b"wrong-cookie"[..]),
    ] {
        let mut stream = adopt(instance, ROLE_APPLICATION, ByteOrder::Little).expect("adopt");
        send(&mut stream, &setup_request(ByteOrder::Little, name, data));
        pump(instance);
        let reply = read_setup(&mut stream, ByteOrder::Little).expect("failure envelope");
        assert_eq!(reply.status, 0, "setup with {name:?}/{data:?} must fail");
        // The failed connection closes after the envelope.
        assert!(
            closes_after_failure(&mut stream),
            "failed setup left the connection open"
        );
    }
    teardown(instance);
}

#[test]
fn failed_setup__closes_the_connection_and_releases_the_only_client_slot() {
    let mut config = base_config(COOKIE);
    config.max_clients = 1;
    let instance = create(&config);
    // A rejected Setup must close through the product dispatch entry even
    // though the peer never disconnects, and free the only client slot.
    let mut refused = adopt(instance, ROLE_APPLICATION, ByteOrder::Little).expect("adopt");
    send(
        &mut refused,
        &setup_request(ByteOrder::Little, b"MIT-MAGIC-COOKIE-1", b"wrong-cookie"),
    );
    pump(instance);
    let reply = read_setup(&mut refused, ByteOrder::Little).expect("failure envelope");
    assert_eq!(reply.status, 0, "setup with a wrong cookie must fail");
    assert!(
        closes_after_failure(&mut refused),
        "failed setup left the connection open"
    );
    let (mut admitted, _base) =
        open_app(instance, ROLE_APPLICATION, ByteOrder::Little, COOKIE, false)
            .expect("a legal client takes the freed slot");
    let _ = &mut admitted;
    teardown(instance);
}

#[test]
fn adopt_client_v2__validates_version_role_profile_fd_before_capacity() {
    // v1 instance: both roles fail Invalid and keep the descriptor.
    let mut v1_cookie = COOKIE.to_vec();
    let mut v1_config = XsvConfig {
        v1: XsvConfigV1 {
            size: CONFIG_V1_BYTES as u32,
            abi_version: CONFIG_VERSION,
            root_width: 320,
            root_height: 240,
            max_clients: 1,
            max_request_units: MIN_REQUEST_UNITS,
            max_pixmap_bytes: 320 * 240 * 4,
            max_surfaces: 8,
            frame_credit: 1,
            max_leases: 8,
            max_queued_input: 8,
            max_output_bytes: 4096,
            cookie: v1_cookie.as_mut_ptr(),
            cookie_len: v1_cookie.len() as u32,
            reserved: 0,
        },
        enabled_extensions: 0,
    };
    let mut v1_out = std::ptr::null_mut();
    assert_eq!(xsv_create(&v1_config, &mut v1_out), 0);
    // Fill the single v1 client slot.
    let (server_end, _client_one) = UnixStream::pair().expect("pair");
    assert_eq!(
        xsv_adopt_client(v1_out, server_end.into_raw_fd()),
        0,
        "fill v1 capacity"
    );
    for role in [ROLE_APPLICATION, ROLE_XWM] {
        let (server_end, _client) = UnixStream::pair().expect("pair");
        let fd = server_end.into_raw_fd();
        assert_eq!(xsv_adopt_client_v2(v1_out, fd, role), 3, "v1 instance role");
        assert!(unsafe { fcntl(fd, F_GETFD) } >= 0, "fd must be retained");
        drop(unsafe { UnixStream::from_raw_fd(fd) });
    }
    assert_eq!(xsv_stop(v1_out), 0);
    assert_eq!(xsv_destroy(v1_out), 0);

    // v2 instance without XWM profile: XWM is Invalid even at capacity; the
    // application role works; invalid role and bad fd are Invalid.
    let mut core_only = base_config(COOKIE);
    core_only.max_clients = 1;
    let instance = create(&core_only);
    let (server_end, _client) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    assert_eq!(xsv_adopt_client_v2(instance, fd, ROLE_XWM), 3);
    assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);
    drop(unsafe { UnixStream::from_raw_fd(fd) });
    // Fill capacity via v1 adopt on the v2 instance? v1 adopt is a cross-call
    // Invalid, so fill via v2 application.
    let (server_end, _app) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    assert_eq!(xsv_adopt_client_v2(instance, fd, ROLE_APPLICATION), 0);
    // XWM on full, profile-disabled instance still reports Invalid.
    let (server_end, _client) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    assert_eq!(xsv_adopt_client_v2(instance, fd, ROLE_XWM), 3);
    drop(unsafe { UnixStream::from_raw_fd(fd) });
    // Invalid role and unix/@regular-file fd.
    let (server_end, _client) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    assert_eq!(xsv_adopt_client_v2(instance, fd, 7), 3);
    assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);
    drop(unsafe { UnixStream::from_raw_fd(fd) });
    let path = std::env::temp_dir().join(format!("xsv-v2-fd-{}", std::process::id()));
    let file = std::fs::File::create(&path).expect("temp file");
    let file_fd = file.as_raw_fd();
    assert_eq!(xsv_adopt_client_v2(instance, file_fd, ROLE_APPLICATION), 3);
    assert!(unsafe { fcntl(file_fd, F_GETFD) } >= 0);
    let _ = std::fs::remove_file(&path);
    teardown(instance);

    // v2 instance with XWM: a second XWM is Limit (fd retained).
    let mut xwm_config = base_config(COOKIE);
    xwm_config.enabled_profiles =
        xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_XWM_ICCCM_EWMH;
    xwm_config.max_clients = 4;
    let instance = create(&xwm_config);
    let (_xwm, _base) = adopt_and_setup(instance, ROLE_XWM, ByteOrder::Little, COOKIE, true)
        .expect("first XWM setup");
    let (server_end, _client) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    assert_eq!(xsv_adopt_client_v2(instance, fd, ROLE_XWM), 2, "second XWM");
    assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);
    drop(unsafe { UnixStream::from_raw_fd(fd) });
    teardown(instance);
}

#[test]
fn xwm_role_setup__requires_empty_auth_and_rejects_application_cookie() {
    let mut config = base_config(COOKIE);
    config.max_clients = 8;
    config.enabled_profiles =
        xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_XWM_ICCCM_EWMH;
    let instance = create(&config);
    // Non-empty auth name/data fails Setup Failed and closes the connection.
    for (name, data) in [
        (&b"MIT-MAGIC-COOKIE-1"[..], &COOKIE[..]),
        (&b"X"[..], &b""[..]),
        (&b""[..], &b"data"[..]),
    ] {
        let mut stream = adopt(instance, ROLE_XWM, ByteOrder::Little).expect("adopt XWM");
        send(&mut stream, &setup_request(ByteOrder::Little, name, data));
        pump(instance);
        let reply = read_setup(&mut stream, ByteOrder::Little).expect("failure envelope");
        assert_eq!(
            reply.status, 0,
            "XWM setup with {name:?}/{data:?} must fail"
        );
        assert!(closes_after_failure(&mut stream), "connection stayed open");
    }
    // Empty auth succeeds after a failed attempt released the XWM slot.
    let (_xwm, _base) = adopt_and_setup(instance, ROLE_XWM, ByteOrder::Little, COOKIE, true)
        .expect("empty-auth XWM setup");
    teardown(instance);
}

#[test]
fn input_queue_and_slow_client__follow_the_configured_limits() {
    // max_queued_input default 64: 64 records queue, the 65th is XSV_LIMIT
    // (v1 code 2), and an active-seat DEACTIVATE still succeeds.
    let mut config = base_config(COOKIE);
    config.max_queued_input = 0;
    let instance = create(&config);
    let input = |kind: u32| XsvInput {
        size: INPUT_BYTES as u32,
        abi_version: 1,
        kind,
        flags: 0,
        x: 1,
        y: 1,
        keycode: 0,
        button: 0,
        time: 1,
    };
    let activate = input(6);
    assert_eq!(xsv_inject_input(instance, &activate), 0);
    pump(instance);
    let motion = input(1);
    for _ in 0..64 {
        assert_eq!(xsv_inject_input(instance, &motion), 0, "queue accepts 64");
    }
    assert_eq!(
        xsv_inject_input(instance, &motion),
        2,
        "65th record is LIMIT"
    );
    let deactivate = input(7);
    assert_eq!(
        xsv_inject_input(instance, &deactivate),
        0,
        "DEACTIVATE still OK"
    );
    pump(instance);
    // After the cancellation period ordinary input is Busy (4).
    assert_eq!(xsv_inject_input(instance, &motion), 4);
    teardown(instance);

    // Both closed-interval endpoints accept N records and refuse N+1 with
    // XSV_LIMIT, leaving the queued records intact (DEACTIVATE drains them).
    for limit in [1u32, 65_536u32] {
        let mut endpoint = base_config(COOKIE);
        endpoint.max_queued_input = limit;
        // The whole accepted queue must fit the output bound while the
        // client reads it back.
        endpoint.max_output_bytes = 67_108_864;
        let instance = create(&endpoint);
        let (mut stream, base) =
            open_app(instance, ROLE_APPLICATION, ByteOrder::Little, COOKIE, false)
                .expect("queue endpoint app setup");
        // A mapped root child selecting ButtonPressMask receives the button
        // records in FIFO order.
        send(
            &mut stream,
            &create_window_request(ByteOrder::Little, base | 2, 0x25, 0, 0, 100, 100, 1 << 2),
        );
        send(&mut stream, &map_request(ByteOrder::Little, base | 2));
        pump(instance);
        let activate = XsvInput {
            size: INPUT_BYTES as u32,
            abi_version: 1,
            kind: 6,
            flags: 0,
            x: 1,
            y: 1,
            keycode: 0,
            button: 0,
            time: 1,
        };
        assert_eq!(xsv_inject_input(instance, &activate), 0);
        pump(instance);
        let press_at = |x: i32| XsvInput {
            size: INPUT_BYTES as u32,
            abi_version: 1,
            kind: 2,
            flags: 0,
            x,
            y: 1,
            keycode: 0,
            button: 1,
            time: 1,
        };
        for index in 0..limit {
            assert_eq!(
                xsv_inject_input(instance, &press_at(1 + (index % 80) as i32)),
                0,
                "queue accepts {limit} records"
            );
        }
        assert_eq!(
            xsv_inject_input(instance, &press_at(1)),
            2,
            "record {} is LIMIT",
            limit + 1
        );
        // The accepted records are still delivered in FIFO order; dispatch
        // and read alternately so output back-pressure cannot stall the seat
        // queue before the reader drains it.
        for index in 0..limit {
            if index % 256 == 0 {
                // SAFETY: live instance for this owner thread.  Repeated
                // dispatches both drain the seat queue and flush what the
                // reader has already taken from the socket.
                for _ in 0..16 {
                    unsafe { (*instance).server.dispatch(8192) };
                }
            }
            let event = read_event(&mut stream, ByteOrder::Little)
                .unwrap_or_else(|error| panic!("record {index}/{limit}: {error}"));
            assert_eq!(event[0], 4, "accepted record {index} was not a ButtonPress");
            let x = ByteOrder::Little.u16([event[20], event[21]]) as i16;
            assert_eq!(
                x,
                1 + (index % 80) as i16,
                "record {index} was not delivered in FIFO order"
            );
        }
        let deactivate = XsvInput {
            size: INPUT_BYTES as u32,
            abi_version: 1,
            kind: 7,
            flags: 0,
            x: 1,
            y: 1,
            keycode: 0,
            button: 0,
            time: 1,
        };
        assert_eq!(
            xsv_inject_input(instance, &deactivate),
            0,
            "caller cancellation still succeeds at the {limit} endpoint"
        );
        pump(instance);
        teardown(instance);
    }

    // max_output_bytes: a slow client that stops reading is disconnected
    // with normal cleanup; the healthy client keeps working and stop succeeds.
    let mut small_output = base_config(COOKIE);
    small_output.max_output_bytes = 512;
    let instance = create(&small_output);
    let mut slow = adopt(instance, ROLE_APPLICATION, ByteOrder::Little).expect("slow adopts");
    send(
        &mut slow,
        &setup_request(ByteOrder::Little, b"MIT-MAGIC-COOKIE-1", COOKIE),
    );
    pump(instance);
    let slow_setup = read_setup(&mut slow, ByteOrder::Little).expect("slow setup");
    assert_eq!(slow_setup.status, 1);
    let (mut healthy, _base) =
        open_app(instance, ROLE_APPLICATION, ByteOrder::Little, COOKIE, false).expect("healthy");
    // Slow client asks for many replies without reading any of them.
    for _ in 0..64 {
        let _ = send(&mut slow, &get_geometry_request(ByteOrder::Little, 0x25));
    }
    pump(instance);
    pump(instance);
    // The slow connection was closed by the server.
    slow.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    let mut drain = [0u8; 4096];
    let mut closed = false;
    for _ in 0..64 {
        match slow.read(&mut drain) {
            Ok(0) => {
                closed = true;
                break;
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    assert!(closed, "slow client was not disconnected");
    // Healthy client still gets replies.
    send(&mut healthy, &get_geometry_request(ByteOrder::Little, 0x25));
    pump(instance);
    let reply = read_reply(&mut healthy, ByteOrder::Little).expect("healthy reply");
    assert_eq!(geometry(ByteOrder::Little, &reply).2, 320);
    teardown(instance);
}

#[test]
fn cross_version_calls__return_v2_invalid_without_consuming() {
    // v2 instance with an event queued: v1 next_event/frame_done/adopt are
    // Invalid and leave the v2 event in place.
    let mut config = base_config(COOKIE);
    config.max_clients = 4;
    config.max_output_bytes = 200;
    config.enabled_profiles =
        xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_XWM_ICCCM_EWMH;
    let instance = create(&config);
    let (mut app, app_base) =
        open_app(instance, ROLE_APPLICATION, ByteOrder::Little, COOKIE, false).expect("app");
    let (mut xwm, _xwm_base) =
        adopt_and_setup(instance, ROLE_XWM, ByteOrder::Little, COOKIE, true).expect("xwm");
    let _ = app_base;
    let wid = app_base | 2;
    send(
        &mut app,
        &create_window_request(ByteOrder::Little, wid, 0x25, 0, 0, 50, 40, 0),
    );
    pump(instance);
    send(&mut app, &map_request(ByteOrder::Little, wid));
    pump(instance);
    // v1 next_event returns Invalid (3) and does not dequeue.
    let mut v1_event: XsvEvent = unsafe { std::mem::zeroed() };
    v1_event.header.size = std::mem::size_of::<XsvEvent>() as u32;
    v1_event.header.abi_version = 1;
    assert_eq!(xsv_next_event(instance, &mut v1_event), 3);
    assert_eq!(xsv_frame_done(instance, 1, 1), 3);
    let (server_end, _c) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    assert_eq!(xsv_adopt_client(instance, fd), 3, "v1 adopt on v2");
    assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);
    drop(unsafe { UnixStream::from_raw_fd(fd) });
    let queued = next_v2(instance).expect("v2 event was not consumed by v1 calls");
    assert_eq!(queued.header.tag, 1);
    let _ = &mut xwm;
    teardown(instance);

    // v1 instance: v2 calls are Invalid.
    let mut v1_cookie = COOKIE.to_vec();
    let v1_config = XsvConfig {
        v1: XsvConfigV1 {
            size: CONFIG_V1_BYTES as u32,
            abi_version: CONFIG_VERSION,
            root_width: 320,
            root_height: 240,
            max_clients: 2,
            max_request_units: MIN_REQUEST_UNITS,
            max_pixmap_bytes: 320 * 240 * 4,
            max_surfaces: 8,
            frame_credit: 1,
            max_leases: 8,
            max_queued_input: 8,
            max_output_bytes: 4096,
            cookie: v1_cookie.as_mut_ptr(),
            cookie_len: v1_cookie.len() as u32,
            reserved: 0,
        },
        enabled_extensions: 0,
    };
    let mut v1_out = std::ptr::null_mut();
    assert_eq!(xsv_create(&v1_config, &mut v1_out), 0);
    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = std::mem::size_of::<XsvEventV2>() as u32;
    event.header.abi_version = 2;
    assert_eq!(xsv_next_event_v2(v1_out, &mut event), 3);
    let result = XsvWindowResultV2 {
        size: WINDOW_RESULT_V2_BYTES as u32,
        abi_version: 2,
        reserved: 0,
        ..Default::default()
    };
    assert_eq!(xsv_resolve_window_v2(v1_out, &result), 3);
    for role in [ROLE_APPLICATION, ROLE_XWM] {
        let (server_end, _c) = UnixStream::pair().expect("pair");
        let fd = server_end.into_raw_fd();
        assert_eq!(xsv_adopt_client_v2(v1_out, fd, role), 3);
        assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);
        drop(unsafe { UnixStream::from_raw_fd(fd) });
    }
    assert_eq!(xsv_stop(v1_out), 0);
    assert_eq!(xsv_destroy(v1_out), 0);
}

struct X02Fixture {
    instance: *mut XsvInstance,
    xwm: UnixStream,
    app: UnixStream,
    order: ByteOrder,
    app_base: u32,
}

impl Drop for X02Fixture {
    fn drop(&mut self) {
        assert_eq!(xsv_stop(self.instance), 0);
        assert_eq!(xsv_destroy(self.instance), 0);
    }
}

fn x02_fixture(profiles_extra: u64) -> X02Fixture {
    let mut config = base_config(COOKIE);
    config.max_clients = 8;
    config.max_pending_events = 64;
    config.enabled_profiles =
        xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_XWM_ICCCM_EWMH | profiles_extra;
    let instance = create(&config);
    let order = ByteOrder::Little;
    let (xwm, _xwm_base) =
        adopt_and_setup(instance, ROLE_XWM, order, COOKIE, true).expect("xwm setup");
    let (app, app_base) =
        open_app(instance, ROLE_APPLICATION, order, COOKIE, false).expect("app setup");
    X02Fixture {
        instance,
        xwm,
        app,
        order,
        app_base,
    }
}

#[test]
fn role_isolation__protects_selections_and_root_properties() {
    let mut fx = x02_fixture(0);
    let order = fx.order;
    let inst = fx.instance;
    let root = 0x0000_0025u32;
    for name in [
        &b"WM_S0"[..],
        &b"_NET_WM_CM_S0"[..],
        &b"_NET_SUPPORTING_WM_CHECK"[..],
        &b"_NET_SUPPORTED"[..],
        &b"_NET_CLIENT_LIST"[..],
        &b"_NET_CLIENT_LIST_STACKING"[..],
        &b"_NET_ACTIVE_WINDOW"[..],
        &b"_NET_CURRENT_DESKTOP"[..],
        &b"_NET_NUMBER_OF_DESKTOPS"[..],
        &b"_NET_WM_DESKTOP"[..],
        &b"WM_PROTOCOLS"[..],
        &b"WM_DELETE_WINDOW"[..],
        &b"ATOM"[..],
    ] {
        let _ = intern(inst, &mut fx.xwm, order, name);
    }
    // Find the atom IDs by interning from the application (same instance).
    let atom = |fx: &mut X02Fixture, name: &[u8]| intern(fx.instance, &mut fx.app, order, name);
    let wm_s0 = atom(&mut fx, b"WM_S0");
    let cm_s0 = atom(&mut fx, b"_NET_WM_CM_S0");
    let protected: Vec<(&[u8], u32)> = [
        &b"_NET_SUPPORTING_WM_CHECK"[..],
        &b"_NET_SUPPORTED"[..],
        &b"_NET_CLIENT_LIST"[..],
        &b"_NET_CLIENT_LIST_STACKING"[..],
        &b"_NET_ACTIVE_WINDOW"[..],
        &b"_NET_CURRENT_DESKTOP"[..],
        &b"_NET_NUMBER_OF_DESKTOPS"[..],
    ]
    .iter()
    .map(|name| (*name, atom(&mut fx, name)))
    .collect();
    let wm_desktop = atom(&mut fx, b"_NET_WM_DESKTOP");
    let atom_type = atom(&mut fx, b"ATOM");

    // XWM A acquires both selections and root redirect.
    send(
        &mut fx.xwm,
        &set_selection_owner_request(order, root, wm_s0),
    );
    pump(inst);
    send(
        &mut fx.xwm,
        &set_selection_owner_request(order, root, cm_s0),
    );
    pump(inst);
    for selection in [wm_s0, cm_s0] {
        send(&mut fx.xwm, &get_selection_owner_request(order, selection));
        pump(inst);
        let reply = read_reply(&mut fx.xwm, order).expect("owner reply");
        assert_eq!(order.u32([reply[8], reply[9], reply[10], reply[11]]), root);
    }
    for (_, atom_id) in &protected {
        send(
            &mut fx.xwm,
            &change_property_request(order, 0, root, *atom_id, atom_type, 32, &[1, 0, 0, 0]),
        );
        pump(inst);
    }
    let discuss = intern(inst, &mut fx.app, order, b"OWNER-PROP");
    send(
        &mut fx.xwm,
        &change_property_request(order, 0, root, discuss, atom_type, 32, &[9, 0, 0, 0]),
    );
    pump(inst);

    // Ordinary app cannot take either selection; owner stays root.
    for selection in [wm_s0, cm_s0] {
        send(
            &mut fx.app,
            &set_selection_owner_request(order, root, selection),
        );
        pump(inst);
        let error = read_reply(&mut fx.app, order).expect("BadAccess");
        assert!(
            approx_eq_event_error(&error, order, 10),
            "expected BadAccess"
        );
        send(&mut fx.xwm, &get_selection_owner_request(order, selection));
        pump(inst);
        let reply = read_reply(&mut fx.xwm, order).expect("owner reply");
        assert_eq!(
            order.u32([reply[8], reply[9], reply[10], reply[11]]),
            root,
            "owner changed after denied SetSelectionOwner"
        );
    }
    // The application watches PropertyNotify on the root so a rejected
    // delete that removed the property first would be observable.
    let mut cwa = Vec::new();
    cwa.extend_from_slice(&u32_bytes(order, root));
    cwa.extend_from_slice(&u32_bytes(order, 1 << 11));
    cwa.extend_from_slice(&u32_bytes(order, 1 << 22));
    send(&mut fx.app, &wire_request(order, 2, 0, &cwa));
    pump(inst);
    // Ordinary app cannot change or delete the protected root properties.
    for (_, atom_id) in &protected {
        send(
            &mut fx.app,
            &change_property_request(order, 0, root, *atom_id, atom_type, 32, &[7, 7, 7, 7]),
        );
        pump(inst);
        let error = read_reply(&mut fx.app, order).expect("BadAccess");
        assert!(approx_eq_event_error(&error, order, 10));
        send(&mut fx.xwm, &get_property_request(order, root, *atom_id));
        pump(inst);
        let reply = read_reply(&mut fx.xwm, order).expect("property reply");
        let (type_atom, format, count, data) = property_bytes(order, &reply);
        assert_eq!(type_atom, atom_type, "protected property type changed");
        assert_eq!(format, 32, "protected property format changed");
        assert_eq!(count, 1, "protected property item count changed");
        assert_eq!(
            &data[..4],
            &[1, 0, 0, 0],
            "protected property bytes changed"
        );
        send(&mut fx.app, &delete_property_request(order, root, *atom_id));
        pump(inst);
        let error = read_reply(&mut fx.app, order).expect("BadAccess delete");
        assert!(approx_eq_event_error(&error, order, 10));
        // The rejected delete changed nothing and produced no PropertyNotify.
        expect_no_packet(&mut fx.app);
        send(&mut fx.xwm, &get_property_request(order, root, *atom_id));
        pump(inst);
        let reply = read_reply(&mut fx.xwm, order).expect("property after denied delete");
        let (type_atom, format, count, data) = property_bytes(order, &reply);
        assert_eq!(type_atom, atom_type, "denied delete changed the type");
        assert_eq!(format, 32, "denied delete changed the format");
        assert_eq!(count, 1, "denied delete changed the item count");
        assert_eq!(&data[..4], &[1, 0, 0, 0], "denied delete changed the bytes");
    }
    // Non-protected root property may still be written by the XWM.
    send(&mut fx.xwm, &get_property_request(order, root, discuss));
    pump(inst);
    let reply = read_reply(&mut fx.xwm, order).expect("owner property reply");
    assert_eq!(reply[32], 9);

    // A managed client window: _NET_WM_DESKTOP is role-only.
    let wid = fx.app_base | 2;
    send(
        &mut fx.app,
        &create_window_request(order, wid, root, 0, 0, 50, 40, 0),
    );
    pump(inst);
    send(
        &mut fx.app,
        &change_property_request(order, 0, wid, wm_desktop, atom_type, 32, &[0, 0, 0, 0]),
    );
    pump(inst);
    let error = read_reply(&mut fx.app, order).expect("BadAccess desktop");
    assert!(approx_eq_event_error(&error, order, 10));
    send(
        &mut fx.xwm,
        &change_property_request(order, 0, wid, wm_desktop, atom_type, 32, &[2, 0, 0, 0]),
    );
    pump(inst);
    send(&mut fx.xwm, &get_property_request(order, wid, wm_desktop));
    pump(inst);
    let reply = read_reply(&mut fx.xwm, order).expect("desktop reply");
    assert_eq!(reply[32], 2);
    // The window owner may still write its own _NET_WM_NAME.
    let net_wm_name = intern(inst, &mut fx.app, order, b"_NET_WM_NAME");
    send(
        &mut fx.app,
        &change_property_request(order, 0, wid, net_wm_name, atom_type, 8, b"title"),
    );
    pump(inst);
    send(&mut fx.app, &get_property_request(order, wid, net_wm_name));
    pump(inst);
    let reply = read_reply(&mut fx.app, order).expect("name reply");
    assert_eq!(reply[0], 1);
    // No v2 events were produced by the isolation checks.
    assert!(next_v2(inst).is_none());
}

#[test]
fn window_requests__map_configure_resolve_and_stale_rules() {
    let mut fx = x02_fixture(0);
    let order = fx.order;
    let inst = fx.instance;
    let root = 0x0000_0025u32;
    let wid = fx.app_base | 2;
    send(
        &mut fx.app,
        &create_window_request(order, wid, root, 0, 0, 50, 40, 0),
    );
    pump(inst);
    // Map is deferred: map_state stays 0 and one request event is emitted.
    send(&mut fx.app, &map_request(order, wid));
    pump(inst);
    send(&mut fx.app, &get_window_attributes_request(order, wid));
    pump(inst);
    let reply = read_reply(&mut fx.app, order).expect("attrs");
    assert_eq!(map_state(order, &reply), 0, "unconsented map");
    let event = next_policy_event(inst).expect("map request event");
    assert_eq!(event.header.tag, 1);
    let request = unsafe { event.payload.window_request };
    assert_eq!(request.request_kind, 1);
    assert_eq!(request.xid, wid);
    assert_eq!(request.width, 50);
    assert_eq!(request.height, 40);
    assert_eq!(request.expected_state_version, 0);
    let window_generation = request.window_generation;
    let instance_generation = request.instance_generation;
    let request_id = request.request_id;

    // Wrong window generation is stale and leaves the request pending.
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            request_id,
            window_generation ^ 1,
            wid,
            (5, 6, 50, 40),
            0,
            0,
            0
        ),
        4
    );
    // Accept the map at a new geometry.
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            request_id,
            window_generation,
            wid,
            (10, 20, 80, 60),
            0,
            0,
            0
        ),
        0
    );
    // Duplicate resolve returns NOT_FOUND.
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            request_id,
            window_generation,
            wid,
            (10, 20, 80, 60),
            0,
            0,
            0
        ),
        5
    );
    send(&mut fx.app, &get_geometry_request(order, wid));
    pump(inst);
    let reply = read_reply(&mut fx.app, order).expect("geometry");
    assert_eq!(geometry(order, &reply), (10, 20, 80, 60));
    send(&mut fx.app, &get_window_attributes_request(order, wid));
    pump(inst);
    let reply = read_reply(&mut fx.app, order).expect("attrs");
    assert_eq!(map_state(order, &reply), 2, "accepted map is viewable");
    // Unknown request id and wrong instance generation.
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            99_999,
            window_generation,
            wid,
            (0, 0, 1, 1),
            0,
            0,
            0
        ),
        5
    );
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation ^ 1,
            request_id,
            window_generation,
            wid,
            (0, 0, 1, 1),
            0,
            0,
            0
        ),
        4
    );

    // Configure request: deferred, rejected with current-geometry ConfigureNotify.
    let configure = |order: ByteOrder, window: u32, x: i32, y: i32, w: u32, h: u32| {
        let mask: u16 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3);
        let mut body = Vec::new();
        body.extend_from_slice(&u32_bytes(order, window));
        body.extend_from_slice(&u16_bytes(order, mask));
        body.extend_from_slice(&u16_bytes(order, 0));
        body.extend_from_slice(&u32_bytes(order, x as u32));
        body.extend_from_slice(&u32_bytes(order, y as u32));
        body.extend_from_slice(&u32_bytes(order, w));
        body.extend_from_slice(&u32_bytes(order, h));
        wire_request(order, 12, 0, &body)
    };
    // App selects StructureNotify on its own window for ConfigureNotify.
    let mut attrs = Vec::new();
    attrs.extend_from_slice(&u32_bytes(order, wid));
    attrs.extend_from_slice(&u32_bytes(order, 1 << 11));
    attrs.extend_from_slice(&u32_bytes(order, 1 << 17));
    send(&mut fx.app, &wire_request(order, 2, 0, &attrs));
    pump(inst);
    send(&mut fx.app, &configure(order, wid, 70, 80, 90, 70));
    pump(inst);
    let event = next_policy_event(inst).expect("configure request");
    let request = unsafe { event.payload.window_request };
    assert_eq!(request.request_kind, 2);
    assert_eq!(
        (request.x, request.y, request.width, request.height),
        (70, 80, 90, 70)
    );
    let cfg_id = request.request_id;
    assert_eq!(
        resolve(
            inst,
            0,
            instance_generation,
            cfg_id,
            window_generation,
            wid,
            (0, 0, 0, 0),
            0,
            0,
            0
        ),
        0
    );
    let notice = read_event(&mut fx.app, order).expect("ConfigureNotify");
    assert_eq!(notice[0], 22, "ConfigureNotify type");
    assert_eq!(
        (
            order.u16([notice[16], notice[17]]) as i16,
            order.u16([notice[18], notice[19]]) as i16,
            order.u16([notice[20], notice[21]]),
            order.u16([notice[22], notice[23]])
        ),
        (10, 20, 80, 60),
        "rejected configure reports current geometry"
    );
    // Accept configure commits geometry.
    send(&mut fx.app, &configure(order, wid, 30, 40, 120, 90));
    pump(inst);
    let event = next_policy_event(inst).expect("configure request 2");
    let request = unsafe { event.payload.window_request };
    let cfg_id = request.request_id;
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            cfg_id,
            window_generation,
            wid,
            (30, 40, 120, 90),
            0,
            0,
            0
        ),
        0
    );
    let notice = read_event(&mut fx.app, order).expect("ConfigureNotify accepted");
    assert_eq!(notice[0], 22);
    send(&mut fx.app, &get_geometry_request(order, wid));
    pump(inst);
    let reply = read_reply(&mut fx.app, order).expect("geometry 2");
    assert_eq!(geometry(order, &reply), (30, 40, 120, 90));

    // Destroying a window with a pending request makes its resolve stale.
    send(&mut fx.app, &configure(order, wid, 1, 2, 30, 30));
    pump(inst);
    let event = next_policy_event(inst).expect("pending configure");
    let request = unsafe { event.payload.window_request };
    let pending_id = request.request_id;
    send(&mut fx.app, &destroy_request(order, wid));
    pump(inst);
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            pending_id,
            window_generation,
            wid,
            (1, 2, 30, 30),
            0,
            0,
            0
        ),
        4
    );
    // Old completion cannot alter a recreated XID.
    send(
        &mut fx.app,
        &create_window_request(order, wid, root, 0, 0, 40, 30, 0),
    );
    pump(inst);
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            pending_id,
            window_generation,
            wid,
            (1, 2, 30, 30),
            0,
            0,
            0
        ),
        4
    );
    send(&mut fx.app, &get_geometry_request(order, wid));
    pump(inst);
    let reply = read_reply(&mut fx.app, order).expect("recreated geometry");
    assert_eq!(geometry(order, &reply), (0, 0, 40, 30));
}

#[test]
fn ewmh_messages__validate_state_payloads_and_commit_resolved_state() {
    let mut fx = x02_fixture(0);
    let order = fx.order;
    let inst = fx.instance;
    let root = 0x0000_0025u32;
    let wid = fx.app_base | 2;
    send(
        &mut fx.app,
        &create_window_request(order, wid, root, 0, 0, 100, 80, 1 << 22),
    );
    pump(inst);
    send(&mut fx.app, &map_request(order, wid));
    pump(inst);
    let event = next_policy_event(inst).expect("map request");
    let request = unsafe { event.payload.window_request };
    let instance_generation = request.instance_generation;
    let window_generation = request.window_generation;
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            request.request_id,
            window_generation,
            wid,
            (0, 0, 100, 80),
            0,
            0,
            0
        ),
        0
    );
    let names: Vec<&[u8]> = vec![
        b"_NET_WM_STATE",
        b"_NET_WM_STATE_FULLSCREEN",
        b"_NET_WM_STATE_MAXIMIZED_VERT",
        b"_NET_WM_STATE_MAXIMIZED_HORZ",
        b"_NET_WM_STATE_HIDDEN",
        b"_NET_WM_STATE_DEMANDS_ATTENTION",
        b"_NET_SUPPORTED",
        b"WM_CHANGE_STATE",
        b"_NET_ACTIVE_WINDOW",
        b"_NET_CLOSE_WINDOW",
        b"WM_PROTOCOLS",
        b"WM_DELETE_WINDOW",
    ];
    let mut atoms = std::collections::BTreeMap::new();
    for name in names {
        let atom = intern(inst, &mut fx.app, order, name);
        atoms.insert(name.to_vec(), atom);
    }
    let state = atoms[b"_NET_WM_STATE".as_slice()];
    let fullscreen = atoms[b"_NET_WM_STATE_FULLSCREEN".as_slice()];
    let maximized = atoms[b"_NET_WM_STATE_MAXIMIZED_VERT".as_slice()];
    let unknown = atoms[b"_NET_SUPPORTED".as_slice()];
    let change_state = atoms[b"WM_CHANGE_STATE".as_slice()];
    let active = atoms[b"_NET_ACTIVE_WINDOW".as_slice()];
    let close = atoms[b"_NET_CLOSE_WINDOW".as_slice()];
    let mask = (1 << 20) | (1 << 19);

    // Valid single-state request: fullscreen, second slot None.
    let event = client_message(order, wid, state, [1, fullscreen, 0, 1, 0]);
    send(&mut fx.app, &send_event_request(order, root, mask, &event));
    pump(inst);
    let queued = next_policy_event(inst).expect("state request");
    assert_eq!(queued.header.tag, 1);
    let request = unsafe { queued.payload.window_request };
    assert_eq!(request.request_kind, 3);
    assert_eq!(request.requested_state, 1, "action add");
    assert_eq!(request.state_mask, 1, "fullscreen bit");
    assert_eq!(request.expected_state_version, 0);
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            request.request_id,
            window_generation,
            wid,
            (0, 0, 100, 80),
            1,
            1,
            0
        ),
        0
    );
    // Next request observes committed state version 1.
    let event = client_message(order, wid, state, [0, fullscreen, 0, 0, 0]);
    send(&mut fx.app, &send_event_request(order, root, mask, &event));
    pump(inst);
    let queued = next_policy_event(inst).expect("remove request");
    let request = unsafe { queued.payload.window_request };
    assert_eq!(request.expected_state_version, 1);
    assert_eq!(request.requested_state, 0, "action remove");
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            request.request_id,
            window_generation,
            wid,
            (0, 0, 100, 80),
            1,
            0,
            0
        ),
        0
    );
    // Invalid payloads: no ABI request; SendEvent remains a void success.
    let invalid_messages: Vec<[u32; 5]> = vec![
        [1, fullscreen, fullscreen, 1, 0], // duplicate atom
        [1, unknown, 0, 1, 0],             // unknown atom
        [1, 0, 0, 1, 0],                   // both slots None
        [3, fullscreen, 0, 1, 0],          // invalid action
        [1, fullscreen, 0, 3, 0],          // invalid source indication
        [1, fullscreen, unknown, 1, 0],    // unknown second atom
    ];
    for data in invalid_messages {
        let event = client_message(order, wid, state, data);
        send(&mut fx.app, &send_event_request(order, root, mask, &event));
        pump(inst);
        assert!(
            next_v2(inst).is_none(),
            "invalid _NET_WM_STATE produced a policy request: {data:?}"
        );
        // No property event may reach the window owner either.
        expect_no_packet(&mut fx.app);
    }
    // The rejected payloads left the state property absent and the committed
    // state unchanged (the next request still asks version 2).
    send(&mut fx.app, &get_property_request(order, wid, state));
    pump(inst);
    let reply = read_reply(&mut fx.app, order).expect("state property reply");
    assert_eq!(reply[1], 0, "invalid payload created a state property");
    assert_eq!(
        order.u32([reply[8], reply[9], reply[10], reply[11]]),
        0,
        "invalid payload gave the state property a type"
    );
    // Two supported, distinct state atoms are accepted.
    let event = client_message(order, wid, state, [1, fullscreen, maximized, 1, 0]);
    send(&mut fx.app, &send_event_request(order, root, mask, &event));
    pump(inst);
    let queued = next_policy_event(inst).expect("two-state request");
    let request = unsafe { queued.payload.window_request };
    assert_eq!(request.state_mask, 1 | 2);
    assert_eq!(
        request.expected_state_version, 2,
        "no invalid payload committed"
    );
    // Reject leaves state version unchanged (the next request still asks 2).
    assert_eq!(
        resolve(
            inst,
            0,
            instance_generation,
            request.request_id,
            window_generation,
            wid,
            (0, 0, 0, 0),
            0,
            0,
            0
        ),
        0
    );
    let event = client_message(order, wid, state, [1, fullscreen, 0, 1, 0]);
    send(&mut fx.app, &send_event_request(order, root, mask, &event));
    pump(inst);
    let queued = next_policy_event(inst).expect("after reject");
    let request = unsafe { queued.payload.window_request };
    assert_eq!(request.expected_state_version, 2);
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            request.request_id,
            window_generation,
            wid,
            (0, 0, 100, 80),
            1,
            1,
            0
        ),
        0
    );

    // WM_CHANGE_STATE IconicState becomes a minimize (hidden) state request.
    let event = client_message(order, wid, change_state, [3, 0, 0, 0, 0]);
    send(&mut fx.app, &send_event_request(order, root, mask, &event));
    pump(inst);
    let queued = next_policy_event(inst).expect("minimize request");
    let request = unsafe { queued.payload.window_request };
    assert_eq!(request.request_kind, 3);
    assert_eq!(request.requested_state, 1);
    assert_eq!(request.state_mask, 1 << 3);
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            request.request_id,
            window_generation,
            wid,
            (0, 0, 100, 80),
            1 << 3,
            1 << 3,
            0
        ),
        0
    );

    // _NET_ACTIVE_WINDOW becomes an activate request.
    let event = client_message(order, wid, active, [2, 0, 0, 0, 0]);
    send(&mut fx.app, &send_event_request(order, root, mask, &event));
    pump(inst);
    let queued = next_policy_event(inst).expect("activate request");
    let request = unsafe { queued.payload.window_request };
    assert_eq!(request.request_kind, 4);
    assert_eq!(
        resolve(
            inst,
            1,
            instance_generation,
            request.request_id,
            window_generation,
            wid,
            (0, 0, 100, 80),
            0,
            0,
            0
        ),
        0
    );

    // _NET_CLOSE_WINDOW produces a WINDOW_CLOSE_REQUEST with the window key
    // and a host monotonic timestamp.
    let event = client_message(order, wid, close, [0, 1, 0, 0, 0]);
    send(&mut fx.app, &send_event_request(order, root, mask, &event));
    pump(inst);
    let queued = next_policy_event(inst).expect("close request");
    assert_eq!(queued.header.tag, 2);
    let close = unsafe { queued.payload.window_close_request };
    assert_eq!(close.protocol, 1);
    assert_eq!(close.xid, wid);
    assert_eq!(close.window_generation, window_generation);
    assert_eq!(close.instance_generation, instance_generation);
    assert!(close.monotonic_ns > 0 || queued.header.monotonic_ns > 0);
}

#[test]
fn wm_delete_window__can_be_ignored_and_window_stays_mapped() {
    let mut fx = x02_fixture(0);
    let order = fx.order;
    let inst = fx.instance;
    let root = 0x0000_0025u32;
    let wid = fx.app_base | 2;
    send(
        &mut fx.app,
        &create_window_request(order, wid, root, 0, 0, 60, 50, 0),
    );
    pump(inst);
    send(&mut fx.app, &map_request(order, wid));
    pump(inst);
    let event = next_policy_event(inst).expect("map request");
    let request = unsafe { event.payload.window_request };
    assert_eq!(
        resolve(
            inst,
            1,
            request.instance_generation,
            request.request_id,
            request.window_generation,
            wid,
            (0, 0, 60, 50),
            0,
            0,
            0
        ),
        0
    );
    let protocols = intern(inst, &mut fx.xwm, order, b"WM_PROTOCOLS");
    let delete_window = intern(inst, &mut fx.xwm, order, b"WM_DELETE_WINDOW");
    // XWM sends WM_DELETE_WINDOW to the application with a zero event mask:
    // the destination window's creator receives it (C-143).
    let event = client_message(order, wid, protocols, [delete_window, 0, 0, 0, 0]);
    send(&mut fx.xwm, &send_event_request(order, wid, 0, &event));
    pump(inst);
    let delivered = read_event(&mut fx.app, order).expect("WM_DELETE_WINDOW");
    // `SendEvent` sets the synthetic bit on the delivered event.
    assert_eq!(
        delivered[0] & 0x7f,
        33,
        "ClientMessage delivered to the app"
    );
    assert_eq!(delivered[1], 32, "ClientMessage format");
    // The application ignores it; the window stays mapped.
    send(&mut fx.app, &get_window_attributes_request(order, wid));
    pump(inst);
    let reply = read_reply(&mut fx.app, order).expect("attrs");
    assert_eq!(
        map_state(order, &reply),
        2,
        "close request destroyed the window"
    );
}

#[test]
fn surface_events__follow_v2_lifecycle() {
    let mut fx = x02_fixture(0);
    let order = fx.order;
    let inst = fx.instance;
    let root = 0x0000_0025u32;
    let wid = fx.app_base | 2;
    send(
        &mut fx.app,
        &create_window_request(order, wid, root, 5, 6, 70, 60, 0),
    );
    pump(inst);
    // Create and override-redirect windows map directly; the managed window
    // is mapped via resolve.
    send(&mut fx.app, &map_request(order, wid));
    pump(inst);
    let event = next_policy_event(inst).expect("map request");
    let request = unsafe { event.payload.window_request };
    assert_eq!(
        resolve(
            inst,
            1,
            request.instance_generation,
            request.request_id,
            request.window_generation,
            wid,
            (5, 6, 70, 60),
            0,
            0,
            0
        ),
        0
    );
    // A suspended managed window emits CONFIGURE after map; drain until the
    // surface upsert of the root child appears.
    let mut saw_upsert = false;
    while let Some(event) = next_v2(inst) {
        if event.header.tag == 5 {
            let upsert = unsafe { event.payload.surface_upsert };
            assert_eq!(upsert.xid, wid);
            assert_eq!(
                (upsert.x, upsert.y, upsert.width, upsert.height),
                (5, 6, 70, 60)
            );
            assert_eq!(upsert.stacking, 0);
            saw_upsert = true;
        }
    }
    assert!(
        saw_upsert,
        "SURFACE_UPSERT was not emitted for the mapped root child"
    );
    send(&mut fx.app, &destroy_request(order, wid));
    pump(inst);
    let mut saw_destroy = false;
    while let Some(event) = next_v2(inst) {
        if event.header.tag == 7 {
            assert_eq!(event.header.xid, wid);
            saw_destroy = true;
        }
    }
    assert!(saw_destroy, "SURFACE_DESTROY was not emitted");
}

#[test]
fn xwm_resource_quota__limits_role_creations() {
    let mut config = base_config(COOKIE);
    config.max_clients = 8;
    config.max_xwm_resources = 1;
    config.enabled_profiles =
        xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_XWM_ICCCM_EWMH;
    let instance = create(&config);
    let order = ByteOrder::Little;
    let (mut xwm, xwm_base) =
        adopt_and_setup(instance, ROLE_XWM, order, COOKIE, true).expect("xwm");
    let (mut app, app_base) =
        open_app(instance, ROLE_APPLICATION, order, COOKIE, false).expect("app");
    // XWM creates one window: allowed; the second is BadAlloc.
    send(
        &mut xwm,
        &create_window_request(order, xwm_base | 2, 0x25, 0, 0, 10, 10, 0),
    );
    pump(instance);
    send(
        &mut xwm,
        &create_window_request(order, xwm_base | 3, 0x25, 0, 0, 10, 10, 0),
    );
    pump(instance);
    let error = read_reply(&mut xwm, order).expect("BadAlloc");
    assert!(
        approx_eq_event_error(&error, order, 11),
        "expected BadAlloc"
    );
    // The application is not affected by the XWM sub-quota.
    send(
        &mut app,
        &create_window_request(order, app_base | 2, 0x25, 0, 0, 10, 10, 0),
    );
    pump(instance);
    teardown(instance);
}

/// `(type, format, item count, raw bytes)` of a `GetProperty` reply.
fn property_bytes(order: ByteOrder, reply: &[u8]) -> (u32, u8, u32, Vec<u8>) {
    assert_eq!(reply[0], 1, "GetProperty reply");
    let type_atom = order.u32([reply[8], reply[9], reply[10], reply[11]]);
    let format = reply[1];
    let count = order.u32([reply[16], reply[17], reply[18], reply[19]]);
    (type_atom, format, count, reply[32..].to_vec())
}

/// Assert that no packet is pending on `stream` within a short window.
fn expect_no_packet(stream: &mut UnixStream) {
    stream
        .set_read_timeout(Some(Duration::from_millis(150)))
        .expect("timeout");
    let mut byte = [0u8; 1];
    match stream.read(&mut byte) {
        Err(error)
            if error.kind() == std::io::ErrorKind::WouldBlock
                || error.kind() == std::io::ErrorKind::TimedOut =>
        {
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .expect("timeout");
        }
        other => panic!("unexpected packet after a rejected payload: {other:?}"),
    }
}

const SOCK_DGRAM_RAW: i32 = 2;
const SOCK_SEQPACKET_RAW: i32 = 5;
const SOCK_STREAM_RAW: i32 = 1;
const AF_UNIX_RAW: i32 = 1;

extern "C" {
    fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
    fn socketpair(domain: i32, ty: i32, protocol: i32, sv: *mut i32) -> i32;
}

#[test]
fn adopt_client_v2__rejects_non_stream_descriptors() {
    let instance = create(&base_config(COOKIE));
    for socket_type in [SOCK_DGRAM_RAW, SOCK_SEQPACKET_RAW] {
        let mut pair = [0i32; 2];
        // SAFETY: two-descriptor array for `socketpair`.
        assert_eq!(
            unsafe { socketpair(AF_UNIX_RAW, socket_type, 0, pair.as_mut_ptr()) },
            0,
            "socketpair type {socket_type}"
        );
        // SAFETY: the descriptors are newly created and owned here.
        let (_peer, end) = unsafe {
            (
                UnixStream::from_raw_fd(pair[0]),
                UnixStream::from_raw_fd(pair[1]),
            )
        };
        let fd = end.into_raw_fd();
        assert_eq!(
            xsv_adopt_client_v2(instance, fd, ROLE_APPLICATION),
            3,
            "socket type {socket_type} was not rejected"
        );
        // SAFETY: the caller still owns the retained descriptor.
        assert!(
            unsafe { fcntl(fd, F_GETFD) } >= 0,
            "rejected descriptor was closed"
        );
        // SAFETY: close the retained test descriptor.
        drop(unsafe { UnixStream::from_raw_fd(fd) });
    }
    // An unconnected stream socket is also rejected and retained.
    // SAFETY: a plain descriptor syscall.
    let fd = unsafe { socket(AF_UNIX_RAW, SOCK_STREAM_RAW, 0) };
    assert!(fd >= 0, "socket");
    assert_eq!(xsv_adopt_client_v2(instance, fd, ROLE_APPLICATION), 3);
    // SAFETY: caller-owned descriptor.
    assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);
    // SAFETY: close the retained test descriptor.
    drop(unsafe { UnixStream::from_raw_fd(fd) });
    teardown(instance);
}

#[test]
fn output_overflow__disconnects_the_slow_client_from_another_connection() {
    let mut config = base_config(COOKIE);
    config.max_output_bytes = 200;
    let instance = create(&config);
    let mut slow = adopt(instance, ROLE_APPLICATION, ByteOrder::Little).expect("slow adopts");
    send(
        &mut slow,
        &setup_request(ByteOrder::Little, b"MIT-MAGIC-COOKIE-1", COOKIE),
    );
    pump(instance);
    let reply = read_setup(&mut slow, ByteOrder::Little).expect("slow setup");
    assert_eq!(reply.status, 1);
    // The slow client selects SubstructureNotify on the root and never reads.
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(ByteOrder::Little, 0x25));
    body.extend_from_slice(&u32_bytes(ByteOrder::Little, 1 << 11));
    body.extend_from_slice(&u32_bytes(ByteOrder::Little, 1 << 19));
    send(&mut slow, &wire_request(ByteOrder::Little, 2, 0, &body));
    pump(instance);
    let (mut healthy, base) =
        open_app(instance, ROLE_APPLICATION, ByteOrder::Little, COOKIE, false).expect("healthy");
    // The healthy client's creations fill the slow client's queue; the queue
    // bound is crossed by another connection's events, not by the slow one's
    // own requests.
    for index in 0..24u32 {
        send(
            &mut healthy,
            &create_window_request(ByteOrder::Little, base | (16 + index), 0x25, 0, 0, 8, 8, 0),
        );
    }
    for _ in 0..8 {
        pump(instance);
    }
    let mut drain = [0u8; 4096];
    slow.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    let mut closed = false;
    for _ in 0..16 {
        match slow.read(&mut drain) {
            Ok(0) => {
                closed = true;
                break;
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    assert!(
        closed,
        "a slow client pushed over the bound by another connection survived"
    );
    send(&mut healthy, &get_geometry_request(ByteOrder::Little, 0x25));
    pump(instance);
    let reply = read_reply(&mut healthy, ByteOrder::Little).expect("healthy reply");
    assert_eq!(geometry(ByteOrder::Little, &reply).2, 320);
    teardown(instance);
}

// ---------------------------------------------------- X04 software frames

/// `H = offsetof(xsv_event_v2, payload)` of the public record.
const EVENT_H: usize = EVENT_V2_PAYLOAD_OFFSET;
/// `M = H + sizeof(xsv_frame_descriptor_v2)`.
const EVENT_M: usize = EVENT_V2_PAYLOAD_OFFSET + FRAME_DESCRIPTOR_V2_BYTES;

#[test]
fn payload_bytes__covers_every_event_tag() {
    assert_eq!(v2_payload_bytes(EVENT_V2_WINDOW_REQUEST), Some(80));
    assert_eq!(v2_payload_bytes(EVENT_V2_WINDOW_CLOSE_REQUEST), Some(56));
    assert_eq!(v2_payload_bytes(EVENT_V2_SURFACE_UPSERT), Some(72));
    assert_eq!(v2_payload_bytes(EVENT_V2_SURFACE_HIDE), Some(0));
    assert_eq!(v2_payload_bytes(EVENT_V2_SURFACE_DESTROY), Some(0));
    assert_eq!(v2_payload_bytes(EVENT_V2_FRAME), Some(64));
    assert_eq!(
        v2_payload_bytes(EVENT_V2_BUFFER),
        Some(BUFFER_DESCRIPTOR_V2_BYTES)
    );
    assert_eq!(v2_payload_bytes(0), None);
    assert_eq!(v2_payload_bytes(10), None);
    // A missing record or instance is rejected before anything is touched.
    assert_eq!(
        xsv_next_event_v2(std::ptr::null_mut(), std::ptr::null_mut()),
        V2_INVALID
    );
    assert_eq!(
        xsv_buffer_done_v2(std::ptr::null_mut(), 1, BUFFER_PRESENTED, -1),
        V2_INVALID
    );
    // A v1 instance rejects the v2 return entry and consumes nothing.
    let cookie = COOKIE;
    let v1 = {
        let mut config: XsvConfig = unsafe { std::mem::zeroed() };
        config.v1.size = CONFIG_V1_BYTES as u32;
        config.v1.abi_version = 1;
        config.v1.root_width = 64;
        config.v1.root_height = 64;
        config.v1.max_clients = 1;
        config.v1.max_request_units = 4096;
        config.v1.max_pixmap_bytes = 1 << 20;
        config.v1.max_surfaces = 8;
        config.v1.frame_credit = 1;
        config.v1.max_leases = 4;
        config.v1.max_queued_input = 4;
        config.v1.max_output_bytes = 1 << 16;
        config.v1.cookie = cookie.as_ptr();
        config.v1.cookie_len = cookie.len() as u32;
        let mut out: *mut XsvInstance = std::ptr::null_mut();
        assert_eq!(xsv_create(&config, &mut out), 0, "v1 create");
        out
    };
    assert_eq!(
        xsv_buffer_done_v2(v1, 0, BUFFER_PRESENTED, -1),
        V2_INVALID,
        "a v2 return on a v1 instance is INVALID"
    );
    assert_eq!(xsv_stop(v1), 0, "stop");
    assert_eq!(xsv_destroy(v1), 0, "destroy");
}

/// Read one v2 event with an explicit capacity.
fn next_with_capacity(instance: *mut XsvInstance, capacity: usize) -> (u32, XsvEventV2) {
    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = capacity as u32;
    event.header.abi_version = 2;
    let code = xsv_next_event_v2(instance, &mut event);
    (code, event)
}

#[test]
fn software_frame__capacity_lease_and_teardown_matrix() {
    let cookie = COOKIE;
    let mut config = base_config(cookie);
    config.enabled_profiles = xserver_core::PROFILE_RENDER_ARGB;
    let instance = create(&config);
    let (mut app, base) = open_app(instance, ROLE_APPLICATION, ByteOrder::Little, cookie, false)
        .expect("application setup");
    let window = base | 1;
    send(
        &mut app,
        &create_window_request(
            ByteOrder::Little,
            window,
            xserver_core::setup::ROOT_WINDOW,
            0,
            0,
            24,
            24,
            0,
        ),
    );
    send(&mut app, &map_request(ByteOrder::Little, window));
    pump(instance);

    // The mapping notification precedes the frame.
    let upsert = next_v2(instance).expect("upsert");
    assert_eq!(
        upsert.header.tag,
        xserver_core::wm::EVENT_TAG_SURFACE_UPSERT
    );
    let frame_at_head = instance;
    let (code, record) = next_with_capacity(frame_at_head, EVENT_H - 1);
    assert_eq!(code, V2_INVALID, "a record below H is INVALID");
    assert_eq!(record.header.size, (EVENT_H - 1) as u32, "record preserved");
    let (code, record) = next_with_capacity(frame_at_head, EVENT_M - 1);
    assert_eq!(code, V2_LIMIT, "a capacity below M is LIMIT");
    assert_eq!(record.header.size, (EVENT_M - 1) as u32, "record preserved");
    let (code, record) = next_with_capacity(frame_at_head, EVENT_M);
    assert_eq!(code, V2_OK, "a capacity of M delivers the frame");
    assert_eq!(record.header.tag, EVENT_V2_FRAME);
    assert_eq!(record.header.flags, 0);
    assert_eq!(record.header.request_id, 0);
    assert_eq!(record.header.status, V2_OK);
    assert_eq!(record.header.fd_count, 0);
    let raw = unsafe { record.payload.frame };
    assert_eq!(raw.size, FRAME_DESCRIPTOR_V2_BYTES as u32);
    assert_eq!(raw.abi_version, 2);
    assert_eq!(raw.width, 24);
    assert_eq!(raw.height, 24);
    assert_eq!(raw.stride_bytes, 96);
    assert_eq!(raw.byte_len, 24 * 24 * 4);
    assert_eq!(raw.format, 1, "a depth-24 surface uses BGRX8888");
    assert!(!raw.pixels.is_null(), "the snapshot has readable pixels");
    assert!(raw.damage_count >= 1, "the first frame damages the surface");
    let token = raw.token;
    assert_ne!(token, 0, "the token is nonzero");

    // A fenced settle is invalid and keeps the lease; the settle is once.
    let (fd_a, fd_b) = UnixStream::pair().expect("socketpair");
    let raw_fd = {
        use std::os::unix::io::IntoRawFd;
        fd_a.into_raw_fd()
    };
    assert_eq!(
        xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, raw_fd),
        V2_INVALID,
        "a fenced FRAME settle is INVALID"
    );
    assert_eq!(
        xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1),
        V2_OK,
        "the active lease settles"
    );
    assert_eq!(
        xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1),
        xserver_core::wm::V2_NOT_FOUND,
        "a settled token is not found again"
    );
    assert_eq!(
        xsv_buffer_done_v2(instance, token, 9, -1),
        V2_INVALID,
        "an unknown outcome is INVALID"
    );
    assert_eq!(
        xsv_frame_done(instance, token, 1),
        3,
        "the v1 entry rejects a v2 instance"
    );
    drop(fd_b);
    // SAFETY: the descriptor came from `into_raw_fd` above and is not reused.
    unsafe { <UnixStream as std::os::unix::io::FromRawFd>::from_raw_fd(raw_fd) };

    // A delivered lease delays destroy; teardown retires it once.  A remap
    // sends a fresh `SURFACE_UPSERT` and a full-damage first frame.
    let _ = next_v2(instance);
    send(
        &mut app,
        &wire_request(
            ByteOrder::Little,
            10,
            0,
            &u32_bytes(ByteOrder::Little, window),
        ),
    );
    pump(instance);
    let _ = next_v2(instance);
    let _ = next_v2(instance);
    send(&mut app, &map_request(ByteOrder::Little, window));
    pump(instance);
    // `next_v2` settles what it reads, so the held lease needs the raw read.
    let mut held = 0u64;
    loop {
        let (code, event) = next_with_capacity(instance, std::mem::size_of::<XsvEventV2>());
        assert_eq!(code, V2_OK, "the remap streams events");
        if event.header.tag == EVENT_V2_FRAME {
            held = unsafe { event.payload.frame.token };
            break;
        }
    }
    assert_ne!(held, 0, "the remap delivers a frame");
    pump(instance);
    let _ = next_v2(instance);
    assert_eq!(xsv_stop(instance), 0, "stop");
    assert_eq!(
        xsv_destroy(instance),
        4,
        "an outstanding lease reports BUSY"
    );
    assert_eq!(
        xsv_buffer_done_v2(instance, held, BUFFER_DROPPED, -1),
        xserver_core::wm::V2_STALE,
        "a retired lease settles as STALE"
    );
    assert_eq!(
        xsv_buffer_done_v2(instance, held, BUFFER_DROPPED, -1),
        xserver_core::wm::V2_NOT_FOUND,
        "the retired lease settles once"
    );
    assert_eq!(xsv_destroy(instance), 0, "destroy after settlement");
}

// --------------------------------------------------- input_pairing_v2 ABI

fn pairing_config(x05: bool) -> XsvConfigV2 {
    let mut config = base_config(COOKIE);
    config.max_clients = 8;
    config.max_pending_events = 64;
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN
        | xserver_core::PROFILE_XWM_ICCCM_EWMH
        | if x05 {
            xserver_core::PROFILE_XI2_MODERN
        } else {
            0
        };
    config
}

fn create_pairing(config: &XsvConfigV2) -> *mut XsvInstance {
    let mut out = std::ptr::null_mut();
    let code = xsv_create_input_pairing_v2(config, &mut out);
    assert_eq!(code, 0, "pairing create returned {code}");
    assert!(!out.is_null(), "pairing create returned no instance");
    out
}

fn pairing_input(kind: u32, x: i32, y: i32, keycode: u32, button: u32, time: u64) -> XsvInput {
    XsvInput {
        size: INPUT_BYTES as u32,
        abi_version: 1,
        kind,
        flags: 0,
        x,
        y,
        keycode,
        button,
        time,
    }
}

#[test]
fn pairing_abi_requires_profiles_and_rejects_non_extension_instances() {
    let mut config = base_config(COOKIE);
    for profiles in [
        0,
        xserver_core::PROFILE_CORE_MODERN,
        xserver_core::PROFILE_XWM_ICCCM_EWMH,
    ] {
        config.enabled_profiles = profiles;
        let mut out = std::ptr::null_mut();
        assert_eq!(
            xsv_create_input_pairing_v2(&config, &mut out),
            3,
            "profiles {profiles:#x} must return XSV_V2_INVALID"
        );
        assert!(out.is_null(), "rejected create returned an instance");
    }
    let config = pairing_config(false);
    let pairing = create_pairing(&config);
    // SAFETY: live instance for this owner thread.
    assert!(unsafe { (*pairing).input_pairing });
    teardown(pairing);
    let config = pairing_config(true);
    let pairing = create_pairing(&config);
    // SAFETY: live instance for this owner thread.
    assert!(unsafe { (*pairing).server.host_input_enabled() });
    teardown(pairing);
    // Existing v2/symbol instances are not extension instances.
    let plain = create(&base_config(COOKIE));
    let input = pairing_input(2, 1, 1, 0, 1, 1);
    let mut id = 77u64;
    // SAFETY: live instance and stack record for this owner thread.
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(plain, &input, &mut id) },
        3
    );
    assert_eq!(id, 77);
    let finish = XsvPressFinishV2 {
        size: PRESS_FINISH_V2_BYTES as u32,
        abi_version: 2,
        press_id: 1,
        time_ms: 0,
        mode: 1,
        reserved: 0,
    };
    let mut result = XsvPressResultV2 {
        size: PRESS_RESULT_V2_BYTES as u32,
        abi_version: 2,
        outcome: 99,
        reason: 99,
        release_count: 99,
        reserved: 99,
    };
    // SAFETY: live instance and stack records for this owner thread.
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(plain, &finish, &mut result) },
        3
    );
    assert_eq!(
        (
            result.outcome,
            result.reason,
            result.release_count,
            result.reserved
        ),
        (99, 99, 99, 99)
    );
    teardown(plain);
}

#[test]
fn pairing_abi_null_and_malformed_records_are_invalid_without_side_effects() {
    assert_eq!(
        std::mem::size_of::<XsvPressFinishV2>(),
        PRESS_FINISH_V2_BYTES
    );
    assert_eq!(
        std::mem::size_of::<XsvPressResultV2>(),
        PRESS_RESULT_V2_BYTES
    );
    let instance = create_pairing(&pairing_config(false));
    let input = pairing_input(2, 1, 1, 0, 1, 1);
    let mut id = 55u64;
    // SAFETY: null combinations are safe by contract.
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(std::ptr::null_mut(), &input, &mut id) },
        3
    );
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(instance, std::ptr::null(), &mut id) },
        3
    );
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(instance, &input, std::ptr::null_mut()) },
        3
    );
    let bad_inputs = [
        pairing_input(0, 1, 1, 0, 1, 1),
        pairing_input(1, 1, 1, 0, 1, 1),
        pairing_input(3, 1, 1, 0, 1, 1),
        pairing_input(5, 1, 1, 0, 1, 1),
        pairing_input(6, 1, 1, 0, 1, 1),
        pairing_input(7, 1, 1, 0, 1, 1),
        pairing_input(99, 1, 1, 0, 1, 1),
        pairing_input(2, 1, 1, 0, 0, 1),
        pairing_input(2, 1, 1, 0, 256, 1),
        pairing_input(4, 1, 1, 0, 0, 1),
        pairing_input(4, 1, 1, 256, 0, 1),
        XsvInput {
            size: 8,
            ..pairing_input(2, 1, 1, 0, 1, 1)
        },
        XsvInput {
            abi_version: 2,
            ..pairing_input(2, 1, 1, 0, 1, 1)
        },
        XsvInput {
            flags: 1,
            ..pairing_input(2, 1, 1, 0, 1, 1)
        },
    ];
    for (index, bad) in bad_inputs.iter().enumerate() {
        // SAFETY: live instance and stack record for this owner thread.
        assert_eq!(
            unsafe { xsv_inject_tracked_press_v2(instance, bad, &mut id) },
            3,
            "malformed tracked input {index} was not XSV_INVALID"
        );
        assert_eq!(id, 55, "malformed input {index} changed press_id");
    }
    let finish = XsvPressFinishV2 {
        size: PRESS_FINISH_V2_BYTES as u32,
        abi_version: 2,
        press_id: 1,
        time_ms: 0,
        mode: 1,
        reserved: 0,
    };
    let mut result = XsvPressResultV2 {
        size: PRESS_RESULT_V2_BYTES as u32,
        abi_version: 2,
        outcome: 99,
        reason: 99,
        release_count: 99,
        reserved: 99,
    };
    // SAFETY: null combinations are safe by contract.
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(std::ptr::null_mut(), &finish, &mut result,) },
        3
    );
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(instance, std::ptr::null(), &mut result) },
        3
    );
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(instance, &finish, std::ptr::null_mut()) },
        3
    );
    let bad_finishes = [
        XsvPressFinishV2 { size: 31, ..finish },
        XsvPressFinishV2 {
            abi_version: 1,
            ..finish
        },
        XsvPressFinishV2 {
            press_id: 0,
            ..finish
        },
        XsvPressFinishV2 {
            reserved: 1,
            ..finish
        },
        XsvPressFinishV2 { mode: 0, ..finish },
        XsvPressFinishV2 { mode: 3, ..finish },
    ];
    for (index, bad) in bad_finishes.iter().enumerate() {
        // SAFETY: live instance and stack records for this owner thread.
        assert_eq!(
            unsafe { xsv_finish_tracked_press_v2(instance, bad, &mut result) },
            3,
            "malformed finish {index} was not XSV_INVALID"
        );
        assert_eq!(
            (
                result.outcome,
                result.reason,
                result.release_count,
                result.reserved
            ),
            (99, 99, 99, 99),
            "malformed finish {index} wrote result"
        );
    }
    let bad_results = [
        XsvPressResultV2 { size: 23, ..result },
        XsvPressResultV2 {
            abi_version: 1,
            ..result
        },
    ];
    for bad in &bad_results {
        // SAFETY: live instance and stack records for this owner thread.
        assert_eq!(
            unsafe { xsv_finish_tracked_press_v2(instance, &finish, bad as *const _ as *mut _) },
            3
        );
    }
    assert_eq!(
        (
            result.outcome,
            result.reason,
            result.release_count,
            result.reserved
        ),
        (99, 99, 99, 99)
    );
    teardown(instance);
}

#[test]
fn pairing_abi_state_limits_cancel_duplicate_and_cross_instance_credentials() {
    let mut config = pairing_config(false);
    config.max_queued_input = 1;
    let instance = create_pairing(&config);
    let other = create_pairing(&pairing_config(false));
    // SAFETY: live instances and stack records for this owner thread.
    let mut id = 88u64;
    let mut input = pairing_input(2, 10, 10, 0, 1, 1);
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(instance, &input, &mut id) },
        4,
        "inactive seat must be Busy"
    );
    assert_eq!(id, 88);
    let activate = pairing_input(6, 10, 10, 0, 0, 1);
    assert_eq!(unsafe { xsv_inject_input(instance, &activate) }, 0);
    pump(instance);
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(instance, &input, &mut id) },
        0
    );
    assert_ne!(id, 0);
    let first = id;
    let mut overflow_id = 99u64;
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(instance, &input, &mut overflow_id) },
        2,
        "full FIFO must be XSV_LIMIT"
    );
    assert_eq!(overflow_id, 99);
    let mut result = XsvPressResultV2 {
        size: PRESS_RESULT_V2_BYTES as u32,
        abi_version: 2,
        outcome: 99,
        reason: 99,
        release_count: 99,
        reserved: 99,
    };
    let finish = |press_id, mode| XsvPressFinishV2 {
        size: PRESS_FINISH_V2_BYTES as u32,
        abi_version: 2,
        press_id,
        time_ms: 5,
        mode,
        reserved: 0,
    };
    // SAFETY: live instance and stack records for this owner thread.
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(instance, &finish(first, 1), &mut result) },
        1,
        "undispatched press mode 1 must be XSV_AGAIN"
    );
    assert_eq!(
        (result.outcome, result.reason, result.release_count),
        (99, 99, 99)
    );
    // SAFETY: live instance and stack records for this owner thread.
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(instance, &finish(first, 2), &mut result) },
        0
    );
    assert_eq!(
        (
            result.outcome,
            result.reason,
            result.release_count,
            result.reserved
        ),
        (2, 1, 0, 0)
    );
    assert_eq!(
        (result.size, result.abi_version),
        (PRESS_RESULT_V2_BYTES as u32, 2)
    );
    // Cross-instance credential lookup fails.
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(other, &finish(first, 1), &mut result) },
        6
    );
    // A fresh press dispatches; a duplicate same-code press gets a credential
    // that expires at commit while the original down remains finishable.
    let mut second = 0u64;
    input = pairing_input(2, 10, 10, 0, 1, 2);
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(instance, &input, &mut second) },
        0
    );
    pump(instance);
    let mut duplicate = 0u64;
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(instance, &input, &mut duplicate) },
        0
    );
    assert_ne!(duplicate, second);
    pump(instance);
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(instance, &finish(duplicate, 1), &mut result) },
        6,
        "duplicate press credential did not expire at commit"
    );
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(instance, &finish(second, 1), &mut result) },
        0
    );
    assert_eq!(
        (
            result.outcome,
            result.reason,
            result.release_count,
            result.reserved
        ),
        (2, 3, 0, 0),
        "unproven recipient count must cancel with reason 3"
    );
    assert_eq!(unsafe { xsv_stop(instance) }, 0);
    assert_eq!(
        unsafe { xsv_inject_tracked_press_v2(instance, &input, &mut id) },
        3,
        "stopped instance must reject tracked press"
    );
    assert_eq!(
        unsafe { xsv_finish_tracked_press_v2(instance, &finish(second, 1), &mut result) },
        3,
        "stopped instance must reject finish"
    );
    assert_eq!(xsv_destroy(instance), 0);
    teardown(other);
}

#[test]
fn pairing_abi_live_cross_instance_rejects_and_duplicate_press_sends_no_second_event() {
    let order = ByteOrder::Little;
    let instance = create_pairing(&pairing_config(false));
    let other = create_pairing(&pairing_config(false));
    let (mut client, base) =
        open_app(instance, ROLE_APPLICATION, order, COOKIE, false).expect("open app");
    let window = base | 0x300;
    send(
        &mut client,
        &create_window_request(order, window, 0x25, 10, 10, 80, 80, (1 << 0) | (1 << 1)),
    );
    let mut override_body = Vec::new();
    override_body.extend_from_slice(&u32_bytes(order, window));
    override_body.extend_from_slice(&u32_bytes(order, 1 << 9));
    override_body.extend_from_slice(&u32_bytes(order, 1));
    send(&mut client, &wire_request(order, 2, 0, &override_body));
    send(&mut client, &map_request(order, window));
    pump(instance);
    let activate = pairing_input(6, 10, 10, 0, 0, 1);
    assert_eq!(xsv_inject_input(instance, &activate), 0);
    pump(instance);
    let mut focus_body = Vec::new();
    focus_body.extend_from_slice(&u32_bytes(order, window));
    focus_body.extend_from_slice(&u32_bytes(order, 0));
    send(&mut client, &wire_request(order, 42, 1, &focus_body));
    pump(instance);

    let input = pairing_input(4, 10, 10, 38, 0, 10);
    let mut press_id = 0u64;
    assert_eq!(
        xsv_inject_tracked_press_v2(instance, &input, &mut press_id),
        0
    );
    assert_ne!(press_id, 0);
    pump(instance);
    let press = read_event(&mut client, order).expect("KeyPress event");
    assert_eq!(
        (press[0], press[1]),
        (2, 38),
        "tracked press did not reach the independent client"
    );

    // A duplicate same-code press gets a credential that expires at commit and
    // adds no second press event or recipient.
    let mut duplicate = 0u64;
    assert_eq!(
        xsv_inject_tracked_press_v2(instance, &input, &mut duplicate),
        0
    );
    assert_ne!(duplicate, press_id);
    pump(instance);
    send(&mut client, &get_geometry_request(order, 0x25));
    pump(instance);
    let barrier = read_packet(&mut client, order).expect("geometry barrier");
    assert_eq!(
        barrier[0], 1,
        "duplicate press emitted a second event before the reply barrier"
    );
    let finish = |press_id, mode| XsvPressFinishV2 {
        size: PRESS_FINISH_V2_BYTES as u32,
        abi_version: 2,
        press_id,
        time_ms: 12,
        mode,
        reserved: 0,
    };
    let mut result = XsvPressResultV2 {
        size: PRESS_RESULT_V2_BYTES as u32,
        abi_version: 2,
        outcome: 99,
        reason: 99,
        release_count: 99,
        reserved: 99,
    };
    assert_eq!(
        xsv_finish_tracked_press_v2(instance, &finish(duplicate, 1), &mut result),
        6
    );
    assert_eq!(
        (
            result.outcome,
            result.reason,
            result.release_count,
            result.reserved
        ),
        (99, 99, 99, 99)
    );

    // The other instance has its own live clients and still rejects this
    // instance's still-valid credential without consuming it.
    let (mut other_client, other_base) =
        open_app(other, ROLE_APPLICATION, order, COOKIE, false).expect("open other app");
    let other_window = other_base | 0x400;
    send(
        &mut other_client,
        &create_window_request(
            order,
            other_window,
            0x25,
            10,
            10,
            80,
            80,
            (1 << 0) | (1 << 1),
        ),
    );
    send(&mut other_client, &map_request(order, other_window));
    pump(other);
    assert_eq!(
        xsv_finish_tracked_press_v2(other, &finish(press_id, 1), &mut result),
        6,
        "live credential from another instance must be XSV_NOT_FOUND"
    );
    assert_eq!(
        (
            result.outcome,
            result.reason,
            result.release_count,
            result.reserved
        ),
        (99, 99, 99, 99)
    );
    send(&mut client, &get_geometry_request(order, 0x25));
    pump(instance);
    let barrier = read_packet(&mut client, order).expect("no release after foreign finish");
    assert_eq!(
        barrier[0], 1,
        "foreign finish emitted an event on the original instance"
    );

    assert_eq!(
        xsv_finish_tracked_press_v2(instance, &finish(press_id, 1), &mut result),
        0
    );
    assert_eq!(
        (
            result.outcome,
            result.reason,
            result.release_count,
            result.reserved
        ),
        (1, 0, 1, 0)
    );
    pump(instance);
    let release = read_event(&mut client, order).expect("KeyRelease event");
    assert_eq!(
        (release[0], release[1]),
        (3, 38),
        "paired KeyRelease did not reach the original client"
    );
    send(&mut client, &get_geometry_request(order, 0x25));
    pump(instance);
    let barrier = read_packet(&mut client, order).expect("post-release barrier");
    assert_eq!(
        barrier[0], 1,
        "a duplicate recipient or second release was queued"
    );
    drop(client);
    drop(other_client);
    teardown(instance);
    teardown(other);
}

fn host_input_record(kind: u32, device_id: u32, detail: u32, delta: i64) -> XsvX05InputV2 {
    XsvX05InputV2 {
        size: 48,
        abi_version: 2,
        kind,
        device_id,
        time_ms: 10,
        root_x: 0,
        root_y: 0,
        detail,
        reserved: 0,
        delta,
    }
}

fn empty_host_input_keymap(revision: u64) -> XsvX05KeymapV2 {
    let mut keymap: XsvX05KeymapV2 = unsafe { std::mem::zeroed() };
    keymap.size = 20_984;
    keymap.abi_version = 2;
    keymap.num_groups = 1;
    keymap.revision = revision;
    keymap.group_names[0][..4].copy_from_slice(b"Test");
    keymap
}

fn named_host_input_keymap(revision: u64, names: &[&[u8]]) -> XsvX05KeymapV2 {
    let mut keymap = empty_host_input_keymap(revision);
    keymap.num_groups = names.len() as u32;
    keymap.group_names = [[0u8; 32]; 4];
    for (slot, name) in keymap.group_names.iter_mut().zip(names) {
        slot[..name.len()].copy_from_slice(name);
    }
    keymap
}

fn query_extension_identity(
    instance: *mut XsvInstance,
    stream: &mut UnixStream,
    order: ByteOrder,
    name: &[u8],
) -> (u8, u8) {
    let mut body = Vec::new();
    body.extend_from_slice(&u16_bytes(order, name.len() as u16));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(name);
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    send(stream, &wire_request(order, 98, 0, &body));
    pump(instance);
    let reply = read_reply(stream, order).expect("QueryExtension reply");
    assert_eq!(reply[0], 1, "QueryExtension did not reply");
    assert_eq!(reply[8], 1, "extension was not present");
    (reply[9], reply[10])
}

fn select_xkb_keymap_notifications(
    instance: *mut XsvInstance,
    stream: &mut UnixStream,
    order: ByteOrder,
    major: u8,
) {
    let mut use_extension = Vec::new();
    use_extension.extend_from_slice(&u16_bytes(order, 1));
    use_extension.extend_from_slice(&u16_bytes(order, 0));
    send(stream, &wire_request(order, major, 0, &use_extension));
    pump(instance);
    let reply = read_reply(stream, order).expect("XKB UseExtension reply");
    assert!(
        reply[0] == 1 && reply[8] == 1,
        "XKB UseExtension was refused: {:?}",
        reply.get(0..10)
    );

    const AFFECT_MAP: u16 = 1 << 1;
    const AFFECT_STATE: u16 = 1 << 2;
    const AFFECT_NAMES: u16 = 1 << 6;
    let affect = AFFECT_MAP | AFFECT_STATE | AFFECT_NAMES;
    let mut select = Vec::new();
    // XKB `UseCoreKbd` deviceSpec.
    select.extend_from_slice(&u16_bytes(order, 0x0100));
    select.extend_from_slice(&u16_bytes(order, affect));
    select.extend_from_slice(&u16_bytes(order, 0));
    select.extend_from_slice(&u16_bytes(order, affect));
    select.extend_from_slice(&u16_bytes(order, 0x3));
    select.extend_from_slice(&u16_bytes(order, 0x2));
    send(stream, &wire_request(order, major, 1, &select));
}

fn read_until_barrier_reply(
    instance: *mut XsvInstance,
    stream: &mut UnixStream,
    order: ByteOrder,
) -> Vec<Vec<u8>> {
    send(stream, &wire_request(order, 43, 0, &[]));
    pump(instance);
    let mut events = Vec::new();
    loop {
        let packet = read_packet(stream, order).expect("barrier packet");
        if packet[0] == 1 {
            return events;
        }
        events.push(packet);
    }
}

fn intern_only_if_exists(
    instance: *mut XsvInstance,
    stream: &mut UnixStream,
    order: ByteOrder,
    name: &[u8],
) -> u32 {
    let mut body = Vec::new();
    body.extend_from_slice(&u16_bytes(order, name.len() as u16));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(name);
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    send(stream, &wire_request(order, 16, 1, &body));
    pump(instance);
    let reply = read_reply(stream, order).expect("InternAtom reply");
    assert_eq!(reply[0], 1, "InternAtom did not reply");
    order.u32([reply[8], reply[9], reply[10], reply[11]])
}

#[test]
fn x05_keymap_atom_limit_preserves_map_revision_atoms_and_notifications() {
    let instance = create_pairing(&pairing_config(true));
    let order = ByteOrder::Little;
    let (mut stream, _base) = adopt_and_setup(instance, ROLE_APPLICATION, order, COOKIE, false)
        .expect("adopt pairing client");
    let (xkb_major, xkb_event) =
        query_extension_identity(instance, &mut stream, order, b"XKEYBOARD");
    select_xkb_keymap_notifications(instance, &mut stream, order, xkb_major);
    let events = read_until_barrier_reply(instance, &mut stream, order);
    assert!(
        events.is_empty(),
        "setup emitted unexpected events: {events:?}"
    );

    let first = named_host_input_keymap(1, &[b"Test"]);
    // SAFETY: live pairing instance and stack record; the seat is inactive.
    assert_eq!(unsafe { xsv_set_x05_keymap_v2(instance, &first) }, 0);
    let notifications = read_until_barrier_reply(instance, &mut stream, order);
    assert_eq!(
        notifications.len(),
        3,
        "successful keymap replacement notifications: {notifications:?}"
    );
    assert_eq!(notifications[0][0], 34, "MappingNotify missing first");
    assert_eq!(
        notifications[0][4], 1,
        "MappingNotify was not MappingKeyboard"
    );
    let xkb_types: Vec<u8> = notifications[1..]
        .iter()
        .map(|packet| {
            assert_eq!(packet[0], xkb_event, "unexpected XKB event: {packet:?}");
            packet[1]
        })
        .collect();
    assert!(
        xkb_types.contains(&1) && xkb_types.contains(&6),
        "MapNotify/NamesNotify missing: {xkb_types:?}"
    );

    // SAFETY: instance is valid and no borrow is held across the test hook.
    let old_keymap = unsafe { (*instance).server.test_host_input_keymap().clone() };
    assert_eq!(old_keymap.revision, 1);
    assert_eq!(old_keymap.num_groups, 1);
    let test_atom =
        unsafe { (*instance).server.test_atom_id(b"Test") }.expect("installed group atom");
    // SAFETY: test hook on the owning thread.
    unsafe { (*instance).server.test_leave_one_atom() };

    let two_new = named_host_input_keymap(2, &[b"Third", b"Fourth"]);
    // SAFETY: live pairing instance and stack record.
    assert_eq!(
        unsafe { xsv_set_x05_keymap_v2(instance, &two_new) },
        2,
        "two new group names should report XSV_LIMIT"
    );
    let notifications = read_until_barrier_reply(instance, &mut stream, order);
    assert!(
        notifications.is_empty(),
        "failed keymap replacement emitted notifications: {notifications:?}"
    );
    // SAFETY: instance is valid and no borrow is held across FFI calls.
    let current = unsafe { (*instance).server.test_host_input_keymap().clone() };
    assert_eq!(
        current, old_keymap,
        "failed keymap replacement changed the committed map"
    );
    assert_eq!(current.revision, 1, "failed replacement advanced revision");
    // SAFETY: test accessors on the owning thread.
    let third_atom = unsafe { (*instance).server.test_atom_id(b"Third") };
    let fourth_atom = unsafe { (*instance).server.test_atom_id(b"Fourth") };
    assert_eq!(
        unsafe { (*instance).server.test_atom_id(b"Test") },
        Some(test_atom),
        "old group atom changed"
    );
    assert_eq!(third_atom, None, "failed replacement leaked Third atom");
    assert_eq!(fourth_atom, None, "failed replacement leaked Fourth atom");

    // The Atom table visible to an independent client is unchanged too.
    assert_eq!(
        intern_only_if_exists(instance, &mut stream, order, b"Third"),
        0,
        "client InternAtom observed a leaked Third atom"
    );
    assert_eq!(
        intern_only_if_exists(instance, &mut stream, order, b"Fourth"),
        0,
        "client InternAtom observed a leaked Fourth atom"
    );
    assert_eq!(
        intern_only_if_exists(instance, &mut stream, order, b"Test"),
        test_atom,
        "client InternAtom lost the old Test atom"
    );

    // One atom is enough for a single new group name, which proves the failed
    // transaction released no IDs and the old revision was still 1.
    let retry = named_host_input_keymap(2, &[b"Third"]);
    // SAFETY: live pairing instance and stack record.
    assert_eq!(
        unsafe { xsv_set_x05_keymap_v2(instance, &retry) },
        0,
        "single new group name did not fit the remaining atom"
    );
    let notifications = read_until_barrier_reply(instance, &mut stream, order);
    assert_eq!(
        notifications.len(),
        2,
        "renamed keymap notifications: {notifications:?}"
    );
    assert_eq!(notifications[0][0], 34, "MappingNotify missing on rename");
    assert_eq!(
        notifications[1][0], xkb_event,
        "NamesNotify missing on rename"
    );
    assert_eq!(notifications[1][1], 6, "rename emitted the wrong XKB event");
    // SAFETY: instance is valid and no borrow is held across FFI calls.
    assert_eq!(
        unsafe { (*instance).server.test_host_input_keymap().revision },
        2
    );
    assert!(
        unsafe { (*instance).server.test_atom_id(b"Third") }.is_some(),
        "accepted retry did not intern its group atom"
    );
    assert_eq!(
        unsafe { (*instance).server.test_atom_id(b"Fourth") },
        None,
        "accepted retry interned the rejected name"
    );
    teardown(instance);
}

#[test]
fn host_input_records_match_layout_and_validate_without_creating_state() {
    assert_eq!(std::mem::size_of::<XsvX05InputV2>(), 48);
    assert_eq!(std::mem::size_of::<XsvX05KeyGroupV2>(), 20);
    assert_eq!(std::mem::size_of::<XsvX05KeyV2>(), 84);
    assert_eq!(std::mem::size_of::<XsvX05KeymapV2>(), 20_984);

    let instance = create_pairing(&pairing_config(true));
    let plain = create_pairing(&pairing_config(false));
    let motion = host_input_record(1, 4, 0, 0);
    let revoke = host_input_record(11, 4, 0, 0);
    let mut id = 77u64;
    // SAFETY: null combinations are rejected before dereferencing.
    assert_eq!(
        unsafe { xsv_submit_x05_input_v2(std::ptr::null_mut(), &motion, &mut id) },
        3
    );
    assert_eq!(
        unsafe { xsv_submit_x05_input_v2(instance, std::ptr::null(), &mut id) },
        3
    );
    // SAFETY: valid instance and stack record; the seat is inactive.
    assert_eq!(
        unsafe { xsv_submit_x05_input_v2(instance, &motion, std::ptr::null_mut()) },
        4
    );
    assert_eq!(
        unsafe { xsv_submit_x05_input_v2(instance, &revoke, std::ptr::null_mut()) },
        6
    );
    assert_eq!(id, 77);

    let bad_records = [
        XsvX05InputV2 { size: 47, ..motion },
        XsvX05InputV2 {
            abi_version: 1,
            ..motion
        },
        XsvX05InputV2 { kind: 0, ..motion },
        XsvX05InputV2 {
            device_id: 0,
            ..motion
        },
        XsvX05InputV2 {
            reserved: 1,
            ..motion
        },
        XsvX05InputV2 {
            root_x: 1,
            ..revoke
        },
        XsvX05InputV2 {
            detail: 1,
            ..motion
        },
    ];
    for (index, bad) in bad_records.iter().enumerate() {
        // SAFETY: live instance and stack records.
        assert_eq!(
            unsafe { xsv_submit_x05_input_v2(instance, bad, std::ptr::null_mut()) },
            3,
            "bad X05 record {index} was not XSV_INVALID"
        );
    }
    let master_press = host_input_record(2, 2, 1, 0);
    // SAFETY: a non-null credential on a fixed master is a parameter error.
    assert_eq!(
        unsafe { xsv_submit_x05_input_v2(instance, &master_press, &mut id) },
        3
    );
    assert_eq!(id, 77);

    let mut keymap = empty_host_input_keymap(1);
    // SAFETY: a non-active seat may preset the map.
    assert_eq!(unsafe { xsv_set_x05_keymap_v2(instance, &keymap) }, 0);
    assert_eq!(unsafe { xsv_set_x05_keymap_v2(instance, &keymap) }, 3);
    let mut bad = keymap;
    bad.revision = 2;
    bad.reserved = 1;
    assert_eq!(unsafe { xsv_set_x05_keymap_v2(instance, &bad) }, 3);
    bad.reserved = 0;
    bad.keys[0].reserved[0] = 1;
    assert_eq!(unsafe { xsv_set_x05_keymap_v2(instance, &bad) }, 3);

    // A valid record reaches state validation only on an X05 instance.
    let keymap = empty_host_input_keymap(3);
    // SAFETY: live instances and stack record.
    assert_eq!(unsafe { xsv_set_x05_keymap_v2(plain, &keymap) }, 3);
    // SAFETY: activate the seat, then exercise the record path.
    let activate = pairing_input(6, 10, 10, 0, 0, 20);
    assert_eq!(unsafe { xsv_inject_input(instance, &activate) }, 0);
    pump(instance);
    let mut grant = host_input_record(10, 4, 1, 0);
    grant.time_ms = 21;
    assert_eq!(
        unsafe { xsv_submit_x05_input_v2(instance, &grant, std::ptr::null_mut()) },
        0
    );
    let mut move_pointer = host_input_record(1, 4, 0, 0);
    move_pointer.time_ms = 22;
    assert_eq!(
        unsafe { xsv_submit_x05_input_v2(instance, &move_pointer, std::ptr::null_mut()) },
        0
    );
    assert_eq!(
        unsafe { xsv_submit_x05_input_v2(instance, &revoke, std::ptr::null_mut()) },
        0
    );
    teardown(instance);
    teardown(plain);
}
