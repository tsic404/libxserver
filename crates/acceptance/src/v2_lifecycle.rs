//! ABI major 2 lifecycle and back-pressure carriers (C-V2-LIFECYCLE).
//!
//! Each carrier drives `xsv_create_v2`, `xsv_adopt_client_v2`,
//! `xsv_dispatch`, `xsv_poll_fd`, `xsv_next_event_v2`,
//! `xsv_resolve_window_v2` and `xsv_stop` against real authenticated X11
//! connections.  A batch whose remainder sat in a backlog is only visible as
//! consecutive successful reads followed by `XSV_V2_AGAIN`, so the drainability
//! of every delivered notification and the absence of a notification before its
//! commit are what the public stream can and must prove.

use std::io::{Read, Write};
use std::mem::{offset_of, size_of};
use std::net::Shutdown;
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use xserver::{
    xsv_adopt_client_v2, xsv_buffer_done_v2, xsv_create_v2, xsv_destroy, xsv_dispatch,
    xsv_next_event_v2, xsv_poll_fd, xsv_resolve_window_v2, xsv_stop, XsvCreateConfigV2, XsvEventV2,
    XsvInstance, XsvWindowResultV2,
};
use xserver_core::{PROFILE_CORE_MODERN, PROFILE_XWM_ICCCM_EWMH};

use crate::core_wire::{self, WindowAttributes};
use crate::session::COOKIE;
use crate::wirebytes::{Order, Raw};

const ROLE_APPLICATION: u32 = 1;

/// `H = offsetof(xsv_event_v2, payload)`, the fixed prefix.
const H: usize = offset_of!(XsvEventV2, payload);

const OK: u32 = 0;
const AGAIN: u32 = 1;
const LIMIT: u32 = 2;
const STALE: u32 = 4;
const NOT_FOUND: u32 = 5;
const BUSY: u32 = 4;
const FATAL: u32 = 7;

const TAG_WINDOW_REQUEST: u32 = 1;
const TAG_UPSERT: u32 = 5;
const TAG_HIDE: u32 = 6;
const TAG_DESTROY: u32 = 7;
const TAG_BUFFER: u32 = 8;
const TAG_FRAME: u32 = 9;

const SUBSTRUCTURE_NOTIFY: u32 = 1 << 19;

/// One ABI major 2 instance and its owner loop.
struct World {
    instance: *mut XsvInstance,
    destroyed: bool,
}

impl World {
    fn create(profiles: u64, max_pending_events: u32, max_windows: u32) -> World {
        let mut config: XsvCreateConfigV2 = unsafe { std::mem::zeroed() };
        config.size = size_of::<XsvCreateConfigV2>() as u32;
        config.abi_version = 2;
        config.root_width = 320;
        config.root_height = 240;
        config.max_clients = 4;
        config.max_windows = max_windows;
        config.max_pixmaps = 64;
        config.max_bytes = 1 << 22;
        config.max_pending_events = max_pending_events;
        config.max_fds = 16;
        config.max_xwm_resources = 64;
        config.cookie_len = COOKIE.len() as u32;
        config.enabled_profiles = profiles;
        config.max_buffer_bytes = 1 << 20;
        config.cookie = COOKIE.as_ptr();
        let mut out: *mut XsvInstance = std::ptr::null_mut();
        assert_eq!(xsv_create_v2(&config, &mut out), OK, "create instance");
        World {
            instance: out,
            destroyed: false,
        }
    }

    /// Adopt the unique XWM role connection so host decisions commit as the
    /// window manager's, as an X11 client would.
    fn adopt_xwm(&mut self) -> UnixStream {
        let (server_end, mut client_end) = UnixStream::pair().expect("socketpair");
        client_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        assert_eq!(
            xsv_adopt_client_v2(self.instance, server_end.into_raw_fd(), 2),
            OK,
            "adopt the XWM role"
        );
        client_end
            .write_all(&empty_auth_setup())
            .expect("xwm setup");
        self.pump();
        let reply = read_setup(&mut client_end).expect("xwm setup reply");
        assert_eq!(reply[0], 1, "the XWM setup succeeds");
        client_end
    }

    fn pump(&mut self) {
        for _ in 0..64 {
            assert_eq!(xsv_dispatch(self.instance, 4096), OK, "dispatch");
        }
    }

    fn poll_readable(&self) -> bool {
        let fd = xsv_poll_fd(self.instance);
        let mut entry = PollFd {
            fd,
            events: 1,
            revents: 0,
        };
        let ready = unsafe { poll(&mut entry, 1, 0) };
        ready > 0 && (entry.revents & 1) != 0
    }

    fn next(&self, capacity: usize) -> (u32, XsvEventV2) {
        let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
        event.header.size = capacity as u32;
        event.header.abi_version = 2;
        let code = xsv_next_event_v2(self.instance, &mut event);
        (code, event)
    }

    fn event(&self, capacity: usize) -> Result<XsvEventV2, String> {
        let (code, event) = self.next(capacity);
        if code != OK {
            return Err(format!("unexpected event status {code}"));
        }
        if event.header.tag == TAG_BUFFER {
            return Err("the software path delivered a BUFFER event".into());
        }
        Ok(event)
    }

    fn buffer_done(&self, token: u64, outcome: u32, fd: i32) -> u32 {
        xsv_buffer_done_v2(self.instance, token, outcome, fd)
    }

    fn settle(&self, event: &XsvEventV2) -> Result<(), String> {
        let token = unsafe { event.payload.frame.token };
        if self.buffer_done(token, 1, -1) != OK {
            return Err("a drained frame did not settle".into());
        }
        Ok(())
    }

    fn stop(&self) -> u32 {
        xsv_stop(self.instance)
    }

    fn destroy(&mut self) -> u32 {
        let code = xsv_destroy(self.instance);
        if code == OK {
            self.destroyed = true;
        }
        code
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if self.destroyed {
            return;
        }
        let _ = xsv_stop(self.instance);
        let _ = xsv_destroy(self.instance);
    }
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

extern "C" {
    fn poll(fds: *mut PollFd, count: u64, timeout: i32) -> i32;
}

/// One authenticated application connection.
struct App {
    stream: UnixStream,
    base: u32,
    root: u32,
}

impl App {
    fn adopt(world: &mut World) -> App {
        let (server_end, client_end) = UnixStream::pair().expect("socketpair");
        client_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        assert_eq!(
            xsv_adopt_client_v2(world.instance, server_end.into_raw_fd(), ROLE_APPLICATION),
            OK,
            "adopt the application connection"
        );
        let mut app = App {
            stream: client_end,
            base: 0,
            root: 0,
        };
        app.stream
            .write_all(&crate::session::setup_request(Order::Le, COOKIE))
            .expect("write setup");
        world.pump();
        let reply = read_setup(&mut app.stream).expect("setup reply");
        assert_eq!(reply[0], 1, "setup succeeds");
        let order = Order::Le;
        let vendor_len = order.u16(&reply[24..26]) as usize;
        let formats_len = reply[29] as usize;
        let screens = 40 + vendor_len.div_ceil(4) * 4 + formats_len * 8;
        app.base = order.u32(&reply[12..16]);
        app.root = order.u32(&reply[screens..screens + 4]);
        app
    }

    fn xid(&self, index: u32) -> u32 {
        self.base | index
    }

    fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).expect("write request");
    }

    fn pump_send(&mut self, world: &mut World, bytes: &[u8]) {
        self.send(bytes);
        world.pump();
    }

    fn sync(&mut self, world: &mut World) -> Result<(), String> {
        world.pump();
        self.send(&core_wire::get_geometry(Order::Le, self.root));
        world.pump();
        let packet = read_packet(&mut self.stream)
            .map_err(|e| format!("sync(root={:#x}): {e}", self.root))?;
        if packet[0] == 0 {
            return Err(format!("request rejected with X error code {}", packet[1]));
        }
        Ok(())
    }

    fn request(&mut self, world: &mut World, bytes: &[u8]) -> Result<(), String> {
        self.send(bytes);
        self.sync(world)
    }

    fn reply(&mut self, world: &mut World, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.send(bytes);
        world.pump();
        read_reply(&mut self.stream)
    }

    fn query_tree(&mut self, world: &mut World) -> Result<Vec<u32>, String> {
        self.query_tree_events(world).map(|(children, _)| children)
    }

    /// `QueryTree` plus the wire events read on the way to its reply.
    fn query_tree_events(&mut self, world: &mut World) -> Result<(Vec<u32>, Vec<u8>), String> {
        self.send(&query_tree(Order::Le, self.root));
        world.pump();
        let mut events = Vec::new();
        let reply = loop {
            let packet = read_packet(&mut self.stream)?;
            match packet[0] {
                1 => break packet,
                0 => {
                    return Err(format!(
                        "QueryTree was rejected with X error code {}",
                        packet[1]
                    ))
                }
                code => events.push(code),
            }
        };
        Ok((parse_query_tree(Order::Le, &reply).2, events))
    }

    /// The connection must produce no wire output for the window of time a
    /// bound request is held back.
    fn expect_silent(&mut self) -> Result<(), String> {
        self.stream
            .set_read_timeout(Some(Duration::from_millis(80)))
            .map_err(|e| e.to_string())?;
        let mut drain = [0u8; 64];
        let outcome = self.stream.read(&mut drain);
        self.stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        match outcome {
            Ok(0) => Ok(()),
            Ok(_) => Err("a held-back request produced wire output".into()),
            Err(_) => Ok(()),
        }
    }
}

/// A Setup request with empty auth name and data, the XWM handshake.
fn empty_auth_setup() -> Vec<u8> {
    Raw::new()
        .u8(b'l')
        .u8(0)
        .u16(Order::Le, 11)
        .u16(Order::Le, 0)
        .u16(Order::Le, 0)
        .u16(Order::Le, 0)
        .pad(2)
        .done()
}

fn read_setup(stream: &mut UnixStream) -> Result<Vec<u8>, String> {
    let mut head = [0u8; 8];
    stream.read_exact(&mut head).map_err(|e| e.to_string())?;
    let units = u16::from_le_bytes([head[6], head[7]]) as usize;
    let mut packet = head.to_vec();
    let mut rest = vec![0u8; units * 4];
    stream.read_exact(&mut rest).map_err(|e| e.to_string())?;
    packet.extend_from_slice(&rest);
    Ok(packet)
}

fn read_packet(stream: &mut UnixStream) -> Result<Vec<u8>, String> {
    let mut head = [0u8; 8];
    stream.read_exact(&mut head).map_err(|e| e.to_string())?;
    let body = if head[0] == 1 {
        let length = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        24 + length * 4
    } else {
        24
    };
    let mut packet = head.to_vec();
    if body > 0 {
        let mut rest = vec![0u8; body];
        stream.read_exact(&mut rest).map_err(|e| e.to_string())?;
        packet.extend_from_slice(&rest);
    }
    Ok(packet)
}

fn read_reply(stream: &mut UnixStream) -> Result<Vec<u8>, String> {
    loop {
        let packet = read_packet(stream)?;
        if packet[0] == 1 {
            return Ok(packet);
        }
        if packet[0] == 0 {
            return Err(format!("unexpected X error code {}", packet[1]));
        }
    }
}

