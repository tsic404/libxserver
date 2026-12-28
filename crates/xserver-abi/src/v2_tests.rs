//! ABI major 2 tests covering bounds, adoption and window policy.

use super::*;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::io::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use xserver_core::wm::V2_AGAIN;
use xserver_wire::ByteOrder;

const COOKIE: &[u8] = b"v2-cookie";

fn base_config(cookie: &[u8]) -> XsvCreateConfigV2 {
    XsvCreateConfigV2 {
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
        xresource_name_len: 0,
        xresource_name: std::ptr::null(),
    }
}

fn try_create(config: &XsvCreateConfigV2) -> Result<*mut XsvInstance, u32> {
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

fn create(config: &XsvCreateConfigV2) -> *mut XsvInstance {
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

fn read_exact_pumping(
    instance: *mut XsvInstance,
    stream: &mut UnixStream,
    buffer: &mut [u8],
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut filled = 0;
    while filled < buffer.len() {
        match stream.read(&mut buffer[filled..]) {
            Ok(0) => return Err("unexpected eof".to_string()),
            Ok(count) => filled += count,
            Err(error)
                if error.kind() == ErrorKind::WouldBlock || error.kind() == ErrorKind::TimedOut =>
            {
                if std::time::Instant::now() >= deadline {
                    return Err("timed out waiting for reply".to_string());
                }
                pump(instance);
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

fn read_reply_pumping(
    instance: *mut XsvInstance,
    stream: &mut UnixStream,
    order: ByteOrder,
) -> Result<Vec<u8>, String> {
    stream
        .set_read_timeout(Some(Duration::from_millis(50)))
        .map_err(|error| error.to_string())?;
    let mut head = [0u8; 8];
    read_exact_pumping(instance, stream, &mut head)?;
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
        read_exact_pumping(instance, stream, &mut rest)?;
        packet.extend_from_slice(&rest);
    }
    Ok(packet)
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

/// Large requests can exceed the socket buffer, so they are written in
/// bounded chunks while the server is dispatched between chunks.
fn send_dispatch(instance: *mut XsvInstance, stream: &mut UnixStream, bytes: &[u8]) {
    for chunk in bytes.chunks(16 * 1024) {
        stream.write_all(chunk).expect("write request");
        pump(instance);
    }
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

/// Settle any delivered software frame the helper dequeued: these window tests
/// read window and surface events, while the frame lease carriers cover returning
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
    let mut cases: Vec<(&str, Box<dyn Fn(&mut XsvCreateConfigV2)>)> = Vec::new();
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
        "reserved profile bit 9",
        Box::new(|c| c.enabled_profiles = 1 << 9),
    ));
    cases.push((
        "xwm without core_modern",
        Box::new(|c| c.enabled_profiles = 1 << 1),
    ));
    cases.push((
        "unsupported profile",
        Box::new(|c| c.enabled_profiles = 1 << 4),
    ));
    cases.push((
        "unsupported timeline profile",
        Box::new(|c| c.enabled_profiles = 1 << 5),
    ));
    for (name, mutate) in cases {
        let mut config = base;
        mutate(&mut config);
        let code = try_create(&config).expect_err(name);
        assert_eq!(code, 3, "{name}: expected XSV_V2_INVALID");
    }
    // The `render_argb` and `shm_fd` profiles are implemented: creation
    // succeeds and the instance keeps both the RENDER and MIT-SHM request
    // sets the profile depends on.
    let mut argb = base;
    argb.enabled_profiles = (1 << 2) | (1 << 8);
    let instance = create(&argb);
    teardown(instance);
    let mut present = base;
    present.enabled_profiles = 1 << 3;
    let instance = create(&present);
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

struct ProfileFixture {
    instance: *mut XsvInstance,
    xwm: UnixStream,
    app: UnixStream,
    order: ByteOrder,
    app_base: u32,
}

impl Drop for ProfileFixture {
    fn drop(&mut self) {
        assert_eq!(xsv_stop(self.instance), 0);
        assert_eq!(xsv_destroy(self.instance), 0);
    }
}

fn profile_fixture(profiles_extra: u64) -> ProfileFixture {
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
    ProfileFixture {
        instance,
        xwm,
        app,
        order,
        app_base,
    }
}

#[test]
fn role_isolation__protects_selections_and_root_properties() {
    let mut fx = profile_fixture(0);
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
    let atom = |fx: &mut ProfileFixture, name: &[u8]| intern(fx.instance, &mut fx.app, order, name);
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
    let mut fx = profile_fixture(0);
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
    let mut fx = profile_fixture(0);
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
    let mut fx = profile_fixture(0);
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
    let mut fx = profile_fixture(0);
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

// ---------------------------------------------------- software frames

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

fn client_ref_record() -> XsvClientRefV2 {
    XsvClientRefV2 {
        size: CLIENT_REF_V2_BYTES as u32,
        abi_version: 2,
        instance_generation: 0,
        connection_ref: 0,
    }
}

fn origin_record() -> XsvEventOriginV2 {
    XsvEventOriginV2 {
        size: EVENT_ORIGIN_V2_BYTES as u32,
        abi_version: 2,
        window_generation: 0,
        window_owner_ref: 0,
        request_client_ref: 0,
    }
}

fn setup_base(order: ByteOrder, reply: &SetupReply) -> u32 {
    assert_eq!(reply.status, 1, "setup failed");
    order.u32([
        reply.bytes[12],
        reply.bytes[13],
        reply.bytes[14],
        reply.bytes[15],
    ])
}

fn adopt_application_ref(instance: *mut XsvInstance) -> Result<(UnixStream, XsvClientRefV2), u32> {
    let (server_end, client_end) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    let mut reference = client_ref_record();
    let code = xsv_adopt_application_ref_v2(instance, fd, &mut reference);
    if code == V2_OK {
        assert_eq!(reference.size, CLIENT_REF_V2_BYTES as u32);
        assert_eq!(reference.abi_version, 2);
        assert_ne!(reference.connection_ref, 0);
        Ok((client_end, reference))
    } else {
        assert!(
            unsafe { fcntl(fd, F_GETFD) } >= 0,
            "failed ref adopt closed the caller's fd"
        );
        drop(unsafe { UnixStream::from_raw_fd(fd) });
        Err(code)
    }
}

fn adopt_ref_and_setup(
    instance: *mut XsvInstance,
    order: ByteOrder,
    cookie: &[u8],
    empty: bool,
) -> Result<(UnixStream, XsvClientRefV2, u32), String> {
    let (mut stream, reference) =
        adopt_application_ref(instance).map_err(|code| format!("ref adopt failed {code}"))?;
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
    let base = setup_base(order, &reply);
    Ok((stream, reference, base))
}

fn next_origin_with_capacities(
    instance: *mut XsvInstance,
    event_capacity: usize,
    origin_capacity: usize,
) -> (u32, XsvEventV2, XsvEventOriginV2) {
    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = event_capacity as u32;
    event.header.abi_version = 2;
    let mut origin = origin_record();
    origin.size = origin_capacity as u32;
    let code = xsv_next_event_origin_v2(instance, &mut event, &mut origin);
    if code == V2_OK {
        settle_frame(instance, &event);
    }
    (code, event, origin)
}

fn next_origin(instance: *mut XsvInstance) -> Option<(XsvEventV2, XsvEventOriginV2)> {
    let (code, event, origin) = next_origin_with_capacities(
        instance,
        std::mem::size_of::<XsvEventV2>(),
        std::mem::size_of::<XsvEventOriginV2>(),
    );
    if code == V2_OK {
        Some((event, origin))
    } else {
        assert_eq!(
            code, V2_AGAIN,
            "unexpected next_event_origin_v2 status {code}"
        );
        None
    }
}

fn drain_origin_events(instance: *mut XsvInstance) -> Vec<(XsvEventV2, XsvEventOriginV2)> {
    let mut events = Vec::new();
    while let Some(event) = next_origin(instance) {
        events.push(event);
    }
    events
}

#[test]
fn application_refs__issue_track_setup_state_and_value_generation() {
    let order = ByteOrder::Little;
    let cookie = COOKIE;
    let mut config = base_config(cookie);
    config.max_clients = 2;
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_RENDER_ARGB;
    let inst = create(&config);

    let (mut stream_a, reference_a) = adopt_application_ref(inst).expect("adopt A");
    assert_eq!(
        xsv_client_ref_state_v2(inst, &reference_a),
        V2_AGAIN,
        "an adopted connection is AGAIN until Setup completes"
    );
    let (mut stream_b, reference_b) = adopt_application_ref(inst).expect("adopt B");
    assert_ne!(
        reference_b.connection_ref, reference_a.connection_ref,
        "two connections get distinct refs"
    );
    assert_eq!(xsv_client_ref_state_v2(inst, &reference_b), V2_AGAIN);

    let (server_end, _client_end) = UnixStream::pair().expect("pair");
    let overflow_fd = server_end.into_raw_fd();
    let mut overflow_ref = client_ref_record();
    overflow_ref.instance_generation = 77;
    overflow_ref.connection_ref = 88;
    assert_eq!(
        xsv_adopt_application_ref_v2(inst, overflow_fd, &mut overflow_ref),
        V2_LIMIT,
        "the client limit rejects adoption"
    );
    assert_eq!(overflow_ref.instance_generation, 77, "out record preserved");
    assert_eq!(overflow_ref.connection_ref, 88, "out record preserved");
    assert!(unsafe { fcntl(overflow_fd, F_GETFD) } >= 0);
    drop(unsafe { UnixStream::from_raw_fd(overflow_fd) });

    stream_a
        .write_all(&setup_request(order, b"MIT-MAGIC-COOKIE-1", cookie))
        .expect("write setup A");
    pump(inst);
    let setup_a = read_setup(&mut stream_a, order).expect("setup A reply");
    let base_a = setup_base(order, &setup_a);
    assert_eq!(
        xsv_client_ref_state_v2(inst, &reference_a),
        V2_OK,
        "a successful Setup makes the connection current"
    );

    stream_b
        .write_all(&setup_request(
            order,
            b"MIT-MAGIC-COOKIE-1",
            b"wrong-cookie",
        ))
        .expect("write bad setup B");
    pump(inst);
    let setup_b = read_setup(&mut stream_b, order).expect("setup B reply");
    assert_ne!(setup_b.status, 1, "bad cookie fails Setup");
    assert!(closes_after_failure(&mut stream_b));
    pump(inst);
    assert_eq!(
        xsv_client_ref_state_v2(inst, &reference_b),
        V2_STALE,
        "a failed Setup makes the ref STALE"
    );
    assert!(
        next_origin(inst).is_none(),
        "a failed Setup queues no window or frame"
    );
    drop(stream_b);
    pump(inst);

    let (mut stream_b2, reference_b2) = adopt_application_ref(inst).expect("reconnect B");
    assert_ne!(reference_b2.connection_ref, reference_b.connection_ref);
    assert_eq!(xsv_client_ref_state_v2(inst, &reference_b2), V2_AGAIN);
    stream_b2
        .write_all(&setup_request(order, b"MIT-MAGIC-COOKIE-1", cookie))
        .expect("write setup B2");
    pump(inst);
    let setup_b2 = read_setup(&mut stream_b2, order).expect("setup B2 reply");
    let _base_b2 = setup_base(order, &setup_b2);
    assert_eq!(xsv_client_ref_state_v2(inst, &reference_b2), V2_OK);
    assert_eq!(
        xsv_client_ref_state_v2(inst, &reference_b),
        V2_STALE,
        "the failed Setup ref stays STALE after reconnect"
    );

    let window = base_a | 2;
    send(
        &mut stream_a,
        &create_window_request(order, window, 0x25, 0, 0, 16, 16, 0),
    );
    send(&mut stream_a, &map_request(order, window));
    pump(inst);

    let events = drain_origin_events(inst);
    let upsert = events
        .iter()
        .find(|(event, _)| event.header.tag == 5)
        .expect("map queues SURFACE_UPSERT");
    let frame = events
        .iter()
        .find(|(event, _)| event.header.tag == EVENT_V2_FRAME)
        .expect("map queues FRAME");
    assert_eq!(
        upsert.0.header.instance_generation,
        reference_a.instance_generation
    );
    assert_eq!(
        frame.0.header.instance_generation,
        reference_a.instance_generation
    );
    assert_eq!(upsert.1.window_owner_ref, reference_a.connection_ref);
    assert_eq!(upsert.1.request_client_ref, 0);
    assert_eq!(frame.1.window_owner_ref, reference_a.connection_ref);
    assert_eq!(frame.1.request_client_ref, 0);
    assert_eq!(
        upsert.0.header.object_generation,
        upsert.1.window_generation
    );
    assert_eq!(frame.0.header.object_generation, upsert.1.window_generation);
    assert_ne!(upsert.1.window_generation, 0);

    let mut wrong_generation = reference_a;
    wrong_generation.instance_generation = reference_a.instance_generation.wrapping_add(1);
    assert_eq!(xsv_client_ref_state_v2(inst, &wrong_generation), V2_STALE);
    let mut zero_generation = reference_a;
    zero_generation.instance_generation = 0;
    assert_eq!(
        xsv_client_ref_state_v2(inst, &zero_generation),
        V2_STALE,
        "generation 0 is matched by value and is not an absence sentinel"
    );
    let mut zero_ref = reference_a;
    zero_ref.connection_ref = 0;
    assert_eq!(xsv_client_ref_state_v2(inst, &zero_ref), V2_INVALID);
    assert_eq!(xsv_client_ref_state_v2(inst, &reference_a), V2_OK);

    let other = create(&base_config(cookie));
    assert_eq!(
        xsv_client_ref_state_v2(other, &reference_a),
        V2_STALE,
        "a ref is only current on its issuing instance"
    );
    teardown(other);

    assert_eq!(xsv_stop(inst), 0);
    assert_eq!(xsv_client_ref_state_v2(inst, &reference_a), V2_STALE);
    assert_eq!(xsv_client_ref_state_v2(inst, &reference_b2), V2_STALE);
    let (server_end, _client_end) = UnixStream::pair().expect("pair");
    let stopped_fd = server_end.into_raw_fd();
    let mut stopped_ref = client_ref_record();
    stopped_ref.instance_generation = 11;
    stopped_ref.connection_ref = 22;
    assert_eq!(
        xsv_adopt_application_ref_v2(inst, stopped_fd, &mut stopped_ref),
        V2_STALE
    );
    assert_eq!(stopped_ref.instance_generation, 11);
    assert_eq!(stopped_ref.connection_ref, 22);
    assert!(unsafe { fcntl(stopped_fd, F_GETFD) } >= 0);
    drop(unsafe { UnixStream::from_raw_fd(stopped_fd) });
    assert_eq!(xsv_destroy(inst), 0);
}

#[test]
fn non_window_origins__display_and_topology_events_are_zero() {
    let order = ByteOrder::Little;
    let cookie = COOKIE;
    let mut config = base_config(cookie);
    config.enabled_profiles =
        xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_RANDR_LOGICAL;
    let inst = create(&config);
    let (mut app, _reference, _base) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("setup");
    let randr_major = query_extension_reply(inst, &mut app, order, b"RANDR")[9];
    assert_ne!(randr_major, 0);

    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, 0x25));
    body.extend_from_slice(&u16_bytes(order, 350));
    body.extend_from_slice(&u16_bytes(order, 260));
    body.extend_from_slice(&u32_bytes(order, 0));
    body.extend_from_slice(&u32_bytes(order, 0));
    send(&mut app, &wire_request(order, randr_major, 7, &body));
    pump(inst);
    let (event, origin) = next_origin(inst).expect("display config request");
    assert_eq!(event.header.tag, 3);
    assert_eq!(origin.window_generation, 0);
    assert_eq!(origin.window_owner_ref, 0);
    assert_eq!(origin.request_client_ref, 0);
    let request = unsafe { event.payload.display_config_request };
    let resolution = XsvDisplayConfigV2 {
        size: std::mem::size_of::<XsvDisplayConfigV2>() as u32,
        abi_version: 2,
        decision: 0,
        output_count: 0,
        request_id: request.request_id,
        expected_topology_generation: request.expected_topology_generation,
        new_topology_generation: 0,
        outputs: std::ptr::null(),
    };
    assert_eq!(xsv_resolve_display_config_v2(inst, &resolution), 0);
    pump(inst);

    let topology = XsvTopologyV2 {
        size: std::mem::size_of::<XsvTopologyV2>() as u32,
        abi_version: 2,
        output_count: 0,
        reserved: 0,
        topology_generation: 2,
        root_width: 320,
        root_height: 240,
        root_width_mm: 80,
        root_height_mm: 60,
        outputs: std::ptr::null(),
    };
    assert_eq!(xsv_submit_topology_v2(inst, 1, &topology), 0);
    pump(inst);
    let (event, origin) = next_origin(inst).expect("topology changed");
    assert_eq!(event.header.tag, 4);
    assert_eq!(origin.window_generation, 0);
    assert_eq!(origin.window_owner_ref, 0);
    assert_eq!(origin.request_client_ref, 0);
    teardown(inst);
}

#[test]
fn window_policy_origins__follow_creator_and_wire_initiator() {
    let order = ByteOrder::Little;
    let cookie = COOKIE;
    let mut config = base_config(cookie);
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN
        | xserver_core::PROFILE_XWM_ICCCM_EWMH
        | xserver_core::PROFILE_RENDER_ARGB;
    let inst = create(&config);
    let (mut xwm, _xwm_base) =
        adopt_and_setup(inst, ROLE_XWM, order, cookie, true).expect("xwm setup");
    let (mut app_a, ref_a, base_a) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("A setup");
    let (mut app_b, ref_b, base_b) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("B setup");
    let (mut legacy, legacy_base) =
        open_app(inst, ROLE_APPLICATION, order, cookie, false).expect("legacy setup");

    let wid = base_b | 2;
    send(
        &mut app_b,
        &create_window_request(order, wid, 0x25, 0, 0, 40, 40, 0),
    );
    send(&mut app_b, &map_request(order, wid));
    pump(inst);
    let (map_event, map_origin) = next_origin(inst).expect("map request");
    assert_eq!(map_event.header.tag, 1);
    let request = unsafe { map_event.payload.window_request };
    assert_eq!(map_origin.window_owner_ref, ref_b.connection_ref);
    assert_eq!(map_origin.request_client_ref, ref_b.connection_ref);
    assert_eq!(map_origin.window_generation, request.window_generation);
    assert_eq!(
        map_event.header.object_generation,
        request.window_generation
    );
    let window_generation = request.window_generation;
    assert_eq!(
        resolve(
            inst,
            1,
            request.instance_generation,
            request.request_id,
            request.window_generation,
            wid,
            (0, 0, 40, 40),
            0,
            0,
            0,
        ),
        0
    );
    let mapped = drain_origin_events(inst);
    assert!(mapped.iter().any(|(event, origin)| {
        event.header.tag == 5
            && origin.window_owner_ref == ref_b.connection_ref
            && origin.window_generation == window_generation
    }));

    let mask: u16 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3);
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, wid));
    body.extend_from_slice(&u16_bytes(order, mask));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(&u32_bytes(order, 7));
    body.extend_from_slice(&u32_bytes(order, 8));
    body.extend_from_slice(&u32_bytes(order, 44));
    body.extend_from_slice(&u32_bytes(order, 42));
    send(&mut app_a, &wire_request(order, 12, 0, &body));
    pump(inst);
    let (configure_event, configure_origin) = next_origin(inst).expect("configure request");
    assert_eq!(configure_event.header.tag, 1);
    let configure = unsafe { configure_event.payload.window_request };
    assert_eq!(configure.request_kind, 2);
    assert_eq!(configure_origin.window_owner_ref, ref_b.connection_ref);
    assert_eq!(configure_origin.request_client_ref, ref_a.connection_ref);
    assert_eq!(configure_origin.window_generation, window_generation);
    assert_eq!(configure_event.header.object_generation, window_generation);
    assert_eq!(
        resolve(
            inst,
            0,
            configure.instance_generation,
            configure.request_id,
            configure.window_generation,
            wid,
            (0, 0, 0, 0),
            0,
            0,
            0,
        ),
        0
    );

    let close_atom = intern(inst, &mut xwm, order, b"_NET_CLOSE_WINDOW");
    let mask = (1 << 20) | (1 << 19);
    let close_event = client_message(order, wid, close_atom, [0, 2, 0, 0, 0]);
    send(
        &mut app_a,
        &send_event_request(order, 0x25, mask, &close_event),
    );
    pump(inst);
    let (close_delivery, close_origin) = next_origin(inst).expect("close request");
    assert_eq!(close_delivery.header.tag, 2);
    let close = unsafe { close_delivery.payload.window_close_request };
    assert_eq!(close.protocol, 1);
    assert_eq!(close.xid, wid);
    assert_eq!(close.window_generation, window_generation);
    assert_eq!(close_origin.window_owner_ref, ref_b.connection_ref);
    assert_eq!(close_origin.request_client_ref, ref_a.connection_ref);
    assert_eq!(close_origin.window_generation, window_generation);
    assert_eq!(close_delivery.header.object_generation, window_generation);

    send(
        &mut xwm,
        &send_event_request(order, 0x25, mask, &close_event),
    );
    pump(inst);
    let (_, xwm_close_origin) = next_origin(inst).expect("xwm close request");
    assert_eq!(xwm_close_origin.window_owner_ref, ref_b.connection_ref);
    assert_eq!(xwm_close_origin.request_client_ref, 0);

    send(
        &mut legacy,
        &send_event_request(order, 0x25, mask, &close_event),
    );
    pump(inst);
    let (_, legacy_close_origin) = next_origin(inst).expect("legacy close request");
    assert_eq!(legacy_close_origin.window_owner_ref, ref_b.connection_ref);
    assert_eq!(legacy_close_origin.request_client_ref, 0);

    let protocols = intern(inst, &mut xwm, order, b"WM_PROTOCOLS");
    let delete_window = intern(inst, &mut xwm, order, b"WM_DELETE_WINDOW");
    let delete = client_message(order, wid, protocols, [delete_window, 0, 0, 0, 0]);
    send(&mut xwm, &send_event_request(order, wid, 0, &delete));
    pump(inst);
    let delivered = read_event(&mut app_b, order).expect("WM_DELETE delivered");
    assert_eq!(delivered[0] & 0x7f, 33);
    assert_eq!(delivered[1], 32);
    assert!(
        drain_origin_events(inst).is_empty(),
        "XWM's following WM_DELETE_WINDOW is not a close request"
    );
    send(&mut app_b, &get_window_attributes_request(order, wid));
    pump(inst);
    let attrs = read_reply(&mut app_b, order).expect("window attributes");
    assert_eq!(
        map_state(order, &attrs),
        2,
        "an ignored close leaves the window mapped"
    );

    send(&mut app_a, &send_event_request(order, wid, 0, &close_event));
    pump(inst);
    let delivered = read_event(&mut app_b, order).expect("non-root ClientMessage");
    assert_eq!(delivered[0] & 0x7f, 33);
    assert!(
        drain_origin_events(inst).is_empty(),
        "a non-root SendEvent destination does not become a close request"
    );

    let mut bad_format = close_event;
    bad_format[1] = 8;
    send(
        &mut app_a,
        &send_event_request(order, 0x25, mask, &bad_format),
    );
    pump(inst);
    assert!(
        drain_origin_events(inst).is_empty(),
        "a non-32-bit ClientMessage does not become a close request"
    );

    let unknown = client_message(order, 0xdead_beef, close_atom, [0, 2, 0, 0, 0]);
    send(&mut app_a, &send_event_request(order, 0x25, mask, &unknown));
    pump(inst);
    assert!(
        drain_origin_events(inst).is_empty(),
        "an unknown close target does not become a close request"
    );

    let override_wid = base_b | 3;
    send(
        &mut app_b,
        &create_window_request(order, override_wid, 0x25, 0, 0, 10, 10, 0),
    );
    let mut attrs_body = Vec::new();
    attrs_body.extend_from_slice(&u32_bytes(order, override_wid));
    attrs_body.extend_from_slice(&u32_bytes(order, 1 << 9));
    attrs_body.extend_from_slice(&u32_bytes(order, 1));
    send(&mut app_b, &wire_request(order, 2, 0, &attrs_body));
    send(&mut app_b, &map_request(order, override_wid));
    pump(inst);
    let override_events = drain_origin_events(inst);
    let override_upsert = override_events
        .iter()
        .find(|(event, origin)| {
            event.header.tag == 5 && origin.window_owner_ref == ref_b.connection_ref
        })
        .expect("override-redirect window maps directly");
    let override_generation = override_upsert.1.window_generation;
    assert_eq!(
        override_upsert.0.header.object_generation,
        override_generation
    );

    let override_close = client_message(order, override_wid, close_atom, [0, 2, 0, 0, 0]);
    send(
        &mut app_a,
        &send_event_request(order, 0x25, mask, &override_close),
    );
    pump(inst);
    assert!(
        drain_origin_events(inst).is_empty(),
        "an override-redirect target does not become a close request"
    );

    send(
        &mut app_a,
        &send_event_request(order, 0x25, mask, &close_event),
    );
    pump(inst);
    let (restored, restored_origin) = next_origin(inst).expect("valid close restored");
    assert_eq!(restored.header.tag, 2);
    assert_eq!(restored_origin.window_owner_ref, ref_b.connection_ref);
    assert_eq!(restored_origin.request_client_ref, ref_a.connection_ref);
    assert!(next_origin(inst).is_none());
    let _ = legacy_base;
    teardown(inst);
}

#[test]
fn surface_lifecycle_origins__keep_creator_across_operations() {
    let order = ByteOrder::Little;
    let cookie = COOKIE;
    let mut config = base_config(cookie);
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN
        | xserver_core::PROFILE_XWM_ICCCM_EWMH
        | xserver_core::PROFILE_RENDER_ARGB;
    let inst = create(&config);
    let (mut xwm, xwm_base) =
        adopt_and_setup(inst, ROLE_XWM, order, cookie, true).expect("xwm setup");
    let (mut app_a, ref_a, base_a) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("A setup");
    let (mut app_b, ref_b, base_b) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("B setup");
    let (mut legacy, legacy_base) =
        open_app(inst, ROLE_APPLICATION, order, cookie, false).expect("legacy setup");

    let wid_a = base_a | 2;
    let wid_b = base_b | 2;
    send(
        &mut app_b,
        &create_window_request(order, wid_b, 0x25, 0, 0, 30, 30, 0),
    );
    send(&mut app_b, &map_request(order, wid_b));
    pump(inst);
    let (event, origin) = next_origin(inst).expect("B map request");
    let request_b = unsafe { event.payload.window_request };
    assert_eq!(origin.window_owner_ref, ref_b.connection_ref);
    assert_eq!(origin.request_client_ref, ref_b.connection_ref);
    let gen_b = request_b.window_generation;
    assert_eq!(
        resolve(
            inst,
            1,
            request_b.instance_generation,
            request_b.request_id,
            request_b.window_generation,
            wid_b,
            (0, 0, 30, 30),
            0,
            0,
            0
        ),
        0
    );
    let b_first = drain_origin_events(inst);
    assert!(b_first.iter().any(|(event, origin)| {
        event.header.tag == 5
            && origin.window_owner_ref == ref_b.connection_ref
            && origin.window_generation == gen_b
    }));
    let b_frame_1 = b_first
        .iter()
        .find(|(event, _)| event.header.tag == EVENT_V2_FRAME)
        .map(|(event, origin)| (*event, *origin));
    if let Some((event, origin)) = b_frame_1 {
        assert_eq!(origin.window_owner_ref, ref_b.connection_ref);
        assert_eq!(origin.request_client_ref, 0);
        assert_eq!(origin.window_generation, gen_b);
        assert_eq!(event.header.object_generation, gen_b);
    }

    send(
        &mut app_a,
        &create_window_request(order, wid_a, 0x25, 0, 0, 30, 30, 0),
    );
    send(&mut app_a, &map_request(order, wid_a));
    pump(inst);
    let (event, origin) = next_origin(inst).expect("A map request");
    let request_a = unsafe { event.payload.window_request };
    assert_eq!(origin.window_owner_ref, ref_a.connection_ref);
    assert_eq!(origin.request_client_ref, ref_a.connection_ref);
    let gen_a = request_a.window_generation;
    assert_eq!(
        resolve(
            inst,
            1,
            request_a.instance_generation,
            request_a.request_id,
            request_a.window_generation,
            wid_a,
            (0, 0, 30, 30),
            0,
            0,
            0
        ),
        0
    );
    let a_first = drain_origin_events(inst);
    assert!(a_first.iter().any(|(event, origin)| {
        event.header.tag == 5
            && origin.window_owner_ref == ref_a.connection_ref
            && origin.window_generation == gen_a
    }));
    let a_frame_1 = a_first
        .iter()
        .find(|(event, _)| event.header.tag == EVENT_V2_FRAME)
        .map(|(event, origin)| (*event, *origin));

    send(
        &mut app_b,
        &wire_request(order, 10, 0, &u32_bytes(order, wid_a)),
    );
    pump(inst);
    let hide_a = next_origin(inst).expect("hide A");
    assert_eq!(hide_a.0.header.tag, 6);
    assert_eq!(hide_a.1.window_owner_ref, ref_a.connection_ref);
    assert_eq!(hide_a.1.request_client_ref, 0);
    assert_eq!(hide_a.1.window_generation, gen_a);

    send(
        &mut app_a,
        &wire_request(order, 10, 0, &u32_bytes(order, wid_b)),
    );
    pump(inst);
    let hide_b = next_origin(inst).expect("hide B");
    assert_eq!(hide_b.0.header.tag, 6);
    assert_eq!(hide_b.1.window_owner_ref, ref_b.connection_ref);
    assert_eq!(hide_b.1.window_generation, gen_b);
    assert!(next_origin(inst).is_none());

    send(&mut app_a, &map_request(order, wid_b));
    pump(inst);
    let (event, origin) = next_origin(inst).expect("remap B");
    assert_eq!(event.header.tag, 1);
    let request = unsafe { event.payload.window_request };
    assert_eq!(origin.window_owner_ref, ref_b.connection_ref);
    assert_eq!(origin.request_client_ref, ref_a.connection_ref);
    assert_eq!(origin.window_generation, gen_b);
    assert_eq!(request.window_generation, gen_b);
    assert_eq!(
        resolve(
            inst,
            1,
            request.instance_generation,
            request.request_id,
            request.window_generation,
            wid_b,
            (0, 0, 30, 30),
            0,
            0,
            0
        ),
        0
    );
    let b_second = drain_origin_events(inst);
    assert!(b_second.iter().any(|(event, origin)| {
        event.header.tag == 5
            && origin.window_owner_ref == ref_b.connection_ref
            && origin.window_generation == gen_b
    }));
    let b_frame_2 = b_second
        .iter()
        .find(|(event, _)| event.header.tag == EVENT_V2_FRAME)
        .map(|(event, origin)| (*event, *origin));

    send(&mut app_b, &map_request(order, wid_a));
    pump(inst);
    let (event, origin) = next_origin(inst).expect("remap A");
    let request = unsafe { event.payload.window_request };
    assert_eq!(origin.window_owner_ref, ref_a.connection_ref);
    assert_eq!(origin.request_client_ref, ref_b.connection_ref);
    assert_eq!(origin.window_generation, gen_a);
    assert_eq!(
        resolve(
            inst,
            1,
            request.instance_generation,
            request.request_id,
            request.window_generation,
            wid_a,
            (0, 0, 30, 30),
            0,
            0,
            0
        ),
        0
    );
    let a_second = drain_origin_events(inst);
    assert!(a_second.iter().any(|(event, origin)| {
        event.header.tag == 5
            && origin.window_owner_ref == ref_a.connection_ref
            && origin.window_generation == gen_a
    }));
    let a_frame_2 = a_second
        .iter()
        .find(|(event, _)| event.header.tag == EVENT_V2_FRAME)
        .map(|(event, origin)| (*event, *origin));

    if let (Some((first, _)), Some((second, _))) = (b_frame_1, b_frame_2) {
        assert!(
            second.header.frame_sequence > first.header.frame_sequence,
            "a remapped window keeps its frame sequence sequence"
        );
    }
    if let (Some((first, _)), Some((second, _))) = (a_frame_1, a_frame_2) {
        assert!(second.header.frame_sequence > first.header.frame_sequence);
    }

    send(&mut app_a, &destroy_request(order, wid_b));
    pump(inst);
    let destroy_b = next_origin(inst).expect("destroy B");
    assert_eq!(destroy_b.0.header.tag, 7);
    assert_eq!(destroy_b.1.window_owner_ref, ref_b.connection_ref);
    assert_eq!(destroy_b.1.request_client_ref, 0);
    assert_eq!(destroy_b.1.window_generation, gen_b);

    send(&mut app_b, &destroy_request(order, wid_a));
    pump(inst);
    let destroy_a = next_origin(inst).expect("destroy A");
    assert_eq!(destroy_a.0.header.tag, 7);
    assert_eq!(destroy_a.1.window_owner_ref, ref_a.connection_ref);
    assert_eq!(destroy_a.1.window_generation, gen_a);
    assert!(next_origin(inst).is_none());

    let legacy_wid = legacy_base | 2;
    send(
        &mut legacy,
        &create_window_request(order, legacy_wid, 0x25, 0, 0, 20, 20, 0),
    );
    send(&mut legacy, &map_request(order, legacy_wid));
    pump(inst);
    let (event, origin) = next_origin(inst).expect("legacy map request");
    let request = unsafe { event.payload.window_request };
    assert_eq!(origin.window_owner_ref, 0);
    assert_eq!(origin.request_client_ref, 0);
    let gen_legacy = request.window_generation;
    assert_eq!(
        resolve(
            inst,
            1,
            request.instance_generation,
            request.request_id,
            request.window_generation,
            legacy_wid,
            (0, 0, 20, 20),
            0,
            0,
            0
        ),
        0
    );
    let legacy_events = drain_origin_events(inst);
    assert!(legacy_events.iter().any(|(event, origin)| {
        event.header.tag == 5
            && origin.window_owner_ref == 0
            && origin.request_client_ref == 0
            && origin.window_generation == gen_legacy
    }));
    assert!(legacy_events.iter().any(|(event, origin)| {
        event.header.tag == EVENT_V2_FRAME
            && origin.window_owner_ref == 0
            && origin.request_client_ref == 0
            && origin.window_generation == gen_legacy
    }));

    let xwm_wid = xwm_base | 2;
    send(
        &mut xwm,
        &create_window_request(order, xwm_wid, 0x25, 0, 0, 12, 12, 0),
    );
    let mut attrs_body = Vec::new();
    attrs_body.extend_from_slice(&u32_bytes(order, xwm_wid));
    attrs_body.extend_from_slice(&u32_bytes(order, 1 << 9));
    attrs_body.extend_from_slice(&u32_bytes(order, 1));
    send(&mut xwm, &wire_request(order, 2, 0, &attrs_body));
    send(&mut xwm, &map_request(order, xwm_wid));
    pump(inst);
    let xwm_events = drain_origin_events(inst);
    assert!(xwm_events.iter().any(|(event, origin)| {
        event.header.tag == 5 && origin.window_owner_ref == 0 && origin.request_client_ref == 0
    }));
    teardown(inst);
}

#[test]
fn surface_origins__direct_map_without_xwm_uses_connection_ref() {
    let order = ByteOrder::Little;
    let cookie = COOKIE;
    let mut config = base_config(cookie);
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_RENDER_ARGB;
    let inst = create(&config);
    let (mut app, reference, base) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("setup");
    let window = base | 2;
    send(
        &mut app,
        &create_window_request(order, window, 0x25, 0, 0, 18, 18, 0),
    );
    send(&mut app, &map_request(order, window));
    pump(inst);
    let events = drain_origin_events(inst);
    assert!(events.iter().any(|(event, origin)| {
        event.header.tag == 5
            && origin.window_owner_ref == reference.connection_ref
            && origin.request_client_ref == 0
    }));
    assert!(events.iter().any(|(event, origin)| {
        event.header.tag == EVENT_V2_FRAME
            && origin.window_owner_ref == reference.connection_ref
            && origin.request_client_ref == 0
    }));
    teardown(inst);
}

#[test]
fn disconnect_reuse__keeps_historical_attribution_and_issues_new_refs() {
    let order = ByteOrder::Little;
    let cookie = COOKIE;
    let mut config = base_config(cookie);
    config.max_clients = 2;
    config.max_pending_events = 1;
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN;
    let inst = create(&config);
    let (mut stream_a, ref_a, base_a) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("A setup");
    let (_stream_b, ref_b, _base_b) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("B setup");
    let old_wid = base_a | 2;
    send(
        &mut stream_a,
        &create_window_request(order, old_wid, 0x25, 0, 0, 24, 24, 0),
    );
    send(&mut stream_a, &map_request(order, old_wid));
    pump(inst);

    drop(stream_a);
    pump(inst);
    assert_eq!(
        xsv_client_ref_state_v2(inst, &ref_a),
        V2_STALE,
        "EOF immediately stales the connection ref"
    );
    assert_eq!(
        xsv_client_ref_state_v2(inst, &ref_b),
        V2_OK,
        "another connection is unaffected"
    );

    let (historical, historical_origin) = next_origin(inst).expect("queued historical event");
    assert_eq!(historical.header.tag, 5);
    assert_eq!(historical_origin.window_owner_ref, ref_a.connection_ref);
    assert_eq!(historical_origin.request_client_ref, 0);
    let old_generation = historical_origin.window_generation;
    assert_ne!(old_generation, 0);
    pump(inst);
    let (cleanup, cleanup_origin) = next_origin(inst).expect("deferred destroy");
    assert_eq!(cleanup.header.tag, 7);
    assert_eq!(cleanup_origin.window_owner_ref, ref_a.connection_ref);
    assert_eq!(cleanup_origin.window_generation, old_generation);
    assert!(next_origin(inst).is_none());

    let (mut stream_d, ref_d) = adopt_application_ref(inst).expect("successor adopt");
    assert_ne!(ref_d.connection_ref, ref_a.connection_ref);
    assert_eq!(
        xsv_client_ref_state_v2(inst, &ref_d),
        V2_AGAIN,
        "a reused client slot still requires Setup"
    );
    assert_eq!(xsv_client_ref_state_v2(inst, &ref_a), V2_STALE);
    stream_d
        .write_all(&setup_request(order, b"MIT-MAGIC-COOKIE-1", cookie))
        .expect("write setup D");
    pump(inst);
    let setup_d = read_setup(&mut stream_d, order).expect("setup D reply");
    let base_d = setup_base(order, &setup_d);
    assert_eq!(base_d, base_a, "the freed client slot and base are reused");
    assert_eq!(xsv_client_ref_state_v2(inst, &ref_d), V2_OK);

    send(
        &mut stream_d,
        &create_window_request(order, old_wid, 0x25, 0, 0, 24, 24, 0),
    );
    send(&mut stream_d, &map_request(order, old_wid));
    pump(inst);
    let (reused, reused_origin) = next_origin(inst).expect("successor surface");
    assert_eq!(reused.header.tag, 5);
    assert_ne!(
        reused.header.object_generation, old_generation,
        "reusing the XID creates a new window generation"
    );
    assert_eq!(reused_origin.window_owner_ref, ref_d.connection_ref);
    assert_eq!(reused_origin.request_client_ref, 0);
    assert_eq!(
        reused_origin.window_generation,
        reused.header.object_generation
    );
    assert_eq!(xsv_client_ref_state_v2(inst, &ref_a), V2_STALE);
    assert_eq!(xsv_client_ref_state_v2(inst, &ref_d), V2_OK);

    let other = create(&base_config(cookie));
    assert_eq!(
        xsv_client_ref_state_v2(other, &ref_d),
        V2_STALE,
        "a fresh instance does not recognise an older ref"
    );
    teardown(other);

    assert_eq!(xsv_stop(inst), 0);
    assert_eq!(xsv_client_ref_state_v2(inst, &ref_d), V2_STALE);
    assert_eq!(xsv_destroy(inst), 0);
}

#[test]
fn origin_entries__validate_records_before_queue_and_preserve_failures() {
    let order = ByteOrder::Little;
    let cookie = COOKIE;

    let mut v1_config = XsvConfig {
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
            cookie: cookie.as_ptr(),
            cookie_len: cookie.len() as u32,
            reserved: 0,
        },
        enabled_extensions: 0,
    };
    let mut v1 = std::ptr::null_mut();
    assert_eq!(xsv_create(&mut v1_config, &mut v1), 0);
    let (server_end, _client_end) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    let mut reference = client_ref_record();
    reference.instance_generation = 5;
    reference.connection_ref = 6;
    assert_eq!(
        xsv_adopt_application_ref_v2(v1, fd, &mut reference),
        V2_INVALID
    );
    assert_eq!(xsv_client_ref_state_v2(v1, &reference), V2_INVALID);
    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = std::mem::size_of::<XsvEventV2>() as u32;
    event.header.abi_version = 2;
    let mut origin = origin_record();
    assert_eq!(
        xsv_next_event_origin_v2(v1, &mut event, &mut origin),
        V2_INVALID
    );
    assert_eq!(reference.connection_ref, 6);
    assert_eq!(origin.window_owner_ref, 0);
    assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);
    drop(unsafe { UnixStream::from_raw_fd(fd) });
    teardown(v1);

    let mut config = base_config(cookie);
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN;
    let inst = create(&config);

    let (server_end, _client_end) = UnixStream::pair().expect("pair");
    let fd = server_end.into_raw_fd();
    let mut bad_ref = client_ref_record();
    bad_ref.instance_generation = 99;
    bad_ref.connection_ref = 100;
    bad_ref.abi_version = 1;
    assert_eq!(
        xsv_adopt_application_ref_v2(inst, fd, &mut bad_ref),
        V2_INVALID
    );
    assert_eq!(bad_ref.size, CLIENT_REF_V2_BYTES as u32);
    assert_eq!(bad_ref.abi_version, 1);
    assert_eq!(bad_ref.connection_ref, 100);
    assert_eq!(xsv_client_ref_state_v2(inst, &bad_ref), V2_INVALID);
    bad_ref.abi_version = 2;
    bad_ref.size = (CLIENT_REF_V2_BYTES - 1) as u32;
    assert_eq!(xsv_client_ref_state_v2(inst, &bad_ref), V2_INVALID);
    assert_eq!(
        xsv_adopt_application_ref_v2(inst, fd, &mut bad_ref),
        V2_INVALID
    );
    assert_eq!(bad_ref.size, (CLIENT_REF_V2_BYTES - 1) as u32);
    assert_eq!(bad_ref.connection_ref, 100);
    assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);

    let mut bad_event: XsvEventV2 = unsafe { std::mem::zeroed() };
    bad_event.header.size = std::mem::size_of::<XsvEventV2>() as u32;
    bad_event.header.abi_version = 1;
    let mut origin = origin_record();
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut bad_event, &mut origin),
        V2_INVALID
    );
    bad_event.header.abi_version = 2;
    bad_event.header.size = (EVENT_H - 1) as u32;
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut bad_event, &mut origin),
        V2_INVALID
    );
    bad_event.header.size = (EVENT_H + 72) as u32;
    let mut bad_origin = origin_record();
    bad_origin.abi_version = 1;
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut bad_event, &mut bad_origin),
        V2_INVALID
    );
    bad_origin.abi_version = 2;
    bad_origin.size = (EVENT_ORIGIN_V2_BYTES - 1) as u32;
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut bad_event, &mut bad_origin),
        V2_INVALID
    );
    assert_eq!(bad_event.header.size, (EVENT_H + 72) as u32);
    assert_eq!(bad_origin.size, (EVENT_ORIGIN_V2_BYTES - 1) as u32);

    assert_eq!(
        xsv_adopt_application_ref_v2(std::ptr::null_mut(), fd, &mut bad_ref),
        V2_INVALID
    );
    assert_eq!(
        xsv_adopt_application_ref_v2(inst, fd, std::ptr::null_mut()),
        V2_INVALID
    );
    assert_eq!(
        xsv_client_ref_state_v2(std::ptr::null_mut(), &bad_ref),
        V2_INVALID
    );
    assert_eq!(xsv_client_ref_state_v2(inst, std::ptr::null()), V2_INVALID);
    assert_eq!(
        xsv_next_event_origin_v2(std::ptr::null_mut(), &mut bad_event, &mut origin),
        V2_INVALID
    );
    assert_eq!(
        xsv_next_event_origin_v2(inst, std::ptr::null_mut(), &mut origin),
        V2_INVALID
    );
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut bad_event, std::ptr::null_mut()),
        V2_INVALID
    );

    let instance_addr = inst as usize;
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let instance = instance_addr as *mut XsvInstance;
                let mut thread_ref = client_ref_record();
                thread_ref.instance_generation = 7;
                thread_ref.connection_ref = 8;
                assert_eq!(
                    xsv_adopt_application_ref_v2(instance, fd, &mut thread_ref),
                    V2_INVALID
                );
                assert_eq!(thread_ref.connection_ref, 8);
                assert_eq!(xsv_client_ref_state_v2(instance, &thread_ref), V2_INVALID);
                let mut thread_event: XsvEventV2 = unsafe { std::mem::zeroed() };
                thread_event.header.size = std::mem::size_of::<XsvEventV2>() as u32;
                thread_event.header.abi_version = 2;
                let mut thread_origin = origin_record();
                assert_eq!(
                    xsv_next_event_origin_v2(instance, &mut thread_event, &mut thread_origin),
                    V2_INVALID
                );
                assert_eq!(thread_origin.window_owner_ref, 0);
                assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);
            })
            .join()
            .expect("wrong-thread probe");
    });
    assert!(unsafe { fcntl(fd, F_GETFD) } >= 0);
    drop(unsafe { UnixStream::from_raw_fd(fd) });

    let mut reference_with_zero = client_ref_record();
    reference_with_zero.instance_generation = 7;
    reference_with_zero.connection_ref = 0;
    assert_eq!(
        xsv_client_ref_state_v2(inst, &reference_with_zero),
        V2_INVALID
    );

    let (mut app, app_ref, base) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("app setup");
    let windows = [base | 2, base | 3, base | 4, base | 5];
    for window in windows {
        send(
            &mut app,
            &create_window_request(order, window, 0x25, 0, 0, 14, 14, 0),
        );
        send(&mut app, &map_request(order, window));
    }
    pump(inst);
    let required = EVENT_H + std::mem::size_of::<XsvSurfaceUpsertV2>();

    let mut short_event: XsvEventV2 = unsafe { std::mem::zeroed() };
    short_event.header.size = (required - 1) as u32;
    short_event.header.abi_version = 2;
    let mut origin = origin_record();
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut short_event, &mut origin),
        V2_LIMIT
    );
    assert_eq!(short_event.header.size, (required - 1) as u32);
    assert_eq!(short_event.header.tag, 0);
    assert_eq!(origin.size, EVENT_ORIGIN_V2_BYTES as u32);
    assert_eq!(origin.window_owner_ref, 0);
    assert_eq!(origin.request_client_ref, 0);

    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = required as u32;
    event.header.abi_version = 2;
    let mut origin = origin_record();
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut event, &mut origin),
        V2_OK
    );
    assert_eq!(event.header.tag, 5);
    assert_eq!(event.header.abi_version, 2);
    assert_eq!(origin.window_owner_ref, app_ref.connection_ref);
    assert_eq!(origin.request_client_ref, 0);
    assert_eq!(event.header.object_generation, origin.window_generation);
    assert_ne!(event.header.object_generation, 0);

    let mut origin_buf = [0u64; 5];
    unsafe {
        origin_buf.as_mut_ptr().cast::<u32>().write_unaligned(40);
        origin_buf
            .as_mut_ptr()
            .cast::<u32>()
            .add(1)
            .write_unaligned(2);
        origin_buf[2] = 0x1111_1111;
        origin_buf[3] = 0x2222_2222;
        origin_buf[4] = 0x3333_3333;
    }
    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = required as u32;
    event.header.abi_version = 2;
    assert_eq!(
        xsv_next_event_origin_v2(
            inst,
            &mut event,
            origin_buf.as_mut_ptr().cast::<XsvEventOriginV2>(),
        ),
        V2_OK
    );
    assert_eq!(
        unsafe { origin_buf.as_ptr().cast::<u32>().read_unaligned() },
        40,
        "the origin prefix is preserved"
    );
    assert_eq!(
        unsafe { origin_buf.as_ptr().cast::<u32>().add(1).read_unaligned() },
        2
    );
    assert_eq!(origin_buf[4], 0x3333_3333, "the origin tail is preserved");
    assert_eq!(origin_buf[2], app_ref.connection_ref);
    assert_eq!(origin_buf[3], 0);
    assert_ne!(origin_buf[1], 0);
    assert_eq!(event.header.object_generation, origin_buf[1]);

    let mut old_event: XsvEventV2 = unsafe { std::mem::zeroed() };
    old_event.header.size = std::mem::size_of::<XsvEventV2>() as u32;
    old_event.header.abi_version = 2;
    assert_eq!(xsv_next_event_v2(inst, &mut old_event), V2_OK);
    assert_eq!(old_event.header.tag, 5);
    assert_eq!(old_event.header.abi_version, 2);
    assert_eq!(
        old_event.header.payload_size as usize,
        std::mem::size_of::<XsvSurfaceUpsertV2>()
    );

    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = required as u32;
    event.header.abi_version = 2;
    let mut origin = origin_record();
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut event, &mut origin),
        V2_OK,
        "old and new dequeue entries share one FIFO"
    );
    assert_eq!(event.header.tag, 5);
    assert_eq!(origin.window_owner_ref, app_ref.connection_ref);
    for _ in 0..windows.len() {
        let (frame, _) = next_origin(inst).expect("software frame");
        assert_eq!(frame.header.tag, 9);
    }

    let mut empty_event: XsvEventV2 = unsafe { std::mem::zeroed() };
    empty_event.header.size = required as u32;
    empty_event.header.abi_version = 2;
    let mut empty_origin = origin_record();
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut empty_event, &mut empty_origin),
        V2_AGAIN,
        "an empty queue reports AGAIN"
    );
    assert_eq!(empty_event.header.tag, 0);
    assert_eq!(empty_origin.window_owner_ref, 0);
    assert_eq!(empty_origin.request_client_ref, 0);
    assert_eq!(
        xsv_next_event_v2(inst, &mut empty_event),
        V2_AGAIN,
        "neither entry consumes twice"
    );
    teardown(inst);
}

