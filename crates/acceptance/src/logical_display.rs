//! Logical display acceptance carriers: host topology submission, pending
//! display decisions, RANDR/Xinerama projections, notifications, timeout and
//! hotplug degradation through the public ABI v2 and independent wire codecs.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::mem::{offset_of, size_of};
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use xserver::{
    set_test_monotonic_clock_ns, set_test_root_backing_allocation_failure,
    test_poll_timer_delay_ns, xsv_adopt_client, xsv_adopt_client_v2, xsv_create, xsv_create_v2,
    xsv_destroy, xsv_dispatch, xsv_inject_input, xsv_next_event_v2, xsv_poll_fd,
    xsv_resolve_display_config_v2, xsv_stop, xsv_submit_topology_v2, XsvConfig, XsvCreateConfigV2,
    XsvDisplayConfigV2, XsvEventV2, XsvInput, XsvInstance, XsvOutputV2, XsvTopologyV2,
};
use xserver_core::{ENABLED_RANDR, PROFILE_RANDR_LOGICAL};

use crate::core_wire;
use crate::randr_wire as randr;
use crate::wirebytes::{Order, Raw};

const COOKIE: &[u8] = b"logical-display-cookie";

/// `H = offsetof(xsv_event_v2, payload)` and the fixed record sizes.
const HEAD: usize = offset_of!(XsvEventV2, payload);
const OUTPUT_BYTES: usize = size_of::<XsvOutputV2>();
const TOPOLOGY_BYTES: usize = size_of::<XsvTopologyV2>();
const REQUEST_BYTES: usize = size_of::<xserver::XsvDisplayConfigRequestV2>();

const TAG_WINDOW_REQUEST: u32 = 1;
const TAG_WINDOW_CLOSE_REQUEST: u32 = 2;
const TAG_DISPLAY_CONFIG_REQUEST: u32 = 3;
const TAG_TOPOLOGY_CHANGED: u32 = 4;
const TAG_SURFACE_UPSERT: u32 = 5;
const TAG_SURFACE_HIDE: u32 = 6;
const TAG_SURFACE_DESTROY: u32 = 7;
const TAG_FRAME: u32 = 9;

const V2_OK: u32 = 0;
const V2_AGAIN: u32 = 1;
const V2_LIMIT: u32 = 2;
const V2_INVALID: u32 = 3;
const V2_STALE: u32 = 4;
const V2_NOT_FOUND: u32 = 5;

const STATUS_BUSY: u32 = 4;

const REQUEST_SET_CRTC: u32 = 1;
const REQUEST_SET_SCREEN_SIZE: u32 = 2;
const REQUEST_SET_OUTPUT_PRIMARY: u32 = 3;

const ERROR_BAD_REQUEST: u8 = 1;
const ERROR_BAD_VALUE: u8 = 2;
const ERROR_BAD_WINDOW: u8 = 3;
const ERROR_BAD_MATCH: u8 = 8;
const ERROR_BAD_ATOM: u8 = 5;
const ERROR_BAD_ACCESS: u8 = 10;
const ERROR_BAD_NAME: u8 = 15;
const ERROR_BAD_ALLOC: u8 = 11;
const ERROR_BAD_IMPLEMENTATION: u8 = 17;

const ROTATE_0: u16 = 1;
const ROTATE_90: u16 = 2;
const ROTATE_180: u16 = 4;
const ROTATE_270: u16 = 8;

const INPUT_MOTION: u32 = 1;
const INPUT_BUTTON_PRESS: u32 = 2;
const INPUT_ACTIVATE: u32 = 6;

// ---------------------------------------------------------------- time/poll

