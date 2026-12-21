//! X04 software frames on the public ABI major 2 stream (`TC-X04 software
//! frames`).
//!
//! Every carrier drives the exported C ABI (`xsv_create_v2`,
//! `xsv_adopt_client_v2`, `xsv_dispatch`, `xsv_next_event_v2`,
//! `xsv_buffer_done_v2`, `xsv_resolve_window_v2`, `xsv_destroy`) against an
//! authenticated X11 client on the adopted endpoint.  A frame is never read
//! through an internal server API, so a missing `FRAME=9`, a wrong capacity
//! boundary, a mis-decoded format or an unsettled lease fails the carrier that
//! names it.

use std::io::{Read, Write};
use std::mem::{offset_of, size_of};
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use xserver::{
    xsv_adopt_client_v2, xsv_buffer_done_v2, xsv_create_v2, xsv_destroy, xsv_dispatch,
    xsv_next_event, xsv_next_event_v2, xsv_resolve_window_v2, xsv_stop, XsvCreateConfigV2,
    XsvEventV2, XsvInstance, XsvWindowResultV2,
};

use xserver_core::{PROFILE_CORE_MODERN, PROFILE_RENDER_ARGB, PROFILE_XWM_ICCCM_EWMH};

use crate::core_wire;
use crate::session::COOKIE;
use crate::wirebytes::{Order, Raw};

const ROLE_APPLICATION: u32 = 1;
const ROLE_XWM: u32 = 2;

/// `H = offsetof(xsv_event_v2, payload)`, the fixed prefix (ABI v2 event
/// capacity).
const H: usize = offset_of!(XsvEventV2, payload);
/// `M = H + sizeof(xsv_frame_descriptor_v2)`, the `FRAME` capacity boundary.
const M: usize = H + size_of::<xserver::XsvFrameDescriptorV2>();
/// One whole `xsv_event_v2` plus the caller's tail sentinel.
const RECORD_BYTES: usize = size_of::<XsvEventV2>();

/// Caller storage for one event record.  The ABI writes the record through a
/// pointer that must carry its alignment, so the carrier never hands out a
/// byte buffer with alignment 1.
#[repr(C, align(8))]
struct AlignedRecord([u8; RECORD_BYTES + 32]);

const TAG_WINDOW_REQUEST: u32 = 1;
const TAG_UPSERT: u32 = 5;
const TAG_HIDE: u32 = 6;
const TAG_DESTROY: u32 = 7;
const TAG_BUFFER: u32 = 8;
const TAG_FRAME: u32 = 9;

const V2_OK: u32 = 0;
const V2_AGAIN: u32 = 1;
const V2_LIMIT: u32 = 2;
const V2_INVALID: u32 = 3;
const V2_STALE: u32 = 4;
const V2_NOT_FOUND: u32 = 5;
const V1_INVALID: u32 = 3;
const V2_BUSY: u32 = 4;
const V2_FATAL: u32 = 7;

const ARGB_VISUAL: u32 = 0x0000_0022;
const ROOT_VISUAL: u32 = 0x0000_0021;
const ERROR_ALLOC: u8 = 11;

/// One delivered `FRAME`, decoded from the public record.
#[derive(Debug)]
struct Frame {
    instance_generation: u64,
    surface: u64,
    xid: u32,
    window_generation: u64,
    frame_sequence: u64,
    fd_count: u32,
    format: u32,
    width: u32,
    height: u32,
    stride: u32,
    byte_len: u64,
    pixels: Vec<u8>,
    damage: Vec<(u32, u32, u32, u32)>,
}

/// One `SURFACE_UPSERT` record, in delivery order.
#[derive(Clone, Debug)]
struct Upsert {
    sequence: u64,
    surface: u64,
    xid: u32,
    window_generation: u64,
    instance_generation: u64,
    fd_count: u32,
}

/// An ABI major 2 instance and the application end of its adopted stream.
struct Host {
    instance: *mut XsvInstance,
    stream: UnixStream,
    base: u32,
    root: u32,
    /// Next free XID index for helper resources.
    next_index: u32,
    /// The XWM role endpoint, kept open for the carrier's lifetime.
    xwm: Option<UnixStream>,
    /// Set once `xsv_destroy` freed the instance, so `Drop` never touches it.
    destroyed: bool,
}

impl Host {
    /// Create an instance with an authenticated application endpoint.
    fn create(
        profiles: u64,
        root: (u32, u32),
        max_bytes: u32,
        max_pending_events: u32,
        max_buffer_bytes: u64,
    ) -> Host {
        let mut config: XsvCreateConfigV2 = unsafe { std::mem::zeroed() };
        config.size = size_of::<XsvCreateConfigV2>() as u32;
        config.abi_version = 2;
        config.root_width = root.0;
        config.root_height = root.1;
        config.max_clients = 4;
        config.max_windows = 64;
        config.max_pixmaps = 64;
        config.max_bytes = max_bytes;
        config.max_pending_events = max_pending_events;
        config.max_fds = 16;
        config.max_xwm_resources = 64;
        config.cookie_len = COOKIE.len() as u32;
        config.enabled_profiles = profiles;
        config.max_buffer_bytes = max_buffer_bytes;
        config.cookie = COOKIE.as_ptr();
        let mut out: *mut XsvInstance = std::ptr::null_mut();
        assert_eq!(xsv_create_v2(&config, &mut out), V2_OK, "create instance");
        let (server_end, client_end) = UnixStream::pair().expect("socketpair");
        client_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        assert_eq!(
            xsv_adopt_client_v2(out, server_end.into_raw_fd(), ROLE_APPLICATION),
            V2_OK,
            "adopt application"
        );
        let mut host = Host {
            instance: out,
            stream: client_end,
            base: 0,
            root: 0,
            next_index: 32,
            xwm: None,
            destroyed: false,
        };
        host.open();
        host
    }

    /// Adopt the unique XWM role connection, which completes Setup with empty
    /// auth material and commits policy decisions directly.
    fn adopt_xwm(&mut self) -> Result<(), String> {
        let (server_end, mut client_end) = UnixStream::pair().map_err(|e| e.to_string())?;
        client_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        assert_eq!(
            xsv_adopt_client_v2(self.instance, server_end.into_raw_fd(), ROLE_XWM),
            V2_OK,
            "adopt the XWM role"
        );
        client_end
            .write_all(&empty_auth_setup())
            .map_err(|e| e.to_string())?;
        self.pump();
        let reply = read_setup(&mut client_end)?;
        if reply[0] != 1 {
            return Err("the XWM setup failed".into());
        }
        self.xwm = Some(client_end);
        Ok(())
    }

    fn open(&mut self) {
        self.stream
            .write_all(&crate::session::setup_request(Order::Le, COOKIE))
            .expect("write setup");
        self.pump();
        let reply = read_setup(&mut self.stream).expect("setup reply");
        assert_eq!(reply[0], 1, "setup succeeds");
        let order = Order::Le;
        let vendor_len = order.u16(&reply[24..26]) as usize;
        let formats_len = reply[29] as usize;
        let screens = 40 + vendor_len.div_ceil(4) * 4 + formats_len * 8;
        assert!(reply.len() >= screens + 40, "short setup reply");
        self.base = order.u32(&reply[12..16]);
        self.root = order.u32(&reply[screens..screens + 4]);
    }

    fn xid(&self, index: u32) -> u32 {
        self.base | index
    }

    /// Allocate a fresh XID for a helper resource.
    fn fresh_xid(&mut self) -> u32 {
        self.next_index += 1;
        self.base | self.next_index
    }

    /// Drive the owner loop the way the host calls `xsv_dispatch`.
    fn pump(&mut self) {
        for _ in 0..8 {
            assert_eq!(xsv_dispatch(self.instance, 4096), V2_OK, "dispatch");
        }
    }

    /// Send one request without waiting for a reply.  A host that is at the
    /// event bound must drain before the library can process more state, so a
    /// carrier with a single queue slot posts and reads instead of syncing.
    fn post(&mut self, bytes: &[u8]) {
        self.send(bytes);
        self.pump();
    }

    fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).expect("write request");
    }

    /// Send one request and drive the loop; a pending X error is reported.
    fn request(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.send(bytes);
        self.sync()
    }

    /// Drive the loop and flush any pending error through a `GetGeometry`
    /// roundtrip on the root.
    fn sync(&mut self) -> Result<(), String> {
        self.pump();
        let order = Order::Le;
        self.send(&core_wire::get_geometry(order, self.root));
        self.pump();
        let packet = read_packet(&mut self.stream)?;
        if packet[0] == 0 {
            return Err(format!("request rejected with X error code {}", packet[1]));
        }
        Ok(())
    }

    /// Send one reply-producing request and return its reply.
    fn reply(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.send(bytes);
        self.pump();
        read_reply(&mut self.stream).expect("reply")
    }

    /// Read one v2 event with a caller-chosen capacity.
    fn next(&mut self, capacity: usize) -> (u32, XsvEventV2) {
        let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
        event.header.size = capacity as u32;
        event.header.abi_version = 2;
        let code = xsv_next_event_v2(self.instance, &mut event);
        (code, event)
    }

    fn next_record(&mut self) -> XsvEventV2 {
        let (code, event) = self.next(size_of::<XsvEventV2>());
        assert_eq!(code, V2_OK, "unexpected event status {code}");
        event
    }

    fn buffer_done(&mut self, token: u64, outcome: u32, fd: i32) -> u32 {
        xsv_buffer_done_v2(self.instance, token, outcome, fd)
    }

    fn stop(&mut self) -> u32 {
        xsv_stop(self.instance)
    }

    fn destroy(&mut self) -> u32 {
        let code = xsv_destroy(self.instance);
        if code == V2_OK {
            self.destroyed = true;
        }
        code
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if self.destroyed {
            return;
        }
        let _ = self.stop();
        let _ = self.destroy();
    }
}

fn frame_of(event: &XsvEventV2) -> Frame {
    let raw = unsafe { event.payload.frame };
    let damage = unsafe {
        std::slice::from_raw_parts(raw.damage, raw.damage_count as usize)
            .iter()
            .map(|rect| (rect.x, rect.y, rect.width, rect.height))
            .collect()
    };
    let pixels = unsafe { std::slice::from_raw_parts(raw.pixels, raw.byte_len as usize) }.to_vec();
    Frame {
        instance_generation: event.header.instance_generation,
        surface: event.header.object_id,
        xid: event.header.xid,
        window_generation: event.header.object_generation,
        frame_sequence: event.header.frame_sequence,
        fd_count: event.header.fd_count,
        format: raw.format,
        width: raw.width,
        height: raw.height,
        stride: raw.stride_bytes,
        byte_len: raw.byte_len,
        pixels,
        damage,
    }
}