#[test]
fn origin_dequeue__rejects_overlapping_records_and_preserves_queue_and_lease() {
    let order = ByteOrder::Little;
    let cookie = COOKIE;
    let mut config = base_config(cookie);
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_RENDER_ARGB;
    let inst = create(&config);
    let (mut app, reference, base) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("setup");
    let window = base | 2;
    send(
        &mut app,
        &create_window_request(order, window, 0x25, 0, 0, 16, 16, 0),
    );
    send(&mut app, &map_request(order, window));
    pump(inst);
    let (code, event, origin) = next_origin_with_capacities(
        inst,
        std::mem::size_of::<XsvEventV2>(),
        std::mem::size_of::<XsvEventOriginV2>(),
    );
    assert_eq!(code, V2_OK);
    assert_eq!(event.header.tag, 5);
    assert_eq!(origin.window_owner_ref, reference.connection_ref);
    pump(inst);

    let mut buffer = [0x5555_5555_5555_5555u64; 32];
    unsafe {
        buffer
            .as_mut_ptr()
            .cast::<u32>()
            .write_unaligned(EVENT_M as u32);
        buffer.as_mut_ptr().cast::<u32>().add(1).write_unaligned(2);
        buffer
            .as_mut_ptr()
            .cast::<u32>()
            .add(4)
            .write_unaligned(EVENT_ORIGIN_V2_BYTES as u32);
        buffer.as_mut_ptr().cast::<u32>().add(5).write_unaligned(2);
    }
    let before = buffer;
    let overlapping_event = buffer.as_mut_ptr().cast::<XsvEventV2>();
    let overlapping_origin = unsafe { buffer.as_mut_ptr().add(2).cast::<XsvEventOriginV2>() };
    assert_eq!(
        xsv_next_event_origin_v2(inst, overlapping_event, overlapping_origin),
        V2_INVALID,
        "overlapping output records are rejected"
    );
    assert_eq!(
        buffer, before,
        "overlap rejection leaves both output records untouched"
    );

    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = EVENT_M as u32;
    event.header.abi_version = 2;
    let mut origin = origin_record();
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut event, &mut origin),
        V2_OK,
        "overlap rejection leaves the frame at the queue head"
    );
    assert_eq!(event.header.tag, EVENT_V2_FRAME);
    assert_eq!(origin.window_owner_ref, reference.connection_ref);
    assert_eq!(origin.request_client_ref, 0);
    let token = unsafe { event.payload.frame.token };
    assert_ne!(token, 0);
    assert_eq!(
        xsv_buffer_done_v2(inst, token, BUFFER_PRESENTED, -1),
        V2_OK,
        "overlap rejection preserves the read ticket"
    );
    teardown(inst);
}