extern "C" {
    fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

fn poll_readable(fd: i32) -> bool {
    let mut entry = PollFd {
        fd,
        events: 1,
        revents: 0,
    };
    // SAFETY: one live pollfd record.
    let status = unsafe { poll(&mut entry, 1, 0) };
    status > 0 && entry.revents & 1 != 0
}

/// Wait briefly for the kernel timer to fire after the harness pins the
/// monotonic clock at a deadline.
fn wait_poll_readable(fd: i32) -> bool {
    for _ in 0..200 {
        if poll_readable(fd) {
            return true;
        }
        std::thread::sleep(Duration::from_micros(250));
    }
    false
}

fn sleep_for_ns(nanos: u64) {
    std::thread::sleep(Duration::from_nanos(nanos));
}

// --------------------------------------------------------------- ABI device

/// An ABI major 2 instance plus the host-side event reader.
struct Device {
    instance: *mut XsvInstance,
    poll: i32,
}

#[repr(C, align(8))]
struct EventStorage {
    bytes: [u8; size_of::<XsvEventV2>() + 64],
}

impl EventStorage {
    fn new(capacity: usize) -> Self {
        Self {
            bytes: [0u8; size_of::<XsvEventV2>() + 64],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct OutRec {
    id: u32,
    flags: u32,
    generation: u64,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    pixel_width: u32,
    pixel_height: u32,
    refresh: u32,
    scale_num: u32,
    scale_den: u32,
    rotation: u32,
}

#[derive(Clone, Debug)]
struct EventRec {
    tag: u32,
    instance_generation: u64,
    sequence: u64,
    request_id: u64,
    status: u32,
    payload_size: u32,
    fd_count: u32,
    monotonic_ns: u64,
    request_kind: Option<u32>,
    expected: Option<u64>,
    deadline: Option<u64>,
    topology_generation: Option<u64>,
    root: Option<[u32; 4]>,
    outputs: Vec<OutRec>,
}

unsafe fn raw_u32(ptr: *const u8, offset: usize) -> u32 {
    ptr.add(offset).cast::<u32>().read_unaligned()
}

unsafe fn raw_u64(ptr: *const u8, offset: usize) -> u64 {
    ptr.add(offset).cast::<u64>().read_unaligned()
}

unsafe fn raw_i32(ptr: *const u8, offset: usize) -> i32 {
    raw_u32(ptr, offset) as i32
}

fn decode_outputs(ptr: *const u8, count: usize) -> Vec<OutRec> {
    let mut outputs = Vec::with_capacity(count);
    for index in 0..count {
        let entry = unsafe { ptr.add(index * OUTPUT_BYTES) };
        assert_eq!(unsafe { raw_u32(entry, 0) }, OUTPUT_BYTES as u32);
        assert_eq!(unsafe { raw_u32(entry, 4) }, 2);
        assert_eq!(unsafe { raw_u32(entry, 64) }, 0);
        outputs.push(OutRec {
            id: unsafe { raw_u32(entry, 8) },
            flags: unsafe { raw_u32(entry, 12) },
            generation: unsafe { raw_u64(entry, 16) },
            x: unsafe { raw_i32(entry, 24) },
            y: unsafe { raw_i32(entry, 28) },
            width: unsafe { raw_u32(entry, 32) },
            height: unsafe { raw_u32(entry, 36) },
            pixel_width: unsafe { raw_u32(entry, 40) },
            pixel_height: unsafe { raw_u32(entry, 44) },
            refresh: unsafe { raw_u32(entry, 48) },
            scale_num: unsafe { raw_u32(entry, 52) },
            scale_den: unsafe { raw_u32(entry, 56) },
            rotation: unsafe { raw_u32(entry, 60) },
        });
    }
    outputs
}

impl Device {
    fn create(profiles: u64, root: (u32, u32, u32, u32), max_pending_events: u32) -> Self {
        Self::create_with(
            profiles,
            root,
            max_pending_events,
            64 * 1024 * 1024,
            262_144,
        )
    }

    fn create_with(
        profiles: u64,
        root: (u32, u32, u32, u32),
        max_pending_events: u32,
        max_bytes: u32,
        max_output_bytes: u32,
    ) -> Self {
        let mut config: XsvCreateConfigV2 = unsafe { std::mem::zeroed() };
        config.size = size_of::<XsvCreateConfigV2>() as u32;
        config.abi_version = 2;
        config.root_width = root.0;
        config.root_height = root.1;
        config.root_width_mm = root.2;
        config.root_height_mm = root.3;
        config.max_clients = 4;
        config.max_windows = 64;
        config.max_pixmaps = 64;
        config.max_bytes = max_bytes;
        config.max_pending_events = max_pending_events;
        config.max_fds = 16;
        config.max_xwm_resources = 64;
        config.max_request_units = 4096;
        config.max_output_bytes = max_output_bytes;
        config.max_queued_input = 64;
        config.cookie_len = COOKIE.len() as u32;
        config.format_count = 0;
        config.reserved = 0;
        config.enabled_profiles = profiles;
        config.max_buffer_bytes = 16 * 1024 * 1024;
        config.cookie = COOKIE.as_ptr();
        config.formats = std::ptr::null();
        let mut out: *mut XsvInstance = std::ptr::null_mut();
        assert_eq!(
            xsv_create_v2(&config, &mut out),
            V2_OK,
            "create v2 instance"
        );
        let poll = xsv_poll_fd(out);
        Self {
            instance: out,
            poll,
        }
    }

    fn set_clock(&self, now_ns: u64) {
        set_test_monotonic_clock_ns(self.instance, now_ns);
    }

    fn set_root_allocation_failure(&self, fail: bool) {
        set_test_root_backing_allocation_failure(self.instance, fail);
    }

    fn timer_delay_ns(&self) -> Option<u64> {
        test_poll_timer_delay_ns(self.instance)
    }

    fn adopt(&self, order: Order) -> WireClient {
        let (server_end, client_end) = UnixStream::pair().expect("socketpair");
        client_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        assert_eq!(
            xsv_adopt_client_v2(self.instance, server_end.into_raw_fd(), 1),
            V2_OK,
            "adopt application"
        );
        self.finish_adopt(client_end, order)
    }

    fn adopt_v1(&self, order: Order) -> WireClient {
        let (server_end, client_end) = UnixStream::pair().expect("socketpair");
        client_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        assert_eq!(
            xsv_adopt_client(self.instance, server_end.into_raw_fd()),
            0,
            "adopt v1 application"
        );
        self.finish_adopt(client_end, order)
    }

    fn finish_adopt(&self, mut client_end: UnixStream, order: Order) -> WireClient {
        client_end
            .write_all(&crate::session::setup_request(order, COOKIE))
            .expect("write setup");
        self.pump();
        let setup = read_setup(&mut client_end, order);
        assert_eq!(setup[0], 1, "setup succeeds");
        let vendor_len = order.u16(&setup[24..26]) as usize;
        let formats_len = setup[29] as usize;
        let screens = 40 + vendor_len.div_ceil(4) * 4 + formats_len * 8;
        let base = order.u32(&setup[12..16]);
        let root = order.u32(&setup[screens..screens + 4]);
        let width = order.u16(&setup[screens + 20..screens + 22]);
        let height = order.u16(&setup[screens + 22..screens + 24]);
        client_end.set_nonblocking(true).expect("nonblocking");
        WireClient {
            stream: client_end,
            order,
            base,
            root,
            width,
            height,
            requests: 0,
            full_requests: 0,
            pending: Vec::new(),
            replies: VecDeque::new(),
            errors: VecDeque::new(),
            events: VecDeque::new(),
            packets: VecDeque::new(),
        }
    }

    fn pump(&self) {
        for _ in 0..128 {
            assert_eq!(xsv_dispatch(self.instance, 4096), 0, "dispatch");
        }
    }

    fn submit(&self, expected: u64, generation: u64, root: [u32; 4], outputs: &[OutRec]) -> u32 {
        let converted: Vec<XsvOutputV2> = outputs.iter().map(output_to_abi).collect();
        let ptr = if converted.is_empty() {
            std::ptr::null()
        } else {
            converted.as_ptr()
        };
        let topology = XsvTopologyV2 {
            size: TOPOLOGY_BYTES as u32,
            abi_version: 2,
            output_count: converted.len() as u32,
            reserved: 0,
            topology_generation: generation,
            root_width: root[0],
            root_height: root[1],
            root_width_mm: root[2],
            root_height_mm: root[3],
            outputs: ptr,
        };
        let status = xsv_submit_topology_v2(self.instance, expected, &topology);
        drop(converted);
        status
    }

    fn submit_raw(
        &self,
        expected: u64,
        generation: u64,
        root: [u32; 4],
        outputs: &[XsvOutputV2],
        reserved: u32,
        outputs_null: bool,
    ) -> u32 {
        let ptr = if outputs.is_empty() || outputs_null {
            std::ptr::null()
        } else {
            outputs.as_ptr()
        };
        let topology = XsvTopologyV2 {
            size: TOPOLOGY_BYTES as u32,
            abi_version: 2,
            output_count: outputs.len() as u32,
            reserved,
            topology_generation: generation,
            root_width: root[0],
            root_height: root[1],
            root_width_mm: root[2],
            root_height_mm: root[3],
            outputs: ptr,
        };
        xsv_submit_topology_v2(self.instance, expected, &topology)
    }

    fn resolve(
        &self,
        decision: u32,
        request_id: u64,
        expected: u64,
        new_generation: u64,
        outputs: &[OutRec],
    ) -> u32 {
        let converted: Vec<XsvOutputV2> = outputs.iter().map(output_to_abi).collect();
        let ptr = if converted.is_empty() {
            std::ptr::null()
        } else {
            converted.as_ptr()
        };
        let record = XsvDisplayConfigV2 {
            size: size_of::<XsvDisplayConfigV2>() as u32,
            abi_version: 2,
            decision,
            output_count: converted.len() as u32,
            request_id,
            expected_topology_generation: expected,
            new_topology_generation: new_generation,
            outputs: ptr,
        };
        let status = xsv_resolve_display_config_v2(self.instance, &record);
        drop(converted);
        status
    }

    fn resolve_raw(
        &self,
        decision: u32,
        request_id: u64,
        expected: u64,
        new_generation: u64,
        outputs: &[XsvOutputV2],
        output_count: u32,
        outputs_null: bool,
    ) -> u32 {
        let ptr = if outputs.is_empty() || outputs_null {
            std::ptr::null()
        } else {
            outputs.as_ptr()
        };
        let record = XsvDisplayConfigV2 {
            size: size_of::<XsvDisplayConfigV2>() as u32,
            abi_version: 2,
            decision,
            output_count,
            request_id,
            expected_topology_generation: expected,
            new_topology_generation: new_generation,
            outputs: ptr,
        };
        xsv_resolve_display_config_v2(self.instance, &record)
    }

    fn next(&self, capacity: usize) -> (u32, Option<EventRec>) {
        assert!(capacity >= HEAD);
        let mut storage = EventStorage::new(capacity);
        // SAFETY: aligned writable record of `size_of::<XsvEventV2>() + 64`.
        unsafe {
            let base = storage.bytes.as_mut_ptr();
            base.cast::<u32>().write_unaligned(capacity as u32);
            base.add(4).cast::<u32>().write_unaligned(2);
        }
        // SAFETY: storage is aligned and sized for one event record.
        let code = xsv_next_event_v2(self.instance, storage.bytes.as_mut_ptr() as *mut XsvEventV2);
        if code != V2_OK {
            return (code, None);
        }
        let ptr = storage.bytes.as_ptr();
        // SAFETY: ABI wrote the event record into aligned caller storage.
        let tag = unsafe { raw_u32(ptr, 8) };
        let mut event = EventRec {
            tag,
            instance_generation: unsafe { raw_u64(ptr, 16) },
            sequence: unsafe { raw_u64(ptr, 24) },
            request_id: unsafe { raw_u64(ptr, 32) },
            status: unsafe { raw_u32(ptr, 68) },
            payload_size: unsafe { raw_u32(ptr, 72) },
            fd_count: unsafe { raw_u32(ptr, 76) },
            monotonic_ns: unsafe { raw_u64(ptr, 80) },
            request_kind: None,
            expected: None,
            deadline: None,
            topology_generation: None,
            root: None,
            outputs: Vec::new(),
        };
        match tag {
            TAG_DISPLAY_CONFIG_REQUEST => {
                assert_eq!(unsafe { raw_u32(ptr, HEAD) } as usize, REQUEST_BYTES);
                assert_eq!(unsafe { raw_u32(ptr, HEAD + 4) }, 2);
                let count = unsafe { raw_u32(ptr, HEAD + 12) } as usize;
                event.request_kind = Some(unsafe { raw_u32(ptr, HEAD + 8) });
                event.request_id = unsafe { raw_u64(ptr, HEAD + 16) };
                event.expected = Some(unsafe { raw_u64(ptr, HEAD + 24) });
                event.deadline = Some(unsafe { raw_u64(ptr, HEAD + 32) });
                let outputs_ptr = unsafe { raw_u64(ptr, HEAD + 40) } as *const u8;
                event.root = Some([
                    unsafe { raw_u32(ptr, HEAD + 48) },
                    unsafe { raw_u32(ptr, HEAD + 52) },
                    unsafe { raw_u32(ptr, HEAD + 56) },
                    unsafe { raw_u32(ptr, HEAD + 60) },
                ]);
                assert_eq!(outputs_ptr.is_null(), count == 0);
                event.outputs = if count == 0 {
                    Vec::new()
                } else {
                    decode_outputs(outputs_ptr, count)
                };
            }
            TAG_TOPOLOGY_CHANGED => {
                assert_eq!(unsafe { raw_u32(ptr, HEAD) } as usize, TOPOLOGY_BYTES);
                assert_eq!(unsafe { raw_u32(ptr, HEAD + 4) }, 2);
                let count = unsafe { raw_u32(ptr, HEAD + 8) } as usize;
                assert_eq!(unsafe { raw_u32(ptr, HEAD + 12) }, 0);
                event.topology_generation = Some(unsafe { raw_u64(ptr, HEAD + 16) });
                event.root = Some([
                    unsafe { raw_u32(ptr, HEAD + 24) },
                    unsafe { raw_u32(ptr, HEAD + 28) },
                    unsafe { raw_u32(ptr, HEAD + 32) },
                    unsafe { raw_u32(ptr, HEAD + 36) },
                ]);
                let outputs_ptr = unsafe { raw_u64(ptr, HEAD + 40) } as *const u8;
                assert_eq!(outputs_ptr.is_null(), count == 0);
                event.outputs = if count == 0 {
                    Vec::new()
                } else {
                    decode_outputs(outputs_ptr, count)
                };
            }
            _ => {}
        }
        (code, Some(event))
    }

    fn expect_event(&self) -> EventRec {
        let (code, event) = self.next(size_of::<XsvEventV2>());
        assert_eq!(code, V2_OK, "expected one delivered event, got {code}");
        event.expect("event decoded")
    }

    fn assert_no_event(&self) {
        let (code, _) = self.next(HEAD + REQUEST_BYTES + OUTPUT_BYTES * 4);
        assert_eq!(code, V2_AGAIN, "event queue must be empty");
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = xsv_stop(self.instance);
        let _ = xsv_destroy(self.instance);
    }
}

fn output_to_abi(output: &OutRec) -> XsvOutputV2 {
    XsvOutputV2 {
        size: OUTPUT_BYTES as u32,
        abi_version: 2,
        output_id: output.id,
        flags: output.flags,
        generation: output.generation,
        x: output.x,
        y: output.y,
        width: output.width,
        height: output.height,
        pixel_width: output.pixel_width,
        pixel_height: output.pixel_height,
        refresh_millihz: output.refresh,
        scale_num: output.scale_num,
        scale_den: output.scale_den,
        rotation: output.rotation,
        reserved: 0,
    }
}

fn read_setup(stream: &mut UnixStream, order: Order) -> Vec<u8> {
    let mut head = [0u8; 8];
    stream.read_exact(&mut head).expect("setup head");
    let units = order.u16(&head[6..8]) as usize;
    let mut body = vec![0u8; units * 4];
    stream.read_exact(&mut body).expect("setup body");
    let mut all = head.to_vec();
    all.extend_from_slice(&body);
    all
}

// --------------------------------------------------------------- wire client

struct WireClient {
    stream: UnixStream,
    order: Order,
    base: u32,
    root: u32,
    width: u16,
    height: u16,
    requests: u16,
    /// Unwrapped request count on this connection (logical-display ABI sequence).
    full_requests: u64,
    pending: Vec<u8>,
    replies: VecDeque<Vec<u8>>,
    errors: VecDeque<Vec<u8>>,
    events: VecDeque<Vec<u8>>,
    packets: VecDeque<Vec<u8>>,
}

impl WireClient {
    fn sequence(&self) -> u16 {
        self.requests
    }

    fn send(&mut self, request: &[u8]) -> u16 {
        let mut written = 0;
        while written < request.len() {
            match self.stream.write(&request[written..]) {
                Ok(0) => std::thread::sleep(Duration::from_millis(1)),
                Ok(count) => written += count,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(error) => panic!("write request: {error}"),
            }
        }
        self.requests = self.requests.wrapping_add(1);
        self.full_requests += 1;
        self.requests
    }

    /// Send sequence-advancing requests without replies, pumping so the
    /// server keeps draining the client-to-server direction.
    fn send_noops(&mut self, device: &Device, count: u64) {
        let request = core_wire::change_window_attributes(
            self.order,
            self.root,
            &core_wire::WindowAttributes::default(),
        );
        let mut sent = 0;
        while sent < count {
            let chunk = (count - sent).min(256);
            for _ in 0..chunk {
                self.send(&request);
            }
            sent += chunk;
            device.pump();
        }
    }

    fn drain(&mut self) {
        let mut chunk = [0u8; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => self.pending.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => panic!("read socket: {error}"),
            }
        }
        while let Some(packet) = self.take_packet() {
            self.packets.push_back(packet.clone());
            match packet[0] {
                0 => self.errors.push_back(packet),
                1 => self.replies.push_back(packet),
                _ => self.events.push_back(packet),
            }
        }
    }

    fn take_packet(&mut self) -> Option<Vec<u8>> {
        if self.pending.len() < 4 {
            return None;
        }
        let kind = self.pending[0];
        let length = if kind == 1 {
            if self.pending.len() < 8 {
                return None;
            }
            32 + self.order.u32(&self.pending[4..8]) as usize * 4
        } else {
            32
        };
        if self.pending.len() < length {
            return None;
        }
        let rest = self.pending.split_off(length);
        Some(std::mem::replace(&mut self.pending, rest))
    }

    fn pump(&mut self, device: &Device) {
        device.pump();
        self.drain();
    }

    fn reply(&mut self, device: &Device, request: &[u8]) -> Vec<u8> {
        self.send(request);
        self.pump(device);
        self.pop_reply()
    }

    fn pop_reply(&mut self) -> Vec<u8> {
        self.replies.pop_front().expect("expected one reply packet")
    }

    fn error(&mut self, device: &Device, request: &[u8]) -> ErrorPacket {
        self.send(request);
        self.pump(device);
        self.pop_error()
    }

    fn pop_error(&mut self) -> ErrorPacket {
        let packet = self.errors.pop_front().expect("expected one error packet");
        assert_eq!(packet[0], 0);
        ErrorPacket {
            code: packet[1],
            sequence: self.order.u16(&packet[2..4]),
            bad_value: self.order.u32(&packet[4..8]),
            minor: self.order.u16(&packet[8..10]),
            major: packet[10],
        }
    }

    fn pop_event(&mut self) -> Option<Vec<u8>> {
        self.events.pop_front()
    }

    fn pop_packet(&mut self) -> Vec<u8> {
        self.packets.pop_front().expect("expected one wire packet")
    }

    fn query_major(&mut self, device: &Device, name: &[u8]) -> Option<(u8, u8, u8)> {
        let reply = self.reply(
            device,
            &crate::session::query_extension_request(self.order, name),
        );
        if reply[8] == 0 {
            return None;
        }
        Some((reply[9], reply[10], reply[11]))
    }

    fn xid(&self, index: u32) -> u32 {
        self.base | index
    }

    fn intern(&mut self, device: &Device, name: &[u8]) -> u32 {
        let reply = self.reply(device, &core_wire::intern_atom(self.order, false, name));
        core_wire::parse_intern_atom_reply(self.order, &reply)
    }
}

#[derive(Debug)]
struct ErrorPacket {
    code: u8,
    sequence: u16,
    bad_value: u32,
    minor: u16,
    major: u8,
}

// ----------------------------------------------------------- wire builders

fn write_request(order: Order, major: u8, minor: u8, units: u16, body: Raw) -> Vec<u8> {
    randr::request(order, major, minor, units, body)
}

fn set_crtc_config(
    order: Order,
    major: u8,
    crtc: u32,
    timestamp: u32,
    config_timestamp: u32,
    x: i16,
    y: i16,
    mode: u32,
    rotation: u16,
    outputs: &[u32],
) -> Vec<u8> {
    let mut body = Raw::new()
        .u32(order, crtc)
        .u32(order, timestamp)
        .u32(order, config_timestamp)
        .i16(order, x)
        .i16(order, y)
        .u32(order, mode)
        .u16(order, rotation)
        .pad(2);
    for output in outputs {
        body = body.u32(order, *output);
    }
    write_request(order, major, 21, 7 + outputs.len() as u16, body)
}

fn set_screen_size(
    order: Order,
    major: u8,
    window: u32,
    width: u16,
    height: u16,
    mm_width: u32,
    mm_height: u32,
) -> Vec<u8> {
    write_request(
        order,
        major,
        7,
        5,
        Raw::new()
            .u32(order, window)
            .u16(order, width)
            .u16(order, height)
            .u32(order, mm_width)
            .u32(order, mm_height),
    )
}

fn set_output_primary(order: Order, major: u8, window: u32, output: u32) -> Vec<u8> {
    write_request(
        order,
        major,
        30,
        3,
        Raw::new().u32(order, window).u32(order, output),
    )
}

fn xinerama_query_version(order: Order, major: u8) -> Vec<u8> {
    write_request(order, major, 0, 2, Raw::new().u8(1).u8(1).pad(2))
}

fn xinerama_get_state(order: Order, major: u8, window: u32) -> Vec<u8> {
    write_request(order, major, 1, 2, Raw::new().u32(order, window))
}

fn xinerama_get_screen_count(order: Order, major: u8, window: u32) -> Vec<u8> {
    write_request(order, major, 2, 2, Raw::new().u32(order, window))
}

fn xinerama_get_screen_size(order: Order, major: u8, window: u32, screen: u32) -> Vec<u8> {
    write_request(
        order,
        major,
        3,
        3,
        Raw::new().u32(order, window).u32(order, screen),
    )
}

fn xinerama_is_active(order: Order, major: u8) -> Vec<u8> {
    write_request(order, major, 4, 1, Raw::new())
}

fn xinerama_query_screens(order: Order, major: u8) -> Vec<u8> {
    write_request(order, major, 5, 1, Raw::new())
}

fn parse_xinerama_query_screens(order: Order, reply: &[u8]) -> Vec<(i16, i16, u16, u16)> {
    let count = order.u32(&reply[8..12]) as usize;
    assert_eq!(reply.len(), 32 + count * 8);
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let at = 32 + index * 8;
        out.push((
            order.u16(&reply[at..at + 2]) as i16,
            order.u16(&reply[at + 2..at + 4]) as i16,
            order.u16(&reply[at + 4..at + 6]),
            order.u16(&reply[at + 6..at + 8]),
        ));
    }
    out
}

// ------------------------------------------------------------- outputs

fn out(
    id: u32,
    generation: u64,
    flags: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    pixel: (u32, u32),
    refresh: u32,
    scale: (u32, u32),
    rotation: u32,
) -> OutRec {
    OutRec {
        id,
        flags,
        generation,
        x,
        y,
        width,
        height,
        pixel_width: pixel.0,
        pixel_height: pixel.1,
        refresh,
        scale_num: scale.0,
        scale_den: scale.1,
        rotation,
    }
}

/// Generation 2 multi-output fixture: output 40 primary at (-1920, 0) and
/// output 41 active non-primary at (0, -360) with scale 2/1.
fn initial_outputs() -> Vec<OutRec> {
    vec![
        out(
            40,
            2,
            0x7,
            -1920,
            0,
            1920,
            1080,
            (1920, 1080),
            60000,
            (1, 1),
            0,
        ),
        out(
            41,
            2,
            0x3,
            0,
            -360,
            1280,
            720,
            (2560, 1440),
            60000,
            (2, 1),
            0,
        ),
    ]
}

const INITIAL_ROOT: [u32; 4] = [3200, 1440, 0, 0];

fn initial_device(profiles: u64) -> Device {
    let device = Device::create(profiles, (1920, 1080, 0, 0), 16);
    assert_eq!(
        device.submit(1, 2, INITIAL_ROOT, &initial_outputs()),
        V2_OK,
        "generation 2 submission"
    );
    let event = device.expect_event();
    assert_eq!(event.tag, TAG_TOPOLOGY_CHANGED);
    device
}

fn drain_lifecycle(device: &Device) {
    loop {
        let (code, event) = device.next(size_of::<XsvEventV2>());
        if code != V2_OK {
            assert_eq!(code, V2_AGAIN);
            break;
        }
        let event = event.expect("event");
        assert!(
            matches!(
                event.tag,
                TAG_SURFACE_UPSERT | TAG_SURFACE_HIDE | TAG_SURFACE_DESTROY | TAG_FRAME
            ),
            "unexpected event tag {} while draining",
            event.tag
        );
    }
}

// ---------------------------------------------------------------- test cases

/// Initial snapshot, host submission validation and tag 4 capacity
/// (C-X06-ABI, C-X06-OUTPUT).
pub fn initial_snapshot_and_submission() {
    let device = Device::create(PROFILE_RANDR_LOGICAL, (1920, 1080, 0, 0), 8);
    // Creation produces no TOPOLOGY_CHANGED event.
    device.assert_no_event();

    // Wrong expected generation is stale.
    assert_eq!(
        device.submit(9, 2, INITIAL_ROOT, &initial_outputs()),
        V2_STALE
    );
    // Invalid output flags (PRIMARY without ACTIVE), unknown flag bits,
    // unsorted IDs and the wrong logical width are invalid and keep gen 1.
    let mut invalid = initial_outputs();
    invalid[1].flags = 0x4;
    assert_eq!(device.submit(1, 2, INITIAL_ROOT, &invalid), V2_INVALID);
    let mut invalid = initial_outputs();
    invalid[1].flags = 0x8;
    assert_eq!(device.submit(1, 2, INITIAL_ROOT, &invalid), V2_INVALID);
    let mut invalid = initial_outputs();
    invalid.reverse();
    assert_eq!(device.submit(1, 2, INITIAL_ROOT, &invalid), V2_INVALID);
    let mut invalid = initial_outputs();
    invalid[1].width = 1440;
    assert_eq!(device.submit(1, 2, INITIAL_ROOT, &invalid), V2_INVALID);
    // Non-zero reserved field in the topology record is invalid.
    let converted: Vec<XsvOutputV2> = initial_outputs().iter().map(output_to_abi).collect();
    assert_eq!(
        device.submit_raw(1, 2, INITIAL_ROOT, &converted, 1, false),
        V2_INVALID
    );
    device.assert_no_event();

    // A longer input record size is accepted; the exact fixed prefix drives
    // the layout.
    let valid: Vec<XsvOutputV2> = initial_outputs().iter().map(output_to_abi).collect();
    assert_eq!(
        device.submit_raw(1, 2, INITIAL_ROOT, &valid, 0, false),
        V2_OK
    );
    // Short capacity is LIMIT and leaves tag 4 queued.
    let (code, event) = device.next(HEAD + TOPOLOGY_BYTES - 1);
    assert_eq!(code, V2_LIMIT);
    assert!(event.is_none());
    let event = device.expect_event();
    assert_eq!(event.tag, TAG_TOPOLOGY_CHANGED);
    assert_eq!(
        event.payload_size,
        TOPOLOGY_BYTES as u32 + 2 * OUTPUT_BYTES as u32
    );
    assert_eq!(event.sequence, 0);
    assert_eq!(event.request_id, 0);
    assert_eq!(event.status, 0);
    assert_eq!(event.fd_count, 0);
    assert_eq!(event.topology_generation, Some(2));
    assert_eq!(event.root, Some(INITIAL_ROOT));
    assert_eq!(event.outputs, initial_outputs());

    // Not enabled profile or v1 instance refuses the call without reading.
    let core_only = Device::create(0, (1024, 768, 0, 0), 8);
    assert_eq!(
        core_only.submit(1, 2, INITIAL_ROOT, &initial_outputs()),
        V2_INVALID
    );

    let mut v1_config = V1Config {
        size: 64,
        abi_version: 1,
        root_width: 1024,
        root_height: 768,
        max_clients: 4,
        max_request_units: 4096,
        max_pixmap_bytes: 16 * 1024 * 1024,
        max_surfaces: 8,
        frame_credit: 2,
        max_leases: 8,
        max_queued_input: 8,
        max_output_bytes: 65536,
        cookie: COOKIE.as_ptr(),
        cookie_len: COOKIE.len() as u32,
        reserved: 0,
    };
    let mut v1: *mut XsvInstance = std::ptr::null_mut();
    assert_eq!(
        xsv_create(
            (&mut v1_config as *mut V1Config).cast::<XsvConfig>(),
            &mut v1
        ),
        0,
        "v1 create"
    );
    let converted: Vec<XsvOutputV2> = initial_outputs().iter().map(output_to_abi).collect();
    let topology = XsvTopologyV2 {
        size: TOPOLOGY_BYTES as u32,
        abi_version: 2,
        output_count: converted.len() as u32,
        reserved: 0,
        topology_generation: 2,
        root_width: INITIAL_ROOT[0],
        root_height: INITIAL_ROOT[1],
        root_width_mm: 0,
        root_height_mm: 0,
        outputs: converted.as_ptr(),
    };
    assert_eq!(xsv_submit_topology_v2(v1, 1, &topology), V2_INVALID);
    assert_eq!(xsv_stop(v1), 0);
    assert_eq!(xsv_destroy(v1), 0);
}

#[repr(C)]
struct V1Config {
    size: u32,
    abi_version: u32,
    root_width: u32,
    root_height: u32,
    max_clients: u32,
    max_request_units: u32,
    max_pixmap_bytes: u32,
    max_surfaces: u32,
    frame_credit: u32,
    max_leases: u32,
    max_queued_input: u32,
    max_output_bytes: u32,
    cookie: *const u8,
    cookie_len: u32,
    reserved: u32,
}

#[derive(Debug, PartialEq, Eq)]
enum RandrEvent {
    ScreenChange {
        timestamp: u32,
        config_timestamp: u32,
        root: u32,
        request_window: u32,
        width: u16,
        height: u16,
        mwidth: u16,
        mheight: u16,
    },
    CrtcChange {
        timestamp: u32,
        window: u32,
        crtc: u32,
        mode: u32,
        rotation: u16,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    },
    OutputChange {
        timestamp: u32,
        config_timestamp: u32,
        window: u32,
        output: u32,
        crtc: u32,
        mode: u32,
        rotation: u16,
        connection: u8,
    },
    OutputProperty {
        window: u32,
        output: u32,
        atom: u32,
        timestamp: u32,
        status: u8,
    },
    Other,
}

fn parse_randr_event(order: Order, event_base: u8, packet: &[u8]) -> RandrEvent {
    assert_eq!(packet.len(), 32);
    if packet[0] == event_base {
        return RandrEvent::ScreenChange {
            timestamp: order.u32(&packet[4..8]),
            config_timestamp: order.u32(&packet[8..12]),
            root: order.u32(&packet[12..16]),
            request_window: order.u32(&packet[16..20]),
            width: order.u16(&packet[24..26]),
            height: order.u16(&packet[26..28]),
            mwidth: order.u16(&packet[28..30]),
            mheight: order.u16(&packet[30..32]),
        };
    }
    if packet[0] != event_base + 1 {
        return RandrEvent::Other;
    }
    match packet[1] {
        0 => RandrEvent::CrtcChange {
            timestamp: order.u32(&packet[4..8]),
            window: order.u32(&packet[8..12]),
            crtc: order.u32(&packet[12..16]),
            mode: order.u32(&packet[16..20]),
            rotation: order.u16(&packet[20..22]),
            x: order.u16(&packet[24..26]) as i16,
            y: order.u16(&packet[26..28]) as i16,
            width: order.u16(&packet[28..30]),
            height: order.u16(&packet[30..32]),
        },
        1 => RandrEvent::OutputChange {
            timestamp: order.u32(&packet[4..8]),
            config_timestamp: order.u32(&packet[8..12]),
            window: order.u32(&packet[12..16]),
            output: order.u32(&packet[16..20]),
            crtc: order.u32(&packet[20..24]),
            mode: order.u32(&packet[24..28]),
            rotation: order.u16(&packet[28..30]),
            connection: packet[30],
        },
        2 => RandrEvent::OutputProperty {
            window: order.u32(&packet[4..8]),
            output: order.u32(&packet[8..12]),
            atom: order.u32(&packet[12..16]),
            timestamp: order.u32(&packet[16..20]),
            status: packet[20],
        },
        _ => RandrEvent::Other,
    }
}

fn pop_randr_event(client: &mut WireClient, order: Order, event_base: u8) -> RandrEvent {
    let packet = client.pop_event().expect("expected one RANDR event");
    parse_randr_event(order, event_base, &packet)
}

fn mode_names(res: &randr::Resources) -> Vec<String> {
    let mut offset = 0;
    let mut names = Vec::new();
    for mode in &res.modes {
        let len = mode.name_len as usize;
        names.push(String::from_utf8(res.names[offset..offset + len].to_vec()).expect("mode name"));
        offset += len;
    }
    assert_eq!(offset, res.names.len());
    names
}

/// Same-generation RANDR and Xinerama projections (C-X06-QUERY).
pub fn same_generation_projections() {
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let mut client = device.adopt(order);
        let (randr_major, event_base, _) = client.query_major(&device, b"RANDR").expect("RANDR");
        let (xin_major, _, _) = client.query_major(&device, b"XINERAMA").expect("XINERAMA");

        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, randr_major, client.root),
        );
        let res = randr::resources(order, &reply);
        assert_eq!(res.crtcs.len(), 2, "two CRTCs");
        assert_eq!(res.outputs.len(), 2, "two outputs");
        assert_eq!(
            mode_names(&res),
            vec!["1920x1080@60000mHz", "2560x1440@60000mHz"]
        );
        assert_ne!(res.timestamp, 0);
        assert_eq!(res.timestamp, res.config_timestamp);
        let stamp = res.timestamp;
        let primary_crtc = res.crtcs[0];
        let secondary_crtc = res.crtcs[1];
        let primary_output = res.outputs[0];
        let secondary_output = res.outputs[1];
        let mode1920 = res.modes[0].id;
        let mode2560 = res.modes[1].id;
        for mode in &res.modes {
            assert_eq!(mode.dot_clock, 0);
            assert_eq!(mode.mode_flags, 0);
        }

        let reply = client.reply(
            &device,
            &randr::get_screen_resources(order, randr_major, client.root),
        );
        let full = randr::resources(order, &reply);
        assert_eq!(full.crtcs, res.crtcs);
        assert_eq!(full.outputs, res.outputs);
        assert_eq!(mode_names(&full), mode_names(&res));

        // Output names and links.
        let reply = client.reply(
            &device,
            &randr::get_output_info(order, randr_major, primary_output, stamp),
        );
        let info = randr::output_info(order, &reply);
        assert_eq!(info.status, 0);
        assert_eq!(info.timestamp, stamp);
        assert_eq!(info.crtc, primary_crtc);
        assert_eq!(info.mm_width, 0);
        assert_eq!(info.mm_height, 0);
        assert_eq!(info.connection, 0);
        assert_eq!(info.subpixel_order, 0);
        assert_eq!(info.num_preferred, 1);
        assert_eq!(info.crtcs, vec![primary_crtc]);
        assert_eq!(info.modes, vec![mode1920, mode2560]);
        assert_eq!(info.name, b"X11-40");
        let reply = client.reply(
            &device,
            &randr::get_output_info(order, randr_major, secondary_output, stamp),
        );
        let info = randr::output_info(order, &reply);
        assert_eq!(info.crtc, secondary_crtc);
        assert_eq!(info.modes, vec![mode2560, mode1920]);
        assert_eq!(info.name, b"X11-41");
        // A stale configuration timestamp answers InvalidConfigTime with the
        // current stamp and empty fields.
        let reply = client.reply(
            &device,
            &randr::get_output_info(order, randr_major, primary_output, stamp.wrapping_add(1)),
        );
        let info = randr::output_info(order, &reply);
        assert_eq!(info.status, 1);
        assert_eq!(info.timestamp, stamp);
        assert_eq!(info.crtc, 0);
        assert!(info.crtcs.is_empty());
        assert!(info.modes.is_empty());
        assert!(info.name.is_empty());

        let reply = client.reply(
            &device,
            &randr::get_crtc_info(order, randr_major, primary_crtc, stamp),
        );
        let crtc = randr::crtc_info(order, &reply);
        assert_eq!(crtc.status, 0);
        assert_eq!(crtc.timestamp, stamp);
        assert_eq!(
            (crtc.x, crtc.y, crtc.width, crtc.height),
            (0, 360, 1920, 1080)
        );
        assert_eq!(crtc.mode, mode1920);
        assert_eq!(crtc.rotation, ROTATE_0);
        assert_eq!(
            crtc.rotations,
            ROTATE_0 | ROTATE_90 | ROTATE_180 | ROTATE_270
        );
        assert_eq!(crtc.outputs, vec![primary_output]);
        assert_eq!(crtc.possible, vec![primary_output]);
        let reply = client.reply(
            &device,
            &randr::get_crtc_info(order, randr_major, secondary_crtc, stamp),
        );
        let crtc = randr::crtc_info(order, &reply);
        assert_eq!(
            (crtc.x, crtc.y, crtc.width, crtc.height),
            (1920, 0, 1280, 720)
        );
        assert_eq!(crtc.mode, mode2560);
        assert_eq!(crtc.outputs, vec![secondary_output]);
        assert_eq!(crtc.possible, vec![secondary_output]);
        let reply = client.reply(
            &device,
            &randr::get_crtc_info(order, randr_major, primary_crtc, stamp.wrapping_add(1)),
        );
        let crtc = randr::crtc_info(order, &reply);
        assert_eq!(crtc.status, 1);
        assert_eq!(crtc.timestamp, stamp);
        assert_eq!((crtc.x, crtc.y, crtc.width, crtc.height), (0, 0, 0, 0));
        assert_eq!(crtc.mode, 0);
        assert!(crtc.outputs.is_empty());
        assert!(crtc.possible.is_empty());

        // Monitors and primary.
        let primary_name_atom = client.intern(&device, b"X11-40");
        let secondary_name_atom = client.intern(&device, b"X11-41");
        let reply = client.reply(
            &device,
            &randr::get_monitors(order, randr_major, client.root, 0),
        );
        let mons = randr::monitors(order, &reply);
        assert_eq!(mons.timestamp, stamp);
        assert_eq!(mons.n_monitors, 2);
        assert_eq!(mons.n_outputs, 2);
        assert_eq!(mons.monitors[0].name, primary_name_atom);
        assert_eq!(mons.monitors[0].primary, 1);
        assert_eq!(mons.monitors[0].automatic, 1);
        assert_eq!(mons.monitors[0].outputs, vec![primary_output]);
        assert_eq!(
            (
                mons.monitors[0].x,
                mons.monitors[0].y,
                mons.monitors[0].width,
                mons.monitors[0].height
            ),
            (0, 360, 1920, 1080)
        );
        assert_eq!(mons.monitors[1].name, secondary_name_atom);
        assert_eq!(mons.monitors[1].primary, 0);
        assert_eq!(mons.monitors[1].outputs, vec![secondary_output]);
        assert_eq!(
            (
                mons.monitors[1].x,
                mons.monitors[1].y,
                mons.monitors[1].width,
                mons.monitors[1].height
            ),
            (1920, 0, 1280, 720)
        );
        let reply = client.reply(
            &device,
            &randr::get_output_primary(order, randr_major, client.root),
        );
        assert_eq!(order.u32(&reply[8..12]), primary_output);

        // XSV_SCALE property.
        let reply = client.reply(
            &device,
            &randr::list_output_properties(order, randr_major, secondary_output),
        );
        let atoms = randr::output_property_atoms(order, &reply);
        let scale = client.intern(&device, b"XSV_SCALE");
        assert_eq!(atoms, vec![scale]);
        let reply = client.reply(
            &device,
            &randr::query_output_property(order, randr_major, secondary_output, scale),
        );
        assert_eq!(reply[8], 0, "pending");
        assert_eq!(reply[9], 0, "range");
        assert_eq!(reply[10], 1, "immutable");
        assert_eq!(order.u32(&reply[4..8]), 0, "no validValues");
        let cardinal = client.intern(&device, b"CARDINAL");
        let data = {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&order.put_u32(2));
            bytes.extend_from_slice(&order.put_u32(1));
            bytes
        };
        let reply = client.reply(
            &device,
            &randr::get_output_property(order, randr_major, secondary_output, scale, 0, 0, 2, 0, 0),
        );
        let prop = randr::output_property(order, &reply);
        assert_eq!(prop.format, 32);
        assert_eq!(prop.type_, cardinal);
        assert_eq!(prop.bytes_after, 0);
        assert_eq!(prop.num_items, 2);
        assert_eq!(prop.data, data);
        // delete=1 is BadAccess.
        let err = client.error(
            &device,
            &randr::get_output_property(order, randr_major, secondary_output, scale, 0, 0, 2, 1, 0),
        );
        assert_eq!(err.code, ERROR_BAD_ACCESS);
        // Wrong requested type returns the actual type and 8 trailing bytes.
        let string_atom = client.intern(&device, b"STRING");
        let reply = client.reply(
            &device,
            &randr::get_output_property(
                order,
                randr_major,
                secondary_output,
                scale,
                string_atom,
                0,
                2,
                0,
                0,
            ),
        );
        let prop = randr::output_property(order, &reply);
        assert_eq!(prop.format, 32);
        assert_eq!(prop.type_, cardinal);
        assert_eq!(prop.bytes_after, 8);
        assert_eq!(prop.num_items, 0);
        assert!(prop.data.is_empty());
        // Offset past the two items is BadValue; offset two returns nothing.
        let err = client.error(
            &device,
            &randr::get_output_property(order, randr_major, secondary_output, scale, 0, 3, 1, 0, 0),
        );
        assert_eq!(err.code, ERROR_BAD_VALUE);
        let reply = client.reply(
            &device,
            &randr::get_output_property(order, randr_major, secondary_output, scale, 0, 2, 1, 0, 0),
        );
        let prop = randr::output_property(order, &reply);
        assert_eq!(prop.num_items, 0);
        assert_eq!(prop.bytes_after, 0);
        // EDID is always absent.
        let edid = client.intern(&device, b"EDID");
        let reply = client.reply(
            &device,
            &randr::get_output_property(order, randr_major, secondary_output, edid, 0, 0, 2, 0, 0),
        );
        let prop = randr::output_property(order, &reply);
        assert_eq!(prop.format, 0);
        assert_eq!(prop.type_, 0);
        assert_eq!(prop.num_items, 0);
        let err = client.error(
            &device,
            &randr::query_output_property(order, randr_major, secondary_output, edid),
        );
        assert_eq!(err.code, ERROR_BAD_NAME);
        // The static-style absent property reply for an unconnected output is
        // covered by the connected-only step below.

        // Xinerama projection.
        let reply = client.reply(&device, &xinerama_query_version(order, xin_major));
        assert_eq!(order.u16(&reply[8..10]), 1);
        assert_eq!(order.u16(&reply[10..12]), 1);
        let reply = client.reply(&device, &xinerama_is_active(order, xin_major));
        assert_eq!(order.u32(&reply[8..12]), 1);
        let reply = client.reply(&device, &xinerama_query_screens(order, xin_major));
        assert_eq!(
            parse_xinerama_query_screens(order, &reply),
            vec![(1920, 0, 1280, 720), (0, 360, 1920, 1080)]
        );
        let reply = client.reply(
            &device,
            &xinerama_get_screen_count(order, xin_major, client.root),
        );
        assert_eq!(reply[1], 2);
        assert_eq!(order.u32(&reply[8..12]), client.root);
        let reply = client.reply(&device, &xinerama_get_state(order, xin_major, client.root));
        assert_eq!(reply[1], 1);
        assert_eq!(order.u32(&reply[8..12]), client.root);
        let reply = client.reply(
            &device,
            &xinerama_get_screen_size(order, xin_major, client.root, 1),
        );
        assert_eq!(order.u32(&reply[8..12]), 1920);
        assert_eq!(order.u32(&reply[12..16]), 1080);
        assert_eq!(order.u32(&reply[16..20]), client.root);
        assert_eq!(order.u32(&reply[20..24]), 1);
        let err = client.error(
            &device,
            &xinerama_get_screen_size(order, xin_major, client.root, 2),
        );
        assert_eq!(err.code, ERROR_BAD_VALUE);
        let err = client.error(&device, &xinerama_get_state(order, xin_major, 0x00DE_AD00));
        assert_eq!(err.code, 3, "BadWindow");
        // Mode deduplication and connected-only outputs.
        drop(client);
        let _ = order;
    }

    // Deduplicated mode: output 41 switches to output 44's native mode.
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let mut outputs = initial_outputs();
        outputs[1] = out(
            41,
            2,
            0x3,
            0,
            -360,
            960,
            540,
            (1920, 1080),
            60000,
            (2, 1),
            0,
        );
        assert_eq!(device.submit(2, 3, [2880, 1440, 0, 0], &outputs), V2_OK);
        let event = device.expect_event();
        assert_eq!(event.topology_generation, Some(3));
        assert_eq!(event.root, Some([2880, 1440, 0, 0]));
        let mut client = device.adopt(order);
        let (major, _, _) = client.query_major(&device, b"RANDR").expect("RANDR");
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let res = randr::resources(order, &reply);
        assert_eq!(res.modes.len(), 1, "duplicate mode triple is listed once");
        assert_eq!(mode_names(&res), vec!["1920x1080@60000mHz"]);
    }

    // Connected-only output keeps its record but not an active rectangle.
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let outputs = vec![
            out(
                40,
                2,
                0x7,
                -1920,
                0,
                1920,
                1080,
                (1920, 1080),
                60000,
                (1, 1),
                0,
            ),
            out(41, 2, 0x1, 0, 0, 0, 0, (2560, 1440), 60000, (2, 1), 0),
        ];
        assert_eq!(device.submit(2, 3, [1920, 1080, 0, 0], &outputs), V2_OK);
        let event = device.expect_event();
        assert_eq!(event.topology_generation, Some(3));
        assert_eq!(event.root, Some([1920, 1080, 0, 0]));
        let mut client = device.adopt(order);
        let (major, _, _) = client.query_major(&device, b"RANDR").expect("RANDR");
        let (xin, _, _) = client.query_major(&device, b"XINERAMA").expect("XINERAMA");
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let res = randr::resources(order, &reply);
        let stamp = res.timestamp;
        let primary_output = res.outputs[0];
        let secondary_output = res.outputs[1];
        let secondary_crtc = res.crtcs[1];
        let _ = primary_output;
        let reply = client.reply(&device, &randr::get_monitors(order, major, client.root, 1));
        let active = randr::monitors(order, &reply);
        assert_eq!(active.n_monitors, 1);
        let reply = client.reply(&device, &randr::get_monitors(order, major, client.root, 0));
        let all = randr::monitors(order, &reply);
        assert_eq!(all.n_monitors, 2);
        assert_eq!(all.monitors[1].outputs, vec![secondary_output]);
        assert_eq!(
            (
                all.monitors[1].x,
                all.monitors[1].y,
                all.monitors[1].width,
                all.monitors[1].height
            ),
            (0, 0, 0, 0)
        );
        let reply = client.reply(
            &device,
            &randr::get_output_info(order, major, secondary_output, stamp),
        );
        let info = randr::output_info(order, &reply);
        assert_eq!(info.crtc, 0);
        assert_eq!(info.connection, 0);
        assert_eq!(info.num_preferred, 1);
        let reply = client.reply(
            &device,
            &randr::get_crtc_info(order, major, secondary_crtc, stamp),
        );
        let crtc = randr::crtc_info(order, &reply);
        assert_eq!(crtc.mode, 0);
        assert_eq!(crtc.rotation, ROTATE_0);
        assert_eq!((crtc.x, crtc.y, crtc.width, crtc.height), (0, 0, 0, 0));
        assert!(crtc.outputs.is_empty());
        assert_eq!(crtc.possible, vec![secondary_output]);
        let reply = client.reply(&device, &xinerama_query_screens(order, xin));
        assert_eq!(
            parse_xinerama_query_screens(order, &reply),
            vec![(0, 0, 1920, 1080)]
        );
        let reply = client.reply(&device, &xinerama_is_active(order, xin));
        assert_eq!(order.u32(&reply[8..12]), 1);
    }
}