fn query_tree(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(15)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

fn parse_query_tree(order: Order, reply: &[u8]) -> (u32, u32, Vec<u32>) {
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

fn destroy_subwindows(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(5)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

fn configure_size(order: Order, window: u32, width: u16, height: u16) -> Vec<u8> {
    Raw::new()
        .u8(12)
        .u8(0)
        .u16(order, 5)
        .u32(order, window)
        .u16(order, (1 << 2) | (1 << 3))
        .pad(2)
        .u32(order, width as u32)
        .u32(order, height as u32)
        .done()
}

/// Consecutive reads with no dispatch in between: only what was committed
/// and dequeued is delivered, then `AGAIN`.
fn read_until_again(world: &World) -> Result<Vec<XsvEventV2>, String> {
    let mut out = Vec::new();
    loop {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK {
            return Ok(out);
        }
        match event.header.tag {
            TAG_FRAME => world.settle(&event)?,
            TAG_UPSERT | TAG_HIDE | TAG_DESTROY => out.push(event),
            TAG_BUFFER => return Err("the software path delivered a BUFFER event".into()),
            _ => {}
        }
    }
}

/// Drain the stream, settling every frame, letting the owner loop make the
/// progress a drained queue allows, and return every notification read.
fn drain_all(world: &mut World) -> Result<Vec<XsvEventV2>, String> {
    let mut out = Vec::new();
    for _ in 0..64 {
        let mut got = false;
        loop {
            let (code, event) = world.next(size_of::<XsvEventV2>());
            if code != OK {
                break;
            }
            got = true;
            match event.header.tag {
                TAG_FRAME => world.settle(&event)?,
                TAG_UPSERT | TAG_HIDE | TAG_DESTROY => out.push(event),
                TAG_BUFFER => return Err("the software path delivered a BUFFER event".into()),
                _ => {}
            }
        }
        if !got {
            return Ok(out);
        }
        world.pump();
    }
    Err("the stream did not settle".into())
}

/// Create and map the six top-levels `A`–`F` whose stacking order differs from
/// their XID and creation order: bottom to top is `B, D, F, A, C, E`.
fn map_six_stacked(app: &mut App, world: &mut World) -> Result<Vec<u32>, String> {
    let order = Order::Le;
    let mut created = Vec::new();
    for index in 0..6u32 {
        let window = app.xid(0x10 + index);
        created.push(window);
        app.request(
            world,
            &core_wire::create_window(
                order,
                window,
                app.root,
                0,
                0,
                8,
                8,
                0,
                1,
                &WindowAttributes::default(),
            ),
        )
        .map_err(|e| format!("create {index}: {e}"))?;
    }
    let stacked = vec![
        created[1], created[3], created[5], created[0], created[2], created[4],
    ];
    for window in &stacked {
        app.request(
            world,
            &core_wire::configure_window_stack(order, *window, None, Some(0)),
        )?;
    }
    for window in &stacked {
        app.send(&core_wire::map_window(order, *window));
    }
    world.pump();
    let notifications = drain_all(world)?;
    let seen: Vec<u32> = notifications
        .iter()
        .filter(|event| event.header.tag == TAG_UPSERT)
        .map(|event| event.header.xid)
        .collect();
    if seen != stacked {
        return Err(format!(
            "first-map UPSERT order {seen:?} differs from the stacking order {stacked:?}"
        ));
    }
    Ok(stacked)
}

fn subscribe_to_root(app: &mut App, world: &mut World) -> Result<(), String> {
    let mut attributes = WindowAttributes::default();
    attributes.event_mask = Some(SUBSTRUCTURE_NOTIFY);
    app.request(
        world,
        &core_wire::change_window_attributes(Order::Le, app.root, &attributes),
    )
}

/// `DestroySubwindows(root)` over six mapped top-levels is one atomic commit:
/// the head `UPSERT` stays first, a header-only read is `LIMIT`, the observer
/// sees the whole tree until the batch commits, and the six `DESTROY`
/// notifications arrive in pre-commit stacking order with the remainder
/// backfilling one slot at a time (`Q=1`, `S` counting down to 0).
pub fn batch__destroy_subwindows_is_atomic_and_ordered() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN, 1, 8);
    let mut app = App::adopt(&mut world);
    let mut observer = App::adopt(&mut world);
    let stacked = map_six_stacked(&mut app, &mut world)?;
    subscribe_to_root(&mut observer, &mut world)?;

    // One geometry UPSERT stays unread at the head of the stream.
    app.pump_send(&mut world, &configure_size(Order::Le, stacked[0], 16, 16));
    app.send(&destroy_subwindows(Order::Le, app.root));
    world.pump();

    if world.next(H).0 != LIMIT {
        return Err("a header-only read under a full queue must be LIMIT".into());
    }
    // The observer still sees every window: no partial commit.
    let children = observer.query_tree(&mut world)?;
    if children.len() != 6 {
        return Err(format!(
            "the destroy batch committed while the queue was full: {} windows left",
            children.len()
        ));
    }
    let head = world.event(size_of::<XsvEventV2>())?;
    if head.header.tag != TAG_UPSERT || head.header.xid != stacked[0] {
        return Err(format!(
            "the queued UPSERT was not delivered first: tag {} xid {:#x}",
            head.header.tag, head.header.xid
        ));
    }
    if !world.poll_readable() {
        return Err("a held-back lifecycle batch leaves the readiness fd unreadable".into());
    }
    world.pump();

    let first = world.event(size_of::<XsvEventV2>())?;
    if first.header.tag != TAG_DESTROY || first.header.xid != stacked[0] {
        return Err(format!(
            "the batch opened with tag {} xid {:#x}",
            first.header.tag, first.header.xid
        ));
    }
    // The X11 state committed in full with the first delivered notification.
    let (children, mut notify) = observer.query_tree_events(&mut world)?;
    if !children.is_empty() {
        return Err(format!(
            "the committed batch left {} windows in the root tree",
            children.len()
        ));
    }
    let mut destroyed = vec![first.header.xid];
    for _ in 0..5 {
        let event = world.event(size_of::<XsvEventV2>())?;
        if event.header.tag != TAG_DESTROY {
            return Err(format!(
                "the remainder delivered tag {} instead of DESTROY",
                event.header.tag
            ));
        }
        destroyed.push(event.header.xid);
    }
    if destroyed != stacked {
        return Err(format!(
            "the batch order {destroyed:?} differs from the stacking order {stacked:?}"
        ));
    }
    if world.next(H).0 != AGAIN {
        return Err("six DESTROY notifications did not drain to AGAIN".into());
    }
    let mut notices = notify.iter().filter(|code| **code == 17).count();
    notify.clear();
    while notices < 6 {
        let packet = read_packet(&mut observer.stream)?;
        if packet[0] == 17 {
            notices += 1;
        }
    }
    Ok(())
}

/// A held-back request keeps the later requests of the same connection in
/// input order.  Two branches are distinguished with a direct readiness check
/// immediately after the dequeue, and that first readiness drives one working
/// dispatch (no zero-budget probe in between):
/// - complete requests already buffered inside the library behind the held
///   one (one write before the pause), and
/// - a request that arrives in the socket while the connection's read interest
///   is withdrawn (written after the pause, unread until the queue drains).
/// The zero-budget probe is exercised separately in
/// `backlog__zero_budget_probe_is_a_control`.
pub fn backlog__does_not_accumulate_and_buffered_work_wakes() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN, 1, 8);
    let mut app = App::adopt(&mut world);
    let stacked = map_six_stacked(&mut app, &mut world)?;
    let late = app.xid(0x20);

    app.pump_send(&mut world, &configure_size(Order::Le, stacked[0], 16, 16));
    // One write carries the batch and the complete requests that follow it;
    // the library reads them into its decoder before the head request pauses.
    let mut batch = destroy_subwindows(Order::Le, app.root);
    batch.extend_from_slice(&core_wire::create_window(
        Order::Le,
        late,
        app.root,
        0,
        0,
        8,
        8,
        0,
        1,
        &WindowAttributes::default(),
    ));
    batch.extend_from_slice(&core_wire::map_window(Order::Le, late));
    batch.extend_from_slice(&core_wire::get_input_focus(Order::Le));
    app.send(&batch);
    world.pump();

    // The head UPSERT is delivered, then a header-only read is LIMIT.
    let head = world.event(size_of::<XsvEventV2>())?;
    if head.header.tag != TAG_UPSERT {
        return Err(format!(
            "the buffered batch did not open with the queued UPSERT: tag {}",
            head.header.tag
        ));
    }
    // Nothing else is queued: Q=1 before the read, Q=0/S=0 after it, so no
    // notification of the held batch was committed early.
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the held-back batch committed a notification early".into());
    }
    // No UPSERT for the late window and no reply to the trailing query yet.
    app.expect_silent()?;
    // First observe readiness directly after the dequeue, before any dispatch
    // call: the host's poll -> dispatch loop must find the descriptor ready.
    if !world.poll_readable() {
        return Err("dequeue left the readiness fd unreadable (direct poll)".into());
    }
    // One working dispatch straight from that first readiness observation:
    // no zero-budget probe in between may repair the readiness state.  The
    // batch commits, the notification-free CreateWindow finishes at once, and
    // the buffered map waits for the drain.
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    let mut destroyed = 0;
    loop {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK {
            break;
        }
        match event.header.tag {
            TAG_DESTROY => destroyed += 1,
            TAG_FRAME => world.settle(&event)?,
            TAG_UPSERT => {
                return Err(format!(
                    "the buffered MapWindow committed tag UPSERT {:#x} before the batch drained",
                    event.header.xid
                ))
            }
            TAG_BUFFER => return Err("the software path delivered a BUFFER event".into()),
            _ => {}
        }
    }
    if destroyed != 6 {
        return Err(format!(
            "the buffered batch delivered {destroyed} DESTROY notifications"
        ));
    }
    // Still no reply to the query that follows the buffered map.
    app.expect_silent()?;
    // Direct readiness first; the first readiness observation drives the
    // working dispatch with no zero-budget probe in between.
    if !world.poll_readable() {
        return Err(
            "dequeue left the readiness fd unreadable after the batch (direct poll)".into(),
        );
    }
    // One readiness-driven dispatch resumes the buffered requests: the late
    // window is mapped and the following query is answered.
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    let event = world.event(size_of::<XsvEventV2>())?;
    if event.header.tag != TAG_UPSERT || event.header.xid != late {
        return Err(format!(
            "the buffered MapWindow did not commit after the drain: tag {} xid {:#x}",
            event.header.tag, event.header.xid
        ));
    }
    let packet = read_packet(&mut app.stream)?;
    if packet[0] != 1 {
        return Err(format!(
            "the buffered GetInputFocus got packet type {}",
            packet[0]
        ));
    }

    // Withdrawn read interest: a lifecycle request is held while the queue is
    // full, then a second request is written to the paused connection.  It
    // stays unread until the queue drains (the withdrawal of the read interest
    // itself is asserted directly in the core entry test).
    let phase_a = app.xid(0x30);
    let phase_b = app.xid(0x31);
    for window in [phase_a, phase_b] {
        app.request(
            &mut world,
            &core_wire::create_window(
                Order::Le,
                window,
                app.root,
                0,
                0,
                8,
                8,
                0,
                1,
                &WindowAttributes::default(),
            ),
        )?;
        let _ = drain_all(&mut world)?;
        app.request(&mut world, &core_wire::map_window(Order::Le, window))?;
        let _ = drain_all(&mut world)?;
    }
    app.pump_send(&mut world, &configure_size(Order::Le, phase_a, 14, 14));
    app.send(&configure_size(Order::Le, phase_b, 18, 18));
    world.pump();
    app.send(&core_wire::get_input_focus(Order::Le));
    world.pump();
    app.expect_silent()?;
    // The head UPSERT frees one slot and the connection is resumed.
    let head = world.event(size_of::<XsvEventV2>())?;
    if head.header.tag != TAG_UPSERT || head.header.xid != phase_a {
        return Err(format!(
            "the read-interest phase did not open with the queued UPSERT: tag {} xid {:#x}",
            head.header.tag, head.header.xid
        ));
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the withdrawn-read phase queued an event before dispatch".into());
    }
    // Direct readiness right after the dequeue, before any dispatch call.
    if !world.poll_readable() {
        return Err("dequeue left the readiness fd unreadable in the read-interest phase".into());
    }
    // One readiness-driven dispatch processes the held request, reads the
    // socket request that waited under the withdrawn read interest, and
    // answers it.
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    let event = world.event(size_of::<XsvEventV2>())?;
    if event.header.tag != TAG_UPSERT || event.header.xid != phase_b {
        return Err(format!(
            "the held request did not commit after the drain: tag {} xid {:#x}",
            event.header.tag, event.header.xid
        ));
    }
    let packet = read_packet(&mut app.stream)?;
    if packet[0] != 1 {
        return Err(format!(
            "the request written under withdrawn read interest got packet type {}",
            packet[0]
        ));
    }
    Ok(())
}

/// Control for the zero-budget probe: draining readiness with `dispatch(0)`
/// neither processes the held work nor proves progress; the direct readiness
/// check and one working dispatch are what
/// `backlog__does_not_accumulate_and_buffered_work_wakes` relies on.
pub fn backlog__zero_budget_probe_is_a_control() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN, 1, 8);
    let mut app = App::adopt(&mut world);
    let stacked = map_six_stacked(&mut app, &mut world)?;
    let late = app.xid(0x20);
    app.pump_send(&mut world, &configure_size(Order::Le, stacked[0], 16, 16));
    let mut batch = destroy_subwindows(Order::Le, app.root);
    batch.extend_from_slice(&core_wire::create_window(
        Order::Le,
        late,
        app.root,
        0,
        0,
        8,
        8,
        0,
        1,
        &WindowAttributes::default(),
    ));
    batch.extend_from_slice(&core_wire::map_window(Order::Le, late));
    batch.extend_from_slice(&core_wire::get_input_focus(Order::Le));
    app.send(&batch);
    world.pump();
    let head = world.event(size_of::<XsvEventV2>())?;
    if head.header.tag != TAG_UPSERT {
        return Err(format!(
            "the control did not open with the queued UPSERT: tag {}",
            head.header.tag
        ));
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the control opened with a second event".into());
    }
    app.expect_silent()?;
    if !world.poll_readable() {
        return Err("the control's dequeue left the readiness fd unreadable".into());
    }
    // A zero-budget probe drains the wake and re-synchronises interest, but
    // processes nothing: the held batch and later requests stay uncommitted.
    assert_eq!(xsv_dispatch(world.instance, 0), OK, "zero-budget probe");
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the zero-budget probe processed held work".into());
    }
    app.expect_silent()?;
    // The probe re-armed the descriptor; the working dispatch still advances.
    if !world.poll_readable() {
        return Err("the control left the readiness fd unreadable after the probe".into());
    }
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    let mut destroyed = 0;
    loop {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK {
            break;
        }
        if event.header.tag == TAG_DESTROY {
            destroyed += 1;
        }
    }
    if destroyed != 6 {
        return Err(format!(
            "the control's working dispatch delivered {destroyed} DESTROY notifications"
        ));
    }
    Ok(())
}