#[test]
fn origin_dequeue__preserves_frame_lease_on_capacity_limit() {
    let order = ByteOrder::Little;
    let cookie = COOKIE;
    let mut config = base_config(cookie);
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_RENDER_ARGB;
    let inst = create(&config);
    let (mut app, reference, base) =
        adopt_ref_and_setup(inst, order, cookie, false).expect("setup");
    let window = base | 2;
    send(
        &mut app,
        &create_window_request(order, window, 0x25, 0, 0, 16, 16, 0),
    );
    send(&mut app, &map_request(order, window));
    pump(inst);
    let (code, event, origin) = next_origin_with_capacities(
        inst,
        std::mem::size_of::<XsvEventV2>(),
        std::mem::size_of::<XsvEventOriginV2>(),
    );
    assert_eq!(code, V2_OK);
    assert_eq!(event.header.tag, 5);
    assert_eq!(origin.window_owner_ref, reference.connection_ref);
    pump(inst);

    let (code, event, origin) =
        next_origin_with_capacities(inst, EVENT_M - 1, EVENT_ORIGIN_V2_BYTES);
    assert_eq!(code, V2_LIMIT);
    assert_eq!(event.header.size, (EVENT_M - 1) as u32);
    assert_eq!(event.header.tag, 0);
    assert_eq!(origin.window_generation, 0);
    assert_eq!(origin.window_owner_ref, 0);

    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = EVENT_M as u32;
    event.header.abi_version = 2;
    let mut origin = origin_record();
    assert_eq!(
        xsv_next_event_origin_v2(inst, &mut event, &mut origin),
        V2_OK,
        "the exact FRAME capacity delivers the preserved lease"
    );
    assert_eq!(event.header.tag, EVENT_V2_FRAME);
    assert_eq!(origin.window_owner_ref, reference.connection_ref);
    assert_eq!(origin.request_client_ref, 0);
    let token = unsafe { event.payload.frame.token };
    assert_ne!(token, 0);
    assert_eq!(
        xsv_buffer_done_v2(inst, token, BUFFER_PRESENTED, -1),
        V2_OK,
        "the preserved frame lease is settleable"
    );
    teardown(inst);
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

fn pairing_config(enable_xi2_modern: bool) -> XsvCreateConfigV2 {
    let mut config = base_config(COOKIE);
    config.max_clients = 8;
    config.max_pending_events = 64;
    config.enabled_profiles = xserver_core::PROFILE_CORE_MODERN
        | xserver_core::PROFILE_XWM_ICCCM_EWMH
        | if enable_xi2_modern {
            xserver_core::PROFILE_XI2_MODERN
        } else {
            0
        };
    config
}

fn create_pairing(config: &XsvCreateConfigV2) -> *mut XsvInstance {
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

fn host_input_record(kind: u32, device_id: u32, detail: u32, delta: i64) -> XsvHostInputV2 {
    XsvHostInputV2 {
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

fn empty_host_input_keymap(revision: u64) -> XsvHostInputKeymapV2 {
    let mut keymap: XsvHostInputKeymapV2 = unsafe { std::mem::zeroed() };
    keymap.size = 20_984;
    keymap.abi_version = 2;
    keymap.num_groups = 1;
    keymap.revision = revision;
    keymap.group_names[0][..4].copy_from_slice(b"Test");
    keymap
}

fn named_host_input_keymap(revision: u64, names: &[&[u8]]) -> XsvHostInputKeymapV2 {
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
fn host_input_keymap_atom_limit_preserves_map_revision_atoms_and_notifications() {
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
    assert_eq!(unsafe { xsv_set_host_keymap_v2(instance, &first) }, 0);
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
        unsafe { xsv_set_host_keymap_v2(instance, &two_new) },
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
        unsafe { xsv_set_host_keymap_v2(instance, &retry) },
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
    assert_eq!(std::mem::size_of::<XsvHostInputV2>(), 48);
    assert_eq!(std::mem::size_of::<XsvHostInputKeyGroupV2>(), 20);
    assert_eq!(std::mem::size_of::<XsvHostInputKeyV2>(), 84);
    assert_eq!(std::mem::size_of::<XsvHostInputKeymapV2>(), 20_984);

    let instance = create_pairing(&pairing_config(true));
    let plain = create_pairing(&pairing_config(false));
    let motion = host_input_record(1, 4, 0, 0);
    let revoke = host_input_record(11, 4, 0, 0);
    let mut id = 77u64;
    // SAFETY: null combinations are rejected before dereferencing.
    assert_eq!(
        unsafe { xsv_submit_host_input_v2(std::ptr::null_mut(), &motion, &mut id) },
        3
    );
    assert_eq!(
        unsafe { xsv_submit_host_input_v2(instance, std::ptr::null(), &mut id) },
        3
    );
    // SAFETY: valid instance and stack record; the seat is inactive.
    assert_eq!(
        unsafe { xsv_submit_host_input_v2(instance, &motion, std::ptr::null_mut()) },
        4
    );
    assert_eq!(
        unsafe { xsv_submit_host_input_v2(instance, &revoke, std::ptr::null_mut()) },
        6
    );
    assert_eq!(id, 77);

    let bad_records = [
        XsvHostInputV2 { size: 47, ..motion },
        XsvHostInputV2 {
            abi_version: 1,
            ..motion
        },
        XsvHostInputV2 { kind: 0, ..motion },
        XsvHostInputV2 {
            device_id: 0,
            ..motion
        },
        XsvHostInputV2 {
            reserved: 1,
            ..motion
        },
        XsvHostInputV2 {
            root_x: 1,
            ..revoke
        },
        XsvHostInputV2 {
            detail: 1,
            ..motion
        },
    ];
    for (index, bad) in bad_records.iter().enumerate() {
        // SAFETY: live instance and stack records.
        assert_eq!(
            unsafe { xsv_submit_host_input_v2(instance, bad, std::ptr::null_mut()) },
            3,
            "bad host input record {index} was not XSV_INVALID"
        );
    }
    let master_press = host_input_record(2, 2, 1, 0);
    // SAFETY: a non-null credential on a fixed master is a parameter error.
    assert_eq!(
        unsafe { xsv_submit_host_input_v2(instance, &master_press, &mut id) },
        3
    );
    assert_eq!(id, 77);

    let mut keymap = empty_host_input_keymap(1);
    // SAFETY: null required pointers must fail before any dereference.
    assert_eq!(
        unsafe { xsv_set_host_keymap_v2(std::ptr::null_mut(), &keymap) },
        3
    );
    assert_eq!(
        unsafe { xsv_set_host_keymap_v2(instance, std::ptr::null()) },
        3
    );
    // SAFETY: a non-active seat may preset the map.
    assert_eq!(unsafe { xsv_set_host_keymap_v2(instance, &keymap) }, 0);
    assert_eq!(unsafe { xsv_set_host_keymap_v2(instance, &keymap) }, 3);
    let mut bad = keymap;
    bad.revision = 2;
    bad.reserved = 1;
    assert_eq!(unsafe { xsv_set_host_keymap_v2(instance, &bad) }, 3);
    bad.reserved = 0;
    bad.keys[0].reserved[0] = 1;
    assert_eq!(unsafe { xsv_set_host_keymap_v2(instance, &bad) }, 3);

    // A valid record reaches state validation only on a host-input instance.
    let keymap = empty_host_input_keymap(3);
    // SAFETY: live instances and stack record.
    assert_eq!(unsafe { xsv_set_host_keymap_v2(plain, &keymap) }, 3);
    // SAFETY: activate the seat, then exercise the record path.
    let activate = pairing_input(6, 10, 10, 0, 0, 20);
    assert_eq!(unsafe { xsv_inject_input(instance, &activate) }, 0);
    pump(instance);
    let mut grant = host_input_record(10, 4, 1, 0);
    grant.time_ms = 21;
    assert_eq!(
        unsafe { xsv_submit_host_input_v2(instance, &grant, std::ptr::null_mut()) },
        0
    );
    let mut move_pointer = host_input_record(1, 4, 0, 0);
    move_pointer.time_ms = 22;
    assert_eq!(
        unsafe { xsv_submit_host_input_v2(instance, &move_pointer, std::ptr::null_mut()) },
        0
    );
    assert_eq!(
        unsafe { xsv_submit_host_input_v2(instance, &revoke, std::ptr::null_mut()) },
        0
    );
    teardown(instance);
    teardown(plain);
}

const XRESOURCE_NAME: &[u8] = b"X-Resource";
const XRESOURCE_NAME_LEN: u32 = 10;
const XRES_TYPE_NAMES: [&[u8]; 15] = [
    b"COLORMAP",
    b"CURSOR",
    b"DAMAGE",
    b"DRI3_SYNCOBJ",
    b"FONT",
    b"GC",
    b"GLYPHSET",
    b"PICTURE",
    b"PIXMAP",
    b"PRESENT_EVENT",
    b"REGION",
    b"SHMSEG",
    b"SYNC_COUNTER",
    b"SYNC_FENCE",
    b"WINDOW",
];

/// Reset both thread-local X-Resource test hooks even when a test fails.
struct XresourceHookGuard;

impl Drop for XresourceHookGuard {
    fn drop(&mut self) {
        set_test_xresource_atom_headroom(None);
        set_test_stripped_xresource_minor(None);
    }
}

fn xresource_selection_config(cookie: &[u8], profiles: u64, name: &[u8]) -> XsvCreateConfigV2 {
    let mut config = base_config(cookie);
    config.size = CONFIG_V2_EXTENSION_TAIL_BYTES as u32;
    config.flags = 1;
    config.enabled_profiles = profiles;
    config.xresource_name_len = name.len() as u32;
    config.xresource_name = name.as_ptr();
    config
}

/// One connection with request-sequence tracking so error packets can be
/// matched to the exact request that produced them.
struct WireClient {
    stream: UnixStream,
    order: ByteOrder,
    base: u32,
    mask: u32,
    next_sequence: u16,
}

impl WireClient {
    fn connect(instance: *mut XsvInstance, role: u32, order: ByteOrder, empty: bool) -> Self {
        let mut stream = adopt(instance, role, order).expect("adopt client");
        let (name, data): (&[u8], &[u8]) = if empty {
            (b"", b"")
        } else {
            (b"MIT-MAGIC-COOKIE-1", COOKIE)
        };
        stream
            .write_all(&setup_request(order, name, data))
            .expect("write setup");
        pump(instance);
        let reply = read_setup(&mut stream, order).expect("setup reply");
        assert_eq!(reply.status, 1, "setup failed");
        let base = order.u32([
            reply.bytes[12],
            reply.bytes[13],
            reply.bytes[14],
            reply.bytes[15],
        ]);
        let mask = order.u32([
            reply.bytes[16],
            reply.bytes[17],
            reply.bytes[18],
            reply.bytes[19],
        ]);
        Self {
            stream,
            order,
            base,
            mask,
            next_sequence: 1,
        }
    }

    fn send(&mut self, instance: *mut XsvInstance, bytes: &[u8]) -> u16 {
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        send(&mut self.stream, bytes);
        pump(instance);
        sequence
    }

    fn send_with_fd(&mut self, instance: *mut XsvInstance, bytes: &[u8], fd: i32) -> u16 {
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        send_frame_with_fd(&mut self.stream, bytes, Some(fd));
        pump(instance);
        sequence
    }

    fn reply(&mut self, instance: *mut XsvInstance, bytes: &[u8]) -> (u16, Vec<u8>) {
        let sequence = self.send(instance, bytes);
        let reply = read_reply(&mut self.stream, self.order).expect("reply packet");
        assert_eq!(reply[0], 1, "expected a reply, got type {}", reply[0]);
        assert_eq!(
            self.order.u16([reply[2], reply[3]]),
            sequence,
            "reply sequence mismatch"
        );
        (sequence, reply)
    }

    fn reply_with_fds(
        &mut self,
        instance: *mut XsvInstance,
        bytes: &[u8],
    ) -> (u16, Vec<u8>, Vec<i32>) {
        let sequence = self.send(instance, bytes);
        let (packet, fds) = recv_packet_with_fds(&mut self.stream, self.order);
        assert_eq!(packet[0], 1, "expected a reply, got type {}", packet[0]);
        assert_eq!(
            self.order.u16([packet[2], packet[3]]),
            sequence,
            "reply sequence mismatch"
        );
        (sequence, packet, fds)
    }

    fn expect_error(&mut self, instance: *mut XsvInstance, bytes: &[u8]) -> ErrorPacket {
        let sequence = self.send(instance, bytes);
        let packet = read_packet(&mut self.stream, self.order).expect("error packet");
        let error = parse_error(self.order, &packet);
        assert_eq!(error.sequence, sequence, "error sequence mismatch");
        error
    }

    fn intern_atom(
        &mut self,
        instance: *mut XsvInstance,
        name: &[u8],
        only_if_exists: bool,
    ) -> u32 {
        let mut body = Vec::new();
        body.extend_from_slice(&u16_bytes(self.order, name.len() as u16));
        body.extend_from_slice(&u16_bytes(self.order, 0));
        body.extend_from_slice(name);
        while !body.len().is_multiple_of(4) {
            body.push(0);
        }
        let request = wire_request(self.order, 16, u8::from(only_if_exists), &body);
        let (_, reply) = self.reply(instance, &request);
        self.order.u32([reply[8], reply[9], reply[10], reply[11]])
    }

    fn atom_name(&mut self, instance: *mut XsvInstance, atom: u32) -> Vec<u8> {
        let request = wire_request(self.order, 17, 0, &u32_bytes(self.order, atom));
        let (_, reply) = self.reply(instance, &request);
        let len = self.order.u16([reply[8], reply[9]]) as usize;
        assert!(
            reply.len() >= 32 + len,
            "GetAtomName reply shorter than declared name"
        );
        reply[32..32 + len].to_vec()
    }

    fn list_extensions(&mut self, instance: *mut XsvInstance) -> Vec<Vec<u8>> {
        let request = wire_request(self.order, 99, 0, &[]);
        let (_, reply) = self.reply(instance, &request);
        let count = reply[1] as usize;
        let units = self.order.u32([reply[4], reply[5], reply[6], reply[7]]) as usize;
        let body = &reply[32..];
        assert_eq!(body.len(), units * 4, "ListExtensions reply length");
        let mut names = Vec::with_capacity(count);
        let mut position = 0usize;
        for _ in 0..count {
            assert!(position < body.len(), "ListExtensions name truncated");
            let len = body[position] as usize;
            position += 1;
            assert!(
                len > 0 && position + len <= body.len(),
                "ListExtensions name length {len} overruns the reply"
            );
            names.push(body[position..position + len].to_vec());
            position += len;
        }
        assert!(
            body[position..].iter().all(|byte| *byte == 0),
            "ListExtensions padding was nonzero"
        );
        names
    }

    fn query_extension(&mut self, instance: *mut XsvInstance, name: &[u8]) -> (u8, u8, u8, u8) {
        let request = query_extension_request(self.order, name);
        let (_, reply) = self.reply(instance, &request);
        assert_eq!(reply.len(), 32, "QueryExtension reply length");
        (reply[8], reply[9], reply[10], reply[11])
    }

    fn query_clients(&mut self, instance: *mut XsvInstance, xres_major: u8) -> Vec<(u32, u32)> {
        let request = wire_request(self.order, xres_major, 1, &[]);
        let (_, reply) = self.reply(instance, &request);
        let count = self.order.u32([reply[8], reply[9], reply[10], reply[11]]) as usize;
        let length = self.order.u32([reply[4], reply[5], reply[6], reply[7]]) as usize;
        assert_eq!(length, count * 2, "QueryClients length field");
        assert_eq!(reply.len(), 32 + count * 8, "QueryClients reply size");
        let mut rows = Vec::with_capacity(count);
        for index in 0..count {
            let offset = 32 + index * 8;
            let base = self.order.u32([
                reply[offset],
                reply[offset + 1],
                reply[offset + 2],
                reply[offset + 3],
            ]);
            let mask = self.order.u32([
                reply[offset + 4],
                reply[offset + 5],
                reply[offset + 6],
                reply[offset + 7],
            ]);
            rows.push((base, mask));
        }
        assert!(
            rows.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "QueryClients rows are not sorted by unsigned base: {rows:?}"
        );
        rows
    }

    fn query_client_resources(
        &mut self,
        instance: *mut XsvInstance,
        xres_major: u8,
        xid: u32,
        type_names: &std::collections::BTreeMap<u32, Vec<u8>>,
    ) -> Vec<(Vec<u8>, u32)> {
        let request = query_client_resources_request(self.order, xres_major, xid);
        let (_, reply) = self.reply(instance, &request);
        let count = self.order.u32([reply[8], reply[9], reply[10], reply[11]]) as usize;
        let length = self.order.u32([reply[4], reply[5], reply[6], reply[7]]) as usize;
        assert_eq!(length, count * 2, "QueryClientResources length field");
        assert_eq!(
            reply.len(),
            32 + count * 8,
            "QueryClientResources reply size"
        );
        let mut rows = Vec::with_capacity(count);
        for index in 0..count {
            let offset = 32 + index * 8;
            let atom = self.order.u32([
                reply[offset],
                reply[offset + 1],
                reply[offset + 2],
                reply[offset + 3],
            ]);
            let count = self.order.u32([
                reply[offset + 4],
                reply[offset + 5],
                reply[offset + 6],
                reply[offset + 7],
            ]);
            assert!(count > 0, "QueryClientResources listed a zero count");
            let name = type_names
                .get(&atom)
                .unwrap_or_else(|| panic!("reply named unknown type atom {atom}"))
                .clone();
            rows.push((name, count));
        }
        assert!(
            rows.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "QueryClientResources rows are not sorted by type name: {rows:?}"
        );
        rows
    }

    fn expect_bad_value(&mut self, instance: *mut XsvInstance, xres_major: u8, xid: u32) {
        let request = query_client_resources_request(self.order, xres_major, xid);
        let error = self.expect_error(instance, &request);
        assert_eq!(error.code, 2, "expected BadValue, got {}", error.code);
        assert_eq!(error.bad_value, xid, "BadValue did not carry the xid");
        assert_eq!(error.major, xres_major, "BadValue major opcode");
        assert_eq!(error.minor, 2, "BadValue minor opcode");
    }
}

struct ErrorPacket {
    code: u8,
    sequence: u16,
    bad_value: u32,
    major: u8,
    minor: u16,
}

fn parse_error(order: ByteOrder, packet: &[u8]) -> ErrorPacket {
    assert_eq!(packet.len(), 32, "error packet size");
    assert_eq!(packet[0], 0, "packet is not an error");
    ErrorPacket {
        code: packet[1],
        sequence: order.u16([packet[2], packet[3]]),
        bad_value: order.u32([packet[4], packet[5], packet[6], packet[7]]),
        major: packet[10],
        minor: order.u16([packet[8], packet[9]]),
    }
}

fn query_client_resources_request(order: ByteOrder, xres_major: u8, xid: u32) -> Vec<u8> {
    wire_request(order, xres_major, 2, &u32_bytes(order, xid))
}

/// A spec-shaped `QueryClientIds` request asking one client for its PID.
fn query_client_ids_request(order: ByteOrder, xres_major: u8, client: u32, mask: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, 1));
    body.extend_from_slice(&u32_bytes(order, client));
    body.extend_from_slice(&u32_bytes(order, mask));
    wire_request(order, xres_major, 4, &body)
}

fn create_input_only_window_request(
    order: ByteOrder,
    wid: u32,
    parent: u32,
    width: u16,
    height: u16,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, wid));
    body.extend_from_slice(&u32_bytes(order, parent));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(&u16_bytes(order, width));
    body.extend_from_slice(&u16_bytes(order, height));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(&u16_bytes(order, 2));
    body.extend_from_slice(&u32_bytes(order, 0));
    body.extend_from_slice(&u32_bytes(order, 0));
    wire_request(order, 1, 0, &body)
}

fn create_pixmap_request(
    order: ByteOrder,
    depth: u8,
    pid: u32,
    drawable: u32,
    width: u16,
    height: u16,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, pid));
    body.extend_from_slice(&u32_bytes(order, drawable));
    body.extend_from_slice(&u16_bytes(order, width));
    body.extend_from_slice(&u16_bytes(order, height));
    wire_request(order, 53, depth, &body)
}