/// Legal RandR writes validate against the committed snapshot, enqueue one
/// host decision each and reject or accept without side effects
/// (C-X06-WRITE).
pub fn write_requests_and_candidates() {
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let mut a = device.adopt(order);
        let mut b = device.adopt(order);
        let (major, _, error_base) = a.query_major(&device, b"RANDR").expect("RANDR");
        let _ = b.query_major(&device, b"RANDR").expect("RANDR");
        a.send(&randr::select_input(order, major, a.root, 0xF));
        a.pump(&device);
        assert!(a.errors.is_empty() && a.replies.is_empty());

        let reply = a.reply(
            &device,
            &randr::get_screen_resources_current(order, major, a.root),
        );
        let res = randr::resources(order, &reply);
        let stamp = res.timestamp;
        let primary_crtc = res.crtcs[0];
        let primary_output = res.outputs[0];
        let secondary_output = res.outputs[1];
        let mode2560 = res.modes[1].id;

        // Candidate derivation for a rotated SetCrtcConfig.
        let seq_write = a.send(&set_crtc_config(
            order,
            major,
            primary_crtc,
            0,
            stamp,
            0,
            360,
            mode2560,
            ROTATE_90,
            &[primary_output],
        ));
        device.pump();
        let event = device.expect_event();
        assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
        assert_eq!(event.request_kind, Some(REQUEST_SET_CRTC));
        assert_eq!(event.expected, Some(2));
        assert_eq!(event.sequence, u64::from(seq_write));
        assert_eq!(event.status, 0);
        assert_eq!(event.fd_count, 0);
        assert_eq!(event.deadline, Some(event.monotonic_ns + 1_000_000_000));
        assert_eq!(event.root, Some([3200, 2920, 0, 0]));
        let mut rotated = initial_outputs();
        rotated[0] = out(
            40,
            2,
            0x7,
            -1920,
            0,
            1440,
            2560,
            (2560, 1440),
            60000,
            (1, 1),
            90,
        );
        assert_eq!(event.outputs, rotated);
        let request_id = event.request_id;
        assert_ne!(request_id, 0);

        // A second legal write while one decision is pending is settled as a
        // policy reject without a second host event.
        let busy = b.error(
            &device,
            &set_screen_size(order, major, b.root, 3500, 3000, 0, 0),
        );
        assert_eq!(busy.code, ERROR_BAD_ACCESS);
        device.assert_no_event();

        // The initiating connection's next request cannot pass the pending
        // decision; another connection still reads the old snapshot.
        let query_seq = a.send(&randr::get_screen_resources_current(order, major, a.root));
        a.pump(&device);
        assert!(
            a.replies.is_empty(),
            "paused writer query stays behind the decision"
        );
        let old_reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        assert_eq!(randr::resources(order, &old_reply).timestamp, stamp);

        // Modified candidate and wrong new generation are ABI errors and
        // leave the pending request alive.
        let mut modified = event.outputs.clone();
        modified[1].width = 1200;
        assert_eq!(device.resolve(1, request_id, 2, 3, &modified), V2_INVALID);
        assert_eq!(device.resolve(1, request_id, 2, 4, &rotated), V2_INVALID);

        // Valid reject settles SetCrtcConfig as Failed with the old stamp.
        assert_eq!(device.resolve(0, request_id, 2, 0, &[]), V2_OK);
        assert_eq!(device.resolve(0, request_id, 2, 0, &[]), V2_NOT_FOUND);
        a.pump(&device);
        let write_reply = a.pop_reply();
        assert_eq!(write_reply[1], 3, "stored SetCrtcConfig Failed(3)");
        assert_eq!(order.u16(&write_reply[2..4]), seq_write);
        assert_eq!(order.u32(&write_reply[8..12]), stamp);
        let query_reply = a.pop_reply();
        assert_eq!(order.u16(&query_reply[2..4]), query_seq);
        assert_eq!(randr::resources(order, &query_reply).timestamp, stamp);
        assert!(a.pop_event().is_none());
        assert!(b.pop_event().is_none());
        device.assert_no_event();

        // SetScreenSize candidate and reject.
        let seq_ss = a.send(&set_screen_size(order, major, a.root, 3500, 3000, 0, 0));
        device.pump();
        let event = device.expect_event();
        assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
        assert_eq!(event.request_kind, Some(REQUEST_SET_SCREEN_SIZE));
        assert_eq!(event.expected, Some(2));
        assert_eq!(event.sequence, u64::from(seq_ss));
        assert_eq!(event.root, Some([3500, 3000, 0, 0]));
        assert_eq!(event.outputs, initial_outputs());
        assert_eq!(device.resolve(0, event.request_id, 2, 0, &[]), V2_OK);
        a.pump(&device);
        let err = a.pop_error();
        assert_eq!(err.code, ERROR_BAD_ACCESS);
        assert_eq!(err.sequence, seq_ss);
        assert!(a.pop_event().is_none());
        device.assert_no_event();

        // SetOutputPrimary candidate and reject.
        let seq_pr = a.send(&set_output_primary(order, major, a.root, secondary_output));
        device.pump();
        let event = device.expect_event();
        assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
        assert_eq!(event.request_kind, Some(REQUEST_SET_OUTPUT_PRIMARY));
        assert_eq!(event.sequence, u64::from(seq_pr));
        assert_eq!(event.root, Some(INITIAL_ROOT));
        let mut promoted_secondary_topology = initial_outputs();
        promoted_secondary_topology[0].flags = 0x3;
        promoted_secondary_topology[1].flags = 0x7;
        assert_eq!(event.outputs, promoted_secondary_topology);
        assert_eq!(device.resolve(0, event.request_id, 2, 0, &[]), V2_OK);
        a.pump(&device);
        let err = a.pop_error();
        assert_eq!(err.code, ERROR_BAD_ACCESS);
        assert_eq!(err.sequence, seq_pr);
        assert!(a.pop_event().is_none());
        device.assert_no_event();

        // SetCrtcConfig validation errors in contract order.
        let err = a.error(
            &device,
            &set_crtc_config(
                order,
                major,
                0x00DE_0000,
                0,
                stamp,
                0,
                360,
                mode2560,
                ROTATE_0,
                &[primary_output],
            ),
        );
        assert_eq!(err.code, error_base + 1, "BadCrtc");
        let err = a.error(
            &device,
            &set_crtc_config(
                order,
                major,
                primary_crtc,
                0,
                stamp,
                0,
                360,
                mode2560,
                ROTATE_0,
                &[primary_output, 0x00DE_1000],
            ),
        );
        assert_eq!(err.code, error_base, "BadOutput");
        let err = a.error(
            &device,
            &set_crtc_config(
                order,
                major,
                primary_crtc,
                0,
                stamp,
                0,
                360,
                0x00DE_2000,
                ROTATE_0,
                &[primary_output],
            ),
        );
        assert_eq!(err.code, error_base + 2, "BadMode");
        let err = a.error(
            &device,
            &set_crtc_config(
                order,
                major,
                primary_crtc,
                0,
                stamp,
                0,
                360,
                mode2560,
                ROTATE_0 | ROTATE_90,
                &[primary_output],
            ),
        );
        assert_eq!(err.code, ERROR_BAD_VALUE);
        let reply = a.reply(
            &device,
            &set_crtc_config(
                order,
                major,
                primary_crtc,
                0,
                stamp.wrapping_add(1),
                0,
                360,
                mode2560,
                ROTATE_0,
                &[primary_output],
            ),
        );
        assert_eq!(reply[1], 1, "InvalidConfigTime");
        assert_eq!(order.u32(&reply[8..12]), stamp);
        let reply = a.reply(
            &device,
            &set_crtc_config(
                order,
                major,
                primary_crtc,
                stamp.wrapping_add(500_000_000),
                stamp,
                0,
                360,
                mode2560,
                ROTATE_0,
                &[primary_output],
            ),
        );
        assert_eq!(reply[1], 2, "InvalidTime");
        assert_eq!(order.u32(&reply[8..12]), stamp);
        let err = a.error(
            &device,
            &set_crtc_config(
                order,
                major,
                primary_crtc,
                0,
                stamp,
                0,
                360,
                0,
                ROTATE_0,
                &[primary_output],
            ),
        );
        assert_eq!(err.code, ERROR_BAD_MATCH, "None mode with outputs");
        let err = a.error(
            &device,
            &set_crtc_config(
                order,
                major,
                primary_crtc,
                0,
                stamp,
                0,
                360,
                mode2560,
                ROTATE_0,
                &[],
            ),
        );
        assert_eq!(err.code, ERROR_BAD_MATCH, "mode without its output");
        let err = a.error(
            &device,
            &set_crtc_config(
                order,
                major,
                primary_crtc,
                0,
                stamp,
                0,
                360,
                mode2560,
                ROTATE_0,
                &[secondary_output],
            ),
        );
        assert_eq!(err.code, ERROR_BAD_MATCH, "foreign output");

        // SetScreenSize and SetOutputPrimary validation.
        let err = a.error(
            &device,
            &set_screen_size(order, major, 0x00DE_3000, 3500, 3000, 0, 0),
        );
        assert_eq!(err.code, ERROR_BAD_WINDOW);
        let err = a.error(
            &device,
            &set_screen_size(order, major, a.root, 0, 3000, 0, 0),
        );
        assert_eq!(err.code, ERROR_BAD_VALUE);
        let err = a.error(
            &device,
            &set_screen_size(order, major, a.root, 100, 100, 0, 0),
        );
        assert_eq!(err.code, ERROR_BAD_MATCH);
        let err = a.error(
            &device,
            &set_output_primary(order, major, 0x00DE_3001, secondary_output),
        );
        assert_eq!(err.code, ERROR_BAD_WINDOW);
        let err = a.error(
            &device,
            &set_output_primary(order, major, a.root, 0x00DE_2000),
        );
        assert_eq!(err.code, error_base, "BadOutput");
        device.assert_no_event();
    }

    // Primary on an inactive connected output is BadMatch.
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let outputs = vec![
            out(
                40,
                2,
                0x7,
                -1920,
                0,
                1920,
                1080,
                (1920, 1080),
                60000,
                (1, 1),
                0,
            ),
            out(41, 2, 0x1, 0, 0, 0, 0, (2560, 1440), 60000, (2, 1), 0),
        ];
        assert_eq!(device.submit(2, 3, [1920, 1080, 0, 0], &outputs), V2_OK);
        let _ = device.expect_event();
        let mut client = device.adopt(order);
        let (major, _, _) = client.query_major(&device, b"RANDR").expect("RANDR");
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let res = randr::resources(order, &reply);
        let inactive = res.outputs[1];
        let err = client.error(
            &device,
            &set_output_primary(order, major, client.root, inactive),
        );
        assert_eq!(err.code, ERROR_BAD_MATCH);
        device.assert_no_event();
    }
}