/// A host decision that would commit six notifications under a full queue
/// returns `LIMIT` without consuming the request, and the identical record
/// commits once the batch drains.
pub fn decision__retries_under_lifecycle_back_pressure() -> Result<(), String> {
    let mut world = World::create(
        PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH,
        1,
        max_windows_for_decision(),
    );
    let _xwm = world.adopt_xwm();
    let mut a = App::adopt(&mut world);
    let mut b = App::adopt(&mut world);
    let order = Order::Le;

    let mut a_windows = Vec::new();
    for index in [1u32, 3, 5, 0, 2, 4] {
        let window = a.xid(0x10 + index);
        a_windows.push(window);
        a.request(
            &mut world,
            &core_wire::create_window(
                order,
                window,
                a.root,
                0,
                0,
                8,
                8,
                0,
                1,
                &WindowAttributes::default(),
            ),
        )?;
    }
    let b_window = b.xid(0x20);
    b.request(
        &mut world,
        &core_wire::create_window(
            order,
            b_window,
            b.root,
            0,
            0,
            8,
            8,
            0,
            1,
            &WindowAttributes::default(),
        ),
    )?;
    for window in a_windows.iter().chain(std::iter::once(&b_window)) {
        a.send(&core_wire::map_window(order, *window));
    }
    b.send(&core_wire::map_window(order, b_window));
    world.pump();
    // Every managed map needs a host decision before it commits.
    let mut surfaces: Vec<(u32, u64)> = Vec::new();
    let mut record_upsert = |event: &XsvEventV2| {
        if event.header.tag != TAG_UPSERT {
            return;
        }
        if let Some(slot) = surfaces
            .iter_mut()
            .find(|(xid, _)| *xid == event.header.xid)
        {
            slot.1 = event.header.object_id;
        } else {
            surfaces.push((event.header.xid, event.header.object_id));
        }
    };
    let mut maps = 0;
    let mut idle = 0;
    while maps < 7 && idle < 8 {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK {
            idle += 1;
            world.pump();
            continue;
        }
        idle = 0;
        match event.header.tag {
            TAG_WINDOW_REQUEST => {
                let request = unsafe { event.payload.window_request };
                let result = XsvWindowResultV2 {
                    size: size_of::<XsvWindowResultV2>() as u32,
                    abi_version: 2,
                    decision: 1,
                    state_mask: 0,
                    instance_generation: request.instance_generation,
                    request_id: request.request_id,
                    window_generation: request.window_generation,
                    xid: request.xid,
                    x: request.x,
                    y: request.y,
                    width: request.width,
                    height: request.height,
                    state: 0,
                    focus: 0,
                    reserved: 0,
                };
                if xsv_resolve_window_v2(world.instance, &result) != OK {
                    return Err("a map decision was rejected".into());
                }
                world.pump();
                maps += 1;
            }
            TAG_FRAME => world.settle(&event)?,
            TAG_UPSERT => record_upsert(&event),
            _ => {}
        }
    }
    if maps != 7 {
        return Err(format!("seven maps needed a decision, got {maps}"));
    }
    // The decision pass left notifications behind; record each mapped XID's
    // Surface identity for the later DESTROY check.
    let drained = drain_all(&mut world)?;
    for event in &drained {
        record_upsert(event);
    }

    // B's configure request occupies the single queue slot, and the host event
    // is not read yet: the disconnect below must stay held back while the slot
    // is taken (C-V2-LIFECYCLE back-pressure).
    b.pump_send(&mut world, &configure_size(order, b_window, 40, 40));
    a.stream
        .shutdown(Shutdown::Both)
        .map_err(|e| e.to_string())?;
    drop(a);
    world.pump();
    // While B's WINDOW_REQUEST occupies the only slot, A's disconnect stays
    // held back: the whole six-window tree is still in the root (Q=1, S=0).
    let children = b.query_tree(&mut world)?;
    if children.len() != 7 || a_windows.iter().any(|window| !children.contains(window)) {
        return Err(format!(
            "A's held-back cleanup committed under the full queue: {children:?}"
        ));
    }
    let expected_destroy_order: Vec<u32> = children
        .iter()
        .copied()
        .filter(|xid| a_windows.contains(xid))
        .collect();
    if expected_destroy_order.len() != 6 {
        return Err(format!(
            "the root QueryTree lists {} of A's windows: {children:?}",
            expected_destroy_order.len()
        ));
    }
    let request = world.event(size_of::<XsvEventV2>())?;
    if request.header.tag != TAG_WINDOW_REQUEST {
        return Err(format!(
            "a managed configure did not raise WINDOW_REQUEST: tag {}",
            request.header.tag
        ));
    }
    let pending = unsafe { request.payload.window_request };
    let result = XsvWindowResultV2 {
        size: size_of::<XsvWindowResultV2>() as u32,
        abi_version: 2,
        decision: 1,
        state_mask: 0,
        instance_generation: pending.instance_generation,
        request_id: pending.request_id,
        window_generation: pending.window_generation,
        xid: pending.xid,
        x: 0,
        y: 0,
        width: 40,
        height: 40,
        state: 0,
        focus: 0,
        reserved: 0,
    };
    // Dequeuing B's request left the queue empty and no batch remainder: the
    // next read is AGAIN, so A's cleanup committed nothing early.
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("A's cleanup committed before the dispatch".into());
    }
    // Direct readiness first: immediately after the dequeue, with no dispatch
    // call, the host must find the descriptor ready.
    if !world.poll_readable() {
        return Err("dequeue left the readiness fd unreadable in the decision round".into());
    }
    // One readiness-driven dispatch commits the held-back cleanup: one DESTROY
    // goes to the queue and the rest to the batch remainder (Q=1, S=5).
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    if xsv_resolve_window_v2(world.instance, &result) != LIMIT {
        return Err("a decision that would commit the batch must answer LIMIT".into());
    }
    let geometry = geometry_of(&mut b, &mut world, b_window)?;
    if (geometry.0, geometry.1) != (8, 8) {
        return Err(format!(
            "a LIMIT decision changed the geometry to {}x{}",
            geometry.0, geometry.1
        ));
    }
    // The cleanup batch drains without a dispatch call: six consecutive DESTROY
    // reads (one queued plus five backfilled remainder slots), each matching
    // the independent QueryTree order and Surface identity captured before the
    // policy event was read, then AGAIN.
    let mut destroys: Vec<u32> = Vec::new();
    for step in 0..6usize {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK || event.header.tag != TAG_DESTROY {
            return Err(format!(
                "batch step {step} delivered code {code} tag {}",
                event.header.tag
            ));
        }
        let want_xid = expected_destroy_order[step];
        let Some(want_surface) = surfaces
            .iter()
            .find(|(xid, _)| *xid == want_xid)
            .map(|(_, surface)| *surface)
        else {
            return Err(format!(
                "the batch identity check has no Surface for {want_xid:#x}"
            ));
        };
        if event.header.xid != want_xid || event.header.object_id != want_surface {
            return Err(format!(
                "batch step {step} delivered DESTROY xid {:#x} surface {} instead of xid {:#x} surface {}",
                event.header.xid, event.header.object_id, want_xid, want_surface
            ));
        }
        destroys.push(event.header.xid);
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the cleanup batch did not drain to AGAIN".into());
    }
    if destroys != expected_destroy_order {
        return Err(format!(
            "A's disconnect delivered {destroys:?} instead of the QueryTree order {expected_destroy_order:?}"
        ));
    }
    if xsv_resolve_window_v2(world.instance, &result) != OK {
        return Err("the identical decision did not commit once the batch drained".into());
    }
    world.pump();
    let after = drain_all(&mut world)?;
    let upsert = after
        .iter()
        .find(|event| event.header.tag == TAG_UPSERT && event.header.xid == b_window);
    if upsert.is_none() {
        let trace: Vec<(u32, u32)> = after
            .iter()
            .map(|event| (event.header.tag, event.header.xid))
            .collect();
        return Err(format!(
            "the retried decision committed no UPSERT for B ({b_window:#x}); trace {trace:?}"
        ));
    }
    let geometry = geometry_of(&mut b, &mut world, b_window)?;
    if (geometry.0, geometry.1) != (40, 40) {
        return Err(format!(
            "the retried decision left B at {}x{}",
            geometry.0, geometry.1
        ));
    }
    Ok(())
}

fn max_windows_for_decision() -> u32 {
    8
}

fn geometry_of(app: &mut App, world: &mut World, window: u32) -> Result<(u16, u16), String> {
    let reply = app.reply(world, &core_wire::get_geometry(Order::Le, window))?;
    let geometry = core_wire::parse_geometry(Order::Le, &reply);
    Ok((geometry.width, geometry.height))
}

/// A second window client whose cleanup arrives while the first client's batch
/// still owns the backlog: its windows stay in the root tree, the backlog does
/// not grow, and after the first drain the readiness-driven dispatch commits
/// the second cleanup in stacking order.
pub fn backlog__is_not_per_connection() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN, 1, 8);
    let mut first = App::adopt(&mut world);
    let mut second = App::adopt(&mut world);
    let mut observer = App::adopt(&mut world);
    let order = Order::Le;

    // Second's two top-levels are below the first client's six.
    let low_a = second.xid(0x18);
    let low_b = second.xid(0x19);
    for window in [low_a, low_b] {
        second.request(
            &mut world,
            &core_wire::create_window(
                order,
                window,
                second.root,
                0,
                0,
                8,
                8,
                0,
                1,
                &WindowAttributes::default(),
            ),
        )?;
    }
    let stacked = map_six_stacked(&mut first, &mut world)?;
    second.send(&core_wire::map_window(order, low_a));
    second.send(&core_wire::map_window(order, low_b));
    world.pump();
    let _ = drain_all(&mut world)?;

    // First client's EOF commits one six-notification batch.
    first
        .stream
        .shutdown(Shutdown::Both)
        .map_err(|e| e.to_string())?;
    drop(first);
    world.pump();
    if !world.poll_readable() {
        return Err("the first cleanup left nothing readable".into());
    }
    // Second client's EOF arrives while the backlog is still full.
    second
        .stream
        .shutdown(Shutdown::Both)
        .map_err(|e| e.to_string())?;
    drop(second);
    world.pump();
    let children = observer.query_tree(&mut world)?;
    if children.len() != 2 || children != vec![low_a, low_b] {
        return Err(format!(
            "the second cleanup committed early or lost its windows: {children:?}"
        ));
    }
    // The first batch drains to AGAIN without a second batch sneaking in.
    let drained = read_until_again(&world)?;
    let destroyed: Vec<u32> = drained
        .iter()
        .filter(|event| event.header.tag == TAG_DESTROY)
        .map(|event| event.header.xid)
        .collect();
    if destroyed != stacked {
        return Err(format!(
            "the first cleanup delivered {destroyed:?} instead of {stacked:?}"
        ));
    }
    if !world.poll_readable() {
        return Err("the second cleanup left the readiness fd unreadable".into());
    }
    world.pump();
    let second_destroyed = read_until_again(&world)?;
    let order: Vec<u32> = second_destroyed
        .iter()
        .filter(|event| event.header.tag == TAG_DESTROY)
        .map(|event| event.header.xid)
        .collect();
    if order != vec![low_a, low_b] {
        return Err(format!(
            "the second cleanup delivered {order:?} instead of stacking order"
        ));
    }
    if !observer.query_tree(&mut world)?.is_empty() {
        return Err("the second cleanup left windows in the root tree".into());
    }
    Ok(())
}