fn free_pixmap_request(order: ByteOrder, pid: u32) -> Vec<u8> {
    wire_request(order, 54, 0, &u32_bytes(order, pid))
}

fn create_gc_tiled_request(order: ByteOrder, cid: u32, drawable: u32, tile: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, cid));
    body.extend_from_slice(&u32_bytes(order, drawable));
    body.extend_from_slice(&u32_bytes(order, (1 << 8) | (1 << 10)));
    body.extend_from_slice(&u32_bytes(order, 1));
    body.extend_from_slice(&u32_bytes(order, tile));
    wire_request(order, 55, 0, &body)
}

fn raw_request(
    order: ByteOrder,
    opcode: u8,
    minor: u8,
    declared_units: u16,
    body: &[u8],
) -> Vec<u8> {
    let mut bytes = vec![opcode, minor];
    bytes.extend_from_slice(&order.put_u16(declared_units));
    bytes.extend_from_slice(body);
    bytes.resize(usize::from(declared_units) * 4, 0);
    bytes
}

fn extended_request(
    order: ByteOrder,
    opcode: u8,
    minor: u8,
    total_units: u32,
    body: &[u8],
) -> Vec<u8> {
    let mut bytes = vec![opcode, minor, 0, 0];
    bytes.extend_from_slice(&order.put_u32(total_units));
    bytes.extend_from_slice(body);
    assert_eq!(
        bytes.len(),
        total_units as usize * 4,
        "extended test frame length"
    );
    bytes
}

fn negotiated_version_request(
    order: ByteOrder,
    major: u8,
    client_major: u8,
    client_minor: u8,
) -> Vec<u8> {
    wire_request(order, major, 0, &[client_major, client_minor, 0, 0])
}

fn assert_bad_length(
    client: &mut WireClient,
    instance: *mut XsvInstance,
    request: &[u8],
    major: u8,
    minor: u16,
    bad_value: u32,
) {
    let error = client.expect_error(instance, request);
    assert_eq!(
        error.code, 16,
        "expected BadLength, got code {} for minor {minor}",
        error.code
    );
    assert_eq!(
        error.bad_value, bad_value,
        "BadLength bad_value for minor {minor}"
    );
    assert_eq!(error.major, major, "BadLength major opcode");
    assert_eq!(error.minor, minor, "BadLength minor opcode");
}

fn assert_bad_request(
    client: &mut WireClient,
    instance: *mut XsvInstance,
    request: &[u8],
    major: u8,
    minor: u16,
) {
    let error = client.expect_error(instance, request);
    assert_eq!(
        error.code, 1,
        "expected BadRequest, got code {} for minor {minor}",
        error.code
    );
    assert_eq!(
        error.bad_value,
        u32::from(major),
        "BadRequest bad_value for minor {minor}"
    );
    assert_eq!(error.major, major, "BadRequest major opcode");
    assert_eq!(error.minor, minor, "BadRequest minor opcode");
}

#[repr(C)]
struct IoVec {
    base: *mut u8,
    len: usize,
}

#[repr(C)]
struct MsgHdr {
    name: *mut u8,
    namelen: u32,
    iov: *mut IoVec,
    iovlen: usize,
    control: *mut u8,
    controllen: usize,
    flags: i32,
}

extern "C" {
    fn sendmsg(fd: i32, msg: *const MsgHdr, flags: i32) -> isize;
    fn recvmsg(fd: i32, msg: *mut MsgHdr, flags: i32) -> isize;
    fn memfd_create(name: *const i8, flags: u32) -> i32;
}

fn send_frame_with_fd(stream: &mut UnixStream, bytes: &[u8], fd: Option<i32>) {
    const SOL_SOCKET: i32 = 1;
    const SCM_RIGHTS: i32 = 1;
    let mut iov = IoVec {
        base: bytes.as_ptr() as *mut u8,
        len: bytes.len(),
    };
    let mut control = [0u8; 24];
    let (control_ptr, controllen) = match fd {
        Some(fd) => {
            let cmsg_len: usize = 20;
            control[0..8].copy_from_slice(&cmsg_len.to_ne_bytes());
            control[8..12].copy_from_slice(&SOL_SOCKET.to_ne_bytes());
            control[12..16].copy_from_slice(&SCM_RIGHTS.to_ne_bytes());
            control[16..20].copy_from_slice(&fd.to_ne_bytes());
            (control.as_mut_ptr(), cmsg_len)
        }
        None => (control.as_mut_ptr(), 0),
    };
    let message = MsgHdr {
        name: std::ptr::null_mut(),
        namelen: 0,
        iov: &mut iov,
        iovlen: 1,
        control: control_ptr,
        controllen,
        flags: 0,
    };
    // SAFETY: every pointer above is live for this call.
    let count = unsafe { sendmsg(stream.as_raw_fd(), &message, 0) };
    assert_eq!(
        count as usize,
        bytes.len(),
        "sendmsg delivered the complete frame"
    );
}

/// Receive one complete packet plus any descriptors that rode with it.
fn recv_packet_with_fds(stream: &mut UnixStream, order: ByteOrder) -> (Vec<u8>, Vec<i32>) {
    const SOL_SOCKET: i32 = 1;
    const SCM_RIGHTS: i32 = 1;
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    let mut buffer = [0u8; 4096];
    let mut control = [0u8; 64];
    let mut iov = IoVec {
        base: buffer.as_mut_ptr(),
        len: buffer.len(),
    };
    let mut message = MsgHdr {
        name: std::ptr::null_mut(),
        namelen: 0,
        iov: &mut iov,
        iovlen: 1,
        control: control.as_mut_ptr(),
        controllen: control.len(),
        flags: 0,
    };
    // SAFETY: every pointer above is live for this call.
    let count = unsafe { recvmsg(stream.as_raw_fd(), &mut message, 0) };
    assert!(count >= 8, "a reply or error arrived");
    let mut packet = buffer[..count as usize].to_vec();
    let mut fds = Vec::new();
    let control_len = message.controllen.min(control.len());
    let mut offset = 0usize;
    while offset + 16 <= control_len {
        let len = usize::from_ne_bytes(control[offset..offset + 8].try_into().expect("cmsg len"));
        let level = i32::from_ne_bytes(control[offset + 8..offset + 12].try_into().expect("level"));
        let kind = i32::from_ne_bytes(control[offset + 12..offset + 16].try_into().expect("type"));
        if len < 16 || offset + len > control_len {
            break;
        }
        if level == SOL_SOCKET && kind == SCM_RIGHTS {
            let mut cursor = offset + 16;
            while cursor + 4 <= offset + len {
                fds.push(i32::from_ne_bytes(
                    control[cursor..cursor + 4].try_into().expect("fd"),
                ));
                cursor += 4;
            }
        }
        offset += (len + 7) & !7;
    }
    let needed = if packet[0] == 1 {
        let units = order.u32([packet[4], packet[5], packet[6], packet[7]]) as usize;
        32 + units * 4
    } else {
        32
    };
    if packet.len() < needed {
        let mut rest = vec![0u8; needed - packet.len()];
        stream.read_exact(&mut rest).expect("packet body");
        packet.extend_from_slice(&rest);
    }
    (packet, fds)
}