/// One-second decision deadline: no early wake, timeout settles at the
/// original sequence, late resolution is stale and a near-deadline accept
/// still commits (C-X06-WRITE).
pub fn timeout_and_late_resolution() {
    // The harness pins the instance clock, so both the last nanosecond before
    // a deadline and the deadline itself are exact boundaries.
    for order in [Order::Le, Order::Be] {
        for kind in [REQUEST_SET_CRTC, REQUEST_SET_SCREEN_SIZE] {
            let device = initial_device(PROFILE_RANDR_LOGICAL);
            let mut a = device.adopt(order);
            let mut b = device.adopt(order);
            let (major, _, _) = a.query_major(&device, b"RANDR").expect("RANDR");
            let _ = b.query_major(&device, b"RANDR").expect("RANDR");
            a.send(&randr::select_input(order, major, a.root, 0xF));
            a.pump(&device);
            let reply = a.reply(
                &device,
                &randr::get_screen_resources_current(order, major, a.root),
            );
            let res = randr::resources(order, &reply);
            let stamp = res.timestamp;
            let primary_crtc = res.crtcs[0];
            let primary_output = res.outputs[0];
            let mode2560 = res.modes[1].id;
            let t0 = 10_000_000_000u64;
            device.set_clock(t0);
            let seq_write = if kind == REQUEST_SET_CRTC {
                a.send(&set_crtc_config(
                    order,
                    major,
                    primary_crtc,
                    0,
                    stamp,
                    0,
                    360,
                    mode2560,
                    ROTATE_0,
                    &[primary_output],
                ))
            } else {
                a.send(&set_screen_size(order, major, a.root, 3500, 3000, 0, 0))
            };
            device.pump();
            let event = device.expect_event();
            assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
            assert_eq!(event.request_kind, Some(kind));
            assert_eq!(event.expected, Some(2));
            assert_eq!(event.monotonic_ns, t0);
            let request_id = event.request_id;
            let deadline = event.deadline.expect("deadline");
            assert_eq!(deadline, t0 + 1_000_000_000);
            assert_eq!(
                device.timer_delay_ns(),
                Some(1_000_000_000),
                "admission arms the production timer for the full second"
            );

            // Both the initiator (queued behind its decision) and another
            // connection read the old committed snapshot before the deadline.
            a.packets.clear();
            let query_seq = a.send(&randr::get_screen_resources_current(order, major, a.root));
            let old = b.reply(
                &device,
                &randr::get_screen_resources_current(order, major, b.root),
            );
            assert_eq!(randr::resources(order, &old).timestamp, stamp);
            assert!(
                a.packets.is_empty(),
                "initiator query must not overtake the decision"
            );

            // The production timer parameter tracks the remaining deadline
            // exactly; an early wakeup would show up as a smaller delay.
            device.set_clock(deadline - 5_000_000);
            assert_eq!(
                device.timer_delay_ns(),
                Some(5_000_000),
                "production timer distance matches the remaining deadline"
            );
            device.set_clock(deadline - 1);
            assert_eq!(
                device.timer_delay_ns(),
                Some(1),
                "production timer distance stays exact one nanosecond before deadline"
            );
            // One nanosecond before the deadline is not a timeout.
            assert!(
                !poll_readable(device.poll),
                "pinned time before the deadline must not arm the wake timer"
            );
            assert_eq!(xsv_dispatch(device.instance, 1), 0);
            a.pump(&device);
            assert!(
                a.packets.is_empty(),
                "dispatch before deadline must not settle"
            );

            // Exactly at the deadline the descriptor wakes, but only
            // dispatch settles the timeout.
            device.set_clock(deadline);
            assert_eq!(
                device.timer_delay_ns(),
                Some(0),
                "the timer delay is zero at the deadline"
            );
            assert!(
                wait_poll_readable(device.poll),
                "poll fd readable at display deadline"
            );
            assert_eq!(device.resolve(0, request_id, 2, 0, &[]), V2_STALE);
            let (code, event) = device.next(HEAD + REQUEST_BYTES);
            assert_eq!(code, V2_AGAIN);
            assert!(event.is_none());
            assert!(
                wait_poll_readable(device.poll),
                "next_event must not settle the deadline"
            );
            assert_eq!(xsv_dispatch(device.instance, 1), 0);
            assert_eq!(
                device.timer_delay_ns(),
                None,
                "settling the deadline disarms the display timer"
            );
            assert_eq!(device.resolve(0, request_id, 2, 0, &[]), V2_STALE);

            assert_eq!(xsv_dispatch(device.instance, 4096), 0);
            a.drain();
            assert_eq!(a.packets.len(), 2, "one timeout result and one query");
            let first = a.pop_packet();
            assert_eq!(first[0], if kind == REQUEST_SET_CRTC { 1 } else { 0 });
            assert_eq!(order.u16(&first[2..4]), seq_write);
            if kind == REQUEST_SET_CRTC {
                assert_eq!(first[1], 3, "SetCrtcConfig timeout is Failed(3)");
                assert_eq!(order.u32(&first[8..12]), stamp);
            } else {
                assert_eq!(first[1], ERROR_BAD_IMPLEMENTATION);
            }
            let second = a.pop_packet();
            assert_eq!(second[0], 1);
            assert_eq!(order.u16(&second[2..4]), query_seq);
            assert_eq!(randr::resources(order, &second).timestamp, stamp);
            assert!(a.pop_event().is_none());
            assert!(b.pop_event().is_none());

            // No committed change: a fresh read still reports generation 2.
            let initial_reply = b.reply(
                &device,
                &randr::get_screen_resources_current(order, major, b.root),
            );
            let initial_resources = randr::resources(order, &initial_reply);
            assert_eq!(initial_resources.timestamp, stamp);
            assert_eq!(initial_resources.outputs.len(), 2);
            assert!(b.pop_event().is_none());
        }
    }

    // A decision at deadline - 1 commits the new generation; exactly at the
    // deadline it is stale and the timeout settles once.
    for order in [Order::Le, Order::Be] {
        for at_deadline in [false, true] {
            let device = initial_device(PROFILE_RANDR_LOGICAL);
            let mut client = device.adopt(order);
            let (major, _, _) = client.query_major(&device, b"RANDR").expect("RANDR");
            let reply = client.reply(
                &device,
                &randr::get_screen_resources_current(order, major, client.root),
            );
            let res = randr::resources(order, &reply);
            let old_stamp = res.timestamp;
            let secondary_output = res.outputs[1];
            let primary_reply = client.reply(
                &device,
                &randr::get_output_primary(order, major, client.root),
            );
            let old_primary = order.u32(&primary_reply[8..12]);
            let t0 = 20_000_000_000u64;
            device.set_clock(t0);
            let seq = client.send(&set_output_primary(
                order,
                major,
                client.root,
                secondary_output,
            ));
            device.pump();
            let event = device.expect_event();
            assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
            let request_id = event.request_id;
            let deadline = event.deadline.expect("deadline");
            assert_eq!(deadline, t0 + 1_000_000_000);
            assert_eq!(device.timer_delay_ns(), Some(1_000_000_000));
            let mut candidate = initial_outputs();
            candidate[0].flags = 0x3;
            candidate[1].flags = 0x7;
            if at_deadline {
                device.set_clock(deadline);
                assert_eq!(device.timer_delay_ns(), Some(0));
                assert_eq!(device.resolve(1, request_id, 2, 3, &candidate), V2_STALE);
                device.assert_no_event();
                client.packets.clear();
                assert_eq!(xsv_dispatch(device.instance, 4096), 0);
                client.drain();
                assert_eq!(client.packets.len(), 1, "timeout settles once");
                let packet = client.pop_packet();
                assert_eq!(packet[0], 0);
                assert_eq!(packet[1], ERROR_BAD_IMPLEMENTATION);
                assert_eq!(order.u16(&packet[2..4]), seq);
                let reply = client.reply(
                    &device,
                    &randr::get_screen_resources_current(order, major, client.root),
                );
                assert_eq!(randr::resources(order, &reply).timestamp, old_stamp);
                let reply = client.reply(
                    &device,
                    &randr::get_output_primary(order, major, client.root),
                );
                assert_eq!(order.u32(&reply[8..12]), old_primary);
                device.assert_no_event();
            } else {
                device.set_clock(deadline - 1);
                assert_eq!(device.timer_delay_ns(), Some(1));
                assert_eq!(device.resolve(1, request_id, 2, 3, &candidate), V2_OK);
                let topology_changed = device.expect_event();
                assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
                assert_eq!(topology_changed.topology_generation, Some(3));
                assert_eq!(topology_changed.root, Some(INITIAL_ROOT));
                assert_eq!(topology_changed.outputs, candidate);
                device.assert_no_event();
                client.pump(&device);
                assert!(
                    client.replies.is_empty() && client.errors.is_empty(),
                    "accepted void request sends no reply"
                );
                let reply = client.reply(
                    &device,
                    &randr::get_screen_resources_current(order, major, client.root),
                );
                let committed = randr::resources(order, &reply);
                assert_ne!(committed.timestamp, old_stamp);
                assert_ne!(committed.timestamp, 0);
                let reply = client.reply(
                    &device,
                    &randr::get_output_primary(order, major, client.root),
                );
                assert_eq!(order.u32(&reply[8..12]), secondary_output);
            }
        }
    }
}