/// A queued frame of an unrelated Surface is not admission capacity: the
/// window-tree transaction is refused, that frame survives untouched, and the
/// transaction commits once the host drains it (C-V2-LIFECYCLE back-pressure).
pub fn backlog__unrelated_frame_is_not_capacity() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN, 1, 8);
    let mut app = App::adopt(&mut world);
    let order = Order::Le;
    let a = app.xid(0x10);
    let b = app.xid(0x11);
    for window in [a, b] {
        app.request(
            &mut world,
            &core_wire::create_window(
                order,
                window,
                app.root,
                0,
                0,
                8,
                8,
                0,
                1,
                &WindowAttributes::default(),
            ),
        )?;
        // Each transaction needs its own slot: drain before the next request.
        let _ = drain_all(&mut world)?;
        app.request(&mut world, &core_wire::map_window(order, window))?;
        let _ = drain_all(&mut world)?;
    }

    // B repaints: its UPSERT is read, so its frame becomes the only slot.
    app.pump_send(&mut world, &configure_size(order, b, 12, 12));
    let upsert = world.event(size_of::<XsvEventV2>())?;
    if upsert.header.tag != TAG_UPSERT || upsert.header.xid != b {
        return Err(format!(
            "the repaint opened with tag {} xid {:#x}",
            upsert.header.tag, upsert.header.xid
        ));
    }
    // A resize of A cannot use another Surface's queued frame as room.
    app.send(&configure_size(order, a, 20, 20));
    world.pump();
    let queued = world.event(size_of::<XsvEventV2>())?;
    if queued.header.tag != TAG_FRAME || queued.header.xid != b {
        return Err(format!(
            "the unrelated frame was dropped or overtaken: tag {} xid {:#x}",
            queued.header.tag, queued.header.xid
        ));
    }
    let frame = unsafe { queued.payload.frame };
    if frame.width != 12 || frame.height != 12 {
        return Err(format!(
            "the preserved frame is {}x{}",
            frame.width, frame.height
        ));
    }
    world.settle(&queued)?;
    // Draining it admits the refused transaction.
    world.pump();
    let committed = world.event(size_of::<XsvEventV2>())?;
    if committed.header.tag != TAG_UPSERT || committed.header.xid != a {
        return Err(format!(
            "the refused transaction did not commit after the drain: tag {} xid {:#x}",
            committed.header.tag, committed.header.xid
        ));
    }
    Ok(())
}

/// Cross-transaction notifications are delivered in commit order without
/// merging, a stale-size frame never follows the resize that replaced it, and
/// a same-XID replacement's `DESTROY` precedes its `UPSERT` and first frame.
pub fn frames__cross_transaction_order_and_generation() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN, 1, 8);
    let mut app = App::adopt(&mut world);
    let order = Order::Le;
    let a = app.xid(0x10);
    let b = app.xid(0x11);
    for window in [a, b] {
        app.request(
            &mut world,
            &core_wire::create_window(
                order,
                window,
                app.root,
                0,
                0,
                8,
                8,
                0,
                1,
                &WindowAttributes::default(),
            ),
        )?;
    }
    app.request(&mut world, &core_wire::map_window(order, a))?;
    let _ = drain_all(&mut world)?;

    // Upsert of a resize is unread when the second resize, B's map and A's
    // hide/remap are requested.
    app.pump_send(&mut world, &configure_size(order, a, 16, 16));
    app.send(&configure_size(order, a, 24, 24));
    app.send(&core_wire::map_window(order, b));
    app.send(&core_wire::unmap_window(order, a));
    app.send(&core_wire::map_window(order, a));
    world.pump();

    let mut trace = Vec::new();
    for _ in 0..32 {
        loop {
            let (code, event) = world.next(size_of::<XsvEventV2>());
            if code != OK {
                break;
            }
            match event.header.tag {
                TAG_FRAME => {
                    let frame = unsafe { event.payload.frame };
                    if frame.width > 8 && frame.height > 8 {
                        let earlier = trace.last().cloned().unwrap_or((0, 0, 0));
                        // After a remap the first snapshot is the whole
                        // surface: a hidden-then-shown window has no retained
                        // damage to subtract from it.
                        let damage = unsafe {
                            std::slice::from_raw_parts(frame.damage, frame.damage_count as usize)
                        };
                        let full = damage.iter().any(|rect| {
                            rect.x == 0
                                && rect.y == 0
                                && rect.width == frame.width
                                && rect.height == frame.height
                        });
                        if earlier.0 == TAG_UPSERT
                            && earlier.1 == event.header.xid
                            && earlier.2 == frame.width
                            && !full
                        {
                            return Err(format!(
                                "the first frame after a remap is not full-surface at {}x{}",
                                frame.width, frame.height
                            ));
                        }
                        if earlier.0 != TAG_UPSERT
                            || earlier.1 != event.header.xid
                            || earlier.2 != frame.width
                        {
                            return Err(format!(
                                "frame {}x{} for {:#x} followed {:?}",
                                frame.width, frame.height, event.header.xid, earlier
                            ));
                        }
                    }
                    world.settle(&event)?;
                }
                TAG_UPSERT | TAG_HIDE | TAG_DESTROY => {
                    let width = if event.header.tag == TAG_UPSERT {
                        unsafe { event.payload.surface_upsert.width }
                    } else {
                        0
                    };
                    trace.push((event.header.tag, event.header.xid, width));
                }
                TAG_BUFFER => return Err("the software path delivered a BUFFER event".into()),
                _ => {}
            }
        }
        world.pump();
        if trace.len() >= 5 {
            let labels: Vec<(u32, u32)> = trace.iter().map(|entry| (entry.0, entry.1)).collect();
            if labels
                == vec![
                    (TAG_UPSERT, a),
                    (TAG_UPSERT, a),
                    (TAG_UPSERT, b),
                    (TAG_HIDE, a),
                    (TAG_UPSERT, a),
                ]
            {
                break;
            }
        }
    }
    let labels: Vec<(u32, u32)> = trace.iter().map(|entry| (entry.0, entry.1)).collect();
    let expected = vec![
        (TAG_UPSERT, a),
        (TAG_UPSERT, a),
        (TAG_UPSERT, b),
        (TAG_HIDE, a),
        (TAG_UPSERT, a),
    ];
    if labels != expected {
        return Err(format!(
            "cross-transaction order {labels:?} differs from {expected:?}"
        ));
    }
    let _ = drain_all(&mut world)?;

    // Resize again while a frame may still be queued: the frame read after the
    // resize notification must match the resized geometry.
    app.pump_send(&mut world, &configure_size(order, a, 32, 32));
    let mut saw_new_upsert = false;
    for _ in 0..16 {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK {
            world.pump();
            continue;
        }
        match event.header.tag {
            TAG_FRAME => {
                let frame = unsafe { event.payload.frame };
                if saw_new_upsert && (frame.width != 32 || frame.height != 32) {
                    return Err(format!(
                        "a stale-size frame {}x{} survived the resize",
                        frame.width, frame.height
                    ));
                }
                world.settle(&event)?;
            }
            TAG_UPSERT if event.header.xid == a => {
                saw_new_upsert = true;
            }
            TAG_BUFFER => return Err("the software path delivered a BUFFER event".into()),
            _ => {}
        }
        if saw_new_upsert {
            let (code, event) = world.next(size_of::<XsvEventV2>());
            if code == OK && event.header.tag == TAG_FRAME {
                let frame = unsafe { event.payload.frame };
                if frame.width != 32 || frame.height != 32 {
                    return Err(format!(
                        "the resize notification was followed by a {}x{} frame",
                        frame.width, frame.height
                    ));
                }
                world.settle(&event)?;
                break;
            }
        }
    }
    if !saw_new_upsert {
        return Err("the resize notification never arrived".into());
    }

    // Same-XID replacement: the old generation's DESTROY precedes the new
    // UPSERT and its first frame.
    app.pump_send(&mut world, &core_wire::destroy_window(order, a));
    app.pump_send(
        &mut world,
        &core_wire::create_window(
            order,
            a,
            app.root,
            0,
            0,
            12,
            12,
            0,
            1,
            &WindowAttributes::default(),
        ),
    );
    app.pump_send(&mut world, &core_wire::map_window(order, a));
    let mut order_seen: Vec<(u32, u32)> = Vec::new();
    let mut frame_after_upsert = false;
    let mut idle = 0;
    while !frame_after_upsert && idle < 16 {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK {
            idle += 1;
            world.pump();
            continue;
        }
        idle = 0;
        match event.header.tag {
            TAG_FRAME => {
                let frame = unsafe { event.payload.frame };
                if frame.width != 12 || frame.height != 12 {
                    return Err(format!(
                        "the replacement frame is {}x{}",
                        frame.width, frame.height
                    ));
                }
                // The replacement's first snapshot follows its own UPSERT.
                if matches!(order_seen.last(), Some((TAG_UPSERT, xid)) if *xid == a) {
                    frame_after_upsert = true;
                }
                world.settle(&event)?;
            }
            TAG_UPSERT | TAG_HIDE | TAG_DESTROY => {
                order_seen.push((event.header.tag, event.header.xid))
            }
            TAG_BUFFER => return Err("the software path delivered a BUFFER event".into()),
            _ => {}
        }
    }
    let first_destroy = order_seen.iter().position(|entry| entry.0 == TAG_DESTROY);
    let first_upsert = order_seen
        .iter()
        .position(|entry| entry.0 == TAG_UPSERT && entry.1 == a);
    if first_destroy.is_none() || first_upsert.is_none() || first_destroy > first_upsert {
        return Err(format!(
            "the replacement did not follow the old DESTROY: {order_seen:?}"
        ));
    }
    if !frame_after_upsert {
        return Err(format!(
            "the replacement delivered no first frame after its UPSERT: {order_seen:?}"
        ));
    }

    // A queued old-size frame is dropped by the resize that supersedes it: in
    // a fresh N=1 instance (no outstanding lease) the 16x16 frame really
    // occupies the only slot when the 24x24 request lands.
    {
        let mut world = World::create(PROFILE_CORE_MODERN, 1, 8);
        let mut app = App::adopt(&mut world);
        let order = Order::Le;
        let window = app.xid(0x10);
        app.request(
            &mut world,
            &core_wire::create_window(
                order,
                window,
                app.root,
                0,
                0,
                8,
                8,
                0,
                1,
                &WindowAttributes::default(),
            ),
        )?;
        app.request(&mut world, &core_wire::map_window(order, window))?;
        let _ = drain_all(&mut world)?;
        app.pump_send(&mut world, &configure_size(order, window, 16, 16));
        let upsert = world.event(size_of::<XsvEventV2>())?;
        if upsert.header.tag != TAG_UPSERT {
            return Err(format!(
                "the pre-state resize opened with tag {}",
                upsert.header.tag
            ));
        }
        // The 16x16 frame now holds the only slot; supersede it.
        app.pump_send(&mut world, &configure_size(order, window, 24, 24));
        let next = world.event(size_of::<XsvEventV2>())?;
        if next.header.tag != TAG_UPSERT || next.header.xid != window {
            return Err(format!(
                "the superseded frame was delivered before the resize: tag {} xid {:#x}",
                next.header.tag, next.header.xid
            ));
        }
        let width = unsafe { next.payload.surface_upsert.width };
        if width != 24 {
            return Err(format!(
                "the resize notification still describes {width} pixels"
            ));
        }
        let frame = world.event(size_of::<XsvEventV2>())?;
        if frame.header.tag != TAG_FRAME {
            return Err(format!(
                "the resized surface delivered tag {} instead of a frame",
                frame.header.tag
            ));
        }
        let raw = unsafe { frame.payload.frame };
        if raw.width != 24 || raw.height != 24 {
            return Err(format!(
                "a stale-size frame {}x{} survived the resize",
                raw.width, raw.height
            ));
        }
        world.settle(&frame)?;
    }
    Ok(())
}