fn memfd_with_bytes(bytes: &[u8]) -> std::fs::File {
    const MFD_CLOEXEC: u32 = 1;
    const MFD_ALLOW_SEALING: u32 = 2;
    // SAFETY: a static name and no borrowed memory.
    let fd = unsafe { memfd_create(c"xresource-shm".as_ptr(), MFD_CLOEXEC | MFD_ALLOW_SEALING) };
    assert!(fd >= 0, "memfd_create");
    // SAFETY: `fd` is a fresh descriptor owned by the returned file.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    file.write_all(bytes).expect("write memfd");
    file
}

const PAGE_BYTES: usize = 4096;
const PROT_NONE: i32 = 0;
const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_PRIVATE: i32 = 2;
const MAP_ANONYMOUS: i32 = 0x20;
const IPC_PRIVATE: i32 = 0;
const IPC_CREAT: i32 = 0o1000;
const IPC_RMID: i32 = 0;
const IPC_SET: i32 = 1;
const IPC_STAT: i32 = 2;

extern "C" {
    fn mmap(
        addr: *mut std::ffi::c_void,
        length: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut std::ffi::c_void;
    fn mprotect(addr: *mut std::ffi::c_void, len: usize, prot: i32) -> i32;
    fn munmap(addr: *mut std::ffi::c_void, len: usize) -> i32;
    fn shmget(key: i32, size: usize, flags: i32) -> i32;
    fn shmctl(shmid: i32, cmd: i32, buf: *mut u8) -> i32;
}

/// Two anonymous pages with the second page `PROT_NONE`, holding `bytes`
/// flush against the guard so using the byte after `bytes.len()` faults.
struct GuardedBytes {
    base: *mut u8,
    total: usize,
    ptr: *mut u8,
}

impl GuardedBytes {
    fn new(bytes: &[u8]) -> Self {
        assert!(bytes.len() <= PAGE_BYTES);
        let total = PAGE_BYTES * 2;
        // SAFETY: anonymous private mapping of two pages; checked immediately.
        let base = unsafe {
            mmap(
                std::ptr::null_mut(),
                total,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert!(base as isize != -1, "mmap guard pages failed");
        let base = base.cast::<u8>();
        // SAFETY: the first page is writable and `bytes.len() <= PAGE_BYTES`;
        // `mprotect` then guards the second page.
        let ptr = unsafe {
            let ptr = base.add(PAGE_BYTES - bytes.len());
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            assert_eq!(
                mprotect(base.add(PAGE_BYTES).cast(), PAGE_BYTES, PROT_NONE),
                0,
                "mprotect guard page"
            );
            ptr
        };
        Self { base, total, ptr }
    }

    fn ptr(&self) -> *const u8 {
        self.ptr
    }
}

impl Drop for GuardedBytes {
    fn drop(&mut self) {
        // SAFETY: unmaps the pair allocated in `new`.
        unsafe {
            munmap(self.base.cast(), self.total);
        }
    }
}

/// The fixed 112-byte legacy prefix of `xsv_config_v2`, serialized without
/// reading any padding bytes from the Rust record.
fn legacy_config_prefix_bytes(config: &XsvCreateConfigV2) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(CONFIG_V2_ABI_BYTES);
    for value in [
        config.size,
        config.abi_version,
        config.flags,
        config.root_width,
        config.root_height,
        config.root_width_mm,
        config.root_height_mm,
        config.max_clients,
        config.max_windows,
        config.max_pixmaps,
        config.max_bytes,
        config.max_pending_events,
        config.max_fds,
        config.max_xwm_resources,
        config.max_request_units,
        config.max_output_bytes,
        config.max_queued_input,
        config.cookie_len,
        config.format_count,
        config.reserved,
    ] {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes.extend_from_slice(&config.enabled_profiles.to_ne_bytes());
    bytes.extend_from_slice(&config.max_buffer_bytes.to_ne_bytes());
    bytes.extend_from_slice(&(config.cookie as usize as u64).to_ne_bytes());
    bytes.extend_from_slice(&(config.formats as usize as u64).to_ne_bytes());
    assert_eq!(bytes.len(), CONFIG_V2_ABI_BYTES);
    bytes
}

/// One private SysV segment removed when dropped so an assertion failure
/// unwinding out of the test still releases it instead of leaving it behind
/// after the test process exits.
struct SysvSegment {
    id: i32,
}

impl SysvSegment {
    /// Create a private segment with the requested mode forced past the umask.
    fn create(size: usize, mode: u16) -> Self {
        // SAFETY: plain syscall with fixed arguments.
        let shmid = unsafe { shmget(IPC_PRIVATE, size, IPC_CREAT | i32::from(mode)) };
        assert!(shmid >= 0, "shmget failed for {size} bytes mode {mode:o}");
        let segment = Self { id: shmid };
        let mut info = [0u8; 128];
        // SAFETY: `info` is writable for the kernel's `shmid_ds` layout.
        assert!(unsafe { shmctl(segment.id, IPC_STAT, info.as_mut_ptr()) } >= 0);
        info[20..22].copy_from_slice(&mode.to_ne_bytes());
        // SAFETY: same record now carrying the requested mode.
        assert!(unsafe { shmctl(segment.id, IPC_SET, info.as_mut_ptr()) } >= 0);
        segment
    }

    fn id(&self) -> i32 {
        self.id
    }
}

impl Drop for SysvSegment {
    fn drop(&mut self) {
        // SAFETY: marks this test's private segment for removal.
        let result = unsafe { shmctl(self.id, IPC_RMID, std::ptr::null_mut()) };
        if !std::thread::panicking() {
            assert!(result >= 0, "IPC_RMID failed for segment {}", self.id);
        }
    }
}

fn xres_major(client: &mut WireClient, instance: *mut XsvInstance) -> u8 {
    let (present, major, first_event, first_error) =
        client.query_extension(instance, XRESOURCE_NAME);
    assert_eq!(present, 1, "X-Resource was not present");
    assert_eq!((first_event, first_error), (0, 0));
    major
}

fn xresource_type_atoms(
    client: &mut WireClient,
    instance: *mut XsvInstance,
) -> std::collections::BTreeMap<u32, Vec<u8>> {
    let mut atoms = std::collections::BTreeMap::new();
    for name in XRES_TYPE_NAMES {
        let atom = client.intern_atom(instance, name, true);
        assert_ne!(
            atom,
            0,
            "XRes type atom {} missing",
            String::from_utf8_lossy(name)
        );
        atoms.insert(atom, name.to_vec());
    }
    atoms
}

#[test]
fn xresource_selection__requires_exact_name_and_profile() {
    // `flags=0` reads only the legacy 112-byte prefix; the trailing fields
    // are ignored even when they hold a dangling pointer and an absurd length.
    let mut legacy = base_config(COOKIE);
    legacy.size = CONFIG_V2_EXTENSION_TAIL_BYTES as u32;
    legacy.xresource_name_len = u32::MAX;
    legacy.xresource_name = 1usize as *const u8;
    let instance = create(&legacy);
    teardown(instance);

    // A real 112-byte legacy record ending at a guard page: any read past the
    // old prefix faults instead of being masked by a larger allocated record.
    let mut old_record = base_config(COOKIE);
    old_record.size = CONFIG_V2_ABI_BYTES as u32;
    let guarded_prefix = legacy_config_prefix_bytes(&old_record);
    let guarded = GuardedBytes::new(&guarded_prefix);
    let mut out = 1usize as *mut XsvInstance;
    // SAFETY: the guarded buffer holds the complete 112-byte legacy prefix.
    let code = xsv_create_v2(guarded.ptr().cast(), &mut out);
    assert_eq!(
        code, 0,
        "112-byte legacy prefix at a guard page was rejected"
    );
    assert!(
        !out.is_null(),
        "successful legacy create returned no instance"
    );
    teardown(out);

    let mut short = base_config(COOKIE);
    short.size = (CONFIG_V2_ABI_BYTES as u32) - 1;
    assert_eq!(try_create(&short).unwrap_err(), V2_INVALID);

    // `flags=1` requires the complete 128-byte record and a nonzero profile.
    let mut missing_tail = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
    missing_tail.size = CONFIG_V2_ABI_BYTES as u32;
    assert_eq!(try_create(&missing_tail).unwrap_err(), V2_INVALID);
    let mut one_byte_short = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
    one_byte_short.size = (CONFIG_V2_EXTENSION_TAIL_BYTES as u32) - 1;
    assert_eq!(try_create(&one_byte_short).unwrap_err(), V2_INVALID);

    let valid = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
    let instance = create(&valid);
    teardown(instance);

    // A larger future record is accepted; only the declared fields are read.
    let mut future = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
    future.size = CONFIG_V2_EXTENSION_TAIL_BYTES as u32 + 32;
    let instance = create(&future);
    teardown(instance);

    // Only the ten name bytes are inspected; a guard page after the name
    // catches an eleventh-byte read.
    let guarded_name = GuardedBytes::new(XRESOURCE_NAME);
    let mut at_page = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
    at_page.xresource_name = guarded_name.ptr();
    at_page.xresource_name_len = XRESOURCE_NAME_LEN;
    let instance = create(&at_page);
    teardown(instance);

    // A following NUL or other byte does not change the selection.
    let mut name_with_trailer = *b"X-Resource\0";
    let mut terminated = xresource_selection_config(COOKIE, 0x1, &name_with_trailer);
    terminated.xresource_name = name_with_trailer.as_ptr();
    terminated.xresource_name_len = XRESOURCE_NAME_LEN;
    let instance = create(&terminated);
    teardown(instance);
    name_with_trailer[10] = b'Z';
    let mut longer = xresource_selection_config(COOKIE, 0x1, &name_with_trailer);
    longer.xresource_name = name_with_trailer.as_ptr();
    longer.xresource_name_len = XRESOURCE_NAME_LEN;
    let instance = create(&longer);
    teardown(instance);

    // Wrong names at the required length.
    for bad in [
        &b"x-resource"[..],
        &b"X_Resource"[..],
        &b"X-Resourc_"[..],
        &b"X-ResourcX"[..],
    ] {
        let config = xresource_selection_config(COOKIE, 0x1, bad);
        assert_eq!(
            try_create(&config).unwrap_err(),
            V2_INVALID,
            "wrong name {} accepted",
            String::from_utf8_lossy(bad)
        );
    }
    // Wrong declared lengths.
    for len in [0u32, 9, 11] {
        let mut config = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
        config.xresource_name_len = len;
        assert_eq!(
            try_create(&config).unwrap_err(),
            V2_INVALID,
            "name length {len} accepted"
        );
    }
    let mut null_name = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
    null_name.xresource_name = std::ptr::null();
    assert_eq!(try_create(&null_name).unwrap_err(), V2_INVALID);

    // X-Resource must be explicitly selected through a profile mask.
    let zero_profiles = xresource_selection_config(COOKIE, 0, XRESOURCE_NAME);
    assert_eq!(try_create(&zero_profiles).unwrap_err(), V2_INVALID);

    for flags in [2u32, 3, 0x8000_0000] {
        let mut config = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
        config.flags = flags;
        assert_eq!(
            try_create(&config).unwrap_err(),
            V2_INVALID,
            "unknown flag {flags:#x} accepted"
        );
    }
    let mut reserved = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
    reserved.reserved = 1;
    assert_eq!(try_create(&reserved).unwrap_err(), V2_INVALID);

    for profiles in [
        1u64 << 4,
        1u64 << 5,
        1u64 << 63,
        (1 << 3) | (1 << 4),
        (1 << 3) | (1 << 4) | (1 << 5),
    ] {
        let config = xresource_selection_config(COOKIE, profiles, XRESOURCE_NAME);
        assert_eq!(
            try_create(&config).unwrap_err(),
            V2_INVALID,
            "unavailable profile mask {profiles:#x} accepted"
        );
    }

    // Every excluded matrix name and wrong-case variant, at its real length,
    // is refused as a selection without delivering an instance.
    for name in EXCLUDED_EXTENSION_NAMES {
        let config = xresource_selection_config(COOKIE, 0x1, name);
        assert_eq!(config.xresource_name_len, name.len() as u32);
        assert_eq!(
            try_create(&config).unwrap_err(),
            V2_INVALID,
            "excluded name {} was accepted as a selection",
            String::from_utf8_lossy(name)
        );
    }
}

#[test]
fn xresource_selection__rejects_pairing_entry_and_requires_regular_create() {
    let config = xresource_selection_config(COOKIE, 0x3, XRESOURCE_NAME);
    let mut out = 1usize as *mut XsvInstance;
    assert_eq!(
        xsv_create_input_pairing_v2(&config, &mut out),
        V2_INVALID,
        "pairing entry accepted the X-Resource selection tail"
    );
    assert!(
        out.is_null(),
        "rejected pairing create published an instance"
    );

    // The same configuration through the regular v2 entry enables X-Resource.
    let instance = create(&config);
    let mut regular = WireClient::connect(instance, ROLE_APPLICATION, ByteOrder::Big, false);
    let (present, _, first_event, first_error) = regular.query_extension(instance, XRESOURCE_NAME);
    assert_eq!(
        (present, first_event, first_error),
        (1, 0, 0),
        "regular v2 create did not advertise X-Resource"
    );
    drop(regular);
    teardown(instance);

    // A flag-zero record with the tail bytes present still creates through
    // pairing and never advertises X-Resource.
    let mut legacy = xresource_selection_config(COOKIE, 0x3, XRESOURCE_NAME);
    legacy.flags = 0;
    let mut pairing_out = std::ptr::null_mut();
    assert_eq!(
        xsv_create_input_pairing_v2(&legacy, &mut pairing_out),
        0,
        "flag-zero pairing create failed"
    );
    assert!(!pairing_out.is_null());
    let mut pairing = WireClient::connect(pairing_out, ROLE_APPLICATION, ByteOrder::Little, false);
    assert_eq!(
        pairing.query_extension(pairing_out, XRESOURCE_NAME).0,
        0,
        "flag-zero pairing instance advertised X-Resource"
    );
    drop(pairing);
    teardown(pairing_out);
}

#[test]
fn xresource_atoms__preload_before_first_client_and_limit_without_partial_instance() {
    let _hooks = XresourceHookGuard;
    // Five names are predefined; the preload needs ten fresh Atom IDs.
    set_test_xresource_atom_headroom(Some(9));
    let config = xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME);
    assert_eq!(
        try_create(&config).unwrap_err(),
        V2_LIMIT,
        "short Atom headroom must report XSV_V2_LIMIT"
    );

    // The same constrained budget without the selection still creates and
    // preloads nothing; the nine fresh IDs remain available to the client.
    let mut legacy = base_config(COOKIE);
    legacy.enabled_profiles = 0x1;
    let instance = create(&legacy);
    let mut plain = WireClient::connect(instance, ROLE_APPLICATION, ByteOrder::Little, false);
    for name in XRES_TYPE_NAMES {
        let atom = plain.intern_atom(instance, name, true);
        let predefined = matches!(
            name,
            b"COLORMAP" | b"CURSOR" | b"FONT" | b"PIXMAP" | b"WINDOW"
        );
        assert_eq!(
            atom != 0,
            predefined,
            "unselected instance Atom table for {}",
            String::from_utf8_lossy(name)
        );
    }
    assert_eq!(
        plain.query_extension(instance, XRESOURCE_NAME).0,
        0,
        "X-Resource must not be advertised without the selection tail"
    );
    let mut probes = Vec::new();
    for index in 0..9u8 {
        let name = format!("XresourceBudgetProbe{index}");
        let atom = plain.intern_atom(instance, name.as_bytes(), false);
        assert_ne!(atom, 0, "probe {index} did not fit the nine-ID budget");
        probes.push(atom);
    }
    probes.sort_unstable();
    probes.dedup();
    assert_eq!(
        probes.len(),
        9,
        "nine probes must consume nine distinct IDs"
    );
    let overflow = intern_request(ByteOrder::Little, b"XresourceBudgetOverflow");
    let error = plain.expect_error(instance, &overflow);
    assert_eq!(
        error.code, 11,
        "tenth fresh name did not exhaust the same constrained budget"
    );
    assert_eq!((error.major, error.minor), (16, 0));
    drop(plain);
    teardown(instance);

    // Restoring the Atom headroom lets the same explicit selection retry and
    // read every type Atom before the first X-Resource request.
    set_test_xresource_atom_headroom(None);
    let instance = create(&xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME));
    let mut stream = WireClient::connect(instance, ROLE_APPLICATION, ByteOrder::Little, false);
    assert_eq!(
        stream.intern_atom(instance, b"COLORMAP", true),
        7,
        "predefined COLORMAP ID changed"
    );
    assert_eq!(stream.intern_atom(instance, b"CURSOR", true), 8);
    assert_eq!(stream.intern_atom(instance, b"FONT", true), 18);
    assert_eq!(stream.intern_atom(instance, b"PIXMAP", true), 20);
    assert_eq!(stream.intern_atom(instance, b"WINDOW", true), 33);
    let mut fresh_ids = Vec::new();
    for name in XRES_TYPE_NAMES {
        let atom = stream.intern_atom(instance, name, true);
        assert_ne!(
            atom,
            0,
            "type atom {} missing before the first X-Resource request",
            String::from_utf8_lossy(name)
        );
        assert_eq!(
            stream.atom_name(instance, atom),
            name,
            "GetAtomName did not return the exact type name"
        );
        if !matches!(
            name,
            b"COLORMAP" | b"CURSOR" | b"FONT" | b"PIXMAP" | b"WINDOW"
        ) {
            fresh_ids.push(atom);
        }
    }
    fresh_ids.sort_unstable();
    fresh_ids.dedup();
    assert_eq!(fresh_ids.len(), 10, "ten fresh type Atoms are required");

    // Runtime queries allocate no Atoms: two probe intern calls stay adjacent.
    let probe_before = stream.intern_atom(instance, b"ProbeBeforeXRes", false);
    let major = xres_major(&mut stream, instance);
    let _ = stream.query_clients(instance, major);
    let atoms = xresource_type_atoms(&mut stream, instance);
    let _ = stream.query_client_resources(instance, major, stream.base, &atoms);
    let probe_after = stream.intern_atom(instance, b"ProbeAfterXRes", false);
    assert_eq!(
        probe_after,
        probe_before + 1,
        "XRes requests allocated an Atom ID"
    );
    for name in XRES_TYPE_NAMES {
        let atom = stream.intern_atom(instance, name, true);
        assert_ne!(atom, 0);
        assert_eq!(stream.atom_name(instance, atom), name);
    }
    drop(stream);
    teardown(instance);

    // Exactly ten free IDs fit the preload.
    set_test_xresource_atom_headroom(Some(10));
    let instance = create(&xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME));
    teardown(instance);
    set_test_xresource_atom_headroom(None);

    // Dropping any selected XRes minor leaves the descriptor incomplete and
    // refuses the selection; the flag-zero profile still creates.
    for minor in [0u8, 1, 2] {
        set_test_stripped_xresource_minor(Some(minor));
        assert_eq!(
            try_create(&xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME)).unwrap_err(),
            V2_INVALID,
            "missing XRes minor {minor} was not XSV_V2_INVALID"
        );
        let legacy = create(&base_config(COOKIE));
        teardown(legacy);
        set_test_stripped_xresource_minor(None);
        let retry = create(&xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME));
        teardown(retry);
    }
}

const EXCLUDED_EXTENSION_NAMES: [&[u8]; 12] = [
    b"Composite",
    b"DOUBLE-BUFFER",
    b"MIT-SCREEN-SAVER",
    b"DPMS",
    b"XVideo",
    b"XVideo-MotionCompensation",
    b"DRI2",
    b"XFree86-VidModeExtension",
    b"x-resource",
    b"X_Resource",
    b"X-Resource ",
    b"X_RESOURCE",
];