fn upsert_of(event: &XsvEventV2) -> Upsert {
    Upsert {
        sequence: event.header.sequence,
        surface: event.header.object_id,
        xid: event.header.xid,
        window_generation: event.header.object_generation,
        instance_generation: event.header.instance_generation,
        fd_count: event.header.fd_count,
    }
}

/// Advance to the next event with `tag`, settling any frame passed on the way
/// so the credit bound is not exhausted by the walk.
fn skip_until(host: &mut Host, tag: u32) -> Result<XsvEventV2, String> {
    loop {
        let (code, event) = host.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            return Err(format!("the stream drained before tag {tag}"));
        }
        if event.header.tag == tag {
            return Ok(event);
        }
        if event.header.tag == TAG_FRAME {
            let token = unsafe { event.payload.frame.token };
            let _ = host.buffer_done(token, 1, -1);
        }
    }
}

/// One step of the stream, in delivery order.
enum Step {
    Upsert(Upsert),
    Frame(Frame),
}

/// Drain the stream in order, settling every frame it reads.
fn drain_ordered(host: &mut Host) -> Vec<Step> {
    let mut steps = Vec::new();
    loop {
        let (code, event) = host.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            break;
        }
        match event.header.tag {
            TAG_FRAME => {
                let frame = frame_of(&event);
                let token = unsafe { event.payload.frame.token };
                assert_eq!(host.buffer_done(token, 1, -1), V2_OK, "frame settles");
                steps.push(Step::Frame(frame));
            }
            TAG_UPSERT => steps.push(Step::Upsert(upsert_of(&event))),
            TAG_BUFFER => panic!("the software path delivered a BUFFER event"),
            _ => {}
        }
    }
    steps
}

/// Drain the stream, settling every frame it reads.
fn drain_settled(host: &mut Host) -> (Vec<Frame>, Vec<Upsert>) {
    let mut frames = Vec::new();
    let mut upserts = Vec::new();
    loop {
        let (code, event) = host.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            break;
        }
        match event.header.tag {
            TAG_FRAME => {
                let frame = frame_of(&event);
                let token = unsafe { event.payload.frame.token };
                assert_eq!(host.buffer_done(token, 1, -1), V2_OK, "frame settles");
                frames.push(frame);
            }
            TAG_UPSERT => upserts.push(upsert_of(&event)),
            TAG_BUFFER => panic!("the software path delivered a BUFFER event"),
            _ => {}
        }
    }
    (frames, upserts)
}