/// A lingering frame lease survives a disconnect with its pixels intact, and
/// only a whole-instance stop or fatal fault drops the undelivered remainder.
pub fn teardown__disconnect_keeps_notifications_and_stop_drops_them() -> Result<(), String> {
    for fatal_fault in [false, true] {
        let mut world = World::create(PROFILE_CORE_MODERN, 1, 8);
        let mut app = App::adopt(&mut world);
        let mut observer = App::adopt(&mut world);
        let stacked = map_six_stacked(&mut app, &mut world)?;
        let (token, pixels_ptr, pixels_len, sample) =
            hold_resize_frame(&mut app, &mut world, stacked[0])?;

        // Disconnect the window client while the host still holds the lease.
        app.stream
            .shutdown(Shutdown::Both)
            .map_err(|e| e.to_string())?;
        drop(app);
        world.pump();
        if !world.poll_readable() {
            return Err("the disconnecting client left nothing readable".into());
        }
        let mut destroyed = 0;
        loop {
            let (code, event) = world.next(size_of::<XsvEventV2>());
            if code != OK {
                break;
            }
            match event.header.tag {
                TAG_DESTROY => destroyed += 1,
                TAG_FRAME => world.settle(&event)?,
                TAG_BUFFER => return Err("the software path delivered a BUFFER event".into()),
                _ => {}
            }
        }
        if destroyed != 6 {
            return Err(format!(
                "a disconnect under a held lease delivered {destroyed} DESTROY notifications"
            ));
        }
        if !observer.query_tree(&mut world)?.is_empty() {
            return Err("the observer still sees windows after the disconnect".into());
        }
        let reread = unsafe { std::slice::from_raw_parts(pixels_ptr, pixels_len) };
        if reread != sample.as_slice() {
            return Err("the held pixels changed during the disconnect".into());
        }
        if world.buffer_done(token, 1, -1) != STALE {
            return Err("a disconnected creator's lease settles as STALE".into());
        }
        let _ = drain_all(&mut world)?;
        assert_eq!(world.stop(), OK, "stop");
        let destroyed_code = world.destroy();
        if destroyed_code != OK {
            return Err(format!(
                "destroy after settling the last lease returned {destroyed_code}"
            ));
        }
        drop(world);

        // A batch remainder (S>0) is the pre-state of the termination round.
        let mut world = World::create(PROFILE_CORE_MODERN, 1, 8);
        let mut app = App::adopt(&mut world);
        let stacked = map_six_stacked(&mut app, &mut world)?;
        let (token, pixels_ptr, pixels_len, sample) =
            hold_resize_frame(&mut app, &mut world, stacked[0])?;
        app.pump_send(&mut world, &destroy_subwindows(Order::Le, app.root));
        let first = world.event(size_of::<XsvEventV2>())?;
        if first.header.tag != TAG_DESTROY {
            return Err(format!(
                "the disconnect round opened with tag {}",
                first.header.tag
            ));
        }

        if fatal_fault {
            // Controlled environment fault: replacing the borrowed readiness
            // descriptor makes the next dispatch report XSV_FATAL.
            let poll_fd = xsv_poll_fd(world.instance);
            if poll_fd < 0 {
                return Err("the instance publishes no readiness descriptor".into());
            }
            let owned = unsafe { open_quiet(c"/dev/null".as_ptr(), O_RDONLY) };
            if owned < 0 {
                return Err("the carrier could not open its replacement descriptor".into());
            }
            if unsafe { dup2(owned, poll_fd) } < 0 {
                return Err("the carrier could not install its replacement descriptor".into());
            }
            unsafe { close(owned) };
            if xsv_dispatch(world.instance, 16) != FATAL {
                return Err("a failed readiness descriptor must dispatch as FATAL".into());
            }
        } else {
            assert_eq!(world.stop(), OK, "stop");
        }
        for _ in 0..4 {
            let (code, event) = world.next(size_of::<XsvEventV2>());
            if code == OK {
                return Err(format!(
                    "a terminated instance still delivered tag {}",
                    event.header.tag
                ));
            }
            if code != AGAIN {
                return Err(format!(
                    "a terminated instance answered a legal read with {code}"
                ));
            }
        }
        let reread = unsafe { std::slice::from_raw_parts(pixels_ptr, pixels_len) };
        if reread != sample.as_slice() {
            return Err("the delivered pixels changed across termination".into());
        }
        // Termination closes every live connection before `destroy` may
        // succeed: the observer's stream reaches EOF, not a half-open socket.
        let mut drain = [0u8; 64];
        match observer.stream.read(&mut drain) {
            Ok(0) => {}
            Ok(_) => return Err("a live connection still carries bytes after termination".into()),
            Err(_) => return Err("a live connection stayed open across termination".into()),
        }
        let held = world.destroy();
        if held != BUSY {
            return Err(format!(
                "a held lease must delay destroy with BUSY, got {held}"
            ));
        }
        if world.buffer_done(token, 1, -1) != STALE {
            return Err("a terminated lease settles as STALE".into());
        }
        if world.destroy() != OK {
            return Err("destroy after the final settlement must succeed".into());
        }
    }
    Ok(())
}

/// Resize `window`, read its `UPSERT`, then take the following `FRAME` without
/// settling it; returns the token, its pixels pointer/length and a copy.
fn hold_resize_frame(
    app: &mut App,
    world: &mut World,
    window: u32,
) -> Result<(u64, *const u8, usize, Vec<u8>), String> {
    app.pump_send(world, &configure_size(Order::Le, window, 16, 16));
    let upsert = world.event(size_of::<XsvEventV2>())?;
    if upsert.header.tag != TAG_UPSERT || upsert.header.xid != window {
        return Err(format!(
            "the resize opened with tag {} xid {:#x}",
            upsert.header.tag, upsert.header.xid
        ));
    }
    let mut idle = 0;
    loop {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK {
            idle += 1;
            if idle > 8 {
                return Err("the resize delivered no frame".into());
            }
            world.pump();
            continue;
        }
        if event.header.tag != TAG_FRAME {
            continue;
        }
        let raw = unsafe { event.payload.frame };
        if raw.width != 16 || raw.height != 16 {
            return Err(format!("the resize frame is {}x{}", raw.width, raw.height));
        }
        let pixels_len = raw.byte_len as usize;
        let sample = unsafe { std::slice::from_raw_parts(raw.pixels, pixels_len) }.to_vec();
        return Ok((raw.token, raw.pixels, pixels_len, sample));
    }
}

const O_RDONLY: i32 = 0;

extern "C" {
    fn close(fd: i32) -> i32;
    fn dup2(old: i32, new: i32) -> i32;
    #[link_name = "open"]
    fn open_quiet(path: *const i8, flags: i32, ...) -> i32;
}

/// A top-level moved under another window retires its Surface with `DESTROY`;
/// moving it back to the root announces a fresh Surface and delivers its first
/// frame with full-surface damage (C-V2-LIFECYCLE, C-X04-FRAME).
pub fn reparent__retires_old_and_reannounces_new() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN, 4, 8);
    let mut app = App::adopt(&mut world);
    let order = Order::Le;
    let host = app.xid(0x10);
    let moved = app.xid(0x11);
    let root = app.root;
    let mut old_surface = 0u64;
    for window in [host, moved] {
        app.request(
            &mut world,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                12,
                12,
                0,
                1,
                &WindowAttributes::default(),
            ),
        )?;
        let _ = drain_all(&mut world)?;
        app.request(&mut world, &core_wire::map_window(order, window))?;
        for event in drain_all(&mut world)? {
            if event.header.tag == TAG_UPSERT && event.header.xid == window && window == moved {
                old_surface = event.header.object_id;
            }
        }
    }
    if old_surface == 0 {
        return Err("the moved window exported no surface".into());
    }

    // Under another top: exactly one DESTROY for the old identity, no HIDE.
    app.pump_send(&mut world, &reparent_frame(order, moved, host));
    let retired = drain_all(&mut world)?;
    let destroys = retired
        .iter()
        .filter(|e| e.header.tag == TAG_DESTROY && e.header.object_id == old_surface)
        .count();
    if destroys != 1 {
        return Err(format!(
            "expected one DESTROY for surface {old_surface}, got {destroys}"
        ));
    }
    if retired
        .iter()
        .any(|e| e.header.tag == TAG_HIDE && e.header.object_id == old_surface)
    {
        return Err("the retired surface was announced as HIDE".into());
    }

    // Back to the root: announce the new identity, then paint it in full.
    app.pump_send(&mut world, &reparent_frame(order, moved, root));
    let mut announced: Option<(u64, u64)> = None; // (surface, sequence)
    let mut painted: Option<(u64, u64, bool)> = None; // (surface, sequence, full)
    loop {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK {
            break;
        }
        match event.header.tag {
            TAG_UPSERT if event.header.xid == moved => {
                announced = Some((event.header.object_id, event.header.sequence));
            }
            TAG_FRAME => {
                // Frames of other Surfaces (the host repainting) may arrive in
                // between; only the new identity's own first frame counts.
                let wanted = announced.map(|(surface, _)| surface);
                if wanted == Some(event.header.object_id) {
                    let raw = unsafe { event.payload.frame };
                    let damage = unsafe {
                        std::slice::from_raw_parts(raw.damage, raw.damage_count as usize)
                    };
                    let full = damage.iter().any(|r| {
                        r.x == 0 && r.y == 0 && r.width == raw.width && r.height == raw.height
                    });
                    painted = Some((event.header.object_id, event.header.sequence, full));
                }
                world.settle(&event)?;
            }
            _ => {}
        }
        if announced.is_some() && painted.is_some() {
            break;
        }
    }
    let (new_surface, upsert_seq) = announced.ok_or("the move back announced no UPSERT")?;
    if new_surface == old_surface {
        return Err("the move back reused the old surface identity".into());
    }
    let (frame_surface, frame_seq, full) =
        painted.ok_or("the new identity delivered no first frame")?;
    if frame_surface != new_surface {
        return Err(format!(
            "the first frame belongs to {frame_surface}, not {new_surface}"
        ));
    }
    if upsert_seq >= frame_seq {
        return Err("the frame preceded the announcement of its identity".into());
    }
    if !full {
        return Err("the first frame of the new identity is not full-surface".into());
    }
    Ok(())
}

fn reparent_frame(order: Order, window: u32, parent: u32) -> Vec<u8> {
    Raw::new()
        .u8(7)
        .u8(0)
        .u16(order, 4)
        .u32(order, window)
        .u32(order, parent)
        .i16(order, 0)
        .i16(order, 0)
        .done()
}

fn wr_create_top(
    app: &mut App,
    world: &mut World,
    xid: u32,
    override_redirect: Option<bool>,
    input_only: bool,
) -> Result<(), String> {
    let root = app.root;
    wr_create(app, world, xid, root, override_redirect, input_only)
}

fn wr_create(
    app: &mut App,
    world: &mut World,
    xid: u32,
    parent: u32,
    override_redirect: Option<bool>,
    input_only: bool,
) -> Result<(), String> {
    let mut attributes = WindowAttributes::default();
    attributes.override_redirect = override_redirect;
    app.request(
        world,
        &core_wire::create_window(
            Order::Le,
            xid,
            parent,
            0,
            0,
            8,
            8,
            0,
            if input_only { 2 } else { 1 },
            &attributes,
        ),
    )
    .map_err(|e| format!("create {xid:#x}: {e}"))
}