#[repr(C)]
struct RawInput {
    size: u32,
    abi_version: u32,
    kind: u32,
    flags: u32,
    x: i32,
    y: i32,
    keycode: u32,
    button: u32,
    time: u64,
}

fn inject(instance: *mut XsvInstance, kind: u32, x: i32, y: i32, time: u64) -> u32 {
    let record = RawInput {
        size: size_of::<RawInput>() as u32,
        abi_version: 1,
        kind,
        flags: 0,
        x,
        y,
        keycode: 0,
        button: 0,
        time,
    };
    assert_eq!(record.size, 40);
    // SAFETY: RawInput has the public `xsv_input` C layout.
    xsv_inject_input(instance, (&record as *const RawInput).cast::<XsvInput>())
}

fn inject_detail(
    instance: *mut XsvInstance,
    kind: u32,
    x: i32,
    y: i32,
    button: u32,
    time: u64,
) -> u32 {
    let record = RawInput {
        size: size_of::<RawInput>() as u32,
        abi_version: 1,
        kind,
        flags: 0,
        x,
        y,
        keycode: 0,
        button,
        time,
    };
    xsv_inject_input(instance, (&record as *const RawInput).cast::<XsvInput>())
}

/// Host-side inverse transform for one native pixel on an active output
/// (C-X06-COMMIT): rotate the native index, scale to logical pixels, then add
/// the normalized root origin.
fn host_inverse(outputs: &[OutRec], target_id: u32, u: i64, v: i64) -> (i32, i32) {
    let active: Vec<&OutRec> = outputs
        .iter()
        .filter(|output| output.flags & 0x2 != 0)
        .collect();
    let target = active
        .iter()
        .find(|output| output.id == target_id)
        .expect("active output");
    let min_x = active
        .iter()
        .map(|output| i64::from(output.x))
        .min()
        .expect("active");
    let min_y = active
        .iter()
        .map(|output| i64::from(output.y))
        .min()
        .expect("active");
    let (w, h) = (
        i64::from(target.pixel_width),
        i64::from(target.pixel_height),
    );
    let (rx, ry) = match target.rotation {
        90 => (h - 1 - v, u),
        180 => (w - 1 - u, h - 1 - v),
        270 => (v, w - 1 - u),
        _ => (u, v),
    };
    let lx = rx * i64::from(target.scale_den) / i64::from(target.scale_num);
    let ly = ry * i64::from(target.scale_den) / i64::from(target.scale_num);
    let nx = i64::from(target.x) - min_x;
    let ny = i64::from(target.y) - min_y;
    ((nx + lx) as i32, (ny + ly) as i32)
}

/// Accepted decision commits a new generation, replies before ordered RANDR
/// notifications, and a later active submit emits only the changed output's
/// events while dropping queued old-mapping input (C-X06-COMMIT).
pub fn accept_commit_notifications_and_input_mapping() {
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let mut a = device.adopt(order);
        let mut b = device.adopt(order);
        let (major, event_base, _) = a.query_major(&device, b"RANDR").expect("RANDR");
        let _ = b.query_major(&device, b"RANDR").expect("RANDR");
        a.send(&randr::select_input(order, major, a.root, 0xF));
        a.pump(&device);
        assert!(a.errors.is_empty());
        let scale_atom = a.intern(&device, b"XSV_SCALE");
        a.replies.clear();
        a.packets.clear();

        let reply = a.reply(
            &device,
            &randr::get_screen_resources_current(order, major, a.root),
        );
        let res = randr::resources(order, &reply);
        let old_stamp = res.timestamp;
        let primary_crtc = res.crtcs[0];
        let secondary_crtc = res.crtcs[1];
        let primary_output = res.outputs[0];
        let secondary_output = res.outputs[1];
        let mode2560 = res.modes[1].id;

        // Rotated candidate accepted field by field.
        let seq_write = a.send(&set_crtc_config(
            order,
            major,
            primary_crtc,
            0,
            old_stamp,
            0,
            360,
            mode2560,
            ROTATE_90,
            &[primary_output],
        ));
        device.pump();
        let request = device.expect_event();
        assert_eq!(request.tag, TAG_DISPLAY_CONFIG_REQUEST);
        let rotated = request.outputs.clone();
        assert_eq!(device.resolve(1, request.request_id, 2, 3, &rotated), V2_OK);
        // Host reads the committed tag 4.
        let topology = device.expect_event();
        assert_eq!(topology.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology.topology_generation, Some(3));
        assert_eq!(topology.root, Some([3200, 2920, 0, 0]));
        assert_eq!(topology.outputs, rotated);
        assert_eq!(topology.sequence, 0);
        assert_eq!(topology.request_id, 0);
        device.assert_no_event();

        // A's wire reply comes before its three ordered RANDR notifications.
        a.packets.clear();
        a.pump(&device);
        let reply = a.pop_packet();
        assert_eq!(reply[0], 1, "SetCrtcConfig reply");
        assert_eq!(order.u16(&reply[2..4]), seq_write);
        assert_eq!(reply[1], 0, "Success");
        let new_stamp = order.u32(&reply[8..12]);
        assert!(
            (new_stamp.wrapping_sub(old_stamp) as i32) > 0,
            "stamp advances"
        );
        let screen = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &screen),
            RandrEvent::ScreenChange {
                timestamp: new_stamp,
                config_timestamp: new_stamp,
                root: a.root,
                request_window: a.root,
                width: 3200,
                height: 2920,
                mwidth: 0,
                mheight: 0,
            }
        );
        let crtc_event = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &crtc_event),
            RandrEvent::CrtcChange {
                timestamp: new_stamp,
                window: a.root,
                crtc: primary_crtc,
                mode: mode2560,
                rotation: ROTATE_90,
                x: 0,
                y: 360,
                width: 1440,
                height: 2560,
            }
        );
        let output_event = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &output_event),
            RandrEvent::OutputChange {
                timestamp: new_stamp,
                config_timestamp: new_stamp,
                window: a.root,
                output: primary_output,
                crtc: primary_crtc,
                mode: mode2560,
                rotation: ROTATE_90,
                connection: 0,
            }
        );
        assert!(
            a.packets.is_empty(),
            "accept emitted only the three changes"
        );
        assert!(
            b.pop_event().is_none(),
            "unsubscribed connection gets no RANDR events"
        );
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        let res = randr::resources(order, &reply);
        assert_eq!(res.timestamp, new_stamp);
        assert_eq!(res.config_timestamp, new_stamp);

        // The inverse transform on output 41 before and after its scale change.
        let before = host_inverse(&rotated, 41, 200, 100);
        assert_eq!(before, (2020, 50));
        let mut next = rotated.clone();
        next[1] = out(
            41,
            2,
            0x3,
            0,
            -360,
            2560,
            1440,
            (2560, 1440),
            60000,
            (1, 1),
            0,
        );
        assert_eq!(host_inverse(&next, 41, 200, 100), (2120, 100));

        // Subscribe B to core pointer motion and activate the seat, then queue
        // an old-mapping motion that the topology commit must discard.
        let attributes = core_wire::WindowAttributes {
            event_mask: Some(1 << 6),
            ..Default::default()
        };
        b.send(&core_wire::change_window_attributes(
            order,
            b.root,
            &attributes,
        ));
        b.pump(&device);
        assert!(b.errors.is_empty());
        b.packets.clear();
        b.events.clear();
        assert_eq!(inject(device.instance, 6, 0, 0, 1), 0, "activate seat");
        device.pump();
        assert_eq!(
            inject(device.instance, 1, before.0, before.1, 2),
            0,
            "queue old motion"
        );
        assert_eq!(device.submit(3, 4, [4480, 2920, 0, 0], &next), V2_OK);
        let topology = device.expect_event();
        assert_eq!(topology.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology.topology_generation, Some(4));
        assert_eq!(topology.root, Some([4480, 2920, 0, 0]));
        assert_eq!(topology.outputs, next);
        device.assert_no_event();

        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        let updated_resources = randr::resources(order, &reply);
        let updated_stamp = updated_resources.timestamp;
        assert!(
            (updated_stamp.wrapping_sub(new_stamp) as i32) > 0,
            "second commit advances stamp"
        );

        a.packets.clear();
        a.pump(&device);
        let screen = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &screen),
            RandrEvent::ScreenChange {
                timestamp: updated_stamp,
                config_timestamp: updated_stamp,
                root: a.root,
                request_window: a.root,
                width: 4480,
                height: 2920,
                mwidth: 0,
                mheight: 0,
            }
        );
        let crtc_event = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &crtc_event),
            RandrEvent::CrtcChange {
                timestamp: updated_stamp,
                window: a.root,
                crtc: secondary_crtc,
                mode: mode2560,
                rotation: ROTATE_0,
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440,
            }
        );
        let property_event = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &property_event),
            RandrEvent::OutputProperty {
                window: a.root,
                output: secondary_output,
                atom: scale_atom,
                timestamp: updated_stamp,
                status: 0,
            }
        );
        assert!(a.packets.is_empty(), "scale change emits no OutputChange");
        assert!(
            b.pop_event().is_none(),
            "old mapping motion was not replayed"
        );

        // New mapping coordinates from the same native pixel reach the root.
        assert_eq!(
            inject(device.instance, 1, 2120, 100, 3),
            0,
            "new mapping motion"
        );
        b.pump(&device);
        let motion = b.pop_event().expect("new motion delivered");
        assert_eq!(motion[0], 6, "MotionNotify");
        assert_eq!(order.u32(&motion[8..12]), b.root);
        assert_eq!(order.u16(&motion[20..22]) as i16, 2120);
        assert_eq!(order.u16(&motion[22..24]) as i16, 100);
        assert!(b.pop_event().is_none());
    }
}