/// A Setup request with empty auth name and data, the XWM role's handshake.
fn empty_auth_setup() -> Vec<u8> {
    Raw::new()
        .u8(b'l')
        .u8(0)
        .u16(Order::Le, 11)
        .u16(Order::Le, 0)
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

/// Read the next reply, skipping events the server sent on the way.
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

fn create_window_with_visual(
    order: Order,
    wid: u32,
    parent: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    depth: u8,
    visual: u32,
    colormap: Option<u32>,
    background: u32,
) -> Vec<u8> {
    // Values follow the mask bit order: `CWBackPixel` then `CWColormap`.
    let (mask, values) = match colormap {
        Some(cmap) => ((1u32 << 1) | (1u32 << 13), vec![background, cmap]),
        None => (1u32 << 1, vec![background]),
    };
    // `depth` is the request's data byte, not a body field (X11 CreateWindow).
    let mut raw = Raw::new()
        .u8(1)
        .u8(depth)
        .u16(order, 8 + values.len() as u16)
        .u32(order, wid)
        .u32(order, parent)
        .i16(order, x)
        .i16(order, y)
        .u16(order, width)
        .u16(order, height)
        .u16(order, 0)
        .u16(order, 1)
        .u32(order, visual)
        .u32(order, mask);
    for value in values {
        raw = raw.u32(order, value);
    }
    raw.done()
}

fn configure_window_size(order: Order, window: u32, width: u16, height: u16) -> Vec<u8> {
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

fn pixel(frame: &Frame, x: u32, y: u32) -> [u8; 4] {
    let offset = y as usize * frame.stride as usize + x as usize * 4;
    let start = &frame.pixels[offset..offset + 4];
    [start[0], start[1], start[2], start[3]]
}

/// Create a depth-32 window bound to a depth-32 colormap.
fn create_argb_window(host: &mut Host, wid: u32, width: u16, height: u16) -> Result<(), String> {
    let order = Order::Le;
    let cmap = host.xid(1);
    host.request(&core_wire::create_colormap(
        order,
        0,
        cmap,
        host.root,
        ARGB_VISUAL,
    ))?;
    let bytes = create_window_with_visual(
        order,
        wid,
        host.root,
        0,
        0,
        width,
        height,
        32,
        ARGB_VISUAL,
        Some(cmap),
        0,
    );
    host.request(&bytes)
}

fn create_opaque_window(host: &mut Host, wid: u32, width: u16, height: u16) -> Result<(), String> {
    let order = Order::Le;
    let bytes = create_window_with_visual(
        order,
        wid,
        host.root,
        0,
        0,
        width,
        height,
        24,
        ROOT_VISUAL,
        None,
        0x0011_2233,
    );
    host.request(&bytes)
}

/// `PutImage` a solid patch into a mapped window.
fn paint_patch(
    host: &mut Host,
    window: u32,
    dst: (i16, i16),
    width: u16,
    height: u16,
    color: u32,
    depth: u8,
) -> Result<(), String> {
    let order = Order::Le;
    let gc = host.fresh_xid();
    host.request(&core_wire::create_gc(order, gc, window, 0, &[]))?;
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for _ in 0..width as usize * height as usize {
        data.extend_from_slice(&color.to_le_bytes());
    }
    if width as usize * height as usize * 4 + 24 > 4096 * 4 {
        return Err("the patch exceeds the default maximum request length".into());
    }
    host.request(&core_wire::put_image(
        order, 2, window, gc, width, height, dst.0, dst.1, 0, depth, &data,
    ))
}

fn map(host: &mut Host, window: u32) -> Result<(), String> {
    host.request(&core_wire::map_window(Order::Le, window))
}

// ------------------------------------------------------------------ delivery

/// Each mapped top level gets its `SURFACE_UPSERT` before the first `FRAME`,
/// with `fd_count = 0` and a complete subtree snapshot, and the software path
/// never emits `BUFFER`.
pub fn delivery__upsert_precedes_frame_and_covers_the_subtree() -> Result<(), String> {
    let mut host = Host::create(PROFILE_RENDER_ARGB, (200, 160), 16 << 20, 64, 1 << 20);
    let order = Order::Le;

    let argb = host.xid(2);
    create_argb_window(&mut host, argb, 64, 64)?;
    let argb_child = host.xid(3);
    host.request(&create_window_with_visual(
        order,
        argb_child,
        argb,
        4,
        4,
        16,
        16,
        32,
        ARGB_VISUAL,
        None,
        0,
    ))?;
    map(&mut host, argb_child)?;
    paint_patch(&mut host, argb_child, (0, 0), 16, 16, 0x8080_0000, 32)?;

    let opaque = host.xid(4);
    create_opaque_window(&mut host, opaque, 64, 64)?;
    let opaque_child = host.xid(5);
    host.request(&create_window_with_visual(
        order,
        opaque_child,
        opaque,
        4,
        4,
        16,
        16,
        24,
        ROOT_VISUAL,
        None,
        0,
    ))?;
    map(&mut host, opaque_child)?;
    paint_patch(&mut host, opaque_child, (0, 0), 16, 16, 0x0012_3456, 24)?;

    map(&mut host, argb)?;
    map(&mut host, opaque)?;
    host.pump();

    let steps = drain_ordered(&mut host);
    // Each generation announces its surface before its first frame.
    let mut announced = std::collections::BTreeSet::new();
    let mut frames = Vec::new();
    let mut upserts = Vec::new();
    for step in &steps {
        match step {
            Step::Upsert(upsert) => {
                if upsert.fd_count != 0 {
                    return Err("a software SURFACE_UPSERT carried descriptors".into());
                }
                announced.insert(upsert.surface);
                upserts.push(upsert);
            }
            Step::Frame(frame) => {
                if !announced.contains(&frame.surface) {
                    return Err("a frame arrived before its SURFACE_UPSERT".into());
                }
                if frame.frame_sequence != 1 {
                    return Err(format!(
                        "the first frame of a generation must be sequence 1, got {}",
                        frame.frame_sequence
                    ));
                }
                assert_eq!(frame.stride, frame.width * 4, "stride is 4 * width");
                assert_eq!(
                    frame.byte_len,
                    frame.width as u64 * frame.height as u64 * 4,
                    "byte_len is 4 * w * h"
                );
                frames.push(frame);
            }
        }
    }
    if frames.len() < 2 {
        return Err(format!(
            "expected one frame per top level, got {}",
            frames.len()
        ));
    }
    if !upserts.iter().any(|u| u.xid == argb) || !upserts.iter().any(|u| u.xid == opaque) {
        return Err("each top level has no SURFACE_UPSERT".into());
    }
    // Every frame repeats the identity of its generation's UPSERT: the same
    // instance generation, Surface id, XID and window generation, and no
    // descriptor (`fd_count = 0`) on a CPU snapshot.
    for frame in &frames {
        let upsert = upserts
            .iter()
            .find(|upsert| upsert.surface == frame.surface)
            .ok_or("a frame names a Surface that was never announced")?;
        if frame.instance_generation != upsert.instance_generation
            || frame.window_generation != upsert.window_generation
            || frame.xid != upsert.xid
        {
            return Err(format!(
                "frame identity {:?}/{:?}/{:?} disagrees with its UPSERT {:?}/{:?}/{:?}",
                frame.instance_generation,
                frame.xid,
                frame.window_generation,
                upsert.instance_generation,
                upsert.xid,
                upsert.window_generation
            ));
        }
        if frame.fd_count != 0 {
            return Err("a software frame carried descriptors".into());
        }
    }

    let argb_frame = frames
        .iter()
        .find(|frame| frame.format == 2)
        .ok_or("no ARGB surface frame")?;
    let opaque_frame = frames
        .iter()
        .find(|frame| frame.format == 1)
        .ok_or("no depth-24 surface frame")?;
    if pixel(argb_frame, 6, 6) != [0x00, 0x00, 0x80, 0x80] {
        return Err(format!(
            "the ARGB child patch is not half-alpha premultiplied red: {:?}",
            pixel(argb_frame, 6, 6)
        ));
    }
    // B, G, R of the painted pixel; the fourth byte is padding in BGRX.
    if pixel(opaque_frame, 6, 6) != [0x56, 0x34, 0x12, 0x00] {
        return Err(format!(
            "the depth-24 child patch is not the painted colour: {:?}",
            pixel(opaque_frame, 6, 6)
        ));
    }
    // A second snapshot of the same generation keeps counting its sequence
    // instead of restarting at one.
    let sample_sequence = argb_frame.frame_sequence;
    paint_patch(&mut host, argb_child, (0, 0), 16, 16, 0x8040_0000, 32)?;
    host.pump();
    let (later, _) = drain_settled(&mut host);
    let second = later
        .iter()
        .find(|frame| frame.surface == argb_frame.surface)
        .ok_or("a same-generation repaint delivered no frame")?;
    if second.frame_sequence <= sample_sequence {
        return Err(format!(
            "a same-generation frame must increase the sequence: {sample_sequence} then {}",
            second.frame_sequence
        ));
    }
    // The software path produces no GPU descriptor event.
    let (code, _) = host.next(size_of::<XsvEventV2>());
    if code == V2_OK {
        return Err("the software path delivered an unexpected extra event".into());
    }

    // A core-only v2 instance (`enabled_profiles = 0`) delivers the same
    // software FRAME through the same stream (C-X04-FRAME).
    let mut core = Host::create(0, (96, 96), 16 << 20, 64, 1);
    let window = core.xid(2);
    create_opaque_window(&mut core, window, 24, 24)?;
    map(&mut core, window)?;
    core.pump();
    let (steps, _) = core_drain(&mut core);
    let first_frame = steps
        .iter()
        .position(|step| matches!(step, Step::Frame(_)))
        .ok_or("a core-only v2 instance delivered no software frame")?;
    let first_upsert = steps
        .iter()
        .position(|step| matches!(step, Step::Upsert(_)))
        .ok_or("a core-only v2 instance announced no Surface")?;
    if first_upsert > first_frame {
        return Err("a core-only v2 frame arrived before its SURFACE_UPSERT".into());
    }
    match &steps[first_frame] {
        Step::Frame(frame) => {
            if frame.format != 1 || frame.fd_count != 0 {
                return Err(format!(
                    "a core-only frame must be opaque software, got format {} fd_count {}",
                    frame.format, frame.fd_count
                ));
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

/// Drain a host that keeps its frames unsettled so the tags can be inspected.
fn core_drain(host: &mut Host) -> (Vec<Step>, Vec<Upsert>) {
    let mut steps = Vec::new();
    let mut upserts = Vec::new();
    loop {
        let (code, event) = host.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            break;
        }
        match event.header.tag {
            TAG_FRAME => {
                let frame = frame_of(&event);
                let token = unsafe { event.payload.frame.token };
                assert_eq!(host.buffer_done(token, 1, -1), V2_OK, "frame settles");
                steps.push(Step::Frame(frame));
            }
            TAG_UPSERT => {
                upserts.push(upsert_of(&event));
                steps.push(Step::Upsert(upserts.last().expect("upsert").clone()));
            }
            TAG_BUFFER => panic!("the software path delivered a BUFFER event"),
            _ => {}
        }
    }
    (steps, upserts)
}

// -------------------------------------------------------- capacity and lease

/// A v1 read on a v2 instance, a record below `H` and a capacity below `M`
/// leave the queue and the caller record intact and add no lease, so
/// `xsv_destroy` still succeeds; the retry at `M` returns exactly one token.
pub fn capacity__rejected_reads_add_no_lease_and_the_retry_does() -> Result<(), String> {
    for stage in 0..2 {
        let mut host = Host::create(PROFILE_CORE_MODERN, (64, 64), 16 << 20, 64, 1 << 20);
        let window = host.xid(2);
        create_opaque_window(&mut host, window, 24, 24)?;
        map(&mut host, window)?;
        host.pump();
        // Consume the mapping notification, leaving the frame at the head.
        skip_until(&mut host, TAG_UPSERT)?;

        // Every rejected read keeps the caller's whole aligned, known-byte
        // record: the storage is prefilled with 0xA5, not zeros, so a clearing
        // or partial write on the rejection path is visible.
        let mut short = AlignedRecord([0xA5u8; RECORD_BYTES + 32]);
        short.0[0..4].copy_from_slice(&((H - 1) as u32).to_le_bytes());
        short.0[4..8].copy_from_slice(&2u32.to_le_bytes());
        let short_before = short.0;
        let code = xsv_next_event_v2(host.instance, short.0.as_mut_ptr().cast::<XsvEventV2>());
        if code != V2_INVALID {
            return Err(format!("a record below H must be INVALID, got {code}"));
        }
        if short.0 != short_before {
            return Err("a record below H changed the caller record".into());
        }
        let mut capped = AlignedRecord([0xA5u8; RECORD_BYTES + 32]);
        capped.0[0..4].copy_from_slice(&((M - 1) as u32).to_le_bytes());
        capped.0[4..8].copy_from_slice(&2u32.to_le_bytes());
        let capped_before = capped.0;
        let code = xsv_next_event_v2(host.instance, capped.0.as_mut_ptr().cast::<XsvEventV2>());
        if code != V2_LIMIT {
            return Err(format!("a capacity below M must be LIMIT, got {code}"));
        }
        if capped.0 != capped_before {
            return Err("a capacity below M changed the caller record".into());
        }
        let v1 = xsv_next_event(host.instance, std::ptr::null_mut());
        if v1 != V1_INVALID {
            return Err(format!(
                "a v1 read on a v2 instance must be INVALID, got {v1}"
            ));
        }
        // A valid v1 record is rejected the same way: the version gate is what
        // answers, not the shape of the caller's storage.  The carrier hands a
        // naturally aligned record and compares every byte across the call.
        let mut v1_storage = AlignedRecord([0xA5u8; RECORD_BYTES + 32]);
        v1_storage.0[0..4].copy_from_slice(&(size_of::<xserver::XsvEvent>() as u32).to_le_bytes());
        v1_storage.0[4..8].copy_from_slice(&1u32.to_le_bytes());
        let v1_before = v1_storage.0;
        let v1_record = v1_storage.0.as_mut_ptr() as *mut xserver::XsvEvent;
        if xsv_next_event(host.instance, v1_record) != V1_INVALID {
            return Err("a valid v1 record is still INVALID on a v2 instance".into());
        }
        if v1_storage.0 != v1_before {
            return Err("the v1 rejection changed the caller record".into());
        }
        // An unaligned v2 record is rejected before any field is read.  The
        // prefix is written bytewise so the carrier itself never performs an
        // unaligned store, and the bytes are compared across the call.
        let mut storage = vec![0xA5u8; size_of::<XsvEventV2>() + 8];
        let start = 1;
        storage[start..start + 4].copy_from_slice(&(size_of::<XsvEventV2>() as u32).to_le_bytes());
        storage[start + 4..start + 8].copy_from_slice(&2u32.to_le_bytes());
        let unaligned_before = storage.clone();
        let misaligned = unsafe { storage.as_mut_ptr().add(start) as *mut XsvEventV2 };
        if xsv_next_event_v2(host.instance, misaligned) != V2_INVALID {
            return Err("an unaligned record must be INVALID".into());
        }
        if storage != unaligned_before {
            return Err("an unaligned read changed the caller record".into());
        }
        // A non-owner thread is rejected and consumes nothing.
        let instance = host.instance as usize;
        let crossed = std::thread::spawn(move || {
            let instance = instance as *mut XsvInstance;
            let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
            event.header.size = size_of::<XsvEventV2>() as u32;
            event.header.abi_version = 2;
            xsv_next_event_v2(instance, &mut event)
        })
        .join()
        .expect("cross-thread call");
        if crossed != V2_INVALID {
            return Err("a non-owner-thread read must be INVALID".into());
        }

        if stage == 0 {
            // Rejected reads created no lease: stop and destroy succeed.
            assert_eq!(host.stop(), V2_OK, "stop");
            assert_eq!(host.destroy(), V2_OK, "destroy after rejected reads");
            continue;
        }
        let (code, record) = host.next(M);
        if code != V2_OK || record.header.tag != TAG_FRAME {
            return Err(format!(
                "the queued frame was lost to a rejected read: {code}"
            ));
        }
        // The caller's declared capacity survives, and `payload_size` covers
        // the inline descriptor plus the damage array outside the record.
        if record.header.size != M as u32 || record.header.abi_version != 2 {
            return Err("a successful read did not preserve the caller prefix".into());
        }
        let raw = unsafe { record.payload.frame };
        let expected_payload = size_of::<xserver::XsvFrameDescriptorV2>() as u32
            + raw.damage_count * std::mem::size_of::<xserver::XsvDamageRectV2>() as u32;
        if record.header.payload_size != expected_payload {
            return Err(format!(
                "payload_size {} does not count descriptor + damage ({expected_payload})",
                record.header.payload_size
            ));
        }
        if record.header.fd_count != 0 {
            return Err("a software frame reported descriptors".into());
        }
        // The damage array lives outside the record and is readable here.
        let damage = unsafe { std::slice::from_raw_parts(raw.damage, raw.damage_count as usize) };
        if damage.is_empty()
            || damage
                .iter()
                .any(|rect| rect.width == 0 || rect.height == 0)
        {
            return Err("the out-of-record damage array is missing or empty".into());
        }
        let token = unsafe { record.payload.frame.token };
        // The owner thread holds the only ticket.  A wrong-thread settle and a
        // wrong-thread resolve with a full, field-valid record reach the owner
        // gate and return INVALID without consuming the ticket, changing the
        // queue, or closing the caller's descriptor; the owner then rejects
        // invalid parameters and settles the very same ticket with valid ones.
        let (caller_fd, _peer) = UnixStream::pair().expect("socketpair");
        let raw_fd = caller_fd.into_raw_fd();
        let mut resolve_record: XsvWindowResultV2 = unsafe { std::mem::zeroed() };
        resolve_record.size = size_of::<XsvWindowResultV2>() as u32;
        resolve_record.abi_version = 2;
        resolve_record.decision = 0;
        resolve_record.request_id = 1;
        let resolve_before = unsafe {
            std::slice::from_raw_parts(
                (&resolve_record as *const XsvWindowResultV2).cast::<u8>(),
                size_of::<XsvWindowResultV2>(),
            )
        }
        .to_vec();
        let instance = host.instance as usize;
        let crossed = std::thread::spawn(move || {
            let instance = instance as *mut XsvInstance;
            let settle = xsv_buffer_done_v2(instance, token, 1, -1);
            let settle_with_fd = xsv_buffer_done_v2(instance, token, 1, raw_fd);
            let invalid_outcome = xsv_buffer_done_v2(instance, token, 9, -1);
            let resolve = xsv_resolve_window_v2(instance, &resolve_record);
            let after = unsafe {
                std::slice::from_raw_parts(
                    (&resolve_record as *const XsvWindowResultV2).cast::<u8>(),
                    size_of::<XsvWindowResultV2>(),
                )
            }
            .to_vec();
            (settle, settle_with_fd, invalid_outcome, resolve, after)
        })
        .join()
        .expect("cross-thread calls");
        if crossed.0 != V2_INVALID || crossed.1 != V2_INVALID || crossed.3 != V2_INVALID {
            return Err(format!(
                "non-owner-thread settle/resolve must be INVALID, got {}/{}/{}",
                crossed.0, crossed.1, crossed.3
            ));
        }
        if crossed.4 != resolve_before {
            return Err("a rejected wrong-thread resolve changed the record".into());
        }
        // The full record passes every pre-owner check: a rejected owner call
        // is not INVALID, so the wrong-thread INVALID above came from the
        // owner gate.
        let owner_probe = xsv_resolve_window_v2(host.instance, &resolve_record);
        if owner_probe == V2_INVALID {
            return Err(format!(
                "the owner gate record was rejected earlier: {owner_probe}"
            ));
        }
        // The caller's descriptor survived every rejected call.
        let probe = caller_fd_from_raw(raw_fd);
        probe
            .set_nonblocking(true)
            .map_err(|e| format!("the caller's descriptor was consumed: {e}"))?;
        probe
            .set_nonblocking(false)
            .map_err(|e| format!("the caller's descriptor was consumed: {e}"))?;
        let raw_fd = probe.into_raw_fd();
        // The owner's own invalid calls keep the ticket and the descriptor.
        if host.buffer_done(token, 9, -1) != V2_INVALID {
            return Err("an invalid outcome must be INVALID and keep the lease".into());
        }
        if host.buffer_done(token, 1, raw_fd) != V2_INVALID {
            return Err("a FRAME settle carrying a descriptor must be INVALID".into());
        }
        let probe = caller_fd_from_raw(raw_fd);
        probe
            .set_nonblocking(true)
            .map_err(|e| format!("the rejected settle consumed the descriptor: {e}"))?;
        let _ = caller_fd_from_raw(probe.into_raw_fd());
        if host.next(size_of::<XsvEventV2>()).0 != V2_AGAIN {
            return Err("a rejected settle or resolve changed the stream".into());
        }
        // A record of exactly `M` is written completely and never past it: the
        // caller's storage beyond the inline payload keeps its sentinel.
        paint_patch(&mut host, window, (0, 0), 8, 8, 0xFF00_FF00, 24)?;
        host.pump();
        // The caller's storage must be a whole record even though the read is
        // capped at `M`, and it must be aligned for `XsvEventV2`: a `Vec<u8>`
        // has alignment 1, so the record lives in an explicitly aligned
        // wrapper with the sentinel bytes after the payload.
        let mut storage = AlignedRecord([0xA5u8; RECORD_BYTES + 32]);
        let exact = &mut storage.0;
        exact[0..4].copy_from_slice(&(M as u32).to_le_bytes());
        exact[4..8].copy_from_slice(&2u32.to_le_bytes());
        let exact_record = exact.as_mut_ptr().cast::<XsvEventV2>();
        let code = xsv_next_event_v2(host.instance, exact_record);
        if code != V2_OK {
            return Err(format!("an exact-M read must succeed, got {code}"));
        }
        let exact_event = unsafe { &*exact_record };
        if exact_event.header.tag != TAG_FRAME || exact_event.header.size != M as u32 {
            return Err("an exact-M read did not return the queued frame".into());
        }
        if storage.0[M..].iter().any(|byte| *byte != 0xA5) {
            return Err("an exact-M read wrote past the caller's capacity".into());
        }
        assert_eq!(
            host.buffer_done(unsafe { exact_event.payload.frame.token }, 1, -1),
            V2_OK,
            "the exact-M token settles"
        );
        paint_patch(&mut host, window, (0, 0), 8, 8, 0xFF00_FF00, 24)?;
        host.pump();
        let mut storage = AlignedRecord([0xA5u8; RECORD_BYTES + 32]);
        let capacity = (RECORD_BYTES + 8) as u32;
        storage.0[0..4].copy_from_slice(&capacity.to_le_bytes());
        storage.0[4..8].copy_from_slice(&2u32.to_le_bytes());
        let full = storage.0.as_mut_ptr().cast::<XsvEventV2>();
        let code = xsv_next_event_v2(host.instance, full);
        if code != V2_OK {
            return Err(format!("a full record read must succeed, got {code}"));
        }
        let full_event = unsafe { &*full };
        if full_event.header.tag != TAG_FRAME {
            return Err(format!(
                "a full record read returned tag {}, not FRAME",
                full_event.header.tag
            ));
        }
        if full_event.header.size != capacity || full_event.header.abi_version != 2 {
            return Err("a full record read did not preserve the caller prefix".into());
        }
        if storage.0[M..].iter().any(|byte| *byte != 0xA5) {
            return Err("a full record read wrote past the caller's capacity".into());
        }
        assert_eq!(
            host.buffer_done(unsafe { full_event.payload.frame.token }, 1, -1),
            V2_OK,
            "the full record token settles"
        );
        assert_eq!(host.buffer_done(token, 1, -1), V2_OK, "the M token settles");
        assert_eq!(host.stop(), V2_OK, "stop");
        assert_eq!(host.destroy(), V2_OK, "destroy after the settlement");
    }

    // A lifecycle notification is never lost to a full queue: with room for a
    // single event, three mapped surfaces still announce themselves.
    let mut full = Host::create(PROFILE_CORE_MODERN, (64, 64), 16 << 20, 1, 1 << 20);
    let ids: Vec<u32> = (2..5).map(|index| full.xid(index)).collect();
    for id in &ids {
        create_opaque_window(&mut full, *id, 8, 8)?;
    }
    for id in &ids {
        full.post(&core_wire::map_window(Order::Le, *id));
    }
    let mut announced = std::collections::BTreeSet::new();
    loop {
        let (mut code, mut event) = full.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            // The bound stalls the server's request loop: draining one event
            // lets it commit the next Surface state.
            full.pump();
            let (retry, retried) = full.next(size_of::<XsvEventV2>());
            code = retry;
            event = retried;
            if code != V2_OK {
                break;
            }
        }
        match event.header.tag {
            TAG_UPSERT => {
                announced.insert(event.header.object_id);
            }
            TAG_FRAME => {
                let token = unsafe { event.payload.frame.token };
                let _ = full.buffer_done(token, 1, -1);
            }
            _ => {}
        }
    }
    if announced.len() != ids.len() {
        return Err(format!(
            "a full queue dropped {} of {} lifecycle notifications",
            ids.len() - announced.len(),
            ids.len()
        ));
    }
    assert_eq!(full.stop(), V2_OK, "stop");
    assert_eq!(full.destroy(), V2_OK, "destroy after the announcements");

    // An empty queue leaves the caller's record byte-for-byte untouched: the
    // record is pre-filled with known bytes, not zeroed, so a write on the
    // AGAIN path is visible.
    let mut idle = Host::create(PROFILE_CORE_MODERN, (64, 64), 16 << 20, 64, 1 << 20);
    idle.pump();
    let capacity = size_of::<XsvEventV2>();
    // The empty read uses the same aligned carrier as every other record, so a
    // misaligned pointer cannot turn the expected `AGAIN` into `INVALID`.
    let known = {
        let mut storage = AlignedRecord([0xA5u8; RECORD_BYTES + 32]);
        storage.0[0..4].copy_from_slice(&(capacity as u32).to_le_bytes());
        storage.0[4..8].copy_from_slice(&2u32.to_le_bytes());
        storage.0
    };
    let mut storage = AlignedRecord(known);
    let code = xsv_next_event_v2(idle.instance, storage.0.as_mut_ptr().cast::<XsvEventV2>());
    if code != V2_AGAIN {
        return Err(format!("an empty queue must answer AGAIN, got {code}"));
    }
    if storage.0 != known {
        return Err("an empty read changed the caller record".into());
    }
    assert_eq!(idle.stop(), V2_OK, "stop");
    assert_eq!(idle.destroy(), V2_OK, "destroy after an empty read");
    Ok(())
}

// ---------------------------------------------------------- format and pixels

/// A depth-32 frame is `ARGB8888` with premultiplied bytes, a depth-24 frame is
/// `BGRX8888`, an opaque frame keeps the ARGB format, and a resize delivers the
/// new size with full damage.
pub fn format__argb_frame_is_premultiplied_and_depth24_is_bgrx() -> Result<(), String> {
    let mut host = Host::create(PROFILE_RENDER_ARGB, (120, 120), 16 << 20, 64, 1 << 20);
    let argb = host.xid(2);
    create_argb_window(&mut host, argb, 32, 32)?;
    map(&mut host, argb)?;
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames
        .first()
        .ok_or("the ARGB surface delivered no frame")?;
    if frame.format != 2 {
        return Err(format!(
            "an ARGB frame must be format 2, got {}",
            frame.format
        ));
    }
    if frame.width != 32 || frame.height != 32 || frame.stride != 128 {
        return Err(format!(
            "wrong geometry {}x{} stride {}",
            frame.width, frame.height, frame.stride
        ));
    }
    if pixel(frame, 1, 1) != [0x00, 0x00, 0x00, 0x00] {
        return Err(format!("transparent black is {:?}", pixel(frame, 1, 1)));
    }
    paint_patch(&mut host, argb, (0, 0), 4, 4, 0x8080_0000, 32)?;
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames.last().ok_or("the repaint delivered no frame")?;
    if pixel(frame, 1, 1) != [0x00, 0x00, 0x80, 0x80] {
        return Err(format!(
            "half-alpha premultiplied red is not 00 00 80 80: {:?}",
            pixel(frame, 1, 1)
        ));
    }
    // A resize delivers the new size with full damage.
    host.request(&configure_window_size(Order::Le, argb, 48, 48))?;
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames.last().ok_or("the resized frame did not arrive")?;
    if frame.width != 48 || frame.height != 48 {
        return Err(format!(
            "a resize must deliver the new size, got {}x{}",
            frame.width, frame.height
        ));
    }
    if frame.damage != [(0, 0, 48, 48)] {
        return Err(format!(
            "a resize must damage the whole surface: {:?}",
            frame.damage
        ));
    }
    // The public-ABI alpha oracle: compositing an already-premultiplied
    // half-alpha red over opaque blue yields `7f 00 80 ff` in B, G, R, A
    // order, so alpha is applied exactly once (C-X04-FRAME).
    // The window was resized to 48x48, so the oracle covers the whole frame.
    let (frame_w, frame_h) = (frame.width as u16, frame.height as u16);
    paint_patch(&mut host, argb, (0, 0), frame_w, frame_h, 0xFF00_00FF, 32)?;
    host.pump();
    drain_settled(&mut host);
    let render_major = {
        let reply = host.reply(&crate::session::query_extension_request(
            Order::Le,
            b"RENDER",
        ));
        assert_eq!(reply[0], 1, "RENDER query extension answers a reply");
        assert_eq!(reply[8], 1, "RENDER is advertised under render_argb");
        reply[9]
    };
    let version = host.reply(&crate::render_wire::query_version(
        Order::Le,
        render_major,
        0,
        11,
    ));
    assert_eq!(version[0], 1, "RENDER version negotiation answers a reply");
    let source = host.fresh_xid();
    host.request(&crate::render_wire::create_solid_fill(
        Order::Le,
        render_major,
        source,
        crate::render_wire::Color {
            red: 0x8080,
            green: 0,
            blue: 0,
            alpha: 0x8080,
        },
    ))?;
    let picture = host.fresh_xid();
    host.request(&crate::render_wire::create_picture(
        Order::Le,
        render_major,
        picture,
        argb,
        4,
        0,
        &[],
    ))?;
    host.request(&crate::render_wire::composite(
        Order::Le,
        render_major,
        3,
        source,
        0,
        picture,
        0,
        0,
        0,
        0,
        0,
        0,
        4,
        4,
    ))?;
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames.last().ok_or("the composite delivered no frame")?;
    if pixel(frame, 1, 1) == [0x7F, 0x00, 0x40, 0xFF] {
        return Err("the composite applied Alpha twice".into());
    }
    if pixel(frame, 1, 1) != [0x7F, 0x00, 0x80, 0xFF] {
        return Err(format!(
            "Over of half-alpha red over opaque blue must be 7f 00 80 ff, got {:?}",
            pixel(frame, 1, 1)
        ));
    }

    // A fully opaque ARGB patch keeps `format = 2`: the host decodes alpha
    // from the format alone, not from the observed pixels (C-X04-FRAME).
    paint_patch(&mut host, argb, (0, 0), frame_w, frame_h, 0xFF00_00FF, 32)?;
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames
        .last()
        .ok_or("the opaque ARGB repaint delivered no frame")?;
    if frame.format != 2 {
        return Err(format!(
            "an opaque ARGB surface must still be format 2, got {}",
            frame.format
        ));
    }
    if pixel(frame, 3, 3) != [0xFF, 0x00, 0x00, 0xFF] {
        return Err(format!(
            "the opaque ARGB patch is {:?}, not ff 00 00 ff",
            pixel(frame, 3, 3)
        ));
    }
    // The whole snapshot is opaque: every pixel keeps `format = 2` with
    // `Alpha = 0xff` and no channel above it.
    for (index, chunk) in frame.pixels.chunks_exact(4).enumerate() {
        if chunk[3] != 0xFF || chunk[0] > chunk[3] || chunk[1] > chunk[3] || chunk[2] > chunk[3] {
            return Err(format!(
                "pixel {index} of the opaque ARGB snapshot is {:?}",
                [chunk[0], chunk[1], chunk[2], chunk[3]]
            ));
        }
    }
    // A channel wider than the pixel's Alpha is clamped to it: core drawing
    // writes arbitrary bits into a depth-32 drawable, so the snapshot is
    // normalised instead of trusting them (C-X04-FRAME).
    paint_patch(&mut host, argb, (0, 0), 2, 2, 0x4010_3080, 32)?;
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames
        .last()
        .ok_or("the clamped patch delivered no frame")?;
    if pixel(frame, 1, 1) != [0x40, 0x30, 0x10, 0x40] {
        return Err(format!(
            "a channel above Alpha must clamp to it, got {:?}",
            pixel(frame, 1, 1)
        ));
    }
    // A resize that lands before the snapshot is read rewrites the whole
    // descriptor: width, stride, byte_len and damage describe the new buffer,
    // never the one the pixels were composed for.
    // A resize rebuilds the window storage to its background, so the patch is
    // drawn afterwards and the two writes coalesce into one snapshot.
    host.request(&configure_window_size(Order::Le, argb, 32, 32))?;
    paint_patch(&mut host, argb, (20, 20), 4, 4, 0xFFFF_0000, 32)?;
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames
        .last()
        .ok_or("the coalesced resize delivered no frame")?;
    if frame.width != 32 || frame.height != 32 || frame.stride != 128 {
        return Err(format!(
            "a coalesced resize must describe the new size, got {}x{} stride {}",
            frame.width, frame.height, frame.stride
        ));
    }
    if frame.damage != [(0, 0, 32, 32)] {
        return Err(format!(
            "a coalesced resize must damage the whole surface: {:?}",
            frame.damage
        ));
    }
    // The readable span is asserted on its own, so a descriptor that keeps the
    // pre-resize length fails even when the pixels happen to look right.
    if frame.byte_len != 32 * 32 * 4 {
        return Err(format!(
            "a coalesced snapshot must be 4096 bytes, got {}",
            frame.byte_len
        ));
    }
    // The patch lands at its position in the new row stride, and the rest of
    // the resized window is its background.  Each pixel is asserted separately
    // so a misplaced composition cannot pass behind a length check.
    if pixel(frame, 21, 21) != [0x00, 0x00, 0xFF, 0xFF] {
        return Err(format!(
            "the post-resize patch is at {:?}, not (21, 21)",
            pixel(frame, 21, 21)
        ));
    }
    if pixel(frame, 1, 1) != [0x00, 0x00, 0x00, 0x00] {
        return Err(format!(
            "the resized background is {:?}",
            pixel(frame, 1, 1)
        ));
    }
    // A depth-24 surface keeps the frozen BGRX layout.
    let opaque = host.xid(3);
    create_opaque_window(&mut host, opaque, 32, 32)?;
    map(&mut host, opaque)?;
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames
        .last()
        .ok_or("the depth-24 surface delivered no frame")?;
    if frame.format != 1 {
        return Err(format!(
            "a depth-24 frame must be format 1, got {}",
            frame.format
        ));
    }
    Ok(())
}

// ----------------------------------------- lease, retirement and ABI pairs

/// A held `FRAME` survives a poll and a `SURFACE_DESTROY`; the retired token
/// rejects a fenced v2 settle and settles once with `-1`; a replacement window
/// with the same XID gets its own surface identity and pixels.
pub fn lease__holding_survives_destroy_and_retires_once() -> Result<(), String> {
    let mut host = Host::create(PROFILE_CORE_MODERN, (64, 64), 16 << 20, 64, 1 << 20);
    let window = host.xid(2);
    create_opaque_window(&mut host, window, 24, 24)?;
    map(&mut host, window)?;
    host.pump();

    let _upsert = skip_until(&mut host, TAG_UPSERT)?;
    let record = skip_until(&mut host, TAG_FRAME)?;
    let token = unsafe { record.payload.frame.token };
    let sample = frame_of(&record);
    let sample_pixels = sample.pixels.clone();
    let surface = sample.surface;
    let sample_sequence = sample.frame_sequence;
    // The ABI keeps these bytes readable until the last reader returns the
    // token, so the carrier re-reads them through the same pointer after the
    // window was destroyed and replaced.
    let (sample_ptr, sample_len) = unsafe {
        (
            record.payload.frame.pixels,
            record.payload.frame.byte_len as usize,
        )
    };

    host.request(&core_wire::destroy_window(Order::Le, window))?;
    let destroyed = host.next_record();
    if destroyed.header.tag != TAG_DESTROY || destroyed.header.object_id != surface {
        return Err("the destroy does not name the surface".into());
    }
    if host.next(size_of::<XsvEventV2>()).0 != V2_AGAIN {
        return Err("no frame follows the destroy".into());
    }

    // A fenced v2 settle of a FRAME is rejected and keeps the caller's fd.
    let (caller_fd, peer) = UnixStream::pair().expect("socketpair");
    let raw_fd = caller_fd.into_raw_fd();
    if host.buffer_done(token, 1, raw_fd) != V2_INVALID {
        return Err("a fenced settle of a FRAME is INVALID".into());
    }
    // The v1 return entry point only settles v1 CPU leases.
    if xserver::xsv_frame_done(host.instance, token, 1) != V1_INVALID {
        return Err("xsv_frame_done must reject a v2 FRAME token".into());
    }
    // The rejected fd is still usable: it survived both refusals.
    let mut probe = caller_fd_from_raw(raw_fd);
    probe
        .set_nonblocking(true)
        .map_err(|e| format!("the caller's descriptor was consumed: {e}"))?;
    probe
        .set_nonblocking(false)
        .map_err(|e| format!("the caller's descriptor was consumed: {e}"))?;
    let raw_fd = probe.into_raw_fd();
    if host.next(size_of::<XsvEventV2>()).0 != V2_AGAIN {
        return Err("a rejected settle changed the stream".into());
    }
    // A second reader still sees the same bytes: the snapshot is shared, not
    // rewritten, until the last reader returns it.
    if sample.pixels != sample_pixels {
        return Err("the delivered snapshot changed under a second reader".into());
    }
    let _ = caller_fd_from_raw(raw_fd);
    let _ = peer;

    // The replacement window with the same XID gets a new surface identity and
    // its own content while the retired ticket is still outstanding, so the
    // retired snapshot is comparable against it.
    create_opaque_window(&mut host, window, 24, 24)?;
    paint_patch(&mut host, window, (0, 0), 24, 24, 0xFF12_3456, 24)?;
    map(&mut host, window)?;
    host.pump();
    // Read the replacement's UPSERT and its FRAME without settling the lease:
    // the delivered pixel pointer stays valid until that token returns.
    let mut replacement = None;
    let mut upserts = Vec::new();
    loop {
        let (code, event) = host.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            break;
        }
        match event.header.tag {
            TAG_UPSERT => upserts.push(upsert_of(&event)),
            TAG_FRAME => {
                replacement = Some(event);
                break;
            }
            TAG_BUFFER => return Err("the software path delivered a BUFFER event".into()),
            _ => {}
        }
    }
    let replacement = replacement.ok_or("the replacement delivered no frame")?;
    let frame = frame_of(&replacement);
    let replacement_token = unsafe { replacement.payload.frame.token };
    let (replacement_ptr, replacement_len) = unsafe {
        (
            replacement.payload.frame.pixels,
            replacement.payload.frame.byte_len as usize,
        )
    };
    let upsert = upserts
        .first()
        .ok_or("the replacement delivered no upsert")?;
    if frame.surface == surface {
        return Err("a replacement window must get a new surface identity".into());
    }
    if frame.surface != upsert.surface || upsert.xid != window {
        return Err("the replacement frame and upsert disagree".into());
    }
    // The old snapshot is not mutated into the replacement: a second reader
    // re-reads the retired pointer and still sees the bytes handed out before
    // the destroy, while the replacement carries its own view of the same XID.
    let second_reader = unsafe { std::slice::from_raw_parts(sample_ptr, sample_len) };
    if second_reader != sample_pixels.as_slice() {
        return Err("the retired snapshot changed under a second reader".into());
    }
    if frame.pixels == sample_pixels {
        return Err("the replacement frame reuses the retired snapshot's pixels".into());
    }
    if pixel(&frame, 1, 1) != [0x56, 0x34, 0x12, 0x00] {
        return Err(format!(
            "the replacement frame does not show its own patch: {:?}",
            pixel(&frame, 1, 1)
        ));
    }
    let _ = sample_sequence;
    // The replacement's own bytes before anything returns: the observation
    // below compares against this delivered sample, so a repaint cannot mask a
    // change made while the retired ticket settles.
    let replacement_before = frame.pixels.clone();
    let read_replacement = || -> Vec<u8> {
        unsafe { std::slice::from_raw_parts(replacement_ptr, replacement_len) }.to_vec()
    };
    if read_replacement() != replacement_before {
        return Err("the replacement lease pointer disagrees with its frame".into());
    }
    // The old ticket was held across the replacement and only now settles.
    if host.buffer_done(token, 1, -1) != V2_STALE {
        return Err("a retired frame settles as STALE".into());
    }
    if host.buffer_done(token, 1, -1) != V2_NOT_FOUND {
        return Err("a settled token is not found again".into());
    }
    // A retired settlement frees its own slot only: it must not repaint or
    // queue anything for the replacement surface.
    if host.next(size_of::<XsvEventV2>()).0 != V2_AGAIN {
        return Err("returning the retired ticket queued a replacement event".into());
    }
    // Returning the retired ticket must not alter the replacement's already
    // delivered pixels: the same pointer still holds the same bytes, with no
    // repaint in between.
    if read_replacement() != replacement_before {
        return Err(
            "returning the retired ticket changed the replacement's delivered pixels".into(),
        );
    }
    // The replacement lease is still active after the retired return.
    if host.buffer_done(replacement_token, 1, -1) != V2_OK {
        return Err("the replacement ticket did not survive the retired return".into());
    }
    // The replacement is still renderable after the retired ticket returned:
    // a fresh read of its own window shows its own patch.
    paint_patch(&mut host, window, (0, 0), 24, 24, 0xFF65_4321, 24)?;
    host.pump();
    let (after, _) = drain_settled(&mut host);
    let latest = after.last().ok_or("the replacement stopped delivering")?;
    if latest.surface != frame.surface || pixel(latest, 2, 2) != [0x21, 0x43, 0x65, 0x00] {
        return Err(format!(
            "the replacement changed after the retired ticket returned: {:?}",
            pixel(latest, 2, 2)
        ));
    }
    let _ = sample_ptr;
    assert_eq!(host.stop(), V2_OK, "stop");
    assert_eq!(host.destroy(), V2_OK, "destroy after the settlement");

    // The v1 return entry never consumes a live v2 ticket, in either of the
    // library's legacy configurations.
    for profiles in [PROFILE_CORE_MODERN, PROFILE_RENDER_ARGB] {
        if let Err(error) = legacy_v1_entry_rejects_v2_ticket(profiles) {
            return Err(format!("legacy configuration {profiles:#x}: {error}"));
        }
    }
    Ok(())
}

/// A pre-X04 configuration still hands out v2 `FRAME` tickets; the v1 return
/// entry must reject them without consuming the lease.
fn legacy_v1_entry_rejects_v2_ticket(profiles: u64) -> Result<(), String> {
    let mut host = Host::create(profiles, (64, 64), 16 << 20, 64, 1 << 20);
    let window = host.xid(2);
    create_opaque_window(&mut host, window, 24, 24)?;
    map(&mut host, window)?;
    host.pump();
    let record = skip_until(&mut host, TAG_FRAME)?;
    let token = unsafe { record.payload.frame.token };
    if xserver::xsv_frame_done(host.instance, token, 1) != V1_INVALID {
        return Err("xsv_frame_done must reject a v2 FRAME token".into());
    }
    if host.buffer_done(token, 1, -1) != V2_OK {
        return Err("the rejected token must still settle through the v2 entry".into());
    }
    assert_eq!(host.stop(), V2_OK, "stop");
    assert_eq!(host.destroy(), V2_OK, "destroy after the settlement");
    Ok(())
}

/// A retired Surface's held ticket keeps the only frame credit, so the
/// replacement window's first snapshot waits for it and is restored when the
/// ticket returns, with no extra drawing.
pub fn lease__retirement_restores_the_replacement_first_frame() -> Result<(), String> {
    // One credit and one lease: the retired ticket is the only obstruction.
    let mut host = Host::create(PROFILE_CORE_MODERN, (64, 64), 16 << 20, 1, 1 << 20);
    let window = host.xid(2);
    create_opaque_window(&mut host, window, 24, 24)?;
    host.post(&core_wire::map_window(Order::Le, window));
    let _ = skip_until(&mut host, TAG_UPSERT)?;
    let record = skip_until(&mut host, TAG_FRAME)?;
    let token = unsafe { record.payload.frame.token };
    let retired = frame_of(&record);

    // Retire the generation while its ticket is still held; the destroy is
    // posted so the single queue slot can hold its DESTROY.
    host.post(&core_wire::destroy_window(Order::Le, window));
    let destroyed = host.next_record();
    if destroyed.header.tag != TAG_DESTROY || destroyed.header.object_id != retired.surface {
        return Err("the destroy does not name the retired Surface".into());
    }

    // The replacement arrives while the single credit is still occupied.
    create_opaque_window(&mut host, window, 24, 24)?;
    paint_patch(&mut host, window, (0, 0), 4, 4, 0xFF12_3456, 24)?;
    host.post(&core_wire::map_window(Order::Le, window));
    let announcement = skip_until(&mut host, TAG_UPSERT)?;
    let installed = upsert_of(&announcement);
    if installed.surface == retired.surface {
        return Err("the replacement must get its own Surface identity".into());
    }
    if host.next(size_of::<XsvEventV2>()).0 != V2_AGAIN {
        return Err("the replacement's first frame must wait for the credit".into());
    }

    // Returning the retired ticket restores that first frame, without drawing.
    if host.buffer_done(token, 1, -1) != V2_STALE {
        return Err("a retired frame settles as STALE".into());
    }
    let recovered = skip_until(&mut host, TAG_FRAME)?;
    let frame = frame_of(&recovered);
    if frame.surface != installed.surface
        || frame.window_generation != installed.window_generation
        || frame.frame_sequence != 1
    {
        return Err(format!(
            "the recovered first frame left its generation: {}/{} seq {} vs {}/{}",
            frame.surface,
            frame.window_generation,
            frame.frame_sequence,
            installed.surface,
            installed.window_generation
        ));
    }
    if pixel(&frame, 1, 1) != [0x56, 0x34, 0x12, 0x00] {
        return Err(format!(
            "the recovered first frame shows {:?}",
            pixel(&frame, 1, 1)
        ));
    }
    let recovered_token = unsafe { recovered.payload.frame.token };
    if host.buffer_done(recovered_token, 1, -1) != V2_OK {
        return Err("the recovered first frame did not settle".into());
    }
    if host.buffer_done(token, 1, -1) != V2_NOT_FOUND {
        return Err("the retired token is not found again".into());
    }
    assert_eq!(host.stop(), V2_OK, "stop");
    assert_eq!(host.destroy(), V2_OK, "destroy after the settlements");
    Ok(())
}

/// Rebuild a descriptor from its raw number so the test can drop it.
fn caller_fd_from_raw(raw: i32) -> UnixStream {
    unsafe { <UnixStream as std::os::fd::FromRawFd>::from_raw_fd(raw) }
}

// ------------------------------------------------------------- frame storage

/// A 1920x1080 software frame reports `byte_len = 4 * w * h` and `stride =
/// 4 * w` with no descriptor, `max_buffer_bytes` never bounds software frames,
/// and an oversized wire resize fails with `BadAlloc` leaving the geometry.
pub fn storage__frame_byte_len_and_wire_resize_bad_alloc() -> Result<(), String> {
    // The frozen configuration pins the GPU budget at 1 MiB while an 8.3 MB
    // software snapshot must still be delivered (X04 frame storage).
    let mut host = Host::create(PROFILE_RENDER_ARGB, (1920, 1080), 128 << 20, 64, 1 << 20);
    let window = host.xid(2);
    create_opaque_window(&mut host, window, 1920, 1080)?;
    map(&mut host, window)?;
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames.first().ok_or("no frame for the large surface")?;
    if frame.byte_len != 8_294_400 || frame.stride != 7680 {
        return Err(format!(
            "1920x1080 must be byte_len 8294400 stride 7680, got {} / {}",
            frame.byte_len, frame.stride
        ));
    }
    if frame.width != 1920 || frame.height != 1080 {
        return Err(format!("wrong dimensions {}x{}", frame.width, frame.height));
    }
    if frame.fd_count != 0 {
        return Err("the large software frame carried descriptors".into());
    }

    // A separate instance with a 1 MiB pixel budget rejects the oversized
    // resize and leaves the geometry alone.
    let mut small = Host::create(PROFILE_CORE_MODERN, (64, 64), 1 << 20, 64, 1);
    let window = small.xid(2);
    create_opaque_window(&mut small, window, 32, 32)?;
    map(&mut small, window)?;
    small.pump();
    drain_settled(&mut small);
    small.send(&configure_window_size(Order::Le, window, 1920, 1080));
    small.pump();
    small.send(&core_wire::get_geometry(Order::Le, window));
    small.pump();
    let packet = read_packet(&mut small.stream)?;
    if packet[0] != 0 || packet[1] != ERROR_ALLOC {
        return Err(format!(
            "an oversized resize must answer BadAlloc, got kind {} code {}",
            packet[0], packet[1]
        ));
    }
    // A rejected resize publishes no new-size Surface event: the host never
    // learns a geometry the server did not commit.
    loop {
        let (code, event) = small.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            break;
        }
        if event.header.tag != TAG_UPSERT {
            continue;
        }
        let upsert = unsafe { event.payload.surface_upsert };
        if (upsert.width, upsert.height) != (32, 32) {
            return Err(format!(
                "a rejected resize surfaced a {}x{} Surface event",
                upsert.width, upsert.height
            ));
        }
    }
    let reply = read_reply(&mut small.stream).expect("geometry reply");
    let geometry = core_wire::parse_geometry(Order::Le, &reply);
    if geometry.width != 32 || geometry.height != 32 {
        return Err(format!(
            "a rejected resize changed the geometry to {}x{}",
            geometry.width, geometry.height
        ));
    }
    Ok(())
}

/// An accepted host decision that would exceed the pixel budget returns
/// `XSV_V2_LIMIT` and keeps the pending request; a fitting decision for the
/// same request commits.
pub fn storage__resolve_window_over_budget_is_limit_and_keeps_the_request() -> Result<(), String> {
    let mut host = Host::create(
        PROFILE_CORE_MODERN | PROFILE_XWM_ICCCM_EWMH,
        (64, 64),
        1 << 20,
        64,
        1 << 20,
    );
    host.adopt_xwm()?;
    let window = host.xid(2);
    create_opaque_window(&mut host, window, 32, 32)?;
    // A managed mapping is deferred to the host.
    host.send(&core_wire::map_window(Order::Le, window));
    host.pump();
    let record = skip_until(&mut host, TAG_WINDOW_REQUEST)?;
    let result = XsvWindowResultV2 {
        size: size_of::<XsvWindowResultV2>() as u32,
        abi_version: 2,
        decision: 1,
        state_mask: 0,
        instance_generation: record.header.instance_generation,
        request_id: record.header.request_id,
        window_generation: record.header.object_generation,
        xid: record.header.xid,
        x: 0,
        y: 0,
        width: 32,
        height: 32,
        state: 0,
        focus: 0,
        reserved: 0,
    };
    assert_eq!(
        xsv_resolve_window_v2(host.instance, &result),
        V2_OK,
        "the map commits"
    );
    host.pump();

    // A resize decision over the budget is LIMIT and leaves the request.
    host.send(&configure_window_size(Order::Le, window, 1920, 1080));
    host.pump();
    let record = skip_until(&mut host, TAG_WINDOW_REQUEST)?;
    let mut over = result;
    over.instance_generation = record.header.instance_generation;
    over.request_id = record.header.request_id;
    over.window_generation = record.header.object_generation;
    over.xid = record.header.xid;
    over.width = 1920;
    over.height = 1080;
    if xsv_resolve_window_v2(host.instance, &over) != V2_LIMIT {
        return Err("an over-budget decision must be LIMIT".into());
    }
    host.pump();
    let reply = host.reply(&core_wire::get_geometry(Order::Le, window));
    let geometry = core_wire::parse_geometry(Order::Le, &reply);
    if geometry.width != 32 || geometry.height != 32 {
        return Err("an over-budget decision changed the geometry".into());
    }
    // The same request accepts a fitting geometry.
    let mut fitting = over;
    fitting.width = 48;
    fitting.height = 48;
    assert_eq!(
        xsv_resolve_window_v2(host.instance, &fitting),
        V2_OK,
        "a fitting decision commits"
    );
    host.pump();
    let reply = host.reply(&core_wire::get_geometry(Order::Le, window));
    let geometry = core_wire::parse_geometry(Order::Le, &reply);
    if geometry.width != 48 || geometry.height != 48 {
        return Err(format!(
            "a committed decision did not resize: {}x{}",
            geometry.width, geometry.height
        ));
    }
    Ok(())
}

// --------------------------------------------------- temporary frame pressure

/// While a snapshot is leased the pool is full: drawing commits, no frame is
/// pushed, and returning the token delivers the accumulated damage; a remap
/// sends an `UPSERT` before a full-damage first frame.
pub fn pressure__full_pool_retains_damage_until_the_token_returns() -> Result<(), String> {
    // One 512x512 snapshot costs 1 MiB of the frame pool; a 1.5 MiB budget
    // holds exactly one snapshot and the 1 MiB drawable.
    let mut host = Host::create(
        PROFILE_CORE_MODERN,
        (64, 64),
        (1 << 20) + (1 << 19),
        64,
        1 << 20,
    );
    let window = host.xid(2);
    create_opaque_window(&mut host, window, 512, 512)?;
    map(&mut host, window)?;
    host.pump();
    let upsert = skip_until(&mut host, TAG_UPSERT)?;
    let announced = upsert_of(&upsert);
    let surface = upsert.header.object_id;
    let record = skip_until(&mut host, TAG_FRAME)?;
    let token = unsafe { record.payload.frame.token };
    let held = frame_of(&record).pixels.clone();
    // The ABI promises these bytes until the token returns, so the carrier
    // re-reads them through the same pointer after more drawing.
    let (held_ptr, held_len) = unsafe {
        (
            record.payload.frame.pixels,
            record.payload.frame.byte_len as usize,
        )
    };

    paint_patch(&mut host, window, (0, 0), 32, 32, 0xFFFF_0000, 24)?;
    paint_patch(&mut host, window, (64, 64), 32, 32, 0xFF00_FF00, 24)?;
    host.pump();
    if host.next(size_of::<XsvEventV2>()).0 != V2_AGAIN {
        return Err("a full frame pool must not push a second snapshot".into());
    }
    // Holding the token keeps the pixels the host already reads immutable.
    let reread = unsafe { std::slice::from_raw_parts(held_ptr, held_len) };
    if reread != held.as_slice() {
        return Err("the held snapshot changed while the pool was full".into());
    }
    // The draws are committed even though no frame was delivered.
    let reply = host.reply(&core_wire::get_image(
        Order::Le,
        2,
        window,
        0,
        0,
        32,
        32,
        0xFFFF_FFFF,
    ));
    assert_eq!(reply[0], 1, "the draws are readable on the wire");

    assert_eq!(
        host.buffer_done(token, 1, -1),
        V2_OK,
        "the held lease returns"
    );
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames.last().ok_or("no frame after the pool freed")?;
    // The recovered snapshot still belongs to the same generation, so the host
    // can compare it against the SURFACE_UPSERT it already applied.
    if frame.surface != surface
        || frame.instance_generation != announced.instance_generation
        || frame.window_generation != announced.window_generation
        || frame.xid != announced.xid
    {
        return Err(format!(
            "the recovered frame left its generation: {:?}/{:?}/{:?} vs {:?}/{:?}/{:?}",
            frame.surface,
            frame.xid,
            frame.window_generation,
            announced.surface,
            announced.xid,
            announced.window_generation
        ));
    }
    let first = (0..32).any(|y| (0..32).any(|x| pixel(frame, x, y) == [0x00, 0x00, 0xFF, 0x00]));
    let second = (64..96).any(|y| (64..96).any(|x| pixel(frame, x, y) == [0x00, 0xFF, 0x00, 0x00]));
    if !first || !second {
        return Err("the recovered frame misses the retained patches".into());
    }
    // The accumulated damage covers both patches, not just the last draw.
    let covers = |rect: (u32, u32, u32, u32)| {
        frame.damage.iter().any(|(x, y, w, h)| {
            *x <= rect.0 && *y <= rect.1 && x + w >= rect.0 + rect.2 && y + h >= rect.1 + rect.3
        })
    };
    if !covers((0, 0, 32, 32)) || !covers((64, 64, 32, 32)) {
        return Err(format!(
            "the recovered damage misses a patch: {:?}",
            frame.damage
        ));
    }

    // A HIDE with a frame still queued discards that frame but is itself
    // delivered, and the remap publishes SURFACE_UPSERT before the
    // full-damage first frame.
    paint_patch(&mut host, window, (0, 0), 16, 16, 0xFF00_00FF, 24)?;
    host.pump();
    host.request(&core_wire::unmap_window(Order::Le, window))?;
    host.pump();
    let mut tags = Vec::new();
    loop {
        let (code, event) = host.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            break;
        }
        if event.header.tag == TAG_FRAME {
            let token = unsafe { event.payload.frame.token };
            let _ = host.buffer_done(token, 1, -1);
        }
        tags.push(event.header.tag);
    }
    if !tags.contains(&TAG_HIDE) {
        return Err("a HIDE with a queued frame must still be delivered".into());
    }
    // The pending snapshot is discarded, not handed out: nothing of this
    // generation is delivered after the HIDE.
    if tags.contains(&TAG_FRAME) {
        return Err("a queued frame survived the HIDE".into());
    }

    host.request(&core_wire::map_window(Order::Le, window))?;
    host.pump();
    let mut remap_upsert = None;
    let mut remap_frame: Option<Frame> = None;
    loop {
        let (code, event) = host.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            break;
        }
        match event.header.tag {
            TAG_UPSERT if remap_frame.is_none() => remap_upsert = Some(upsert_of(&event)),
            TAG_FRAME => {
                let frame = frame_of(&event);
                let token = unsafe { event.payload.frame.token };
                assert_eq!(host.buffer_done(token, 1, -1), V2_OK, "frame settles");
                if remap_frame.is_none() {
                    remap_frame = Some(frame);
                }
            }
            _ => {}
        }
    }
    let remap_upsert = remap_upsert.ok_or("a remap must send a SURFACE_UPSERT first")?;
    let frame = remap_frame.ok_or("no frame after the remap")?;
    if remap_upsert.surface != frame.surface
        || remap_upsert.window_generation != frame.window_generation
    {
        return Err("the remap frame does not belong to the announced generation".into());
    }
    if frame.damage != [(0, 0, 512, 512)] {
        return Err(format!(
            "a remap must damage the whole surface: {:?}",
            frame.damage
        ));
    }
    Ok(())
}