fn wr_configure_geometry(
    order: Order,
    window: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> Vec<u8> {
    Raw::new()
        .u8(12)
        .u8(0)
        .u16(order, 7)
        .u32(order, window)
        .u16(order, 0x000f)
        .pad(2)
        .u32(order, u32::from(x as u16))
        .u32(order, u32::from(y as u16))
        .u32(order, u32::from(width))
        .u32(order, u32::from(height))
        .done()
}

fn wr_map_state(app: &mut App, world: &mut World, window: u32) -> Result<u8, String> {
    let reply = app.reply(world, &core_wire::get_window_attributes(Order::Le, window))?;
    Ok(core_wire::parse_window_attributes(Order::Le, &reply).map_state)
}

fn wr_window_request(world: &World) -> Result<xserver::XsvWindowRequestV2, String> {
    let event = world.event(size_of::<XsvEventV2>())?;
    if event.header.tag != TAG_WINDOW_REQUEST {
        return Err(format!(
            "expected WINDOW_REQUEST, got tag {}",
            event.header.tag
        ));
    }
    Ok(unsafe { event.payload.window_request })
}

fn wr_resolve(
    world: &World,
    request: xserver::XsvWindowRequestV2,
    decision: u32,
    width: u32,
    height: u32,
) -> u32 {
    let result = XsvWindowResultV2 {
        size: size_of::<XsvWindowResultV2>() as u32,
        abi_version: 2,
        decision,
        state_mask: 0,
        instance_generation: request.instance_generation,
        request_id: request.request_id,
        window_generation: request.window_generation,
        xid: request.xid,
        x: request.x,
        y: request.y,
        width,
        height,
        state: 0,
        focus: 0,
        reserved: 0,
    };
    xsv_resolve_window_v2(world.instance, &result)
}

fn wr_drain_all(world: &mut World) -> Result<Vec<XsvEventV2>, String> {
    let mut out = Vec::new();
    for _ in 0..64 {
        let mut got = false;
        loop {
            let (code, event) = world.next(size_of::<XsvEventV2>());
            if code != OK {
                break;
            }
            got = true;
            match event.header.tag {
                TAG_FRAME => world.settle(&event)?,
                TAG_BUFFER => return Err("the software path delivered a BUFFER event".into()),
                _ => out.push(event),
            }
        }
        if !got {
            return Ok(out);
        }
        world.pump();
    }
    Err("events did not drain".into())
}

fn wr_map_managed(app: &mut App, world: &mut World, window: u32) -> Result<(), String> {
    app.pump_send(world, &core_wire::map_window(Order::Le, window));
    let request = wr_window_request(world)?;
    if request.xid != window || request.request_kind != 1 {
        return Err(format!(
            "map request for {window:#x} became kind {} xid {:#x}",
            request.request_kind, request.xid
        ));
    }
    if wr_resolve(world, request, 1, request.width, request.height) != OK {
        return Err("mapping the managed window was rejected".into());
    }
    world.pump();
    let _ = wr_drain_all(world)?;
    Ok(())
}

/// Leave one unread `FRAME` of `window` at the queue head.
fn wr_queue_frame(app: &mut App, world: &mut World, window: u32) -> Result<(), String> {
    app.pump_send(world, &configure_size(Order::Le, window, 16, 16));
    let request = wr_window_request(world)?;
    if request.xid != window || request.request_kind != 2 {
        return Err(format!(
            "resize request for {window:#x} became kind {} xid {:#x}",
            request.request_kind, request.xid
        ));
    }
    if wr_resolve(world, request, 1, 16, 16) != OK {
        return Err("resizing the managed window was rejected".into());
    }
    world.pump();
    let upsert = world.event(size_of::<XsvEventV2>())?;
    if upsert.header.tag != TAG_UPSERT || upsert.header.xid != window {
        return Err(format!(
            "resize opened with tag {} xid {:#x}",
            upsert.header.tag, upsert.header.xid
        ));
    }
    world.pump();
    Ok(())
}

/// `N=1, W=2`, only unmapped managed A/B, empty queue: MapSubwindows commits
/// Q=1 (A) and P=1 (B), keeps the P bound, and replies to the query.
pub fn window_request__empty_queue_batch_keeps_p_bound() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 2);
    let _xwm = world.adopt_xwm();
    let mut app = App::adopt(&mut world);
    let b = app.xid(0x10);
    let a = app.xid(0x11);
    wr_create_top(&mut app, &mut world, b, None, false)?;
    wr_create_top(&mut app, &mut world, a, None, false)?;
    let children = app.query_tree(&mut world)?;
    if children != vec![b, a] {
        return Err(format!(
            "bottom-to-top children {children:?} do not put A above B"
        ));
    }
    let mut batch = core_wire::map_subwindows(Order::Le, app.root);
    batch.extend_from_slice(&core_wire::get_input_focus(Order::Le));
    app.stream
        .write_all(&batch)
        .map_err(|e| format!("write batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    if world.next(H).0 != LIMIT {
        return Err("header-only read under Q=1/P=1 must be LIMIT".into());
    }
    let first = wr_window_request(&world)?;
    if first.xid != a || first.request_kind != 1 {
        return Err(format!(
            "first policy event was kind {} xid {:#x}, expected map A",
            first.request_kind, first.xid
        ));
    }
    // After the first dequeue, Q=1/P=0/S=0: P backfilled immediately and no
    // lifecycle remainder is queued behind it.
    if world.next(H).0 != LIMIT {
        return Err("the backfilled B did not occupy the only dequeue slot".into());
    }
    let second = wr_window_request(&world)?;
    if second.xid != b || second.request_kind != 1 {
        return Err(format!(
            "second policy event was kind {} xid {:#x}, expected map B",
            second.request_kind, second.xid
        ));
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the two-event batch did not end at AGAIN".into());
    }
    world.pump();
    let reply = read_reply(&mut app.stream)?;
    if reply[0] != 1 {
        return Err(format!("GetInputFocus reply type {}", reply[0]));
    }
    if wr_map_state(&mut app, &mut world, a)? != 0 || wr_map_state(&mut app, &mut world, b)? != 0 {
        return Err("a policy request mapped its window before the host decision".into());
    }
    Ok(())
}

/// `N=1, W=3`: a mapped F's unread FRAME occupies the only slot.  The batch
/// pauses without BadAlloc, the original frame stays, and one readiness-driven
/// dispatch after its dequeue delivers exactly the two unmapped children.
pub fn window_request__full_queue_waits_for_a_real_slot() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 3);
    let _xwm = world.adopt_xwm();
    let mut app = App::adopt(&mut world);
    let mut observer = App::adopt(&mut world);
    let b = app.xid(0x10);
    let a = app.xid(0x11);
    let f = app.xid(0x12);
    wr_create_top(&mut app, &mut world, b, None, false)?;
    wr_create_top(&mut app, &mut world, a, None, false)?;
    wr_create_top(&mut app, &mut world, f, None, false)?;
    wr_map_managed(&mut app, &mut world, f)?;
    wr_queue_frame(&mut app, &mut world, f)?;
    if world.next(H).0 != LIMIT {
        return Err("the setup did not leave F's FRAME at the queue head".into());
    }
    let children = app.query_tree(&mut world)?;
    let expected: Vec<u32> = children
        .iter()
        .rev()
        .copied()
        .filter(|xid| *xid == a || *xid == b)
        .collect();
    if expected != vec![a, b] {
        return Err(format!(
            "QueryTree order {children:?} does not list A above B"
        ));
    }
    let mut batch = core_wire::map_subwindows(Order::Le, app.root);
    batch.extend_from_slice(&core_wire::get_input_focus(Order::Le));
    app.stream
        .write_all(&batch)
        .map_err(|e| format!("write batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    app.expect_silent()?;
    if wr_map_state(&mut observer, &mut world, a)? != 0
        || wr_map_state(&mut observer, &mut world, b)? != 0
    {
        return Err("the held batch mapped a child before its policy decision".into());
    }
    let frame = world.event(size_of::<XsvEventV2>())?;
    if frame.header.tag != TAG_FRAME || frame.header.xid != f {
        return Err(format!(
            "the original frame was not preserved: tag {} xid {:#x}",
            frame.header.tag, frame.header.xid
        ));
    }
    let token = unsafe { frame.payload.frame.token };
    if !world.poll_readable() {
        return Err("dequeuing the original frame left the readiness fd unreadable".into());
    }
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "resume dispatch");
    for want in [a, b] {
        let request = wr_window_request(&world)?;
        if request.xid != want || request.request_kind != 1 {
            return Err(format!(
                "recovery delivered kind {} xid {:#x}, expected map {want:#x}",
                request.request_kind, request.xid
            ));
        }
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the recovered batch delivered more than A and B".into());
    }
    world.pump();
    let reply = read_reply(&mut app.stream)?;
    if reply[0] != 1 {
        return Err(format!("GetInputFocus reply type {}", reply[0]));
    }
    if wr_map_state(&mut observer, &mut world, a)? != 0
        || wr_map_state(&mut observer, &mut world, b)? != 0
    {
        return Err("the held batch mapped a child without a host decision".into());
    }
    let _ = world.buffer_done(token, 1, -1);
    Ok(())
}

/// `N=2, W=3`: the batch commits before the first dequeue; one existing FRAME
/// plus A fill Q and B waits in P, so the read order is frame, A, B.
pub fn window_request__batch_commits_before_the_first_dequeue() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 2, 3);
    let _xwm = world.adopt_xwm();
    let mut app = App::adopt(&mut world);
    let b = app.xid(0x10);
    let a = app.xid(0x11);
    let f = app.xid(0x12);
    wr_create_top(&mut app, &mut world, b, None, false)?;
    wr_create_top(&mut app, &mut world, a, None, false)?;
    wr_create_top(&mut app, &mut world, f, None, false)?;
    wr_map_managed(&mut app, &mut world, f)?;
    wr_queue_frame(&mut app, &mut world, f)?;
    let children = app.query_tree(&mut world)?;
    let expected: Vec<u32> = children
        .iter()
        .rev()
        .copied()
        .filter(|xid| *xid == a || *xid == b)
        .collect();
    let mut batch = core_wire::map_subwindows(Order::Le, app.root);
    batch.extend_from_slice(&core_wire::get_input_focus(Order::Le));
    app.stream
        .write_all(&batch)
        .map_err(|e| format!("write batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    let frame = world.event(size_of::<XsvEventV2>())?;
    if frame.header.tag != TAG_FRAME || frame.header.xid != f {
        return Err("the first read was not F's original frame".into());
    }
    if world.next(H).0 != LIMIT {
        return Err("the pre-dequeue batch did not leave Q=2 with P=1".into());
    }
    let token = unsafe { frame.payload.frame.token };
    for want in expected {
        let request = wr_window_request(&world)?;
        if request.xid != want || request.request_kind != 1 {
            return Err(format!(
                "pre-dequeue batch delivered kind {} xid {:#x}, expected map {want:#x}",
                request.request_kind, request.xid
            ));
        }
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the pre-dequeue batch did not stop at AGAIN".into());
    }
    world.pump();
    let _ = read_reply(&mut app.stream)?;
    let _ = world.buffer_done(token, 1, -1);
    Ok(())
}

/// A single MapWindow or ConfigureWindow under the same full queue delivers one
/// policy event and leaves P empty once the original frame is dequeued.
pub fn window_request__single_requests_wait_for_policy_room() -> Result<(), String> {
    for configure in [false, true] {
        let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 3);
        let _xwm = world.adopt_xwm();
        let mut app = App::adopt(&mut world);
        let mut observer = App::adopt(&mut world);
        let b = app.xid(0x10);
        let a = app.xid(0x11);
        let f = app.xid(0x12);
        wr_create_top(&mut app, &mut world, b, None, false)?;
        wr_create_top(&mut app, &mut world, a, None, false)?;
        wr_create_top(&mut app, &mut world, f, None, false)?;
        wr_map_managed(&mut app, &mut world, f)?;
        wr_queue_frame(&mut app, &mut world, f)?;
        let mut request_bytes = if configure {
            wr_configure_geometry(Order::Le, a, 0, 0, 12, 12)
        } else {
            core_wire::map_window(Order::Le, a)
        };
        request_bytes.extend_from_slice(&core_wire::get_input_focus(Order::Le));
        app.stream
            .write_all(&request_bytes)
            .map_err(|e| format!("write single request: {e}"))?;
        assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
        app.expect_silent()?;
        let frame = world.event(size_of::<XsvEventV2>())?;
        if frame.header.tag != TAG_FRAME {
            return Err("the single request lost the original frame".into());
        }
        let token = unsafe { frame.payload.frame.token };
        assert_eq!(xsv_dispatch(world.instance, 4096), OK, "resume dispatch");
        let request = wr_window_request(&world)?;
        let want_kind = if configure { 2 } else { 1 };
        if request.xid != a || request.request_kind != want_kind {
            return Err(format!(
                "single request delivered kind {} xid {:#x}, expected kind {want_kind} xid {a:#x}",
                request.request_kind, request.xid
            ));
        }
        if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
            return Err("a single policy request left a backlog remainder".into());
        }
        world.pump();
        let _ = read_reply(&mut app.stream)?;
        if wr_map_state(&mut observer, &mut world, a)? != 0 {
            return Err("a single policy request mapped A before the host decision".into());
        }
        let _ = world.buffer_done(token, 1, -1);
    }
    Ok(())
}

/// `N=1, W=3`: B is destroyed after the batch paused but before the original
/// frame is dequeued; the resumed attempt recomputes the live children and
/// emits only A's policy request.
pub fn window_request__resume_recomputes_destroyed_target() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 3);
    let _xwm = world.adopt_xwm();
    let mut initiator = App::adopt(&mut world);
    let mut other = App::adopt(&mut world);
    let b = other.xid(0x10);
    let a = initiator.xid(0x11);
    let f = initiator.xid(0x12);
    wr_create_top(&mut other, &mut world, b, None, false)?;
    wr_create_top(&mut initiator, &mut world, a, None, false)?;
    wr_create_top(&mut initiator, &mut world, f, None, false)?;
    wr_map_managed(&mut initiator, &mut world, f)?;
    wr_queue_frame(&mut initiator, &mut world, f)?;
    let children = other.query_tree(&mut world)?;
    let expected: Vec<u32> = children
        .iter()
        .rev()
        .copied()
        .filter(|xid| *xid == a || *xid == b)
        .collect();
    if expected != vec![a, b] {
        return Err(format!(
            "QueryTree order {children:?} does not list A above B"
        ));
    }
    let mut batch = core_wire::map_subwindows(Order::Le, initiator.root);
    batch.extend_from_slice(&core_wire::get_input_focus(Order::Le));
    initiator
        .stream
        .write_all(&batch)
        .map_err(|e| format!("write batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    initiator.expect_silent()?;
    if wr_map_state(&mut other, &mut world, a)? != 0
        || wr_map_state(&mut other, &mut world, b)? != 0
    {
        return Err("the full queue committed a map before any dequeue".into());
    }

    other.request(&mut world, &core_wire::destroy_window(Order::Le, b))?;
    let after_destroy = other.query_tree(&mut world)?;
    if after_destroy.contains(&b) || !after_destroy.contains(&a) || !after_destroy.contains(&f) {
        return Err(format!("DestroyWindow(B) left QueryTree {after_destroy:?}"));
    }

    let frame = world.event(size_of::<XsvEventV2>())?;
    if frame.header.tag != TAG_FRAME || frame.header.xid != f {
        return Err("the original FRAME was not at the queue head".into());
    }
    let token = unsafe { frame.payload.frame.token };
    if !world.poll_readable() {
        return Err("dequeue left the readiness fd unreadable".into());
    }
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "resume dispatch");
    let request = wr_window_request(&world)?;
    if request.xid != a || request.request_kind != 1 {
        return Err(format!(
            "resume delivered kind {} xid {:#x}, expected only map A",
            request.request_kind, request.xid
        ));
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("resume delivered a request for the destroyed target".into());
    }
    world.pump();
    let reply = read_reply(&mut initiator.stream)?;
    if reply[0] != 1 {
        return Err(format!("GetInputFocus reply type {}", reply[0]));
    }
    if wr_map_state(&mut other, &mut world, a)? != 0 {
        return Err("the recomputed batch mapped A before its decision".into());
    }
    let _ = world.buffer_done(token, 1, -1);
    Ok(())
}