fn configure_window_geometry(
    order: Order,
    window: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> Vec<u8> {
    let mask = 0x1 | 0x2 | 0x4 | 0x8;
    let mut raw = Raw::new()
        .u8(12)
        .u8(0)
        .u16(order, 7)
        .u32(order, window)
        .u16(order, mask)
        .pad(2);
    for value in [x as u32, y as u32, u32::from(width), u32::from(height)] {
        raw = raw.u32(order, value);
    }
    raw.done()
}

/// Hotplug removal of the primary output, fullscreen host migration, no-active
/// degradation and restoration with fresh XIDs (C-X06-COMMIT).
pub fn hotplug_degradation_and_recovery() {
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let mut a = device.adopt(order);
        let mut c = device.adopt(order);
        let (major, event_base, error_base) = a.query_major(&device, b"RANDR").expect("RANDR");
        let (c_major, _, _) = c.query_major(&device, b"RANDR").expect("RANDR");
        let (xin_major, _, _) = c.query_major(&device, b"XINERAMA").expect("XINERAMA");
        a.send(&randr::select_input(order, major, a.root, 0xF));
        a.pump(&device);
        let scale_atom = a.intern(&device, b"XSV_SCALE");
        a.replies.clear();
        a.packets.clear();

        // C owns a mapped window, initially covering output 40's normalized
        // rect (the host's fullscreen window policy target).
        let window = c.xid(1);
        let attributes = core_wire::WindowAttributes {
            event_mask: Some(0x40 | 0x4 | 0x8),
            ..Default::default()
        };
        c.send(&core_wire::create_window(
            order,
            window,
            c.root,
            0,
            360,
            1920,
            1080,
            0,
            core_wire::INPUT_OUTPUT,
            &attributes,
        ));
        c.pump(&device);
        assert!(c.errors.is_empty() && c.replies.is_empty());
        c.send(&core_wire::map_window(order, window));
        c.pump(&device);
        assert!(c.errors.is_empty());
        let reply = c.reply(&device, &core_wire::get_window_attributes(order, window));
        assert_eq!(
            core_wire::parse_window_attributes(order, &reply).map_state,
            2,
            "window viewable"
        );

        // Read generation 2 XIDs for later retirement checks.
        let reply = c.reply(
            &device,
            &randr::get_screen_resources_current(order, c_major, c.root),
        );
        let initial_resources = randr::resources(order, &reply);
        let old_primary_output = initial_resources.outputs[0];
        let old_secondary_output = initial_resources.outputs[1];
        let old_primary_crtc = initial_resources.crtcs[0];
        let old_secondary_crtc = initial_resources.crtcs[1];
        let mode1920_old = initial_resources.modes[0].id;
        let mode2560_old = initial_resources.modes[1].id;

        // Host drains the window's surface events, leaving room for tag 3/4.
        drain_lifecycle(&device);
        // Admit SetOutputPrimary(41) without reading tag 3, then hot-unplug 40.
        let seq_primary = a.send(&set_output_primary(
            order,
            major,
            a.root,
            old_secondary_output,
        ));
        device.pump();
        let hotplug_outputs = vec![out(
            41,
            2,
            0x3,
            0,
            -360,
            1280,
            720,
            (2560, 1440),
            60000,
            (2, 1),
            0,
        )];
        assert_eq!(
            device.submit(2, 3, [1280, 720, 320, 180], &hotplug_outputs),
            V2_OK
        );

        // The queued tag 3 is delivered unchanged before the new tag 4.
        let config_request = device.expect_event();
        assert_eq!(config_request.tag, TAG_DISPLAY_CONFIG_REQUEST);
        assert_eq!(
            config_request.request_kind,
            Some(REQUEST_SET_OUTPUT_PRIMARY)
        );
        assert_eq!(config_request.expected, Some(2));
        assert_eq!(config_request.status, 0);
        assert_eq!(config_request.root, Some(INITIAL_ROOT));
        let mut promoted_secondary_topology = initial_outputs();
        promoted_secondary_topology[0].flags = 0x3;
        promoted_secondary_topology[1].flags = 0x7;
        assert_eq!(config_request.outputs, promoted_secondary_topology);
        assert_eq!(
            device.resolve(0, config_request.request_id, 2, 0, &[]),
            V2_STALE
        );
        let topology_changed = device.expect_event();
        assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology_changed.topology_generation, Some(3));
        assert_eq!(topology_changed.root, Some([1280, 720, 320, 180]));
        assert_eq!(topology_changed.outputs, hotplug_outputs);
        device.assert_no_event();

        // A gets the cancelled write error before its ordered notifications.
        let reply = c.reply(
            &device,
            &randr::get_screen_resources_current(order, c_major, c.root),
        );
        let hotplug_resources = randr::resources(order, &reply);
        let hotplug_stamp = hotplug_resources.timestamp;
        assert_eq!(hotplug_resources.outputs.len(), 1);
        assert_eq!(hotplug_resources.crtcs.len(), 1);
        a.packets.clear();
        a.pump(&device);
        let err = a.pop_packet();
        assert_eq!(err[0], 0);
        assert_eq!(err[1], ERROR_BAD_ACCESS);
        assert_eq!(order.u16(&err[2..4]), seq_primary);
        let screen = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &screen),
            RandrEvent::ScreenChange {
                timestamp: hotplug_stamp,
                config_timestamp: hotplug_stamp,
                root: a.root,
                request_window: a.root,
                width: 1280,
                height: 720,
                mwidth: 320,
                mheight: 180,
            }
        );
        let primary_crtc = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &primary_crtc),
            RandrEvent::CrtcChange {
                timestamp: hotplug_stamp,
                window: a.root,
                crtc: old_primary_crtc,
                mode: 0,
                rotation: ROTATE_0,
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            }
        );
        let secondary_crtc = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &secondary_crtc),
            RandrEvent::CrtcChange {
                timestamp: hotplug_stamp,
                window: a.root,
                crtc: old_secondary_crtc,
                mode: mode2560_old,
                rotation: ROTATE_0,
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
            }
        );
        let primary_output_event = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &primary_output_event),
            RandrEvent::OutputChange {
                timestamp: hotplug_stamp,
                config_timestamp: hotplug_stamp,
                window: a.root,
                output: old_primary_output,
                crtc: 0,
                mode: 0,
                rotation: ROTATE_0,
                connection: 1,
            }
        );
        let primary_property_event = a.pop_packet();
        assert_eq!(
            parse_randr_event(order, event_base, &primary_property_event),
            RandrEvent::OutputProperty {
                window: a.root,
                output: old_primary_output,
                atom: scale_atom,
                timestamp: hotplug_stamp,
                status: 1,
            }
        );
        assert!(
            a.packets.is_empty(),
            "retired output emits exactly one output/property pair"
        );

        // Retired XIDs are rejected before their metadata is considered.
        let err = c.error(
            &device,
            &randr::get_output_info(order, c_major, old_primary_output, hotplug_stamp),
        );
        assert_eq!(err.code, error_base, "BadOutput");
        let err = c.error(
            &device,
            &randr::get_crtc_info(order, c_major, old_primary_crtc, hotplug_stamp),
        );
        assert_eq!(err.code, error_base + 1, "BadCrtc");
        let err = c.error(
            &device,
            &randr::get_output_property(
                order,
                c_major,
                old_primary_output,
                scale_atom,
                0,
                0,
                2,
                0,
                0,
            ),
        );
        assert_eq!(err.code, error_base, "BadOutput on retired property");

        // Host fullscreen policy: the old output identity is gone, so the
        // mapped window migrates to the remaining active output's rect.
        c.send(&configure_window_geometry(order, window, 0, 0, 1280, 720));
        c.pump(&device);
        assert!(c.errors.is_empty());
        let reply = c.reply(&device, &core_wire::get_geometry(order, window));
        let geometry = core_wire::parse_geometry(order, &reply);
        assert_eq!(
            (geometry.x, geometry.y, geometry.width, geometry.height),
            (0, 0, 1280, 720)
        );
        drain_lifecycle(&device);

        // Activate the seat, deliver a motion and commit a held button on the
        // migrated window before entering the no-active layout.
        assert_eq!(inject(device.instance, 6, 0, 0, 1), 0, "activate seat");
        device.pump();
        assert_eq!(
            inject(device.instance, 1, 10, 10, 2),
            0,
            "pre-degradation motion"
        );
        c.pump(&device);
        let motion = c.pop_event().expect("motion before degradation");
        assert_eq!(motion[0], 6);
        assert_eq!(
            inject_detail(device.instance, 2, 10, 10, 1, 3),
            0,
            "held button press"
        );
        c.pump(&device);
        let press = c.pop_event().expect("button press before degradation");
        assert_eq!(press[0], 4);
        assert_eq!(order.u32(&press[12..16]), window);

        // Generation 4: only connected, inactive output 41.  Root must keep
        // the last valid four values and rejects mismatches without advancing.
        let connected_only_outputs =
            vec![out(41, 2, 0x1, 0, 0, 0, 0, (2560, 1440), 60000, (2, 1), 0)];
        assert_eq!(
            device.submit(3, 4, [0, 0, 0, 0], &connected_only_outputs),
            V2_INVALID
        );
        assert_eq!(
            device.submit(3, 4, [1280, 720, 0, 0], &connected_only_outputs),
            V2_INVALID
        );
        device.assert_no_event();
        assert_eq!(
            device.submit(3, 4, [1280, 720, 320, 180], &connected_only_outputs),
            V2_OK
        );
        let topology_changed = device.expect_event();
        assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology_changed.topology_generation, Some(4));
        assert_eq!(topology_changed.root, Some([1280, 720, 320, 180]));
        assert_eq!(topology_changed.outputs, connected_only_outputs);
        device.assert_no_event();

        // The held button settles on its original target as the topology
        // becomes inactive; ordinary input is now refused with BUSY.
        c.pump(&device);
        let release = c
            .pop_event()
            .expect("held button released on entering no-active");
        assert_eq!(release[0], 5, "ButtonRelease");
        assert_eq!(release[1], 1, "button 1");
        assert_eq!(order.u32(&release[12..16]), window);
        assert!(c.pop_event().is_none());
        assert_eq!(
            inject(device.instance, 1, 10, 10, 4),
            4,
            "ordinary input BUSY while inactive"
        );
        device.pump();
        c.drain();
        assert!(c.pop_event().is_none());

        let reply = c.reply(
            &device,
            &randr::get_screen_resources_current(order, c_major, c.root),
        );
        let updated_resources = randr::resources(order, &reply);
        assert_eq!(updated_resources.outputs.len(), 1);
        assert_eq!(updated_resources.modes.len(), 1);
        assert_eq!(
            updated_resources.modes[0].id, mode2560_old,
            "connected-only output keeps its mode resource"
        );
        assert_eq!(
            updated_resources.outputs[0], old_secondary_output,
            "connected-only keeps its resource XID"
        );

        let reply = c.reply(&device, &xinerama_is_active(order, xin_major));
        assert_eq!(order.u32(&reply[8..12]), 0);
        let reply = c.reply(&device, &xinerama_query_screens(order, xin_major));
        assert!(parse_xinerama_query_screens(order, &reply).is_empty());
        let reply = c.reply(
            &device,
            &xinerama_get_screen_count(order, xin_major, c.root),
        );
        assert_eq!(reply[1], 0);
        assert_eq!(order.u32(&reply[8..12]), c.root);
        let reply = c.reply(&device, &xinerama_get_state(order, xin_major, c.root));
        assert_eq!(reply[1], 0);
        assert_eq!(order.u32(&reply[8..12]), c.root);
        let err = c.error(
            &device,
            &xinerama_get_screen_size(order, xin_major, c.root, 0),
        );
        assert_eq!(err.code, ERROR_BAD_VALUE);
        let reply = c.reply(&device, &core_wire::get_geometry(order, c.root));
        let geometry = core_wire::parse_geometry(order, &reply);
        assert_eq!((geometry.width, geometry.height), (1280, 720));
        let reply = c.reply(&device, &randr::get_output_primary(order, c_major, c.root));
        assert_eq!(
            order.u32(&reply[8..12]),
            0,
            "inactive output has no primary"
        );

        // Generation 5: no outputs at all; root four values remain preserved.
        assert_eq!(device.submit(4, 5, [0, 0, 0, 0], &[]), V2_INVALID);
        assert_eq!(device.submit(4, 5, [1280, 720, 0, 0], &[]), V2_INVALID);
        device.assert_no_event();
        assert_eq!(device.submit(4, 5, [1280, 720, 320, 180], &[]), V2_OK);
        let topology_changed = device.expect_event();
        assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology_changed.topology_generation, Some(5));
        assert_eq!(topology_changed.root, Some([1280, 720, 320, 180]));
        assert!(topology_changed.outputs.is_empty());
        assert_eq!(topology_changed.payload_size, TOPOLOGY_BYTES as u32);
        device.assert_no_event();

        let reply = c.reply(
            &device,
            &randr::get_screen_resources_current(order, c_major, c.root),
        );
        let empty_resources = randr::resources(order, &reply);
        let empty_stamp = empty_resources.timestamp;
        assert!(
            empty_resources.outputs.is_empty()
                && empty_resources.crtcs.is_empty()
                && empty_resources.modes.is_empty()
        );
        let err = c.error(
            &device,
            &randr::get_output_info(order, c_major, old_secondary_output, empty_stamp),
        );
        assert_eq!(err.code, error_base, "retired output 41");
        let err = c.error(
            &device,
            &randr::get_crtc_info(order, c_major, old_secondary_crtc, empty_stamp),
        );
        assert_eq!(err.code, error_base + 1, "retired CRTC 41");
        let reply = c.reply(&device, &randr::get_output_primary(order, c_major, c.root));
        assert_eq!(order.u32(&reply[8..12]), 0);
        let reply = c.reply(&device, &xinerama_is_active(order, xin_major));
        assert_eq!(order.u32(&reply[8..12]), 0);
        let reply = c.reply(&device, &xinerama_query_screens(order, xin_major));
        assert!(parse_xinerama_query_screens(order, &reply).is_empty());
        let reply = c.reply(&device, &core_wire::get_geometry(order, c.root));
        let geometry = core_wire::parse_geometry(order, &reply);
        assert_eq!((geometry.width, geometry.height), (1280, 720));
        let reply = c.reply(&device, &core_wire::get_window_attributes(order, window));
        assert_eq!(
            core_wire::parse_window_attributes(order, &reply).map_state,
            2,
            "window stays mapped"
        );
        assert_eq!(
            inject(device.instance, 1, 10, 10, 5),
            4,
            "still BUSY without outputs"
        );
        device.pump();
        c.drain();
        assert!(c.pop_event().is_none());

        // Generation 6: output 40 re-enters at the origin with generation 6.
        let restored_outputs = vec![out(
            40,
            6,
            0x7,
            0,
            0,
            1920,
            1080,
            (1920, 1080),
            60000,
            (1, 1),
            0,
        )];
        assert_eq!(
            device.submit(5, 6, [1920, 1080, 0, 0], &restored_outputs),
            V2_OK
        );
        let topology_changed = device.expect_event();
        assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology_changed.topology_generation, Some(6));
        assert_eq!(topology_changed.root, Some([1920, 1080, 0, 0]));
        assert_eq!(topology_changed.outputs, restored_outputs);
        device.assert_no_event();

        let reply = c.reply(
            &device,
            &randr::get_screen_resources_current(order, c_major, c.root),
        );
        let restored_resources = randr::resources(order, &reply);
        let restored_stamp = restored_resources.timestamp;
        assert_eq!(restored_resources.outputs.len(), 1);
        assert_eq!(restored_resources.crtcs.len(), 1);
        assert_eq!(restored_resources.modes.len(), 1);
        let new_out = restored_resources.outputs[0];
        let new_crtc = restored_resources.crtcs[0];
        let new_mode = restored_resources.modes[0].id;
        assert_ne!(new_out, old_primary_output, "output XID is not reused");
        assert_ne!(new_out, old_secondary_output);
        assert_ne!(new_crtc, old_primary_crtc, "CRTC XID is not reused");
        assert_ne!(new_crtc, old_secondary_crtc);
        assert_ne!(new_mode, mode1920_old, "mode XID is not reused");
        assert_ne!(new_mode, mode2560_old);
        assert_eq!(mode_names(&restored_resources), vec!["1920x1080@60000mHz"]);
        let reply = c.reply(
            &device,
            &randr::get_output_info(order, c_major, new_out, restored_stamp),
        );
        let info = randr::output_info(order, &reply);
        assert_eq!(info.crtc, new_crtc);
        assert_eq!(info.modes, vec![new_mode]);
        assert_eq!(info.name, b"X11-40");
        let reply = c.reply(
            &device,
            &randr::get_crtc_info(order, c_major, new_crtc, restored_stamp),
        );
        let crtc = randr::crtc_info(order, &reply);
        assert_eq!(
            (crtc.x, crtc.y, crtc.width, crtc.height),
            (0, 0, 1920, 1080)
        );
        assert_eq!(crtc.mode, new_mode);
        let reply = c.reply(&device, &xinerama_is_active(order, xin_major));
        assert_eq!(order.u32(&reply[8..12]), 1);
        let reply = c.reply(&device, &xinerama_query_screens(order, xin_major));
        assert_eq!(
            parse_xinerama_query_screens(order, &reply),
            vec![(0, 0, 1920, 1080)]
        );

        // The original mapped window is still the same client's window; host
        // policy restores it to the whole root and ordinary input resumes.
        let reply = c.reply(&device, &core_wire::get_window_attributes(order, window));
        assert_eq!(
            core_wire::parse_window_attributes(order, &reply).map_state,
            2
        );
        c.send(&configure_window_geometry(order, window, 0, 0, 1920, 1080));
        c.pump(&device);
        assert!(c.errors.is_empty());
        let reply = c.reply(&device, &core_wire::get_geometry(order, window));
        let geometry = core_wire::parse_geometry(order, &reply);
        assert_eq!(
            (geometry.x, geometry.y, geometry.width, geometry.height),
            (0, 0, 1920, 1080)
        );
        assert_eq!(
            inject(device.instance, 1, 123, 456, 6),
            0,
            "input accepted after restore"
        );
        c.pump(&device);
        let motion = c.pop_event().expect("motion after restore");
        assert_eq!(motion[0], 6);
        assert_eq!(order.u32(&motion[8..12]), c.root);
        assert_eq!(order.u32(&motion[12..16]), window);
        assert_eq!(order.u16(&motion[20..22]) as i16, 123);
        assert_eq!(order.u16(&motion[22..24]) as i16, 456);
        assert_eq!(order.u16(&motion[24..26]) as i16, 123);
        assert_eq!(order.u16(&motion[26..28]) as i16, 456);
        assert!(c.pop_event().is_none());
    }
}

fn initial_device_with_limit(max_pending_events: u32) -> Device {
    let device = Device::create(
        PROFILE_RANDR_LOGICAL,
        (1920, 1080, 0, 0),
        max_pending_events,
    );
    assert_eq!(device.submit(1, 2, INITIAL_ROOT, &initial_outputs()), V2_OK);
    let event = device.expect_event();
    assert_eq!(event.tag, TAG_TOPOLOGY_CHANGED);
    device
}

/// A cancelled or expired decision is stale even while its original tag 3 is
/// still queued; the tag 3 itself remains unchanged and FIFO
/// (C-X06-WRITE).
pub fn undelivered_config_request_is_stale_and_preserved() {
    for order in [Order::Le, Order::Be] {
        // Round 1: initiator disconnects before dispatch.
        {
            let device = initial_device(PROFILE_RANDR_LOGICAL);
            let mut a = device.adopt(order);
            let mut b = device.adopt(order);
            let (major, _, _) = a.query_major(&device, b"RANDR").expect("RANDR");
            let _ = b.query_major(&device, b"RANDR").expect("RANDR");
            let reply = b.reply(
                &device,
                &randr::get_screen_resources_current(order, major, b.root),
            );
            let old = randr::resources(order, &reply);
            let old_stamp = old.timestamp;
            let secondary_output = old.outputs[1];
            let _ = a.send(&set_output_primary(order, major, a.root, secondary_output));
            device.pump();
            drop(a);
            device.pump();
            assert_eq!(device.resolve(0, 1, 2, 0, &[]), V2_STALE);
            let (code, event) = device.next(HEAD + REQUEST_BYTES);
            assert_eq!(code, V2_OK);
            let event = event.expect("tag 3 preserved");
            assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
            assert_eq!(event.request_kind, Some(REQUEST_SET_OUTPUT_PRIMARY));
            assert_eq!(event.request_id, 1);
            assert_eq!(event.expected, Some(2));
            assert_eq!(event.status, 0);
            assert_eq!(event.root, Some(INITIAL_ROOT));
            let mut candidate = initial_outputs();
            candidate[0].flags = 0x3;
            candidate[1].flags = 0x7;
            assert_eq!(event.outputs, candidate);
            assert_ne!(event.deadline, Some(0));
            assert_eq!(device.next(HEAD + REQUEST_BYTES).0, V2_AGAIN);
            assert_eq!(device.resolve(0, 1, 2, 0, &[]), V2_STALE);
            let reply = b.reply(
                &device,
                &randr::get_screen_resources_current(order, major, b.root),
            );
            let current = randr::resources(order, &reply);
            assert_eq!(current.timestamp, old_stamp);
            assert_eq!(current.outputs.len(), 2);
            assert!(b.pop_event().is_none());
        }

        // Round 2: deadline expires and dispatch settles the timeout.
        {
            let device = initial_device(PROFILE_RANDR_LOGICAL);
            let mut a = device.adopt(order);
            let mut b = device.adopt(order);
            let (major, _, _) = a.query_major(&device, b"RANDR").expect("RANDR");
            let _ = b.query_major(&device, b"RANDR").expect("RANDR");
            a.send(&randr::select_input(order, major, a.root, 0xF));
            a.pump(&device);
            let reply = b.reply(
                &device,
                &randr::get_screen_resources_current(order, major, b.root),
            );
            let old = randr::resources(order, &reply);
            let old_stamp = old.timestamp;
            let secondary_output = old.outputs[1];
            let seq = a.send(&set_output_primary(order, major, a.root, secondary_output));
            device.pump();
            sleep_for_ns(1_050_000_000);
            device.pump();
            assert_eq!(device.resolve(0, 1, 2, 0, &[]), V2_STALE);
            let (code, event) = device.next(HEAD + REQUEST_BYTES);
            assert_eq!(code, V2_OK);
            let event = event.expect("tag 3 preserved after timeout");
            assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
            assert_eq!(event.request_kind, Some(REQUEST_SET_OUTPUT_PRIMARY));
            assert_eq!(event.request_id, 1);
            assert_eq!(event.status, 0);
            assert_eq!(event.root, Some(INITIAL_ROOT));
            assert_eq!(device.next(HEAD + REQUEST_BYTES).0, V2_AGAIN);
            assert_eq!(device.resolve(0, 1, 2, 0, &[]), V2_STALE);
            a.pump(&device);
            let err = a.pop_error();
            assert_eq!(err.code, ERROR_BAD_IMPLEMENTATION);
            assert_eq!(err.sequence, seq);
            assert!(a.errors.is_empty());
            assert!(a.pop_event().is_none());
            let reply = b.reply(
                &device,
                &randr::get_screen_resources_current(order, major, b.root),
            );
            let current = randr::resources(order, &reply);
            assert_eq!(current.timestamp, old_stamp);
            assert_eq!(current.outputs.len(), 2);
            assert!(b.pop_event().is_none());
        }

        // Round 3: host submits a hotplug topology before the deadline.
        {
            let device = initial_device(PROFILE_RANDR_LOGICAL);
            let mut a = device.adopt(order);
            let mut b = device.adopt(order);
            let (major, event_base, _) = a.query_major(&device, b"RANDR").expect("RANDR");
            let _ = b.query_major(&device, b"RANDR").expect("RANDR");
            a.send(&randr::select_input(order, major, a.root, 0xF));
            a.pump(&device);
            let reply = a.reply(
                &device,
                &randr::get_screen_resources_current(order, major, a.root),
            );
            let old = randr::resources(order, &reply);
            let secondary_output = old.outputs[1];
            let seq = a.send(&set_output_primary(order, major, a.root, secondary_output));
            device.pump();
            let hotplug_outputs = vec![out(
                41,
                2,
                0x3,
                0,
                -360,
                1280,
                720,
                (2560, 1440),
                60000,
                (2, 1),
                0,
            )];
            assert_eq!(
                device.submit(2, 3, [1280, 720, 320, 180], &hotplug_outputs),
                V2_OK
            );
            assert_eq!(device.resolve(0, 1, 2, 0, &[]), V2_STALE);
            let (code, config_request) = device.next(HEAD + REQUEST_BYTES);
            assert_eq!(code, V2_OK);
            let config_request = config_request.expect("original tag 3 preserved");
            assert_eq!(config_request.tag, TAG_DISPLAY_CONFIG_REQUEST);
            assert_eq!(
                config_request.request_kind,
                Some(REQUEST_SET_OUTPUT_PRIMARY)
            );
            assert_eq!(config_request.request_id, 1);
            assert_eq!(config_request.status, 0);
            assert_eq!(config_request.root, Some(INITIAL_ROOT));
            let topology_changed = device.expect_event();
            assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
            assert_eq!(topology_changed.topology_generation, Some(3));
            assert_eq!(topology_changed.root, Some([1280, 720, 320, 180]));
            assert_eq!(topology_changed.outputs, hotplug_outputs);
            assert_eq!(device.next(HEAD + REQUEST_BYTES).0, V2_AGAIN);
            assert_eq!(device.resolve(0, 1, 2, 0, &[]), V2_STALE);

            let reply = b.reply(
                &device,
                &randr::get_screen_resources_current(order, major, b.root),
            );
            let hotplug_resources = randr::resources(order, &reply);
            let hotplug_stamp = hotplug_resources.timestamp;
            assert_eq!(hotplug_resources.outputs.len(), 1);
            a.pump(&device);
            let err = a.pop_error();
            assert_eq!(err.code, ERROR_BAD_ACCESS);
            assert_eq!(err.sequence, seq);
            assert!(
                a.errors.is_empty(),
                "only one wire result for the cancelled write"
            );
            let mut events = Vec::new();
            while let Some(event) = a.pop_event() {
                events.push(event);
            }
            assert_eq!(events.len(), 5, "normal hotplug notification set");
            assert_eq!(
                parse_randr_event(order, event_base, &events[0]),
                RandrEvent::ScreenChange {
                    timestamp: hotplug_stamp,
                    config_timestamp: hotplug_stamp,
                    root: a.root,
                    request_window: a.root,
                    width: 1280,
                    height: 720,
                    mwidth: 320,
                    mheight: 180,
                }
            );
        }
    }
}