fn extension_ranges(name: &[u8]) -> (u8, u8) {
    match name {
        b"BIG-REQUESTS" | b"Generic Event Extension" | b"Present" | b"X-Resource" | b"XINERAMA" => {
            (0, 0)
        }
        b"DAMAGE" | b"MIT-SHM" => (1, 1),
        b"RANDR" => (2, 4),
        b"RENDER" | b"XInputExtension" => (0, 5),
        b"SHAPE" => (1, 0),
        b"XFIXES" | b"XKEYBOARD" => (2, 1),
        _ => panic!(
            "unexpected extension name {}",
            String::from_utf8_lossy(name)
        ),
    }
}

fn discovery_expectations() -> Vec<(u64, Vec<&'static [u8]>)> {
    vec![
        (0, vec![]),
        (0x1, vec![&b"BIG-REQUESTS"[..]]),
        (0x3, vec![&b"BIG-REQUESTS"[..]]),
        (
            0x4,
            vec![
                &b"DAMAGE"[..],
                &b"RENDER"[..],
                &b"SHAPE"[..],
                &b"XFIXES"[..],
            ],
        ),
        (
            0x8,
            vec![
                &b"DAMAGE"[..],
                &b"Generic Event Extension"[..],
                &b"Present"[..],
                &b"XFIXES"[..],
            ],
        ),
        (
            0xc,
            vec![
                &b"DAMAGE"[..],
                &b"Generic Event Extension"[..],
                &b"Present"[..],
                &b"RENDER"[..],
                &b"SHAPE"[..],
                &b"XFIXES"[..],
            ],
        ),
        (
            0x40,
            vec![
                &b"Generic Event Extension"[..],
                &b"XInputExtension"[..],
                &b"XKEYBOARD"[..],
            ],
        ),
        (0x80, vec![&b"RANDR"[..], &b"XINERAMA"[..]]),
        (0x100, vec![&b"MIT-SHM"[..]]),
        (
            0x1c7,
            vec![
                &b"BIG-REQUESTS"[..],
                &b"DAMAGE"[..],
                &b"Generic Event Extension"[..],
                &b"MIT-SHM"[..],
                &b"RANDR"[..],
                &b"RENDER"[..],
                &b"SHAPE"[..],
                &b"XFIXES"[..],
                &b"XINERAMA"[..],
                &b"XInputExtension"[..],
                &b"XKEYBOARD"[..],
            ],
        ),
    ]
}

fn sorted_names(mut names: Vec<&[u8]>) -> Vec<Vec<u8>> {
    names.sort_unstable();
    names.into_iter().map(|name| name.to_vec()).collect()
}

fn assert_discovery(instance: *mut XsvInstance, order: ByteOrder, expected: &[Vec<u8>]) {
    let mut client = WireClient::connect(instance, ROLE_APPLICATION, order, false);
    assert_eq!(
        client.list_extensions(instance),
        expected,
        "{order:?} ListExtensions mismatch"
    );
    let mut event_cursor = 64u8;
    let mut error_cursor = 128u8;
    for (index, name) in expected.iter().enumerate() {
        let (event_range, error_range) = extension_ranges(name);
        let event_base = if event_range > 0 {
            let base = event_cursor;
            event_cursor = event_cursor
                .checked_add(event_range)
                .expect("event range fits");
            base
        } else {
            0
        };
        let error_base = if error_range > 0 {
            let base = error_cursor;
            error_cursor = error_cursor
                .checked_add(error_range)
                .expect("error range fits");
            base
        } else {
            0
        };
        let major = 128u8 + index as u8;
        assert_eq!(
            client.query_extension(instance, name),
            (1, major, event_base, error_base),
            "{order:?} QueryExtension identity for {}",
            String::from_utf8_lossy(name)
        );
    }
    for name in EXCLUDED_EXTENSION_NAMES {
        assert_eq!(
            client.query_extension(instance, name),
            (0, 0, 0, 0),
            "{order:?} excluded extension {} was advertised",
            String::from_utf8_lossy(name)
        );
    }
    // The next major is unassigned; a complete frame must be BadRequest.
    let unassigned = 128u8 + expected.len() as u8;
    let request = wire_request(order, unassigned, 0, &[0u8; 4]);
    let error = client.expect_error(instance, &request);
    assert_eq!(error.code, 1, "{order:?} unassigned major error code");
    assert_eq!(error.bad_value, u32::from(unassigned));
    assert_eq!(error.major, unassigned);
    assert_eq!(error.minor, 0);

    // Reconnecting and interning an extension-named Atom change nothing.
    drop(client);
    pump(instance);
    let mut client = WireClient::connect(instance, ROLE_APPLICATION, order, false);
    assert_eq!(client.list_extensions(instance), expected);
    assert_ne!(client.intern_atom(instance, XRESOURCE_NAME, false), 0);
    assert_eq!(client.list_extensions(instance), expected);
    let xres_expected = expected.iter().any(|name| name == XRESOURCE_NAME);
    let identity = client.query_extension(instance, XRESOURCE_NAME);
    if xres_expected {
        let index = expected
            .iter()
            .position(|name| name == XRESOURCE_NAME)
            .expect("X-Resource index");
        assert_eq!(
            identity,
            (1, 128 + index as u8, 0, 0),
            "{order:?} X-Resource identity"
        );
    } else {
        assert_eq!(identity, (0, 0, 0, 0));
    }
    drop(client);
    pump(instance);
}

#[test]
fn profile_union_discovery__selects_exact_extension_identities() {
    for (index, (mask, base)) in discovery_expectations().into_iter().enumerate() {
        let legacy_order = if index.is_multiple_of(2) {
            ByteOrder::Little
        } else {
            ByteOrder::Big
        };
        let xres_order = if index.is_multiple_of(2) {
            ByteOrder::Big
        } else {
            ByteOrder::Little
        };
        let mut legacy = base_config(COOKIE);
        legacy.enabled_profiles = mask;
        let instance = create(&legacy);
        let expected = sorted_names(base.clone());
        assert_discovery(instance, legacy_order, &expected);
        teardown(instance);

        if mask != 0 {
            let instance = create(&xresource_selection_config(COOKIE, mask, XRESOURCE_NAME));
            let mut with_xres = base;
            with_xres.push(XRESOURCE_NAME);
            let expected = sorted_names(with_xres);
            assert_discovery(instance, xres_order, &expected);
            teardown(instance);
        }
    }

    // Bits 4 and 5 lack handlers; without them the profile closure is
    // unavailable and no instance is delivered.
    for mask in [0x2u64, 0x18, 0x38, 0x1ff, 0x200] {
        let mut legacy = base_config(COOKIE);
        legacy.enabled_profiles = mask;
        assert_eq!(
            try_create(&legacy).unwrap_err(),
            V2_INVALID,
            "legacy mask {mask:#x} accepted"
        );
        let selected = xresource_selection_config(COOKIE, mask, XRESOURCE_NAME);
        assert_eq!(
            try_create(&selected).unwrap_err(),
            V2_INVALID,
            "X-Resource selection mask {mask:#x} accepted"
        );
    }
}

#[test]
fn xresource_clients__report_active_ranges_and_core_resource_counts() {
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let instance = create(&xresource_selection_config(COOKIE, 0x3, XRESOURCE_NAME));
        let mut observer = WireClient::connect(instance, ROLE_APPLICATION, order, false);
        let mut creator = WireClient::connect(instance, ROLE_APPLICATION, order, false);
        let mut xwm = WireClient::connect(instance, ROLE_XWM, order, true);
        let _awaiting = adopt(instance, ROLE_APPLICATION, order).expect("awaiting setup client");
        {
            let mut failed = adopt(instance, ROLE_APPLICATION, order).expect("failed setup client");
            failed
                .write_all(&setup_request(
                    order,
                    b"MIT-MAGIC-COOKIE-1",
                    b"wrong-cookie",
                ))
                .expect("write failing setup");
            pump(instance);
            let reply = read_setup(&mut failed, order).expect("setup failure envelope");
            assert_ne!(reply.status, 1, "{order:?} wrong cookie completed Setup");
            drop(failed);
            pump(instance);
        }
        let major = xres_major(&mut observer, instance);
        let mut expected_clients = vec![
            (observer.base, observer.mask),
            (creator.base, creator.mask),
            (xwm.base, xwm.mask),
        ];
        expected_clients.sort_unstable();
        assert_eq!(
            observer.query_clients(instance, major),
            expected_clients,
            "{order:?} active Setup-complete clients only"
        );
        let atoms = xresource_type_atoms(&mut observer, instance);
        assert_eq!(
            observer.query_client_resources(instance, major, xwm.base, &atoms),
            Vec::new(),
            "{order:?} XWM owns no counted resources"
        );

        let root = 0x0000_0025u32;
        let window_io = creator.base | 0x10;
        let window_input = creator.base | 0x11;
        let pixmap = creator.base | 0x12;
        let gc = creator.base | 0x13;
        for request in [
            create_window_request(order, window_io, root, 0, 0, 20, 20, 0),
            create_input_only_window_request(order, window_input, root, 20, 20),
            create_pixmap_request(order, 24, pixmap, root, 2, 2),
            create_gc_tiled_request(order, gc, window_io, pixmap),
        ] {
            let _ = creator.send(instance, &request);
        }
        let expected = vec![
            (b"GC".to_vec(), 1),
            (b"PIXMAP".to_vec(), 1),
            (b"WINDOW".to_vec(), 2),
        ];
        for selector in [
            creator.base,
            window_io,
            window_input,
            pixmap,
            gc,
            creator.base | 0x2_ffff,
        ] {
            assert_eq!(
                observer.query_client_resources(instance, major, selector, &atoms),
                expected,
                "{order:?} selector {selector:#x} did not select the creator"
            );
        }
        assert_eq!(
            xwm.query_client_resources(instance, major, creator.base, &atoms),
            expected,
            "{order:?} XWM could not read the same counts"
        );
        assert_eq!(
            creator.query_client_resources(instance, major, creator.base, &atoms),
            expected,
            "{order:?} creator could not read its own counts"
        );
        for xid in [0u32, 1, 0x20, 0x21, 0x22, 0x25, 0x0700_0000] {
            observer.expect_bad_value(instance, major, xid);
        }
        expect_no_packet(&mut observer.stream);

        // A property, a selection ownership and a server grab add no rows.
        let property = observer.intern_atom(instance, b"XResProbeProp", false);
        let _ = creator.send(
            instance,
            &change_property_request(
                order,
                0,
                window_io,
                property,
                property,
                32,
                &u32_bytes(order, 7),
            ),
        );
        let _ = creator.send(
            instance,
            &set_selection_owner_request(order, window_io, property),
        );
        let _ = creator.send(instance, &wire_request(order, 36, 0, &[]));
        let _ = creator.send(instance, &wire_request(order, 37, 0, &[]));
        let _ = creator.send(instance, &grab_key_request(order, window_io, 65));
        expect_no_packet(&mut creator.stream);
        assert_eq!(
            observer.query_client_resources(instance, major, creator.base, &atoms),
            expected,
            "{order:?} unrelated state changed resource counts"
        );

        // Freeing the Pixmap removes its row even though the GC still tiles
        // with it; the released XID still selects the creator's range.
        let _ = creator.send(instance, &free_pixmap_request(order, pixmap));
        let after_free = vec![(b"GC".to_vec(), 1), (b"WINDOW".to_vec(), 2)];
        assert_eq!(
            observer.query_client_resources(instance, major, creator.base, &atoms),
            after_free,
            "{order:?} freed Pixmap still counted"
        );
        assert_eq!(
            observer.query_client_resources(instance, major, pixmap, &atoms),
            after_free,
            "{order:?} released XID selector did not select the creator"
        );

        let old_base = creator.base;
        drop(creator);
        pump(instance);
        let mut expected_clients = vec![(observer.base, observer.mask), (xwm.base, xwm.mask)];
        expected_clients.sort_unstable();
        assert_eq!(
            observer.query_clients(instance, major),
            expected_clients,
            "{order:?} disconnected client still listed"
        );
        for xid in [old_base, old_base | 0x10, pixmap, gc] {
            observer.expect_bad_value(instance, major, xid);
        }
        expect_no_packet(&mut observer.stream);
        assert_eq!(
            observer.query_client_resources(instance, major, observer.base, &atoms),
            Vec::new(),
            "{order:?} observer gained resources"
        );

        // A new connection takes the freed numeric range but inherits nothing;
        // reusing one of its old XIDs counts only the new type.
        let mut reuse = WireClient::connect(instance, ROLE_APPLICATION, order, false);
        assert_eq!(
            reuse.base, old_base,
            "{order:?} disconnected range was not reused"
        );
        assert_eq!(
            observer.query_client_resources(instance, major, reuse.base, &atoms),
            Vec::new(),
            "{order:?} new connection inherited old counts"
        );
        let reused_id = reuse.base | 0x10;
        let _ = reuse.send(
            instance,
            &create_pixmap_request(order, 24, reused_id, root, 2, 2),
        );
        let single = vec![(b"PIXMAP".to_vec(), 1)];
        assert_eq!(
            observer.query_client_resources(instance, major, reused_id, &atoms),
            single,
            "{order:?} reused XID kept an old type or count"
        );
        let mut expected_clients = vec![
            (observer.base, observer.mask),
            (xwm.base, xwm.mask),
            (reuse.base, reuse.mask),
        ];
        expected_clients.sort_unstable();
        assert_eq!(observer.query_clients(instance, major), expected_clients);

        // Another instance has overlapping numeric ranges, but a selector only
        // resolves the active client of the queried instance.
        let other = create(&xresource_selection_config(COOKIE, 0x3, XRESOURCE_NAME));
        let mut other_observer = WireClient::connect(other, ROLE_APPLICATION, order, false);
        let mut other_creator = WireClient::connect(other, ROLE_APPLICATION, order, false);
        let other_major = xres_major(&mut other_observer, other);
        let other_atoms = xresource_type_atoms(&mut other_observer, other);
        assert_eq!(
            other_creator.base, old_base,
            "{order:?} isolated instance range setup"
        );
        let other_window = other_creator.base | 0x20;
        let _ = other_creator.send(
            other,
            &create_window_request(order, other_window, root, 0, 0, 8, 8, 0),
        );
        let other_rows = vec![(b"WINDOW".to_vec(), 1)];
        assert_eq!(
            other_observer.query_client_resources(
                other,
                other_major,
                other_creator.base,
                &other_atoms
            ),
            other_rows
        );
        assert_eq!(
            observer.query_client_resources(instance, major, other_window, &atoms),
            single,
            "{order:?} selector returned the other instance's counts"
        );
        other_observer.expect_bad_value(other, other_major, xwm.base);
        expect_no_packet(&mut other_observer.stream);

        drop(reuse);
        drop(xwm);
        drop(observer);
        drop(other_creator);
        drop(other_observer);
        drop(_awaiting);
        teardown(other);
        teardown(instance);
    }
}

#[test]
fn xresource_requests__negotiate_version_and_reject_unsupported_shapes() {
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let instance = create(&xresource_selection_config(COOKIE, 0x1, XRESOURCE_NAME));
        let mut client = WireClient::connect(instance, ROLE_APPLICATION, order, false);
        let major = xres_major(&mut client, instance);

        for (client_major, client_minor, expect_major, expect_minor) in [
            (0u8, 0u8, 0u16, 0u16),
            (1, 0, 1, 0),
            (1, 1, 1, 1),
            (1, 255, 1, 2),
            (2, 0, 1, 2),
        ] {
            let request = negotiated_version_request(order, major, client_major, client_minor);
            let (_, reply) = client.reply(instance, &request);
            assert_eq!(reply.len(), 32, "{order:?} QueryVersion reply size");
            assert_eq!(
                order.u32([reply[4], reply[5], reply[6], reply[7]]),
                0,
                "{order:?} QueryVersion extra length"
            );
            assert_eq!(
                (
                    order.u16([reply[8], reply[9]]),
                    order.u16([reply[10], reply[11]])
                ),
                (expect_major, expect_minor),
                "{order:?} negotiation for {client_major}.{client_minor}"
            );
        }

        for (minor, units, bad_value) in [
            (0u8, 1u16, 1u32),
            (0, 3, 3),
            (1, 2, 2),
            (2, 1, 1),
            (2, 3, 3),
        ] {
            let request = raw_request(order, major, minor, units, &[]);
            assert_bad_length(
                &mut client,
                instance,
                &request,
                major,
                u16::from(minor),
                bad_value,
            );
        }
        expect_no_packet(&mut client.stream);

        for (minor, units) in [(3u8, 3u16), (4, 3), (5, 3), (6, 1), (200, 1)] {
            let request = raw_request(order, major, minor, units, &[]);
            assert_bad_request(&mut client, instance, &request, major, u16::from(minor));
        }
        // A complete QueryClientIds asking for the local PID is still
        // rejected without exposing a PID.
        let pid_request = query_client_ids_request(order, major, client.base, 2);
        assert_bad_request(&mut client, instance, &pid_request, major, 4);
        expect_no_packet(&mut client.stream);
        let request = negotiated_version_request(order, major, 2, 0);
        let (_, reply) = client.reply(instance, &request);
        assert_eq!(
            (
                order.u16([reply[8], reply[9]]),
                order.u16([reply[10], reply[11]])
            ),
            (1, 2),
            "{order:?} valid request after errors"
        );

        let (present, big_major, _, _) = client.query_extension(instance, b"BIG-REQUESTS");
        assert_eq!(present, 1, "{order:?} BIG-REQUESTS missing");
        let enable = wire_request(order, big_major, 0, &[]);
        let (_, reply) = client.reply(instance, &enable);
        assert_eq!(reply.len(), 32);
        assert_eq!(
            order.u32([reply[8], reply[9], reply[10], reply[11]]),
            1_048_576
        );

        let window = client.base | 0x30;
        let _ = client.send(
            instance,
            &create_window_request(order, window, 0x25, 0, 0, 4, 4, 0),
        );
        let request = extended_request(order, major, 0, 3, &[2, 0, 0, 0]);
        let (_, reply) = client.reply(instance, &request);
        assert_eq!(reply.len(), 32);
        assert_eq!(order.u32([reply[4], reply[5], reply[6], reply[7]]), 0);
        assert_eq!(
            (
                order.u16([reply[8], reply[9]]),
                order.u16([reply[10], reply[11]])
            ),
            (1, 2)
        );

        let request = extended_request(order, major, 1, 2, &[]);
        let (_, reply) = client.reply(instance, &request);
        assert_eq!(order.u32([reply[4], reply[5], reply[6], reply[7]]), 2);
        assert_eq!(order.u32([reply[8], reply[9], reply[10], reply[11]]), 1);
        assert_eq!(reply.len(), 40);
        assert_eq!(&reply[32..36], &u32_bytes(order, client.base));
        assert_eq!(&reply[36..40], &u32_bytes(order, client.mask));

        let request = extended_request(order, major, 2, 3, &u32_bytes(order, client.base));
        let (_, reply) = client.reply(instance, &request);
        assert_eq!(order.u32([reply[4], reply[5], reply[6], reply[7]]), 2);
        assert_eq!(order.u32([reply[8], reply[9], reply[10], reply[11]]), 1);
        assert_eq!(reply.len(), 40);
        assert_eq!(&reply[32..36], &u32_bytes(order, 33));
        assert_eq!(&reply[36..40], &u32_bytes(order, 1));

        for (minor, total, body_len, bad_value) in [
            (0u8, 2u32, 0usize, 2u32),
            (0, 4, 8, 4),
            (1, 3, 4, 3),
            (2, 2, 0, 2),
            (2, 4, 8, 4),
        ] {
            let body = vec![0u8; body_len];
            let request = extended_request(order, major, minor, total, &body);
            assert_bad_length(
                &mut client,
                instance,
                &request,
                major,
                u16::from(minor),
                bad_value,
            );
        }
        let request = extended_request(order, major, 4, 2, &[]);
        assert_bad_request(&mut client, instance, &request, major, 4);
        let mut pid_body = Vec::new();
        pid_body.extend_from_slice(&u32_bytes(order, 1));
        pid_body.extend_from_slice(&u32_bytes(order, client.base));
        pid_body.extend_from_slice(&u32_bytes(order, 2));
        let request = extended_request(order, major, 4, 5, &pid_body);
        assert_bad_request(&mut client, instance, &request, major, 4);
        expect_no_packet(&mut client.stream);

        let request = negotiated_version_request(order, major, 1, 255);
        let (_, reply) = client.reply(instance, &request);
        assert_eq!(
            (
                order.u16([reply[8], reply[9]]),
                order.u16([reply[10], reply[11]])
            ),
            (1, 2)
        );
        drop(client);
        teardown(instance);
    }
}