/// Same batch: C maps directly while A/B stay policy targets; policy events
/// precede C's lifecycle pair, A's first decision is LIMIT, and the retry
/// commits once the batch drained.
pub fn window_request__mixed_batch_orders_policy_before_lifecycle() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 3);
    let _xwm = world.adopt_xwm();
    let mut app = App::adopt(&mut world);
    let mut observer = App::adopt(&mut world);
    let b = app.xid(0x10);
    let a = app.xid(0x11);
    let c = app.xid(0x12);
    wr_create_top(&mut app, &mut world, b, None, false)?;
    wr_create_top(&mut app, &mut world, a, None, false)?;
    wr_create_top(&mut app, &mut world, c, Some(true), false)?;
    let mut attributes = WindowAttributes::default();
    attributes.event_mask = Some(SUBSTRUCTURE_NOTIFY);
    app.request(
        &mut world,
        &core_wire::change_window_attributes(Order::Le, app.root, &attributes),
    )?;
    app.stream
        .write_all(&core_wire::map_subwindows(Order::Le, app.root))
        .map_err(|e| format!("write batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    let notify = read_packet(&mut app.stream)?;
    if notify[0] != 19 || Order::Le.u32(&notify[8..12]) != c {
        return Err(format!(
            "the direct child did not emit exactly one MapNotify: code {} window {:#x}",
            notify[0],
            Order::Le.u32(&notify[8..12])
        ));
    }
    app.expect_silent()?;
    if wr_map_state(&mut observer, &mut world, c)? != 2 {
        return Err("C was not mapped before the first ABI read".into());
    }
    if wr_map_state(&mut observer, &mut world, a)? != 0
        || wr_map_state(&mut observer, &mut world, b)? != 0
    {
        return Err("A or B was mapped by the batch itself".into());
    }
    let first = wr_window_request(&world)?;
    if first.xid != a {
        return Err(format!(
            "first policy event xid {:#x}, expected A",
            first.xid
        ));
    }
    if wr_resolve(&world, first, 1, first.width, first.height) != LIMIT {
        return Err("a decision under lifecycle back-pressure must answer LIMIT".into());
    }
    if wr_map_state(&mut observer, &mut world, a)? != 0 {
        return Err("a LIMIT decision mapped A".into());
    }
    let second = wr_window_request(&world)?;
    if second.xid != b {
        return Err(format!(
            "second policy event xid {:#x}, expected B",
            second.xid
        ));
    }
    let upsert = world.event(size_of::<XsvEventV2>())?;
    if upsert.header.tag != TAG_UPSERT || upsert.header.xid != c {
        return Err("C's UPSERT did not follow the policy events".into());
    }
    let surface = upsert.header.object_id;
    let frame = world.event(size_of::<XsvEventV2>())?;
    if frame.header.tag != TAG_FRAME || frame.header.xid != c || frame.header.object_id != surface {
        return Err("C's same-generation FRAME did not follow its UPSERT".into());
    }
    world.settle(&frame)?;
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the mixed batch delivered an unexpected extra event".into());
    }
    if wr_resolve(&world, first, 1, first.width, first.height) != OK {
        return Err("the identical decision did not commit after the batch drained".into());
    }
    world.pump();
    let mut upsert_a = false;
    for _ in 0..8 {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code != OK {
            break;
        }
        match event.header.tag {
            TAG_UPSERT if event.header.xid == a => upsert_a = true,
            TAG_FRAME => world.settle(&event)?,
            _ => {}
        }
    }
    if !upsert_a {
        return Err("the retried decision produced no UPSERT(A)".into());
    }
    if wr_map_state(&mut observer, &mut world, a)? != 2 {
        return Err("the accepted A decision did not map A".into());
    }
    Ok(())
}

/// Cross-batch: P from the first batch blocks a configure request and its
/// query; the three policy events drain first, then one readiness dispatch
/// emits exactly the configure request and the query reply.
pub fn window_request__cross_batch_work_waits_for_p() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 3);
    let mut first = App::adopt(&mut world);
    let mut second = App::adopt(&mut world);
    let c = first.xid(0x10);
    let b = first.xid(0x11);
    let a = first.xid(0x12);
    wr_create_top(&mut first, &mut world, c, None, false)?;
    wr_create_top(&mut first, &mut world, b, None, false)?;
    wr_create_top(&mut first, &mut world, a, None, false)?;
    let children = first.query_tree(&mut world)?;
    let topdown: Vec<u32> = children.iter().rev().copied().collect();
    if topdown != vec![a, b, c] {
        return Err(format!("top-down children {topdown:?}, expected A, B, C"));
    }
    first
        .stream
        .write_all(&core_wire::map_subwindows(Order::Le, first.root))
        .map_err(|e| format!("write batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    let mut blocked = wr_configure_geometry(Order::Le, a, 0, 0, 12, 12);
    blocked.extend_from_slice(&core_wire::get_input_focus(Order::Le));
    second
        .stream
        .write_all(&blocked)
        .map_err(|e| format!("write cross-batch request: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    second.expect_silent()?;
    for want in [a, b, c] {
        let request = wr_window_request(&world)?;
        if request.xid != want || request.request_kind != 1 {
            return Err(format!(
                "cross-batch drain delivered kind {} xid {:#x}, expected map {want:#x}",
                request.request_kind, request.xid
            ));
        }
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the first batch did not stop at AGAIN".into());
    }
    if !world.poll_readable() {
        return Err("draining the first batch did not restore readiness".into());
    }
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "ready dispatch");
    let configure = wr_window_request(&world)?;
    if configure.xid != a || configure.request_kind != 2 {
        return Err(format!(
            "cross-batch delivered kind {} xid {:#x}, expected configure A",
            configure.request_kind, configure.xid
        ));
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the cross-batch configure was not the only policy event".into());
    }
    world.pump();
    let reply = read_reply(&mut second.stream)?;
    if reply[0] != 1 {
        return Err(format!("cross-batch GetInputFocus reply type {}", reply[0]));
    }
    Ok(())
}

fn wr_expect_again_settling(world: &mut World) -> Result<(), String> {
    loop {
        let (code, event) = world.next(size_of::<XsvEventV2>());
        if code == AGAIN {
            return Ok(());
        }
        if code != OK {
            return Err(format!("unexpected read status {code} before AGAIN"));
        }
        if event.header.tag == TAG_FRAME {
            world.settle(&event)?;
            continue;
        }
        return Err(format!(
            "unexpected extra event tag {} xid {:#x}",
            event.header.tag, event.header.xid
        ));
    }
}

/// A disconnect cancels only the unqueued P remainder while A's queued
/// request stays deliverable and stale; C's UPSERT and the auxiliary InputOnly
/// child's cleanup do not wait for lifecycle room.  Stop and fatal drop all
/// remainders.
pub fn window_request__disconnect_cancels_p_and_termination_drops_remainders() -> Result<(), String>
{
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 4);
    let _xwm = world.adopt_xwm();
    let mut online = App::adopt(&mut world);
    let mut initiator = App::adopt(&mut world);
    let b = online.xid(0x10);
    let a = online.xid(0x11);
    let c = online.xid(0x12);
    let aux = initiator.xid(0x10);
    wr_create_top(&mut online, &mut world, b, None, false)?;
    wr_create_top(&mut online, &mut world, a, None, false)?;
    wr_create_top(&mut online, &mut world, c, Some(true), false)?;
    wr_create(&mut initiator, &mut world, aux, a, None, true)?;
    initiator
        .stream
        .write_all(&core_wire::map_subwindows(Order::Le, initiator.root))
        .map_err(|e| format!("write mixed batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    if wr_map_state(&mut online, &mut world, c)? != 2 {
        return Err("C was not mapped by the mixed batch".into());
    }
    if wr_map_state(&mut online, &mut world, a)? != 0
        || wr_map_state(&mut online, &mut world, b)? != 0
    {
        return Err("the mixed batch mapped A or B".into());
    }
    initiator
        .stream
        .shutdown(Shutdown::Both)
        .map_err(|e| format!("close initiator: {e}"))?;
    assert_eq!(
        xsv_dispatch(world.instance, 4096),
        OK,
        "disconnect dispatch"
    );
    let aux_reply = online.reply(&mut world, &query_tree(Order::Le, a))?;
    if !parse_query_tree(Order::Le, &aux_reply).2.is_empty() {
        return Err("the auxiliary InputOnly child was not cleaned on disconnect".into());
    }
    let first = world.event(size_of::<XsvEventV2>())?;
    let a_request = match first.header.tag {
        TAG_WINDOW_REQUEST => unsafe { first.payload.window_request },
        other => {
            return Err(format!(
                "disconnect opened with tag {other}, expected policy A"
            ))
        }
    };
    if a_request.xid != a || a_request.request_kind != 1 {
        return Err(format!(
            "disconnect delivered kind {} xid {:#x}, expected map A",
            a_request.request_kind, a_request.xid
        ));
    }
    let second = world.event(size_of::<XsvEventV2>())?;
    if second.header.tag != TAG_UPSERT || second.header.xid != c {
        return Err(format!(
            "disconnect delivered tag {} xid {:#x}, expected UPSERT(C)",
            second.header.tag, second.header.xid
        ));
    }
    wr_expect_again_settling(&mut world)?;
    if wr_resolve(&world, a_request, 1, a_request.width, a_request.height) != STALE
        || wr_resolve(&world, a_request, 1, a_request.width, a_request.height) != STALE
    {
        return Err("a cancelled request did not answer STALE on both attempts".into());
    }
    if wr_map_state(&mut online, &mut world, a)? != 0 {
        return Err("resolving a cancelled request mapped A".into());
    }
    if wr_map_state(&mut online, &mut world, c)? != 2 {
        return Err("C lost its mapping after the initiator disconnected".into());
    }
    let _ = wr_drain_all(&mut world)?;
    online.pump_send(&mut world, &core_wire::map_window(Order::Le, a));
    let fresh = wr_window_request(&world)?;
    if fresh.xid != a || fresh.request_kind != 1 {
        return Err("a fresh map of A did not produce its policy request".into());
    }
    if wr_resolve(&world, fresh, 1, fresh.width, fresh.height) != OK {
        return Err("a fresh map of A was rejected after the old cancellation".into());
    }
    world.pump();
    let _ = wr_drain_all(&mut world)?;
    if wr_map_state(&mut online, &mut world, a)? != 2 {
        return Err("the fresh map of A did not commit".into());
    }
    drop(online);
    drop(initiator);
    drop(world);

    for fatal in [false, true] {
        let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 4);
        let _xwm = world.adopt_xwm();
        let mut online = App::adopt(&mut world);
        let mut initiator = App::adopt(&mut world);
        let b = online.xid(0x10);
        let a = online.xid(0x11);
        let c = online.xid(0x12);
        wr_create_top(&mut online, &mut world, b, None, false)?;
        wr_create_top(&mut online, &mut world, a, None, false)?;
        wr_create_top(&mut online, &mut world, c, Some(true), false)?;
        initiator
            .stream
            .write_all(&core_wire::map_subwindows(Order::Le, initiator.root))
            .map_err(|e| format!("write termination batch: {e}"))?;
        assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
        if fatal {
            let poll_fd = xsv_poll_fd(world.instance);
            if poll_fd < 0 {
                return Err("the instance publishes no readiness descriptor".into());
            }
            let owned = unsafe { open_quiet(c"/dev/null".as_ptr(), O_RDONLY) };
            if owned < 0 || unsafe { dup2(owned, poll_fd) } < 0 {
                return Err("the carrier could not replace the readiness descriptor".into());
            }
            unsafe { close(owned) };
            if xsv_dispatch(world.instance, 16) != FATAL {
                return Err("a failed readiness descriptor must dispatch as FATAL".into());
            }
        } else if world.stop() != OK {
            return Err("stop failed with a mixed backlog".into());
        }
        for _ in 0..4 {
            let (code, event) = world.next(size_of::<XsvEventV2>());
            if code != AGAIN {
                return Err(format!(
                    "a terminated instance answered read with {code} (tag {})",
                    event.header.tag
                ));
            }
        }
    }
    Ok(())
}

/// A paused initiator that closes before its full request commits leaves no
/// policy events; its auxiliary InputOnly child is cleaned on readiness and
/// the original F frame remains the only delivered event.
pub fn window_request__precommit_disconnect_generates_no_policy_events() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 4);
    let _xwm = world.adopt_xwm();
    let mut online = App::adopt(&mut world);
    let mut initiator = App::adopt(&mut world);
    let b = online.xid(0x10);
    let a = online.xid(0x11);
    let f = online.xid(0x12);
    let aux = initiator.xid(0x10);
    wr_create_top(&mut online, &mut world, b, None, false)?;
    wr_create_top(&mut online, &mut world, a, None, false)?;
    wr_create_top(&mut online, &mut world, f, None, false)?;
    wr_map_managed(&mut online, &mut world, f)?;
    wr_queue_frame(&mut online, &mut world, f)?;
    wr_create(&mut initiator, &mut world, aux, a, None, true)?;
    initiator
        .stream
        .write_all(&core_wire::map_subwindows(Order::Le, initiator.root))
        .map_err(|e| format!("write uncommitted batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    initiator.expect_silent()?;
    if wr_map_state(&mut online, &mut world, a)? != 0
        || wr_map_state(&mut online, &mut world, b)? != 0
    {
        return Err("the paused pre-commit batch mapped A or B".into());
    }
    // Keep one unread request behind the paused MapSubwindows, so EOF arrives
    // with unread kernel bytes and cannot be missed by a peek-only probe.
    initiator
        .stream
        .write_all(&[43, 0, 1, 0])
        .map_err(|e| format!("write unread request: {e}"))?;
    initiator
        .stream
        .shutdown(Shutdown::Both)
        .map_err(|e| format!("close paused initiator: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "EOF dispatch");
    let aux_reply = online.reply(&mut world, &query_tree(Order::Le, a))?;
    if !parse_query_tree(Order::Le, &aux_reply).2.is_empty() {
        return Err("the auxiliary child survived the pre-commit disconnect".into());
    }
    let frame = world.event(size_of::<XsvEventV2>())?;
    if frame.header.tag != TAG_FRAME || frame.header.xid != f {
        return Err(format!(
            "the original frame was not delivered after EOF: tag {} xid {:#x}",
            frame.header.tag, frame.header.xid
        ));
    }
    world.settle(&frame)?;
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the uncommitted request generated a policy event after EOF".into());
    }
    if wr_map_state(&mut online, &mut world, a)? != 0
        || wr_map_state(&mut online, &mut world, b)? != 0
    {
        return Err("the disconnected batch mapped A or B".into());
    }
    Ok(())
}

/// A target destroyed after the batch commits keeps its committed `Q`/`P`
/// record in the original order; settlement invalidates, delivery does not.
pub fn window_request__post_commit_destroy_keeps_p_delivery() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 2);
    let _xwm = world.adopt_xwm();
    let mut app = App::adopt(&mut world);
    let mut destroyer = App::adopt(&mut world);
    let b = destroyer.xid(0x10);
    let a = app.xid(0x11);
    wr_create_top(&mut destroyer, &mut world, b, None, false)?;
    wr_create_top(&mut app, &mut world, a, None, false)?;
    let children = app.query_tree(&mut world)?;
    let expected: Vec<u32> = children
        .iter()
        .rev()
        .copied()
        .filter(|xid| *xid == a || *xid == b)
        .collect();
    if expected != vec![a, b] {
        return Err("QueryTree order does not list A above B".into());
    }
    app.stream
        .write_all(&core_wire::map_subwindows(Order::Le, app.root))
        .map_err(|e| format!("write batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    if world.next(H).0 != LIMIT {
        return Err("the post-commit batch did not fill Q=1 with P=1".into());
    }
    destroyer.request(&mut world, &core_wire::destroy_window(Order::Le, b))?;
    let first = wr_window_request(&world)?;
    if first.xid != a || first.request_kind != 1 {
        return Err(format!(
            "first record became kind {} xid {:#x}, expected map A",
            first.request_kind, first.xid
        ));
    }
    let second = wr_window_request(&world)?;
    if second.xid != b || second.request_kind != 1 {
        return Err(format!(
            "destroyed target record became kind {} xid {:#x}, expected map B",
            second.request_kind, second.xid
        ));
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the post-commit destroy delivered an unexpected extra record".into());
    }
    if wr_resolve(&world, second, 1, second.width, second.height) != STALE
        || wr_resolve(&world, second, 1, second.width, second.height) != STALE
    {
        return Err("the delivered destroyed-target record did not answer STALE twice".into());
    }
    if wr_map_state(&mut app, &mut world, a)? != 0 {
        return Err("the first policy event mapped A before the host decision".into());
    }
    Ok(())
}
/// A destroyed target after commit keeps its committed record; a later
/// initiator disconnect cancels only the unqueued P remainder.
pub fn window_request__post_commit_destroy_then_disconnect_keeps_q() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 2);
    let _xwm = world.adopt_xwm();
    let mut app = App::adopt(&mut world);
    let mut destroyer = App::adopt(&mut world);
    let b = destroyer.xid(0x10);
    let a = app.xid(0x11);
    wr_create_top(&mut destroyer, &mut world, b, None, false)?;
    wr_create_top(&mut app, &mut world, a, None, false)?;
    let children = app.query_tree(&mut world)?;
    let expected: Vec<u32> = children
        .iter()
        .rev()
        .copied()
        .filter(|xid| *xid == a || *xid == b)
        .collect();
    if expected != vec![a, b] {
        return Err("QueryTree order does not list A above B".into());
    }
    app.stream
        .write_all(&core_wire::map_subwindows(Order::Le, app.root))
        .map_err(|e| format!("write batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    if world.next(H).0 != LIMIT {
        return Err("the post-commit batch did not fill Q=1 with P=1".into());
    }
    destroyer.request(&mut world, &core_wire::destroy_window(Order::Le, b))?;
    drop(app);
    assert_eq!(
        xsv_dispatch(world.instance, 4096),
        OK,
        "disconnect dispatch"
    );
    let queued = wr_window_request(&world)?;
    if queued.xid != a || queued.request_kind != 1 {
        return Err(format!(
            "the queued record became kind {} xid {:#x}, expected map A",
            queued.request_kind, queued.xid
        ));
    }
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the initiator disconnect left the P record deliverable".into());
    }
    if wr_resolve(&world, queued, 1, queued.width, queued.height) != STALE {
        return Err("the delivered queued record did not answer STALE".into());
    }
    Ok(())
}