/// Capacity and queue boundaries: full queue leaves the pending request alive,
/// short inline capacity preserves the head, exact capacity delivers it, and
/// generation-1 root mismatches reject without side effects (C-X06-ABI).
pub fn full_queue_and_capacity_boundaries() {
    // max_pending_events=1: full queue refuses the active submit without
    // cancelling the pending request; after reading tag 3 the retry succeeds.
    for order in [Order::Le, Order::Be] {
        {
            let device = initial_device_with_limit(1);
            let mut a = device.adopt(order);
            let (major, _, _) = a.query_major(&device, b"RANDR").expect("RANDR");
            let reply = a.reply(
                &device,
                &randr::get_screen_resources_current(order, major, a.root),
            );
            let secondary_output = randr::resources(order, &reply).outputs[1];
            let seq = a.send(&set_output_primary(order, major, a.root, secondary_output));
            device.pump();
            let hotplug_device = vec![out(
                41,
                2,
                0x3,
                0,
                -360,
                1280,
                720,
                (2560, 1440),
                60000,
                (2, 1),
                0,
            )];
            assert_eq!(
                device.submit(2, 3, [1280, 720, 320, 180], &hotplug_device),
                V2_LIMIT
            );
            assert_eq!(
                device.resolve(0, 1, 2, 0, &[]),
                V2_INVALID,
                "request stays alive and undelivered"
            );
            let (code, config_request) = device.next(HEAD + REQUEST_BYTES);
            assert_eq!(code, V2_OK);
            let config_request = config_request.expect("original tag 3 still at the head");
            assert_eq!(config_request.request_id, 1);
            assert_eq!(
                config_request.request_kind,
                Some(REQUEST_SET_OUTPUT_PRIMARY)
            );
            assert_eq!(config_request.status, 0);
            assert_eq!(
                device.submit(2, 3, [1280, 720, 320, 180], &hotplug_device),
                V2_OK
            );
            let topology_changed = device.expect_event();
            assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
            assert_eq!(topology_changed.topology_generation, Some(3));
            assert_eq!(topology_changed.root, Some([1280, 720, 320, 180]));
            assert_eq!(topology_changed.outputs, hotplug_device);
            device.assert_no_event();
            a.pump(&device);
            let err = a.pop_error();
            assert_eq!(err.code, ERROR_BAD_ACCESS);
            assert_eq!(err.sequence, seq);
            assert!(a.errors.is_empty());
        }

        // Variant: after reading the queued tag 3, an ordinary reject settles OK.
        {
            let device = initial_device_with_limit(1);
            let mut a = device.adopt(order);
            let (major, _, _) = a.query_major(&device, b"RANDR").expect("RANDR");
            let reply = a.reply(
                &device,
                &randr::get_screen_resources_current(order, major, a.root),
            );
            let old = randr::resources(order, &reply);
            let old_stamp = old.timestamp;
            let secondary_output = old.outputs[1];
            let _ = a.send(&set_output_primary(order, major, a.root, secondary_output));
            device.pump();
            let hotplug_device = vec![out(
                41,
                2,
                0x3,
                0,
                -360,
                1280,
                720,
                (2560, 1440),
                60000,
                (2, 1),
                0,
            )];
            assert_eq!(
                device.submit(2, 3, [1280, 720, 320, 180], &hotplug_device),
                V2_LIMIT
            );
            let (code, _) = device.next(HEAD + REQUEST_BYTES);
            assert_eq!(code, V2_OK);
            assert_eq!(device.resolve(0, 1, 2, 0, &[]), V2_OK);
            device.assert_no_event();
            a.pump(&device);
            let err = a.pop_error();
            assert_eq!(err.code, ERROR_BAD_ACCESS);
            let reply = a.reply(
                &device,
                &randr::get_screen_resources_current(order, major, a.root),
            );
            let current = randr::resources(order, &reply);
            assert_eq!(current.timestamp, old_stamp);
            assert_eq!(current.outputs.len(), 2);
        }
    }

    // max_pending_events=1: a queued tag 4 occupies the queue, so a new active
    // submit is LIMIT, generation 2 remains queryable, and the retry succeeds
    // after the tag 4 is drained.
    for order in [Order::Le, Order::Be] {
        let device = Device::create(PROFILE_RANDR_LOGICAL, (1920, 1080, 0, 0), 1);
        assert_eq!(device.submit(1, 2, INITIAL_ROOT, &initial_outputs()), V2_OK);
        let mut client = device.adopt(order);
        let (major, _, _) = client.query_major(&device, b"RANDR").expect("RANDR");
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let initial_resources = randr::resources(order, &reply);
        assert_eq!(initial_resources.outputs.len(), 2);
        assert_eq!(
            device.submit(2, 3, INITIAL_ROOT, &initial_outputs()),
            V2_LIMIT
        );
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let unchanged_resources = randr::resources(order, &reply);
        assert_eq!(unchanged_resources.timestamp, initial_resources.timestamp);
        assert_eq!(unchanged_resources.outputs, initial_resources.outputs);
        let topology_changed = device.expect_event();
        assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology_changed.topology_generation, Some(2));
        assert_eq!(topology_changed.root, Some(INITIAL_ROOT));
        assert_eq!(topology_changed.outputs, initial_outputs());
        assert_eq!(device.submit(2, 3, INITIAL_ROOT, &initial_outputs()), V2_OK);
        let topology_changed = device.expect_event();
        assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology_changed.topology_generation, Some(3));
        assert_eq!(topology_changed.root, Some(INITIAL_ROOT));
        assert_eq!(topology_changed.outputs, initial_outputs());
        device.assert_no_event();
    }

    // Short and exact inline capacity for tag 3 and tag 4.
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let mut a = device.adopt(order);
        let (major, _, _) = a.query_major(&device, b"RANDR").expect("RANDR");
        let reply = a.reply(
            &device,
            &randr::get_screen_resources_current(order, major, a.root),
        );
        let secondary_output = randr::resources(order, &reply).outputs[1];
        a.send(&set_output_primary(order, major, a.root, secondary_output));
        device.pump();
        let (code, event) = device.next(HEAD + REQUEST_BYTES - 1);
        assert_eq!(code, V2_LIMIT);
        assert!(event.is_none());
        let (code, event) = device.next(HEAD + REQUEST_BYTES);
        assert_eq!(code, V2_OK);
        let event = event.expect("tag 3 with exact inline capacity");
        assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
        assert_eq!(
            event.payload_size,
            REQUEST_BYTES as u32 + 2 * OUTPUT_BYTES as u32
        );
        assert_eq!(event.request_kind, Some(REQUEST_SET_OUTPUT_PRIMARY));
        assert_eq!(event.expected, Some(2));
        assert_eq!(event.root, Some(INITIAL_ROOT));
        let mut promoted_secondary_topology = initial_outputs();
        promoted_secondary_topology[0].flags = 0x3;
        promoted_secondary_topology[1].flags = 0x7;
        assert_eq!(event.outputs, promoted_secondary_topology);
        assert_eq!(device.next(HEAD + REQUEST_BYTES).0, V2_AGAIN);
        assert_eq!(device.resolve(0, event.request_id, 2, 0, &[]), V2_OK);
        a.pump(&device);
        assert_eq!(a.pop_error().code, ERROR_BAD_ACCESS);

        assert_eq!(
            device.submit(2, 3, INITIAL_ROOT, &promoted_secondary_topology),
            V2_OK
        );
        let (code, event) = device.next(HEAD + TOPOLOGY_BYTES - 1);
        assert_eq!(code, V2_LIMIT);
        assert!(event.is_none());
        let (code, event) = device.next(HEAD + TOPOLOGY_BYTES);
        assert_eq!(code, V2_OK);
        let event = event.expect("tag 4 with exact inline capacity");
        assert_eq!(event.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(
            event.payload_size,
            TOPOLOGY_BYTES as u32 + 2 * OUTPUT_BYTES as u32
        );
        assert_eq!(event.topology_generation, Some(3));
        assert_eq!(event.root, Some(INITIAL_ROOT));
        assert_eq!(event.outputs, promoted_secondary_topology);
        assert_eq!(device.next(HEAD + TOPOLOGY_BYTES).0, V2_AGAIN);
    }

    // Root four-field validation from generation 1 keeps the initial snapshot.
    for order in [Order::Le, Order::Be] {
        let device = Device::create(PROFILE_RANDR_LOGICAL, (1920, 1080, 0, 0), 16);
        let mut client = device.adopt(order);
        let (major, _, _) = client.query_major(&device, b"RANDR").expect("RANDR");
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let initial = randr::resources(order, &reply);
        assert_eq!(initial.outputs.len(), 1);
        assert_eq!(mode_names(&initial), vec!["1920x1080@60000mHz"]);
        let reply = client.reply(
            &device,
            &randr::get_output_info(order, major, initial.outputs[0], initial.timestamp),
        );
        let info = randr::output_info(order, &reply);
        assert_eq!(info.name, b"X11-1");
        assert_eq!(info.num_preferred, 1);
        assert_eq!(
            device.submit(1, 2, [100, 100, 0, 0], &initial_outputs()),
            V2_INVALID
        );
        assert_eq!(
            device.submit(1, 2, [3200, 1440, 65536, 0], &initial_outputs()),
            V2_INVALID
        );
        device.assert_no_event();
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let unchanged = randr::resources(order, &reply);
        assert_eq!(unchanged.timestamp, initial.timestamp);
        assert_eq!(unchanged.outputs, initial.outputs);
        assert_eq!(device.submit(1, 2, INITIAL_ROOT, &initial_outputs()), V2_OK);
        let topology_changed = device.expect_event();
        assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology_changed.topology_generation, Some(2));
        assert_eq!(topology_changed.root, Some(INITIAL_ROOT));
        assert_eq!(topology_changed.outputs, initial_outputs());
    }

    // Boundary layout: output 40 at (0,0) and 41 at (1920,0) both scale 1/1;
    // changing 40 to 2560x1440 keeps the root at 4480x1440.
    for order in [Order::Le, Order::Be] {
        let device = Device::create(PROFILE_RANDR_LOGICAL, (1920, 1080, 0, 0), 16);
        let layout = vec![
            out(40, 2, 0x7, 0, 0, 1920, 1080, (1920, 1080), 60000, (1, 1), 0),
            out(
                41,
                2,
                0x3,
                1920,
                0,
                2560,
                1440,
                (2560, 1440),
                60000,
                (1, 1),
                0,
            ),
        ];
        assert_eq!(device.submit(1, 2, [4480, 1440, 0, 0], &layout), V2_OK);
        let _ = device.expect_event();
        let mut a = device.adopt(order);
        let (major, _, _) = a.query_major(&device, b"RANDR").expect("RANDR");
        let reply = a.reply(
            &device,
            &randr::get_screen_resources_current(order, major, a.root),
        );
        let res = randr::resources(order, &reply);
        let primary_crtc = res.crtcs[0];
        let primary_output = res.outputs[0];
        let mode2560 = res.modes[1].id;
        a.send(&set_crtc_config(
            order,
            major,
            primary_crtc,
            0,
            res.timestamp,
            0,
            0,
            mode2560,
            ROTATE_0,
            &[primary_output],
        ));
        device.pump();
        let event = device.expect_event();
        assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
        assert_eq!(event.request_kind, Some(REQUEST_SET_CRTC));
        assert_eq!(event.root, Some([4480, 1440, 0, 0]));
        let mut expected = layout.clone();
        expected[0] = out(40, 2, 0x7, 0, 0, 2560, 1440, (2560, 1440), 60000, (1, 1), 0);
        assert_eq!(event.outputs, expected);
        assert_eq!(expected[1], layout[1]);
    }
}

#[repr(C)]
struct V1ConfigExt {
    size: u32,
    abi_version: u32,
    root_width: u32,
    root_height: u32,
    max_clients: u32,
    max_request_units: u32,
    max_pixmap_bytes: u32,
    max_surfaces: u32,
    frame_credit: u32,
    max_leases: u32,
    max_queued_input: u32,
    max_output_bytes: u32,
    cookie: *const u8,
    cookie_len: u32,
    reserved: u32,
    enabled_extensions: u32,
}

fn v1_device(root_width: u32, root_height: u32, enabled_extensions: u32) -> Device {
    let mut config = V1ConfigExt {
        size: 68,
        abi_version: 2,
        root_width,
        root_height,
        max_clients: 4,
        max_request_units: 4096,
        max_pixmap_bytes: 16 * 1024 * 1024,
        max_surfaces: 8,
        frame_credit: 2,
        max_leases: 8,
        max_queued_input: 8,
        max_output_bytes: 65536,
        cookie: COOKIE.as_ptr(),
        cookie_len: COOKIE.len() as u32,
        reserved: 0,
        enabled_extensions,
    };
    let mut instance: *mut XsvInstance = std::ptr::null_mut();
    assert_eq!(
        xsv_create(
            (&mut config as *mut V1ConfigExt).cast::<XsvConfig>(),
            &mut instance
        ),
        0,
        "v1 create"
    );
    let poll = xsv_poll_fd(instance);
    Device { instance, poll }
}

/// Default ABI v2 has neither extension; the static single-output profile has
/// RANDR read/selection but no XINERAMA or logical write requests
/// (C-X06-ABI/QUERY).
pub fn profile_discovery_and_static_fallback() {
    for order in [Order::Le, Order::Be] {
        let device = Device::create(0, (1024, 768, 0, 0), 8);
        let mut client = device.adopt(order);
        assert!(client.query_major(&device, b"RANDR").is_none());
        assert!(client.query_major(&device, b"XINERAMA").is_none());
        assert_eq!(
            device.submit(1, 2, INITIAL_ROOT, &initial_outputs()),
            V2_INVALID
        );

        let device = v1_device(1920, 1080, ENABLED_RANDR);
        let mut client = device.adopt_v1(order);
        let (major, _, _) = client.query_major(&device, b"RANDR").expect("static RANDR");
        assert!(client.query_major(&device, b"XINERAMA").is_none());
        let err = client.error(
            &device,
            &set_screen_size(order, major, client.root, 3500, 3000, 0, 0),
        );
        assert_eq!(err.code, ERROR_BAD_REQUEST);
        let err = client.error(&device, &set_output_primary(order, major, client.root, 0));
        assert_eq!(err.code, ERROR_BAD_REQUEST);
        let err = client.error(
            &device,
            &set_crtc_config(order, major, 0, 0, 0, 0, 0, 0, ROTATE_0, &[]),
        );
        assert_eq!(err.code, ERROR_BAD_REQUEST);
        // The v2 logical submission entry rejects the v1 instance without reading.
        assert_eq!(
            device.submit(1, 2, INITIAL_ROOT, &initial_outputs()),
            V2_INVALID
        );
    }
}

fn root_resize_outputs() -> Vec<OutRec> {
    vec![
        out(40, 2, 0x7, 0, 0, 1920, 1080, (1920, 1080), 60000, (1, 1), 0),
        out(
            41,
            2,
            0x3,
            1920,
            500,
            2560,
            1440,
            (2560, 1440),
            60000,
            (1, 1),
            0,
        ),
    ]
}

fn draw_root_pixel(client: &mut WireClient, device: &Device, gc: u32, color: u32, x: i16, y: i16) {
    let order = client.order;
    client.send(&core_wire::create_gc(order, gc, client.root, 4, &[color]));
    client.send(&core_wire::poly_fill_rectangles(
        order,
        client.root,
        gc,
        &[(x, y, 1, 1)],
    ));
    device.pump();
}

fn read_root_pixel(client: &mut WireClient, device: &Device, x: i16, y: i16) -> u32 {
    let order = client.order;
    let reply = client.reply(
        device,
        &core_wire::get_image(order, 2, client.root, x, y, 1, 1, 0xFFFF_FFFF),
    );
    let image = core_wire::parse_image(order, &reply);
    let bytes: [u8; 4] = image.data[..4].try_into().expect("one pixel");
    u32::from_le_bytes(bytes) & 0x00FF_FFFF
}

/// A committed root resize swaps in matching backing, notifies Core
/// `StructureNotify` subscribers and keeps drawing/read-back consistent
/// (C-X06-COMMIT, C-12, C-13).
pub fn root_resize__commits_backing_and_core_notify() {
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let mut client = device.adopt(order);
        let gc = client.xid(0x400);
        client.send(&core_wire::change_window_attributes(
            order,
            client.root,
            &core_wire::WindowAttributes {
                event_mask: Some(1 << 17),
                ..Default::default()
            },
        ));
        device.pump();
        assert_eq!(
            device.submit(2, 3, [4480, 1940, 0, 0], &root_resize_outputs()),
            V2_OK
        );
        let topology_changed = device.expect_event();
        assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology_changed.topology_generation, Some(3));
        device.pump();
        client.drain();
        let packet = client.pop_event().expect("root ConfigureNotify");
        assert_eq!(packet[0], 22, "ConfigureNotify");
        assert_eq!(order.u32(&packet[4..8]), client.root);
        assert_eq!(order.u32(&packet[8..12]), client.root);
        assert_eq!(order.u16(&packet[16..18]) as i16, 0);
        assert_eq!(order.u16(&packet[18..20]) as i16, 0);
        assert_eq!(order.u16(&packet[20..22]), 4480);
        assert_eq!(order.u16(&packet[22..24]), 1940);
        assert_eq!(order.u16(&packet[24..26]), 0);
        let reply = client.reply(&device, &core_wire::get_geometry(order, client.root));
        let geometry = core_wire::parse_geometry(order, &reply);
        assert_eq!(
            (geometry.x, geometry.y, geometry.width, geometry.height),
            (0, 0, 4480, 1940)
        );
        draw_root_pixel(&mut client, &device, gc, 0x0012_3456, 4400, 1900);
        assert_eq!(
            read_root_pixel(&mut client, &device, 4400, 1900),
            0x0012_3456
        );
        assert!(client.pop_event().is_none());
    }
}