#[test]
fn xresource_clients__exclude_connection_waiting_for_deferred_cleanup() {
    let mut config = xresource_selection_config(COOKIE, 0x3, XRESOURCE_NAME);
    config.max_pending_events = 1;
    let instance = create(&config);
    let order = ByteOrder::Little;
    let mut observer = WireClient::connect(instance, ROLE_APPLICATION, order, false);
    let mut xwm = WireClient::connect(instance, ROLE_XWM, order, true);
    let mut creator = WireClient::connect(instance, ROLE_APPLICATION, order, false);
    let root = 0x0000_0025u32;
    let wid = creator.base | 0x20;
    let _ = creator.send(
        instance,
        &create_window_request(order, wid, root, 0, 0, 30, 20, 0),
    );
    let _ = creator.send(instance, &map_request(order, wid));
    let event = next_v2(instance).expect("map request event");
    assert_eq!(event.header.tag, 1, "expected WINDOW_REQUEST");
    let request = unsafe { event.payload.window_request };
    assert_eq!(request.xid, wid);
    assert_eq!(
        resolve(
            instance,
            1,
            request.instance_generation,
            request.request_id,
            request.window_generation,
            wid,
            (0, 0, 30, 20),
            0,
            0,
            0
        ),
        0,
        "map decision was not accepted"
    );

    let creator_base = creator.base;
    drop(creator);
    pump(instance);

    let major = xres_major(&mut observer, instance);
    let atoms = xresource_type_atoms(&mut observer, instance);
    let mut expected_clients = vec![(observer.base, observer.mask), (xwm.base, xwm.mask)];
    expected_clients.sort_unstable();
    assert_eq!(
        observer.query_clients(instance, major),
        expected_clients,
        "pending-cleanup connection was listed as active"
    );
    observer.expect_bad_value(instance, major, creator_base);
    expect_no_packet(&mut observer.stream);

    let mut drained = 0usize;
    for _ in 0..8 {
        pump(instance);
        while next_v2(instance).is_some() {
            drained += 1;
        }
    }
    assert!(drained > 0, "expected a queued lifecycle notification");
    assert_eq!(
        observer.query_clients(instance, major),
        expected_clients,
        "cleaned-up connection was listed"
    );
    observer.expect_bad_value(instance, major, creator_base);
    drop(observer);
    drop(xwm);
    teardown(instance);
}

fn create_colormap_request(
    order: ByteOrder,
    alloc: u8,
    map: u32,
    window: u32,
    visual: u32,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, map));
    body.extend_from_slice(&u32_bytes(order, window));
    body.extend_from_slice(&u32_bytes(order, visual));
    wire_request(order, 78, alloc, &body)
}

fn free_colormap_request(order: ByteOrder, map: u32) -> Vec<u8> {
    wire_request(order, 79, 0, &u32_bytes(order, map))
}

fn open_font_request(order: ByteOrder, font: u32, name: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, font));
    body.extend_from_slice(&u16_bytes(order, name.len() as u16));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.extend_from_slice(name);
    wire_request(order, 45, 0, &body)
}

fn close_font_request(order: ByteOrder, font: u32) -> Vec<u8> {
    wire_request(order, 46, 0, &u32_bytes(order, font))
}

fn create_glyph_cursor_request(
    order: ByteOrder,
    cursor: u32,
    font: u32,
    source_char: u16,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, cursor));
    body.extend_from_slice(&u32_bytes(order, font));
    body.extend_from_slice(&u32_bytes(order, 0));
    body.extend_from_slice(&u16_bytes(order, source_char));
    body.extend_from_slice(&u16_bytes(order, 0));
    for color in [0u16, 0, 0, 0xFFFF, 0xFFFF, 0xFFFF] {
        body.extend_from_slice(&u16_bytes(order, color));
    }
    wire_request(order, 94, 0, &body)
}

fn free_cursor_request(order: ByteOrder, cursor: u32) -> Vec<u8> {
    wire_request(order, 95, 0, &u32_bytes(order, cursor))
}

fn create_gc_request(order: ByteOrder, gc: u32, drawable: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, gc));
    body.extend_from_slice(&u32_bytes(order, drawable));
    body.extend_from_slice(&u32_bytes(order, 0));
    wire_request(order, 55, 0, &body)
}

fn free_gc_request(order: ByteOrder, gc: u32) -> Vec<u8> {
    wire_request(order, 60, 0, &u32_bytes(order, gc))
}

fn extension_version_request(
    order: ByteOrder,
    major: u8,
    version_major: u32,
    version_minor: u32,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, version_major));
    body.extend_from_slice(&u32_bytes(order, version_minor));
    wire_request(order, major, 0, &body)
}

fn create_glyph_set_request(order: ByteOrder, major: u8, glyph_set: u32, format: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, glyph_set));
    body.extend_from_slice(&u32_bytes(order, format));
    wire_request(order, major, 17, &body)
}

fn free_glyph_set_request(order: ByteOrder, major: u8, glyph_set: u32) -> Vec<u8> {
    wire_request(order, major, 19, &u32_bytes(order, glyph_set))
}

fn create_picture_request(
    order: ByteOrder,
    major: u8,
    picture: u32,
    drawable: u32,
    format: u32,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, picture));
    body.extend_from_slice(&u32_bytes(order, drawable));
    body.extend_from_slice(&u32_bytes(order, format));
    body.extend_from_slice(&u32_bytes(order, 0));
    wire_request(order, major, 4, &body)
}

fn free_picture_request(order: ByteOrder, major: u8, picture: u32) -> Vec<u8> {
    wire_request(order, major, 7, &u32_bytes(order, picture))
}

fn create_region_request(order: ByteOrder, major: u8, region: u32) -> Vec<u8> {
    wire_request(order, major, 5, &u32_bytes(order, region))
}

fn destroy_region_request(order: ByteOrder, major: u8, region: u32) -> Vec<u8> {
    wire_request(order, major, 10, &u32_bytes(order, region))
}

fn damage_create_request(
    order: ByteOrder,
    major: u8,
    damage: u32,
    drawable: u32,
    level: u8,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, damage));
    body.extend_from_slice(&u32_bytes(order, drawable));
    body.push(level);
    body.extend_from_slice(&[0; 3]);
    wire_request(order, major, 1, &body)
}

fn damage_destroy_request(order: ByteOrder, major: u8, damage: u32) -> Vec<u8> {
    wire_request(order, major, 2, &u32_bytes(order, damage))
}

fn present_select_input_request(
    order: ByteOrder,
    major: u8,
    eid: u32,
    window: u32,
    mask: u32,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, eid));
    body.extend_from_slice(&u32_bytes(order, window));
    body.extend_from_slice(&u32_bytes(order, mask));
    wire_request(order, major, 3, &body)
}

fn shm_attach_fd_request(order: ByteOrder, major: u8, shmseg: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, shmseg));
    body.push(0);
    body.extend_from_slice(&[0; 3]);
    wire_request(order, major, 6, &body)
}

fn shm_attach_request(
    order: ByteOrder,
    major: u8,
    shmseg: u32,
    shmid: u32,
    read_only: u8,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, shmseg));
    body.extend_from_slice(&u32_bytes(order, shmid));
    body.push(read_only);
    body.extend_from_slice(&[0; 3]);
    wire_request(order, major, 1, &body)
}

fn shm_create_segment_request(
    order: ByteOrder,
    major: u8,
    shmseg: u32,
    size: u32,
    read_only: u8,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, shmseg));
    body.extend_from_slice(&u32_bytes(order, size));
    body.push(read_only);
    body.extend_from_slice(&[0; 3]);
    wire_request(order, major, 7, &body)
}

fn shm_create_pixmap_request(
    order: ByteOrder,
    major: u8,
    pid: u32,
    drawable: u32,
    width: u16,
    height: u16,
    depth: u8,
    shmseg: u32,
    offset: u32,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, pid));
    body.extend_from_slice(&u32_bytes(order, drawable));
    body.extend_from_slice(&u16_bytes(order, width));
    body.extend_from_slice(&u16_bytes(order, height));
    body.push(depth);
    body.extend_from_slice(&[0; 3]);
    body.extend_from_slice(&u32_bytes(order, shmseg));
    body.extend_from_slice(&u32_bytes(order, offset));
    wire_request(order, major, 5, &body)
}

fn shm_detach_request(order: ByteOrder, major: u8, shmseg: u32) -> Vec<u8> {
    wire_request(order, major, 2, &u32_bytes(order, shmseg))
}

fn grab_key_request(order: ByteOrder, window: u32, key: u8) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, window));
    body.extend_from_slice(&u16_bytes(order, 0));
    body.push(key);
    body.push(0);
    body.push(0);
    body.extend_from_slice(&[0; 3]);
    wire_request(order, 33, 0, &body)
}

fn assert_error_code(
    client: &mut WireClient,
    instance: *mut XsvInstance,
    request: &[u8],
    expected_code: u8,
) {
    let error = client.expect_error(instance, request);
    assert_eq!(
        error.code, expected_code,
        "{:?} unexpected error code for rejected request",
        client.order
    );
}

fn assert_resource_rows(
    client: &mut WireClient,
    instance: *mut XsvInstance,
    xres_major: u8,
    selector: u32,
    type_names: &std::collections::BTreeMap<u32, Vec<u8>>,
    expected: &[(Vec<u8>, u32)],
) {
    let mut sorted = expected.to_vec();
    sorted.retain(|(_, count)| *count != 0);
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(
        client.query_client_resources(instance, xres_major, selector, type_names),
        sorted,
        "{:?} resource counts for selector {selector:#x}",
        client.order
    );
}

fn remove_resource_row(rows: &mut Vec<(Vec<u8>, u32)>, name: &[u8]) {
    rows.retain(|(row, _)| row.as_slice() != name);
}

fn add_resource_row(rows: &mut Vec<(Vec<u8>, u32)>, name: &[u8], count: u32) {
    rows.push((name.to_vec(), count));
}

fn set_resource_row(rows: &mut Vec<(Vec<u8>, u32)>, name: &[u8], count: u32) {
    if let Some((_, existing)) = rows.iter_mut().find(|(row, _)| row.as_slice() == name) {
        *existing = count;
    } else {
        rows.push((name.to_vec(), count));
    }
}

#[test]
fn xresource_resources__count_each_selected_type_and_clear_on_release() {
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let profiles = 0x1 | 0x4 | 0x8 | 0x100;
        let instance = create(&xresource_selection_config(
            COOKIE,
            profiles,
            XRESOURCE_NAME,
        ));
        let mut observer = WireClient::connect(instance, ROLE_APPLICATION, order, false);
        let mut creator = WireClient::connect(instance, ROLE_APPLICATION, order, false);
        let major = xres_major(&mut observer, instance);
        let atoms = xresource_type_atoms(&mut observer, instance);

        let (render_present, render_major, _, _) = creator.query_extension(instance, b"RENDER");
        let (xfixes_present, xfixes_major, _, _) = creator.query_extension(instance, b"XFIXES");
        let (damage_present, damage_major, _, _) = creator.query_extension(instance, b"DAMAGE");
        let (present_present, present_major, _, _) = creator.query_extension(instance, b"Present");
        let (shm_present, shm_major, _, _) = creator.query_extension(instance, b"MIT-SHM");
        assert_eq!(
            (
                render_present,
                xfixes_present,
                damage_present,
                present_present,
                shm_present
            ),
            (1, 1, 1, 1, 1),
            "{order:?} selected profiles did not advertise their extensions"
        );
        for (extension_major, version_major, version_minor) in [
            (render_major, 0, 11),
            (xfixes_major, 2, 0),
            (damage_major, 1, 1),
            (present_major, 1, 0),
        ] {
            let (_, reply) = creator.reply(
                instance,
                &extension_version_request(order, extension_major, version_major, version_minor),
            );
            assert_eq!(reply.len(), 32, "{order:?} version negotiation reply size");
        }

        let base = creator.base;
        let root = 0x0000_0025u32;
        let window = base | 0x10;
        let map = base | 0x11;
        let pixmap = base | 0x12;
        let gc = base | 0x13;
        let font = base | 0x14;
        let cursor = base | 0x15;
        let glyph_set = base | 0x16;
        let picture = base | 0x17;
        let region = base | 0x18;
        let damage = base | 0x19;
        let eid = base | 0x1A;
        let shmseg = base | 0x1B;
        let mut expected: Vec<(Vec<u8>, u32)> = Vec::new();
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // WINDOW: a missing parent claims no ID.
        assert_error_code(
            &mut creator,
            instance,
            &create_window_request(order, window, 0, 0, 0, 20, 20, 0),
            3,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &create_window_request(order, window, root, 0, 0, 20, 20, 0),
        );
        add_resource_row(&mut expected, b"WINDOW", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // COLORMAP: AllocAll is excluded.
        assert_error_code(
            &mut creator,
            instance,
            &create_colormap_request(order, 1, map, root, 0x21),
            8,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &create_colormap_request(order, 0, map, root, 0x21),
        );
        add_resource_row(&mut expected, b"COLORMAP", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // PIXMAP: an unadvertised depth is rejected before claiming the ID.
        assert_error_code(
            &mut creator,
            instance,
            &create_pixmap_request(order, 2, pixmap, root, 2, 2),
            2,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &create_pixmap_request(order, 24, pixmap, root, 2, 2),
        );
        add_resource_row(&mut expected, b"PIXMAP", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // GC: a missing drawable claims no ID.
        assert_error_code(&mut creator, instance, &create_gc_request(order, gc, 0), 9);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &create_gc_request(order, gc, window));
        add_resource_row(&mut expected, b"GC", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // FONT: an unknown catalog name claims no ID.
        assert_error_code(
            &mut creator,
            instance,
            &open_font_request(order, font, b"xres-missing-font"),
            15,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &open_font_request(order, font, b"fixed"));
        add_resource_row(&mut expected, b"FONT", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // CURSOR: an invalid source glyph claims no ID.
        assert_error_code(
            &mut creator,
            instance,
            &create_glyph_cursor_request(order, cursor, font, 0xFFFF),
            2,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &create_glyph_cursor_request(order, cursor, font, 0),
        );
        add_resource_row(&mut expected, b"CURSOR", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // GLYPHSET: non-A8 formats are excluded without consuming the ID.
        assert_error_code(
            &mut creator,
            instance,
            &create_glyph_set_request(order, render_major, glyph_set, 3),
            17,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &create_glyph_set_request(order, render_major, glyph_set, 2),
        );
        add_resource_row(&mut expected, b"GLYPHSET", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // PICTURE: a format whose depth disagrees with the drawable is refused.
        assert_error_code(
            &mut creator,
            instance,
            &create_picture_request(order, render_major, picture, window, 2),
            8,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &create_picture_request(order, render_major, picture, window, 3),
        );
        add_resource_row(&mut expected, b"PICTURE", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // REGION: a server-range ID claims no resource.
        assert_error_code(
            &mut creator,
            instance,
            &create_region_request(order, xfixes_major, 0x28),
            14,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &create_region_request(order, xfixes_major, region),
        );
        add_resource_row(&mut expected, b"REGION", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // DAMAGE: an unadmitted accumulation level claims no ID.
        assert_error_code(
            &mut creator,
            instance,
            &damage_create_request(order, damage_major, damage, window, 4),
            2,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &damage_create_request(order, damage_major, damage, window, 0),
        );
        add_resource_row(&mut expected, b"DAMAGE", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // PRESENT_EVENT: an unadmitted event mask claims no context XID.
        assert_error_code(
            &mut creator,
            instance,
            &present_select_input_request(order, present_major, eid, window, 8),
            2,
        );
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &present_select_input_request(order, present_major, eid, window, 1),
        );
        add_resource_row(&mut expected, b"PRESENT_EVENT", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // SHMSEG: attach is bound to the caller's own range.
        let mut rejected_backing = memfd_with_bytes(b"xres-rejected");
        let sequence = creator.send_with_fd(
            instance,
            &shm_attach_fd_request(order, shm_major, 0x28),
            rejected_backing.as_raw_fd(),
        );
        let packet = read_packet(&mut creator.stream, order).expect("AttachFd rejection");
        let rejected = parse_error(order, &packet);
        assert_eq!(rejected.sequence, sequence);
        assert_eq!(rejected.code, 14);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let backing = memfd_with_bytes(b"xres-shmseg");
        let _ = creator.send_with_fd(
            instance,
            &shm_attach_fd_request(order, shm_major, shmseg),
            backing.as_raw_fd(),
        );
        add_resource_row(&mut expected, b"SHMSEG", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // CreateSegment adds a second SHMSEG row and returns its descriptor.
        let segment_xid = base | 0x1C;
        let bad_segment = shm_create_segment_request(order, shm_major, base | 0x1E, 0, 0);
        let error = creator.expect_error(instance, &bad_segment);
        assert_eq!(error.code, 2, "{order:?} zero-size CreateSegment code");
        assert_eq!(error.bad_value, 0);
        assert_eq!((error.major, error.minor), (shm_major, 7));
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        let segment_request = shm_create_segment_request(order, shm_major, segment_xid, 256, 0);
        let (_, reply, fds) = creator.reply_with_fds(instance, &segment_request);
        assert_eq!(reply.len(), 32, "{order:?} CreateSegment reply size");
        assert_eq!(reply[8], 1, "{order:?} CreateSegment nfd");
        assert_eq!(fds.len(), 1, "{order:?} CreateSegment descriptor count");
        // SAFETY: the returned descriptor belongs to this test.
        let _returned_fd = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        set_resource_row(&mut expected, b"SHMSEG", 2);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // MIT-SHM CreatePixmap shares the returned segment: PIXMAP and SHMSEG
        // both count, and detaching the segment leaves the Pixmap row.
        let shared_pixmap = base | 0x1D;
        let bad_shared = shm_create_pixmap_request(
            order,
            shm_major,
            base | 0x1F,
            window,
            4,
            4,
            16,
            segment_xid,
            0,
        );
        let error = creator.expect_error(instance, &bad_shared);
        assert_eq!(error.code, 2, "{order:?} bad shared depth code");
        assert_eq!(error.bad_value, 16);
        assert_eq!((error.major, error.minor), (shm_major, 5));
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        let shared = shm_create_pixmap_request(
            order,
            shm_major,
            shared_pixmap,
            window,
            4,
            4,
            24,
            segment_xid,
            0,
        );
        let _ = creator.send(instance, &shared);
        set_resource_row(&mut expected, b"PIXMAP", 2);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &shm_detach_request(order, shm_major, segment_xid));
        set_resource_row(&mut expected, b"SHMSEG", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &free_pixmap_request(order, shared_pixmap));
        set_resource_row(&mut expected, b"PIXMAP", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // Every row disappears on explicit release; the cursor survives its
        // Font until FreeCursor, as the retained image contract requires.
        let _ = creator.send(instance, &free_colormap_request(order, map));
        remove_resource_row(&mut expected, b"COLORMAP");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &close_font_request(order, font));
        remove_resource_row(&mut expected, b"FONT");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &free_cursor_request(order, cursor));
        remove_resource_row(&mut expected, b"CURSOR");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &free_gc_request(order, gc));
        remove_resource_row(&mut expected, b"GC");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &free_pixmap_request(order, pixmap));
        remove_resource_row(&mut expected, b"PIXMAP");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &free_glyph_set_request(order, render_major, glyph_set),
        );
        remove_resource_row(&mut expected, b"GLYPHSET");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &free_picture_request(order, render_major, picture),
        );
        remove_resource_row(&mut expected, b"PICTURE");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &destroy_region_request(order, xfixes_major, region),
        );
        remove_resource_row(&mut expected, b"REGION");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &damage_destroy_request(order, damage_major, damage),
        );
        remove_resource_row(&mut expected, b"DAMAGE");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &present_select_input_request(order, present_major, eid, window, 0),
        );
        remove_resource_row(&mut expected, b"PRESENT_EVENT");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &shm_detach_request(order, shm_major, shmseg));
        remove_resource_row(&mut expected, b"SHMSEG");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &destroy_request(order, window));
        remove_resource_row(&mut expected, b"WINDOW");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        assert!(expected.is_empty());
        expect_no_packet(&mut creator.stream);

        // Destroying the target window implicitly retires its picture,
        // damage monitor and Present context.
        let _ = creator.send(
            instance,
            &create_window_request(order, window, root, 0, 0, 12, 12, 0),
        );
        let _ = creator.send(
            instance,
            &create_picture_request(order, render_major, picture, window, 3),
        );
        let _ = creator.send(
            instance,
            &damage_create_request(order, damage_major, damage, window, 0),
        );
        let _ = creator.send(
            instance,
            &present_select_input_request(order, present_major, eid, window, 1),
        );
        let implicit = vec![
            (b"DAMAGE".to_vec(), 1),
            (b"PICTURE".to_vec(), 1),
            (b"PRESENT_EVENT".to_vec(), 1),
            (b"WINDOW".to_vec(), 1),
        ];
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &implicit);
        let _ = creator.send(instance, &destroy_request(order, window));
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &[]);

        // Reusing one of the retired IDs counts only the replacement type.
        let _ = creator.send(
            instance,
            &create_pixmap_request(order, 24, window, root, 1, 1),
        );
        assert_resource_rows(
            &mut observer,
            instance,
            major,
            window,
            &atoms,
            &[(b"PIXMAP".to_vec(), 1)],
        );
        let _ = creator.send(instance, &free_pixmap_request(order, window));
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &[]);

        // Re-establish every type, then drop the connection without explicit
        // release: its range stops selecting and a reuse inherits nothing.
        let _ = creator.send(
            instance,
            &create_window_request(order, window, root, 0, 0, 20, 20, 0),
        );
        let _ = creator.send(
            instance,
            &create_pixmap_request(order, 24, pixmap, root, 2, 2),
        );
        let _ = creator.send(instance, &create_gc_request(order, gc, window));
        let _ = creator.send(instance, &open_font_request(order, font, b"fixed"));
        let _ = creator.send(
            instance,
            &create_glyph_cursor_request(order, cursor, font, 0),
        );
        let _ = creator.send(
            instance,
            &create_colormap_request(order, 0, map, root, 0x21),
        );
        let _ = creator.send(
            instance,
            &create_glyph_set_request(order, render_major, glyph_set, 2),
        );
        let _ = creator.send(
            instance,
            &create_picture_request(order, render_major, picture, window, 3),
        );
        let _ = creator.send(
            instance,
            &create_region_request(order, xfixes_major, region),
        );
        let _ = creator.send(
            instance,
            &damage_create_request(order, damage_major, damage, window, 0),
        );
        let _ = creator.send(
            instance,
            &present_select_input_request(order, present_major, eid, window, 1),
        );
        let _ = creator.send_with_fd(
            instance,
            &shm_attach_fd_request(order, shm_major, shmseg),
            backing.as_raw_fd(),
        );
        let all_types = vec![
            (b"COLORMAP".to_vec(), 1),
            (b"CURSOR".to_vec(), 1),
            (b"DAMAGE".to_vec(), 1),
            (b"FONT".to_vec(), 1),
            (b"GC".to_vec(), 1),
            (b"GLYPHSET".to_vec(), 1),
            (b"PICTURE".to_vec(), 1),
            (b"PIXMAP".to_vec(), 1),
            (b"PRESENT_EVENT".to_vec(), 1),
            (b"REGION".to_vec(), 1),
            (b"SHMSEG".to_vec(), 1),
            (b"WINDOW".to_vec(), 1),
        ];
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &all_types);

        let old_base = creator.base;
        drop(creator);
        pump(instance);
        observer.expect_bad_value(instance, major, old_base);
        expect_no_packet(&mut observer.stream);
        assert_eq!(
            observer.query_clients(instance, major),
            vec![(observer.base, observer.mask)],
            "{order:?} disconnected creator remained listed"
        );

        let mut reuse = WireClient::connect(instance, ROLE_APPLICATION, order, false);
        assert_eq!(
            reuse.base, old_base,
            "{order:?} disconnected range was not reused"
        );
        assert_resource_rows(&mut observer, instance, major, reuse.base, &atoms, &[]);
        let _ = reuse.send(
            instance,
            &create_pixmap_request(order, 24, window, root, 1, 1),
        );
        assert_resource_rows(
            &mut observer,
            instance,
            major,
            window,
            &atoms,
            &[(b"PIXMAP".to_vec(), 1)],
        );
        let mut expected_clients = vec![(observer.base, observer.mask), (reuse.base, reuse.mask)];
        expected_clients.sort_unstable();
        assert_eq!(observer.query_clients(instance, major), expected_clients);

        drop(reuse);
        drop(observer);
        teardown(instance);
    }
}