// ------------------------------------------------------- frame-credit pressure

/// With `max_pending_events = 1` one held token blocks new frames while the
/// draws commit; returning it delivers a frame carrying both patches.
pub fn credit__pending_event_limit_defers_until_the_token_returns() -> Result<(), String> {
    let mut host = Host::create(PROFILE_CORE_MODERN, (512, 512), 64 << 20, 1, 1 << 20);
    let window = host.xid(2);
    create_opaque_window(&mut host, window, 512, 512)?;
    host.post(&core_wire::map_window(Order::Le, window));
    let announcement = skip_until(&mut host, TAG_UPSERT)?;
    let announced = upsert_of(&announcement);
    let record = skip_until(&mut host, TAG_FRAME)?;
    let token = unsafe { record.payload.frame.token };
    let held = frame_of(&record).pixels.clone();
    let (held_ptr, held_len) = unsafe {
        (
            record.payload.frame.pixels,
            record.payload.frame.byte_len as usize,
        )
    };

    paint_patch(&mut host, window, (0, 0), 16, 16, 0xFFFF_0000, 24)?;
    paint_patch(&mut host, window, (256, 256), 16, 16, 0xFF00_FF00, 24)?;
    host.pump();
    if host.next(size_of::<XsvEventV2>()).0 != V2_AGAIN {
        return Err("one outstanding token must block a new frame".into());
    }
    // Both writes are visible through the wire before the token returns, and
    // the leased snapshot is unchanged by them.
    for (x, y, expected) in [
        (0i16, 0i16, [0x00u8, 0x00, 0xFF, 0x00]),
        (256, 256, [0x00, 0xFF, 0x00, 0x00]),
    ] {
        let reply = host.reply(&core_wire::get_image(
            Order::Le,
            2,
            window,
            x,
            y,
            1,
            1,
            0xFFFF_FFFF,
        ));
        assert_eq!(reply[0], 1, "the draws are committed on the wire");
        assert_eq!(&reply[32..36], &expected, "wire pixel at ({x},{y})");
    }
    let reread = unsafe { std::slice::from_raw_parts(held_ptr, held_len) };
    if reread != held.as_slice() {
        return Err("the leased snapshot changed while the credit was held".into());
    }

    assert_eq!(host.buffer_done(token, 1, -1), V2_OK, "the lease returns");
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let frame = frames.last().ok_or("no frame after the credit returned")?;
    // The recovered frame repeats the identity of the original ticket's
    // generation field by field, so the host matches it against the
    // SURFACE_UPSERT it already applied.
    if frame.instance_generation != announced.instance_generation
        || frame.surface != announced.surface
        || frame.xid != announced.xid
        || frame.window_generation != announced.window_generation
    {
        return Err(format!(
            "the recovered frame left its generation: {}/{}/{} vs {}/{}/{}",
            frame.instance_generation,
            frame.xid,
            frame.window_generation,
            announced.instance_generation,
            announced.xid,
            announced.window_generation
        ));
    }
    if frame.frame_sequence <= 1 {
        return Err("the recovered frame must continue the generation's sequence".into());
    }
    // A depth-24 frame keeps the B, G, R of the painted pixel; X is padding.
    let red = (0..16).any(|y| (0..16).any(|x| pixel(frame, x, y) == [0x00, 0x00, 0xFF, 0x00]));
    let green =
        (256..272).any(|y| (256..272).any(|x| pixel(frame, x, y) == [0x00, 0xFF, 0x00, 0x00]));
    if !red || !green {
        return Err(format!(
            "the recovered frame misses one of the patches: damage {:?} at(8,8) {:?} at(264,264) {:?}",
            frame.damage,
            pixel(frame, 8, 8),
            pixel(frame, 264, 264)
        ));
    }
    // The next frame is the same Surface, with damage covering both patches.
    let covers = |rect: (u32, u32, u32, u32)| {
        frame.damage.iter().any(|(x, y, w, h)| {
            *x <= rect.0 && *y <= rect.1 && x + w >= rect.0 + rect.2 && y + h >= rect.1 + rect.3
        })
    };
    if !covers((0, 0, 16, 16)) || !covers((256, 256, 16, 16)) {
        return Err(format!(
            "the recovered damage misses a patch: {:?}",
            frame.damage
        ));
    }

    // An old ticket holding the only credit defers the replacement's first
    // frame: the same XID is a new Surface, announced before its frame, and
    // its first snapshot arrives when the old ticket returns.
    let retired = host.xid(2);
    // Keep the only credit through the replacement, so its first frame has to
    // wait for the old ticket.
    paint_patch(&mut host, window, (0, 0), 8, 8, 0xFF00_FF00, 24)?;
    host.pump();
    let held = skip_until(&mut host, TAG_FRAME)?;
    let held_token = unsafe { held.payload.frame.token };
    host.post(&core_wire::destroy_window(Order::Le, retired));
    // The retired generation's DESTROY is delivered first; its tickets are
    // already settled, so the queue drains to empty.
    let _ = drain_settled(&mut host);
    if host.buffer_done(held_token, 1, -1) != V2_STALE {
        return Err("the destroyed generation's ticket settles as STALE".into());
    }
    let replacement = host.xid(2);
    create_opaque_window(&mut host, replacement, 512, 512)?;
    paint_patch(&mut host, replacement, (0, 0), 16, 16, 0xFF00_FFFF, 24)?;
    host.post(&core_wire::map_window(Order::Le, replacement));
    let (code, event) = host.next(size_of::<XsvEventV2>());
    if code != V2_OK || event.header.tag != TAG_UPSERT {
        return Err(format!(
            "the replacement must announce before its frame, got {code} tag {}",
            event.header.tag
        ));
    }
    let installed = upsert_of(&event);
    if installed.surface == announced.surface {
        return Err("the replacement must get its own Surface identity".into());
    }
    // The announcement is the only queued slot, so the replacement's first
    // frame follows it without any further drawing.
    host.pump();
    let (frames, _) = drain_settled(&mut host);
    let first = frames.first().ok_or("the replacement delivered no frame")?;
    if first.surface != installed.surface
        || first.window_generation != installed.window_generation
        || first.frame_sequence != 1
    {
        return Err(format!(
            "the replacement's first frame left its generation: {}/{} seq {} vs {}/{}",
            first.surface,
            first.window_generation,
            first.frame_sequence,
            installed.surface,
            installed.window_generation
        ));
    }
    if pixel(first, 1, 1) != [0xFF, 0xFF, 0x00, 0x00] {
        return Err(format!(
            "the replacement's first frame shows {:?}",
            pixel(first, 1, 1)
        ));
    }
    Ok(())
}