/// Root backing reservation failure leaves geometry, topology, notifications
/// and a pending decision untouched (C-X06-COMMIT / C-X06-WRITE).
pub fn root_resize__quota_failure_keeps_topology_and_pending() {
    for order in [Order::Le, Order::Be] {
        let device = Device::create_with(
            PROFILE_RANDR_LOGICAL,
            (1920, 1080, 0, 0),
            16,
            20_000_000,
            262_144,
        );
        assert_eq!(device.submit(1, 2, INITIAL_ROOT, &initial_outputs()), V2_OK);
        let _ = device.expect_event();
        let mut a = device.adopt(order);
        let mut b = device.adopt(order);
        let (major, _, _) = b.query_major(&device, b"RANDR").expect("RANDR");
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        let res = randr::resources(order, &reply);
        let stamp = res.timestamp;
        let primary_crtc = res.crtcs[0];
        let primary_output = res.outputs[0];
        let secondary_output = res.outputs[1];
        let mode2560 = res.modes[1].id;
        a.send(&core_wire::change_window_attributes(
            order,
            a.root,
            &core_wire::WindowAttributes {
                event_mask: Some(1 << 17),
                ..Default::default()
            },
        ));
        a.pump(&device);
        a.send(&set_output_primary(order, major, a.root, secondary_output));
        a.pump(&device);
        let config_request = device.expect_event();
        assert_eq!(config_request.tag, TAG_DISPLAY_CONFIG_REQUEST);
        let request_id = config_request.request_id;
        assert_eq!(
            device.submit(2, 3, [4480, 1940, 0, 0], &root_resize_outputs()),
            V2_LIMIT
        );
        device.assert_no_event();
        a.drain();
        assert!(
            a.pop_event().is_none(),
            "failed reserve must not notify the root"
        );
        let reply = b.reply(&device, &core_wire::get_geometry(order, b.root));
        let geometry = core_wire::parse_geometry(order, &reply);
        assert_eq!((geometry.width, geometry.height), (3200, 1440));
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        assert_eq!(randr::resources(order, &reply).timestamp, stamp);
        assert_eq!(device.resolve(0, request_id, 2, 0, &[]), V2_OK);
        a.pump(&device);
        assert_eq!(a.pop_error().code, ERROR_BAD_ACCESS);

        // The accept path reserves the same backing and likewise keeps the
        // pending request alive when the layout cannot fit.
        a.send(&set_crtc_config(
            order,
            major,
            primary_crtc,
            0,
            stamp,
            0,
            360,
            mode2560,
            ROTATE_90,
            &[primary_output],
        ));
        a.pump(&device);
        let config_request = device.expect_event();
        assert_eq!(config_request.tag, TAG_DISPLAY_CONFIG_REQUEST);
        let request_id = config_request.request_id;
        let candidate = config_request.outputs.clone();
        let root = config_request.root.expect("candidate root");
        assert!(u64::from(root[0]) * u64::from(root[1]) * 4 > 20_000_000);
        assert_eq!(device.resolve(1, request_id, 2, 3, &candidate), V2_LIMIT);
        device.assert_no_event();
        assert_eq!(device.resolve(0, request_id, 2, 0, &[]), V2_OK);
        a.pump(&device);
        assert_eq!(a.pop_reply()[1], 3, "rejected SetCrtcConfig");
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        assert_eq!(randr::resources(order, &reply).timestamp, stamp);
        assert!(b.pop_event().is_none());
    }
}

/// A root backing allocation failure with sufficient nominal quota returns
/// LIMIT for both active submission and accept, preserving the committed
/// snapshot, the event queue and the pending decision (C-X06-ABI /
/// C-X06-COMMIT).
pub fn root_resize__allocation_failure_returns_limit_without_side_effects() {
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let mut a = device.adopt(order);
        let mut b = device.adopt(order);
        let (major, _, _) = b.query_major(&device, b"RANDR").expect("RANDR");
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        let res = randr::resources(order, &reply);
        let stamp = res.timestamp;
        let primary_crtc = res.crtcs[0];
        let primary_output = res.outputs[0];
        let mode2560 = res.modes[1].id;
        a.send(&core_wire::change_window_attributes(
            order,
            a.root,
            &core_wire::WindowAttributes {
                event_mask: Some(1 << 17),
                ..Default::default()
            },
        ));
        a.pump(&device);
        // A legal candidate growing the root to 3200x2920 (37.4 MB), within
        // the 64 MB quota, so only the allocator can fail.
        a.send(&set_crtc_config(
            order,
            major,
            primary_crtc,
            0,
            stamp,
            0,
            360,
            mode2560,
            ROTATE_90,
            &[primary_output],
        ));
        a.pump(&device);
        let config_request = device.expect_event();
        assert_eq!(config_request.tag, TAG_DISPLAY_CONFIG_REQUEST);
        let request_id = config_request.request_id;
        let candidate = config_request.outputs.clone();
        let candidate_root = config_request.root.expect("candidate root");
        assert_ne!(candidate_root, INITIAL_ROOT);
        assert!(
            u64::from(candidate_root[0]) * u64::from(candidate_root[1]) * 4 <= 64 * 1024 * 1024
        );
        device.set_root_allocation_failure(true);
        a.packets.clear();

        // Active submission: allocation fails after validation and nominal
        // quota, so the call returns LIMIT without a tag 4 or Core notify.
        assert_eq!(
            device.submit(2, 3, [4480, 1940, 0, 0], &root_resize_outputs()),
            V2_LIMIT
        );
        device.assert_no_event();
        a.drain();
        assert!(
            a.packets.is_empty(),
            "failed allocation must not notify the root"
        );
        let reply = b.reply(&device, &core_wire::get_geometry(order, b.root));
        let geometry = core_wire::parse_geometry(order, &reply);
        assert_eq!((geometry.width, geometry.height), (3200, 1440));
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        assert_eq!(randr::resources(order, &reply).timestamp, stamp);

        // Accept: the pending request survives and fails only on allocation.
        assert_eq!(device.resolve(1, request_id, 2, 3, &candidate), V2_LIMIT);
        device.assert_no_event();
        a.drain();
        assert!(
            a.packets.is_empty(),
            "failed accept must not notify the root"
        );
        let reply = b.reply(&device, &core_wire::get_geometry(order, b.root));
        let geometry = core_wire::parse_geometry(order, &reply);
        assert_eq!((geometry.width, geometry.height), (3200, 1440));
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        assert_eq!(randr::resources(order, &reply).timestamp, stamp);

        // With allocation available the same pending request still commits,
        // proving its state and deadline were untouched by both failures.
        device.set_root_allocation_failure(false);
        assert_eq!(device.resolve(1, request_id, 2, 3, &candidate), V2_OK);
        let topology_changed = device.expect_event();
        assert_eq!(topology_changed.tag, TAG_TOPOLOGY_CHANGED);
        assert_eq!(topology_changed.topology_generation, Some(3));
        assert_eq!(topology_changed.root, Some(candidate_root));
        assert_eq!(topology_changed.outputs, candidate);
        device.assert_no_event();
        a.pump(&device);
        let reply = a.pop_packet();
        assert_eq!(reply[0], 1, "SetCrtcConfig reply");
        assert_eq!(reply[1], 0, "Success");
        let notify = a.pop_packet();
        assert_eq!(notify[0], 22, "ConfigureNotify");
        assert_eq!(order.u16(&notify[20..22]), candidate_root[0] as u16);
        assert_eq!(order.u16(&notify[22..24]), candidate_root[1] as u16);
        let reply = b.reply(&device, &core_wire::get_geometry(order, b.root));
        let geometry = core_wire::parse_geometry(order, &reply);
        assert_eq!(
            (geometry.width, geometry.height),
            (candidate_root[0] as u16, candidate_root[1] as u16)
        );
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        assert_ne!(randr::resources(order, &reply).timestamp, stamp);
    }
}

/// The tag 4 slot is reserved before wire delivery, so a slow client's
/// overflow cleanup cannot consume it; a full queue fails without side effects
/// (C-X06-COMMIT).
pub fn topology_changed_slot__is_reserved_before_wire_cleanup() {
    for order in [Order::Le, Order::Be] {
        let device = Device::create_with(
            PROFILE_RANDR_LOGICAL,
            (1920, 1080, 0, 0),
            1,
            64 * 1024 * 1024,
            200,
        );
        assert_eq!(device.submit(1, 2, INITIAL_ROOT, &initial_outputs()), V2_OK);
        let _ = device.expect_event();
        let mut b = device.adopt(order);
        let (major, _, _) = b.query_major(&device, b"RANDR").expect("RANDR");
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        let res = randr::resources(order, &reply);
        let stamp = res.timestamp;
        let primary_crtc = res.crtcs[0];
        let primary_output = res.outputs[0];
        let mode2560 = res.modes[1].id;
        let mut a = device.adopt(order);
        let window = a.xid(0x500);
        a.send(&core_wire::create_window(
            order,
            window,
            a.root,
            0,
            0,
            32,
            32,
            0,
            core_wire::INPUT_OUTPUT,
            &Default::default(),
        ));
        a.send(&core_wire::map_window(order, window));
        device.pump();
        let mut saw_upsert = false;
        loop {
            let (code, event) = device.next(size_of::<XsvEventV2>());
            if code == V2_AGAIN {
                break;
            }
            assert_eq!(code, V2_OK);
            let event = event.expect("event");
            if event.tag == TAG_SURFACE_UPSERT {
                saw_upsert = true;
            }
        }
        assert!(saw_upsert, "mapped window exports a surface");
        // Six 32-byte replies stay queued when the dispatch budget ends
        // before the flush step: 192 bytes against a 200-byte output quota.
        for _ in 0..6 {
            a.send(&crate::session::query_extension_request(order, b"RANDR"));
        }
        a.send(&set_crtc_config(
            order,
            major,
            primary_crtc,
            0,
            stamp,
            0,
            360,
            mode2560,
            ROTATE_0,
            &[primary_output],
        ));
        assert_eq!(xsv_dispatch(device.instance, 8), 0);
        let config_request = device.expect_event();
        assert_eq!(config_request.tag, TAG_DISPLAY_CONFIG_REQUEST);
        let candidate = config_request.outputs.clone();
        assert_eq!(
            device.resolve(1, config_request.request_id, 2, 3, &candidate),
            V2_OK
        );
        let mut topology_changed_count = 0;
        let mut first_topology_changed = None;
        loop {
            let (code, event) = device.next(size_of::<XsvEventV2>());
            if code == V2_AGAIN {
                break;
            }
            assert_eq!(code, V2_OK);
            let event = event.expect("event");
            if event.tag == TAG_TOPOLOGY_CHANGED {
                topology_changed_count += 1;
                first_topology_changed = Some(event);
            }
        }
        assert_eq!(
            topology_changed_count, 1,
            "successful commit delivers one tag 4"
        );
        let topology_changed = first_topology_changed.expect("tag 4 present");
        assert_eq!(topology_changed.topology_generation, Some(3));
        assert_eq!(topology_changed.outputs, candidate);
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        assert_ne!(randr::resources(order, &reply).timestamp, stamp);
    }

    for order in [Order::Le, Order::Be] {
        let device = Device::create_with(
            PROFILE_RANDR_LOGICAL,
            (1920, 1080, 0, 0),
            1,
            64 * 1024 * 1024,
            262_144,
        );
        assert_eq!(device.submit(1, 2, INITIAL_ROOT, &initial_outputs()), V2_OK);
        let _ = device.expect_event();
        let mut a = device.adopt(order);
        let mut b = device.adopt(order);
        let (major, _, _) = b.query_major(&device, b"RANDR").expect("RANDR");
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        let res = randr::resources(order, &reply);
        let stamp = res.timestamp;
        let secondary_output = res.outputs[1];
        a.send(&set_output_primary(order, major, a.root, secondary_output));
        a.pump(&device);
        let config_request = device.expect_event();
        let request_id = config_request.request_id;
        let window = b.xid(0x600);
        b.send(&core_wire::create_window(
            order,
            window,
            b.root,
            0,
            0,
            16,
            16,
            0,
            core_wire::INPUT_OUTPUT,
            &Default::default(),
        ));
        b.send(&core_wire::map_window(order, window));
        device.pump();
        let mut candidate = initial_outputs();
        candidate[0].flags = 0x3;
        candidate[1].flags = 0x7;
        assert_eq!(device.resolve(1, request_id, 2, 3, &candidate), V2_LIMIT);
        assert_eq!(device.resolve(0, request_id, 2, 0, &[]), V2_OK);
        a.pump(&device);
        assert_eq!(a.pop_error().code, ERROR_BAD_ACCESS);
        loop {
            let (code, event) = device.next(size_of::<XsvEventV2>());
            if code == V2_AGAIN {
                break;
            }
            assert_eq!(code, V2_OK);
            assert_ne!(event.expect("event").tag, TAG_TOPOLOGY_CHANGED);
        }
        let reply = b.reply(
            &device,
            &randr::get_screen_resources_current(order, major, b.root),
        );
        assert_eq!(randr::resources(order, &reply).timestamp, stamp);
    }
}

/// The tag 3 header keeps the unwrapped connection sequence across the first
/// 16-bit wire wrap while wire replies keep only its low 16 bits (C-X06-ABI).
pub fn config_request_sequence__keeps_full_counter_across_wire_wrap() {
    for order in [Order::Le, Order::Be] {
        let device = initial_device(PROFILE_RANDR_LOGICAL);
        let mut client = device.adopt(order);
        let (major, _, _) = client.query_major(&device, b"RANDR").expect("RANDR");
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let res = randr::resources(order, &reply);
        let secondary_output = res.outputs[1];
        let need = 65535 - (client.full_requests % 65536);
        client.send_noops(&device, need);
        let expected_full = client.full_requests + 1;
        assert_eq!(expected_full % 65536, 0, "target lands on the wire wrap");
        assert!(expected_full > 0xFFFF, "first wire wrap reached");
        let seq = client.send(&set_output_primary(
            order,
            major,
            client.root,
            secondary_output,
        ));
        assert_eq!(seq, expected_full as u16);
        device.pump();
        let event = device.expect_event();
        assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
        assert_eq!(event.sequence, expected_full, "ABI keeps the full sequence");
        assert_eq!(device.resolve(0, event.request_id, 2, 0, &[]), V2_OK);
        client.pump(&device);
        let error = client.pop_error();
        assert_eq!(error.code, ERROR_BAD_ACCESS);
        assert_eq!(error.sequence, 0, "wire keeps the low 16 bits");
    }
}

/// Converting a root coordinate back to host layout checks overflow and
/// rejects `BadValue` without queueing a tag 3 (C-X06-OUTPUT / C-X06-WRITE).
pub fn crtc_coordinate__rejects_origin_overflow() {
    for order in [Order::Le, Order::Be] {
        let device = Device::create(PROFILE_RANDR_LOGICAL, (1920, 1080, 0, 0), 16);
        let boundary = vec![out(
            40,
            2,
            0x7,
            i32::MIN,
            0,
            1920,
            1080,
            (1920, 1080),
            60000,
            (1, 1),
            0,
        )];
        assert_eq!(device.submit(1, 2, [1920, 1080, 0, 0], &boundary), V2_OK);
        let _ = device.expect_event();
        let mut client = device.adopt(order);
        let (major, _, _) = client.query_major(&device, b"RANDR").expect("RANDR");
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let res = randr::resources(order, &reply);
        let stamp = res.timestamp;
        let crtc = res.crtcs[0];
        let primary_output = res.outputs[0];
        let mode = res.modes[0].id;
        client.send(&set_crtc_config(
            order,
            major,
            crtc,
            0,
            stamp,
            -1,
            0,
            mode,
            ROTATE_0,
            &[primary_output],
        ));
        client.pump(&device);
        assert_eq!(
            client.errors.len(),
            1,
            "origin overflow returns exactly one BadValue"
        );
        let err = client.pop_error();
        assert_eq!(err.code, ERROR_BAD_VALUE);
        device.assert_no_event();
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        assert_eq!(randr::resources(order, &reply).timestamp, stamp);
        client.send(&set_crtc_config(
            order,
            major,
            crtc,
            0,
            stamp,
            0,
            0,
            mode,
            ROTATE_0,
            &[primary_output],
        ));
        client.pump(&device);
        let event = device.expect_event();
        assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
        assert_eq!((event.outputs[0].x, event.outputs[0].y), (i32::MIN, 0));
        assert_eq!(event.outputs[0].width, 1920);
        assert_eq!(event.root, Some([1920, 1080, 0, 0]));
        assert_eq!(device.resolve(0, event.request_id, 2, 0, &[]), V2_OK);
        client.pump(&device);
        assert_eq!(client.pop_reply()[1], 3, "rejected SetCrtcConfig");

        let high = vec![out(
            40,
            2,
            0x7,
            i32::MAX,
            0,
            1920,
            1080,
            (1920, 1080),
            60000,
            (1, 1),
            0,
        )];
        assert_eq!(device.submit(2, 3, [1920, 1080, 0, 0], &high), V2_OK);
        let _ = device.expect_event();
        let reply = client.reply(
            &device,
            &randr::get_screen_resources_current(order, major, client.root),
        );
        let stamp = randr::resources(order, &reply).timestamp;
        client.send(&set_crtc_config(
            order,
            major,
            crtc,
            0,
            stamp,
            1,
            0,
            mode,
            ROTATE_0,
            &[primary_output],
        ));
        client.pump(&device);
        assert_eq!(
            client.errors.len(),
            1,
            "origin overflow returns exactly one BadValue"
        );
        let err = client.pop_error();
        assert_eq!(err.code, ERROR_BAD_VALUE);
        device.assert_no_event();
        client.send(&set_crtc_config(
            order,
            major,
            crtc,
            0,
            stamp,
            0,
            0,
            mode,
            ROTATE_0,
            &[primary_output],
        ));
        client.pump(&device);
        let event = device.expect_event();
        assert_eq!(event.tag, TAG_DISPLAY_CONFIG_REQUEST);
        assert_eq!(event.outputs[0].x, i32::MAX);
        assert_eq!(device.resolve(0, event.request_id, 3, 0, &[]), V2_OK);
        client.pump(&device);
        assert_eq!(client.pop_reply()[1], 3, "rejected SetCrtcConfig");
    }
}