/// SysV `Attach` and shared `CreatePixmap` counts, release and disconnect
/// cleanup against a real segment.
#[test]
#[ignore = "integration: real SysV shared memory"]
fn xresource_resources__count_sysv_attach_and_shared_pixmap() {
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let instance = create(&xresource_selection_config(
            COOKIE,
            0x1 | 0x100,
            XRESOURCE_NAME,
        ));
        let mut observer = WireClient::connect(instance, ROLE_APPLICATION, order, false);
        let mut creator = WireClient::connect(instance, ROLE_APPLICATION, order, false);
        let (present, shm_major, _, _) = creator.query_extension(instance, b"MIT-SHM");
        assert_eq!(present, 1, "{order:?} MIT-SHM missing");
        let major = xres_major(&mut observer, instance);
        let atoms = xresource_type_atoms(&mut observer, instance);
        let base = creator.base;
        let root = 0x0000_0025u32;
        let window = base | 0x10;
        let _ = creator.send(
            instance,
            &create_window_request(order, window, root, 0, 0, 8, 8, 0),
        );
        let shmid = SysvSegment::create(4096, 0o600);
        let restricted = SysvSegment::create(4096, 0o640);
        let seg = base | 0x11;
        let mut expected = vec![(b"WINDOW".to_vec(), 1)];

        // A rejected read_only value and an over-permissive segment add no
        // SHMSEG row.
        let bad_flag = shm_attach_request(order, shm_major, base | 0x12, shmid.id() as u32, 2);
        let error = creator.expect_error(instance, &bad_flag);
        assert_eq!(error.code, 2, "{order:?} Attach read_only code");
        assert_eq!(error.bad_value, 2);
        assert_eq!((error.major, error.minor), (shm_major, 1));
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let denied = shm_attach_request(order, shm_major, base | 0x13, restricted.id() as u32, 0);
        let error = creator.expect_error(instance, &denied);
        assert_eq!(error.code, 10, "{order:?} Attach restricted segment code");
        assert_eq!(error.bad_value, restricted.id() as u32);
        assert_eq!((error.major, error.minor), (shm_major, 1));
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        drop(restricted);

        let _ = creator.send(
            instance,
            &shm_attach_request(order, shm_major, seg, shmid.id() as u32, 0),
        );
        add_resource_row(&mut expected, b"SHMSEG", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // Shared Pixmap on the SysV attachment counts PIXMAP and SHMSEG; a
        // rejected CreatePixmap adds nothing.
        let shared = base | 0x14;
        let bad_shared =
            shm_create_pixmap_request(order, shm_major, base | 0x15, window, 4, 4, 16, seg, 0);
        let error = creator.expect_error(instance, &bad_shared);
        assert_eq!(error.code, 2, "{order:?} shared depth code");
        assert_eq!(error.bad_value, 16);
        assert_eq!((error.major, error.minor), (shm_major, 5));
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(
            instance,
            &shm_create_pixmap_request(order, shm_major, shared, window, 4, 4, 24, seg, 0),
        );
        add_resource_row(&mut expected, b"PIXMAP", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // Detaching the attachment removes SHMSEG while the shared Pixmap
        // keeps its PIXMAP row; freeing the Pixmap removes that row.
        let _ = creator.send(instance, &shm_detach_request(order, shm_major, seg));
        remove_resource_row(&mut expected, b"SHMSEG");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        let _ = creator.send(instance, &free_pixmap_request(order, shared));
        remove_resource_row(&mut expected, b"PIXMAP");
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);

        // Re-establish an attachment and shared Pixmap, then drop the client
        // without explicit release: both rows and its range disappear.
        let second_segment = base | 0x16;
        let second_shared_pixmap = base | 0x17;
        let _ = creator.send(
            instance,
            &shm_attach_request(order, shm_major, second_segment, shmid.id() as u32, 0),
        );
        let _ = creator.send(
            instance,
            &shm_create_pixmap_request(
                order,
                shm_major,
                second_shared_pixmap,
                window,
                2,
                2,
                24,
                second_segment,
                0,
            ),
        );
        add_resource_row(&mut expected, b"SHMSEG", 1);
        add_resource_row(&mut expected, b"PIXMAP", 1);
        assert_resource_rows(&mut observer, instance, major, base, &atoms, &expected);
        drop(creator);
        pump(instance);
        observer.expect_bad_value(instance, major, base);
        expect_no_packet(&mut observer.stream);
        let observer_base = observer.base;
        assert_resource_rows(&mut observer, instance, major, observer_base, &atoms, &[]);

        drop(observer);
        teardown(instance);
        drop(shmid);
    }
}

fn extension_names_from_reply(reply: &[u8]) -> Vec<String> {
    assert_eq!(reply[0], 1, "ListExtensions reply");
    let count = reply[1] as usize;
    let mut offset = 32;
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let length = reply[offset] as usize;
        names.push(
            String::from_utf8(reply[offset + 1..offset + 1 + length].to_vec())
                .expect("extension name is UTF-8"),
        );
        offset += 1 + length;
    }
    names
}

fn query_extension_reply(
    instance: *mut XsvInstance,
    stream: &mut UnixStream,
    order: ByteOrder,
    name: &[u8],
) -> Vec<u8> {
    send(stream, &query_extension_request(order, name));
    pump(instance);
    let reply = read_reply(stream, order).expect("QueryExtension reply");
    assert_eq!(reply[0], 1, "QueryExtension did not reply");
    reply
}

fn wire_big_request(order: ByteOrder, opcode: u8, data: u8, body: &[u8]) -> Vec<u8> {
    let mut padded = body.to_vec();
    while !padded.len().is_multiple_of(4) {
        padded.push(0);
    }
    let total_units = 2 + padded.len() / 4;
    let mut bytes = vec![opcode, data];
    bytes.extend_from_slice(&u16_bytes(order, 0));
    bytes.extend_from_slice(&u32_bytes(order, total_units as u32));
    bytes.extend_from_slice(&padded);
    bytes
}

fn big_change_property_request(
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
    body.extend_from_slice(&[0, 0, 0]);
    let count = data.len() / (usize::from(format) / 8);
    body.extend_from_slice(&u32_bytes(order, count as u32));
    body.extend_from_slice(data);
    wire_big_request(order, 18, mode, &body)
}

fn full_get_property_request(order: ByteOrder, window: u32, property: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u32_bytes(order, window));
    body.extend_from_slice(&u32_bytes(order, property));
    body.extend_from_slice(&u32_bytes(order, 0));
    body.extend_from_slice(&u32_bytes(order, 0));
    body.extend_from_slice(&u32_bytes(order, 65_536));
    wire_request(order, 20, 0, &body)
}

fn ge_version_request(
    order: ByteOrder,
    major: u8,
    major_version: u16,
    minor_version: u16,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u16_bytes(order, major_version));
    body.extend_from_slice(&u16_bytes(order, minor_version));
    wire_request(order, major, 0, &body)
}

#[test]
fn desktop_bridge_profile__advertises_only_its_wire_dependencies() {
    let cookie = COOKIE;
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let mut config = base_config(cookie);
        config.enabled_profiles = (1 << 0) | (1 << 3);
        config.max_output_bytes = 1 << 20;
        let instance = create(&config);
        let (mut stream, _base) =
            open_app(instance, ROLE_APPLICATION, order, cookie, false).expect("bridge setup");

        send(&mut stream, &wire_request(order, 99, 0, &[]));
        pump(instance);
        let reply = read_reply(&mut stream, order).expect("ListExtensions reply");
        let names = extension_names_from_reply(&reply);
        assert_eq!(
            names,
            [
                "BIG-REQUESTS",
                "DAMAGE",
                "Generic Event Extension",
                "Present",
                "XFIXES"
            ],
            "{order:?} bridge profile advertised {names:?}"
        );

        let mut majors = Vec::new();
        for (name, expects_ordinary_ranges) in [
            (b"BIG-REQUESTS".as_slice(), false),
            (b"DAMAGE", true),
            (b"Generic Event Extension", false),
            (b"Present", false),
            (b"XFIXES", true),
        ] {
            let reply = query_extension_reply(instance, &mut stream, order, name);
            assert_eq!(reply[8], 1, "{order:?} {name:?} not present");
            let major = reply[9];
            assert!(major >= 128, "{order:?} {name:?} major {major}");
            majors.push(major);
            if expects_ordinary_ranges {
                assert!(
                    reply[10] >= 64,
                    "{order:?} {name:?} event base {}",
                    reply[10]
                );
                assert!(
                    reply[11] >= 128,
                    "{order:?} {name:?} error base {}",
                    reply[11]
                );
            } else {
                assert_eq!(reply[10], 0, "{order:?} {name:?} declared an event base");
                assert_eq!(reply[11], 0, "{order:?} {name:?} declared an error base");
            }
        }
        majors.sort_unstable();
        majors.dedup();
        assert_eq!(majors.len(), 5, "{order:?} extension opcodes collided");

        for absent in [
            b"RENDER".as_slice(),
            b"XInputExtension",
            b"RANDR",
            b"SYNC",
            b"DRI3",
        ] {
            let reply = query_extension_reply(instance, &mut stream, order, absent);
            assert_eq!(
                reply[8],
                0,
                "{order:?} {} was advertised by the bridge profile",
                String::from_utf8_lossy(absent)
            );
        }

        for (name, expected, fix_pair) in [
            (b"XFIXES".as_slice(), (2u32, 0u32), true),
            (b"DAMAGE", (1u32, 1u32), true),
            (b"Present", (1u32, 0u32), true),
            (b"Generic Event Extension", (1u32, 0u32), false),
        ] {
            let major = query_extension_reply(instance, &mut stream, order, name)[9];
            let request = if fix_pair {
                extension_version_request(order, major, expected.0, expected.1)
            } else {
                ge_version_request(order, major, expected.0 as u16, expected.1 as u16)
            };
            send(&mut stream, &request);
            pump(instance);
            let reply = read_reply(&mut stream, order).expect("version reply");
            assert_eq!(reply[0], 1, "{order:?} {name:?} version query failed");
            let observed = if fix_pair {
                (
                    order.u32([reply[8], reply[9], reply[10], reply[11]]),
                    order.u32([reply[12], reply[13], reply[14], reply[15]]),
                )
            } else {
                (
                    u32::from(order.u16([reply[8], reply[9]])),
                    u32::from(order.u16([reply[10], reply[11]])),
                )
            };
            assert_eq!(
                observed, expected,
                "{order:?} {name:?} negotiated {observed:?}"
            );
        }

        let big_major = query_extension_reply(instance, &mut stream, order, b"BIG-REQUESTS")[9];
        send(&mut stream, &wire_request(order, big_major, 0, &[]));
        pump(instance);
        let reply = read_reply(&mut stream, order).expect("BIG-REQUESTS Enable reply");
        assert_eq!(reply[0], 1, "BIG-REQUESTS Enable failed");
        assert_eq!(
            order.u32([reply[8], reply[9], reply[10], reply[11]]),
            1_048_576
        );
        teardown(instance);
    }

    for order in [ByteOrder::Little, ByteOrder::Big] {
        let instance = create(&base_config(cookie));
        let (mut stream, _base) =
            open_app(instance, ROLE_APPLICATION, order, cookie, false).expect("core-only setup");
        send(&mut stream, &wire_request(order, 99, 0, &[]));
        pump(instance);
        let reply = read_reply(&mut stream, order).expect("ListExtensions reply");
        assert!(
            extension_names_from_reply(&reply).is_empty(),
            "{order:?} core-only instance advertised extensions"
        );
        for name in [
            b"BIG-REQUESTS".as_slice(),
            b"DAMAGE",
            b"Generic Event Extension",
            b"Present",
            b"XFIXES",
        ] {
            let reply = query_extension_reply(instance, &mut stream, order, name);
            assert_eq!(
                reply[8],
                0,
                "{order:?} {} present without a profile",
                String::from_utf8_lossy(name)
            );
        }
        send(
            &mut stream,
            &get_geometry_request(order, xserver_core::setup::ROOT_WINDOW),
        );
        pump(instance);
        let reply = read_reply(&mut stream, order).expect("GetGeometry reply");
        let _ = geometry(order, &reply);
        teardown(instance);
    }
}

#[test]
fn desktop_bridge_profile__carries_a_262144_byte_property_through_big_requests() {
    let cookie = COOKIE;
    let payload: Vec<u8> = (0..262_144)
        .map(|index| ((index * 31 + 7) & 0xFF) as u8)
        .collect();
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let mut config = base_config(cookie);
        config.enabled_profiles = (1 << 0) | (1 << 3);
        config.max_output_bytes = 1 << 20;
        let instance = create(&config);
        let (mut stream, base) =
            open_app(instance, ROLE_APPLICATION, order, cookie, false).expect("bridge setup");
        let window = base | 1;
        send(
            &mut stream,
            &create_window_request(
                order,
                window,
                xserver_core::setup::ROOT_WINDOW,
                0,
                0,
                16,
                16,
                0,
            ),
        );
        pump(instance);
        let property = intern(instance, &mut stream, order, b"XSEL_DATA");
        let type_atom = intern(instance, &mut stream, order, b"UTF8_STRING");
        let big_major = query_extension_reply(instance, &mut stream, order, b"BIG-REQUESTS")[9];
        send(&mut stream, &wire_request(order, big_major, 0, &[]));
        pump(instance);
        let reply = read_reply(&mut stream, order).expect("BIG-REQUESTS Enable reply");
        assert_eq!(reply[0], 1, "BIG-REQUESTS Enable failed");

        send_dispatch(
            instance,
            &mut stream,
            &big_change_property_request(order, 0, window, property, type_atom, 8, &payload),
        );
        send(
            &mut stream,
            &full_get_property_request(order, window, property),
        );
        pump(instance);
        let reply = read_reply_pumping(instance, &mut stream, order).expect("GetProperty reply");
        assert_eq!(
            reply[0], 1,
            "{order:?} ChangeProperty before GetProperty failed: {reply:?}"
        );
        assert_eq!(reply[1], 8);
        assert_eq!(
            order.u32([reply[8], reply[9], reply[10], reply[11]]),
            type_atom
        );
        assert_eq!(
            order.u32([reply[12], reply[13], reply[14], reply[15]]),
            0,
            "bytes_after"
        );
        assert_eq!(
            order.u32([reply[16], reply[17], reply[18], reply[19]]),
            262_144,
            "value_len"
        );
        assert_eq!(reply.len(), 32 + payload.len());
        assert_eq!(
            order.u32([reply[4], reply[5], reply[6], reply[7]]) as usize,
            payload.len() / 4
        );
        assert_eq!(&reply[32..], payload.as_slice());

        send(
            &mut stream,
            &delete_property_request(order, window, property),
        );
        pump(instance);
        send(
            &mut stream,
            &full_get_property_request(order, window, property),
        );
        pump(instance);
        let reply =
            read_reply_pumping(instance, &mut stream, order).expect("GetProperty after delete");
        assert_eq!(reply[0], 1, "{order:?} DeleteProperty failed: {reply:?}");
        assert_eq!(reply[1], 0, "deleted property kept a format");
        assert_eq!(reply.len(), 32, "deleted property kept a payload");
        assert_eq!(order.u32([reply[16], reply[17], reply[18], reply[19]]), 0);
        teardown(instance);
    }
}