/// A paused batch whose peer half-closes its write direction is cancelled on
/// readiness rather than committed after the queue slot is freed.
pub fn window_request__write_half_close_pauses_commit() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 4);
    let _xwm = world.adopt_xwm();
    let mut online = App::adopt(&mut world);
    let mut initiator = App::adopt(&mut world);
    let b = online.xid(0x10);
    let a = online.xid(0x11);
    let f = online.xid(0x12);
    let aux = initiator.xid(0x10);
    wr_create_top(&mut online, &mut world, b, None, false)?;
    wr_create_top(&mut online, &mut world, a, None, false)?;
    wr_create_top(&mut online, &mut world, f, None, false)?;
    wr_map_managed(&mut online, &mut world, f)?;
    wr_queue_frame(&mut online, &mut world, f)?;
    wr_create(&mut initiator, &mut world, aux, a, None, true)?;
    initiator
        .stream
        .write_all(&core_wire::map_subwindows(Order::Le, initiator.root))
        .map_err(|e| format!("write paused batch: {e}"))?;
    assert_eq!(xsv_dispatch(world.instance, 4096), OK, "dispatch");
    initiator.expect_silent()?;
    if !world.poll_readable() {
        return Err("the full queue left the descriptor unreadable before half-close".into());
    }
    initiator
        .stream
        .shutdown(Shutdown::Write)
        .map_err(|e| format!("shutdown initiator write half: {e}"))?;
    // Drain the queued frame first so the readiness check below cannot be
    // explained by that original event.
    let frame = world.event(size_of::<XsvEventV2>())?;
    if frame.header.tag != TAG_FRAME || frame.header.xid != f {
        return Err(format!(
            "the original frame was not at the queue head: tag {} xid {:#x}",
            frame.header.tag, frame.header.xid
        ));
    }
    world.settle(&frame)?;
    if !world.poll_readable() {
        return Err("half-close did not keep readiness after the queued frame drained".into());
    }
    assert_eq!(
        xsv_dispatch(world.instance, 4096),
        OK,
        "one ready dispatch after half-close"
    );
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("the half-closed request generated a policy event after dequeue".into());
    }
    let aux_reply = online.reply(&mut world, &query_tree(Order::Le, a))?;
    if !parse_query_tree(Order::Le, &aux_reply).2.is_empty() {
        return Err("the half-closed initiator auxiliary child survived cleanup".into());
    }
    if wr_map_state(&mut online, &mut world, a)? != 0
        || wr_map_state(&mut online, &mut world, b)? != 0
    {
        return Err("the half-closed batch mapped A or B".into());
    }
    Ok(())
}

/// A stale decision answers STALE before the full queue's capacity gate and
/// leaves a same-XID replacement and the queued frame untouched.
pub fn window_request__stale_resolve_precedes_capacity() -> Result<(), String> {
    let mut world = World::create(PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH, 1, 6);
    let _xwm = world.adopt_xwm();
    let mut app = App::adopt(&mut world);
    let a = app.xid(0x10);
    let f = app.xid(0x11);
    let c = app.xid(0x12);
    wr_create_top(&mut app, &mut world, a, None, false)?;
    wr_create_top(&mut app, &mut world, f, None, false)?;
    app.pump_send(&mut world, &core_wire::map_window(Order::Le, a));
    let request_a = wr_window_request(&world)?;
    if request_a.xid != a || request_a.request_kind != 1 {
        return Err(format!(
            "A map request became kind {} xid {:#x}",
            request_a.request_kind, request_a.xid
        ));
    }
    wr_map_managed(&mut app, &mut world, f)?;
    wr_queue_frame(&mut app, &mut world, f)?;
    app.request(&mut world, &core_wire::destroy_window(Order::Le, a))?;
    wr_create_top(&mut app, &mut world, a, None, false)?;
    if wr_resolve(&world, request_a, 1, request_a.width, request_a.height) != STALE
        || wr_resolve(&world, request_a, 1, request_a.width, request_a.height) != STALE
    {
        return Err("stale resolution under a full queue did not answer STALE twice".into());
    }
    if wr_map_state(&mut app, &mut world, a)? != 0 {
        return Err("the replacement window was mapped by stale resolution".into());
    }
    let children = app.query_tree(&mut world)?;
    if !children.contains(&a) || !children.contains(&f) {
        return Err(format!("stale resolution changed QueryTree: {children:?}"));
    }
    let frame = world.event(size_of::<XsvEventV2>())?;
    if frame.header.tag != TAG_FRAME || frame.header.xid != f {
        return Err(format!(
            "the stale decision did not preserve the queued frame: tag {} xid {:#x}",
            frame.header.tag, frame.header.xid
        ));
    }
    world.settle(&frame)?;
    if world.next(size_of::<XsvEventV2>()).0 != AGAIN {
        return Err("stale resolution added an extra event".into());
    }
    wr_create_top(&mut app, &mut world, c, None, false)?;
    app.pump_send(&mut world, &core_wire::map_window(Order::Le, c));
    let request_c = wr_window_request(&world)?;
    if wr_resolve(&world, request_c, 1, request_c.width, request_c.height) != OK {
        return Err("the fresh map of C was rejected".into());
    }
    if wr_resolve(&world, request_c, 1, request_c.width, request_c.height) != NOT_FOUND {
        return Err("a normally settled request did not answer NOT_FOUND".into());
    }
    Ok(())
}