// ------------------------------------------------------------ instance teardown

/// Stopping an instance with a delivered frame keeps its pixels readable,
/// drains the stream, and requires the token back before `xsv_destroy`.
pub fn teardown__outstanding_frame_delays_destroy_until_settled() -> Result<(), String> {
    let mut host = Host::create(PROFILE_CORE_MODERN, (64, 64), 16 << 20, 64, 1 << 20);
    let window = host.xid(2);
    create_opaque_window(&mut host, window, 24, 24)?;
    map(&mut host, window)?;
    host.pump();
    let record = skip_until(&mut host, TAG_FRAME)?;
    let token = unsafe { record.payload.frame.token };
    let sample = frame_of(&record).pixels.clone();
    // Across the teardown calls only the delivered pixels stay promised, so
    // they are re-read through their own pointer, not through the record.
    let (sample_ptr, sample_len) = unsafe {
        (
            record.payload.frame.pixels,
            record.payload.frame.byte_len as usize,
        )
    };
    // Another event stays queued behind the delivered frame.
    host.request(&core_wire::unmap_window(Order::Le, window))?;
    host.pump();

    assert_eq!(host.stop(), V2_OK, "stop");
    if host.next(size_of::<XsvEventV2>()).0 != V2_AGAIN {
        return Err("a stopped instance delivers no further events".into());
    }
    if host.destroy() != 4 {
        return Err("a delivered lease delays destroy with BUSY".into());
    }
    let reread = unsafe { std::slice::from_raw_parts(sample_ptr, sample_len) };
    if reread != sample.as_slice() {
        return Err("the delivered pixels changed during teardown".into());
    }
    if host.buffer_done(token, 1, -1) != V2_STALE {
        return Err("a stopped lease settles as STALE".into());
    }
    if host.buffer_done(token, 1, -1) != V2_NOT_FOUND {
        return Err("a settled token is not found again".into());
    }
    assert_eq!(host.destroy(), V2_OK, "destroy after the settlement");

    // A lease-preserving failure reported as XSV_FATAL by `xsv_dispatch` keeps
    // the same observable outcomes: no further events, the token still settles,
    // and destroy waits for it.
    let mut fatal = Host::create(PROFILE_CORE_MODERN, (64, 64), 16 << 20, 64, 1 << 20);
    let window = fatal.xid(2);
    create_opaque_window(&mut fatal, window, 24, 24)?;
    map(&mut fatal, window)?;
    fatal.pump();
    let record = skip_until(&mut fatal, TAG_FRAME)?;
    let token = unsafe { record.payload.frame.token };
    let sample = frame_of(&record).pixels.clone();
    // The fatal transition must clean up a queue that genuinely holds an
    // event: one notification is read to prove the queue works, and the
    // remapped window leaves a second one waiting across the fault.
    fatal.request(&core_wire::unmap_window(Order::Le, window))?;
    fatal.request(&core_wire::map_window(Order::Le, window))?;
    let (code, pending) = fatal.next(size_of::<XsvEventV2>());
    if code != V2_OK || !matches!(pending.header.tag, TAG_HIDE | TAG_UPSERT) {
        return Err(format!(
            "the fatal scenario needs a pending event, got {code} tag {}",
            pending.header.tag
        ));
    }
    // Reading a frame hands out a ticket, so the drain settles what it takes:
    // the queue must be empty, not merely unread, when the fault lands.
    loop {
        let (code, drained) = fatal.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            break;
        }
        if drained.header.tag == TAG_FRAME {
            let token = unsafe { drained.payload.frame.token };
            if fatal.buffer_done(token, 1, -1) != V2_OK {
                return Err("a drained frame did not settle".into());
            }
        }
    }
    fatal.request(&core_wire::unmap_window(Order::Le, window))?;
    fatal.request(&core_wire::map_window(Order::Le, window))?;
    // Controlled environment fault: the host lost the readiness descriptor the
    // instance borrows (C-19).  The number is closed once and never reused --
    // no descriptor is allocated between here and `destroy`, so the instance's
    // own teardown cannot close an unrelated resource.  The carrier tampers
    // with nothing else: the queue, the delivered ticket and the pixels stay as
    // the ABI left them.
    let poll_fd = xserver::xsv_poll_fd(fatal.instance);
    if poll_fd < 0 {
        return Err("the instance publishes no readiness descriptor".into());
    }
    // The readiness endpoint is gone (controlled environment fault).  The
    // number stays occupied by a carrier-owned descriptor, so the library's
    // teardown close can only reach that one, never a descriptor another
    // thread opened in the meantime.
    // SAFETY: `open` returns a new descriptor owned by this call.
    let owned = unsafe { open_quiet(c"/dev/null".as_ptr(), O_RDONLY) };
    if owned < 0 {
        return Err("the carrier could not open its replacement descriptor".into());
    }
    // SAFETY: `dup2` replaces the borrowed number with the carrier's descriptor
    // and closes what it referred to; the injection is that invalid endpoint.
    if unsafe { dup2(owned, poll_fd) } < 0 {
        // SAFETY: the descriptor is ours on this failure path.
        unsafe { close(owned) };
        return Err("the carrier could not install its replacement descriptor".into());
    }
    // SAFETY: `owned` was duplicated onto `poll_fd`.
    unsafe { close(owned) };
    let dispatch = xsv_dispatch(fatal.instance, 16);
    if dispatch != V2_FATAL {
        return Err(format!(
            "a failed readiness descriptor must dispatch as XSV_FATAL, got {dispatch}"
        ));
    }
    if fatal.next(size_of::<XsvEventV2>()).0 != V2_AGAIN {
        return Err("a fatal instance delivers no further events".into());
    }
    let reread = unsafe {
        std::slice::from_raw_parts(
            record.payload.frame.pixels,
            record.payload.frame.byte_len as usize,
        )
    };
    if reread != sample.as_slice() {
        return Err("the delivered pixels changed across the fatal transition".into());
    }
    if fatal.destroy() != V2_BUSY {
        return Err("a delivered lease delays destroy with BUSY".into());
    }
    if fatal.buffer_done(token, 1, -1) != V2_STALE {
        return Err("a fatal lease settles as STALE".into());
    }
    if fatal.buffer_done(token, 1, -1) != V2_NOT_FOUND {
        return Err("a settled fatal token is not found again".into());
    }
    assert_eq!(fatal.destroy(), V2_OK, "destroy after the fatal settlement");
    Ok(())
}

const O_RDONLY: i32 = 0;

extern "C" {
    fn close(fd: i32) -> i32;
    fn dup2(old: i32, new: i32) -> i32;
    #[link_name = "open"]
    fn open_quiet(path: *const i8, flags: i32, ...) -> i32;
}
