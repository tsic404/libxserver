//! C ABI for embedding libxserver (C-26, C-27).
//!
//! Ten exported functions drive one owner thread.  Records carry the caller's
//! byte capacity and the version reported by `xsv_abi_version`; only the
//! selected event's fields are written on success.  Invalid pointers are a
//! caller contract violation (C-24): nothing here unwinds across the boundary.

use std::os::unix::io::{FromRawFd, IntoRawFd, RawFd};
use std::os::unix::net::UnixStream;

use xserver_core::host::{HostEvent, Limits, Status, FRAME_FORMAT_BGRX8888, MAX_DAMAGE_RECTS};
use xserver_core::wm::{ResolveWindow, V2Event, V2_INVALID, V2_LIMIT, V2_OK};
use xserver_core::{Server, ServerConfig};

pub const ABI_VERSION: u32 = 1;
pub const ABI_VERSION_V2: u32 = 2;

const CONFIG_V2_ABI_BYTES: usize = 112;
const FORMAT_V2_BYTES: usize = 40;
const WINDOW_REQUEST_V2_BYTES: usize = 80;
const WINDOW_CLOSE_REQUEST_V2_BYTES: usize = 56;
const SURFACE_UPSERT_V2_BYTES: usize = 72;
const WINDOW_RESULT_V2_BYTES: usize = 72;
const EVENT_V2_PAYLOAD_OFFSET: usize = 112;

const ROLE_APPLICATION: u32 = 1;
const ROLE_XWM: u32 = 2;

const EVENT_V2_WINDOW_REQUEST: u32 = 1;
const EVENT_V2_WINDOW_CLOSE_REQUEST: u32 = 2;
const EVENT_V2_SURFACE_UPSERT: u32 = 5;
const EVENT_V2_SURFACE_HIDE: u32 = 6;
const EVENT_V2_SURFACE_DESTROY: u32 = 7;

const HARD_MAX_WINDOWS: u32 = 1_048_576;
const HARD_MAX_PIXMAPS: u32 = 1_048_576;
const HARD_MAX_PENDING_EVENTS: u32 = 1_048_576;
const HARD_MAX_FDS: u32 = 4096;
const HARD_MAX_XWM_RESOURCES: u32 = 1_048_576;
const HARD_MAX_FORMATS: u32 = 64;
const HARD_MAX_BUFFER_BYTES: u64 = 1 << 40;
const DEFAULT_MAX_REQUEST_UNITS: u32 = 4096;
const DEFAULT_MAX_OUTPUT_BYTES: u32 = 262_144;
const DEFAULT_MAX_QUEUED_INPUT: u32 = 64;
const MAX_COOKIE_BYTES: u32 = 4096;
const MAX_OUTPUT_BYTES_LIMIT: u32 = 67_108_864;
const MAX_QUEUED_INPUT_LIMIT: u32 = 65_536;

const CONFIG_V1_BYTES: usize = 64;
const CONFIG_V2_BYTES: usize = 68;
const CONFIG_VERSION: u32 = 1;
const CONFIG_VERSION_EXTENSIONS: u32 = 2;
const INPUT_BYTES: usize = std::mem::size_of::<XsvInput>();
const HEADER_BYTES: usize = 24;
const UPSERT_BYTES: u32 = 56;
const FRAME_BYTES: u32 = 128;

const EVENT_HIDE: u32 = 1;
const EVENT_DESTROY: u32 = 2;
const EVENT_UPSERT: u32 = 3;
const EVENT_FRAME: u32 = 4;

const PRESENTED: u32 = 1;
const DROPPED: u32 = 2;

const AF_UNIX: u16 = 1;
const MIN_REQUEST_UNITS: u32 = 4096;

#[repr(C)]
#[derive(Clone, Copy)]
struct XsvConfigV1 {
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

/// Full public record.  Version 1 callers pass only the `v1` prefix.
#[repr(C)]
pub struct XsvConfig {
    v1: XsvConfigV1,
    enabled_extensions: u32,
}

#[repr(C)]
pub struct XsvInput {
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

#[repr(C)]
#[derive(Clone, Copy)]
struct XsvRect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XsvEventHeader {
    size: u32,
    abi_version: u32,
    tag: u32,
    reserved: u32,
    surface: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XsvEventUpsert {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    stacking: u32,
    is_override_redirect: u32,
    transient_surface: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XsvEventFrame {
    token: u64,
    pixels: *const u8,
    length: u32,
    width: u32,
    height: u32,
    stride: u32,
    format: u32,
    damage_count: u32,
    damage: [XsvRect; MAX_DAMAGE_RECTS],
}

#[repr(C)]
union XsvEventData {
    upsert: XsvEventUpsert,
    frame: XsvEventFrame,
    reserved: [u64; 13],
}

#[repr(C)]
pub struct XsvEvent {
    header: XsvEventHeader,
    data: XsvEventData,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvFormatV2 {
    size: u32,
    abi_version: u32,
    fourcc: u32,
    plane_count: u32,
    modifier: u64,
    color_model: u32,
    color_range: u32,
    sync_modes: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvConfigV2 {
    size: u32,
    abi_version: u32,
    flags: u32,
    root_width: u32,
    root_height: u32,
    root_width_mm: u32,
    root_height_mm: u32,
    max_clients: u32,
    max_windows: u32,
    max_pixmaps: u32,
    max_bytes: u32,
    max_pending_events: u32,
    max_fds: u32,
    max_xwm_resources: u32,
    max_request_units: u32,
    max_output_bytes: u32,
    max_queued_input: u32,
    cookie_len: u32,
    format_count: u32,
    reserved: u32,
    enabled_profiles: u64,
    max_buffer_bytes: u64,
    cookie: *const u8,
    formats: *const XsvFormatV2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvWindowRequestV2 {
    size: u32,
    abi_version: u32,
    request_kind: u32,
    requested_state: u32,
    state_mask: u32,
    reserved: u32,
    instance_generation: u64,
    request_id: u64,
    window_generation: u64,
    expected_state_version: u64,
    xid: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvWindowCloseRequestV2 {
    size: u32,
    abi_version: u32,
    protocol: u32,
    reserved: u32,
    instance_generation: u64,
    request_id: u64,
    window_generation: u64,
    xid: u32,
    reserved2: u32,
    monotonic_ns: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvSurfaceUpsertV2 {
    size: u32,
    abi_version: u32,
    flags: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    stacking: u32,
    xid: u32,
    reserved: u32,
    window_generation: u64,
    transient_instance_generation: u64,
    transient_xid: u32,
    transient_reserved: u32,
    transient_window_generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvWindowResultV2 {
    size: u32,
    abi_version: u32,
    decision: u32,
    state_mask: u32,
    instance_generation: u64,
    request_id: u64,
    window_generation: u64,
    xid: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    state: u32,
    focus: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union XsvEventPayloadV2 {
    window_request: XsvWindowRequestV2,
    window_close_request: XsvWindowCloseRequestV2,
    surface_upsert: XsvSurfaceUpsertV2,
    reserved: [u64; 18],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvEventV2Header {
    size: u32,
    abi_version: u32,
    tag: u32,
    flags: u32,
    instance_generation: u64,
    sequence: u64,
    request_id: u64,
    object_id: u64,
    object_generation: u64,
    frame_sequence: u64,
    xid: u32,
    status: u32,
    payload_size: u32,
    fd_count: u32,
    monotonic_ns: u64,
    fds: [i32; 5],
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvEventV2 {
    header: XsvEventV2Header,
    payload: XsvEventPayloadV2,
}

#[repr(C)]
struct SockAddrUnix {
    family: u16,
    path: [u8; 108],
}

extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn getsockname(fd: i32, addr: *mut SockAddrUnix, len: *mut u32) -> i32;
    fn getpeername(fd: i32, addr: *mut SockAddrUnix, len: *mut u32) -> i32;
    fn getsockopt(
        fd: i32,
        level: i32,
        name: i32,
        value: *mut std::ffi::c_void,
        len: *mut u32,
    ) -> i32;
}

const F_GETFD: i32 = 1;
const F_SETFD: i32 = 2;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const FD_CLOEXEC: i32 = 1;
const O_NONBLOCK: i32 = 0o4000;
const SOL_SOCKET: i32 = 1;
const SO_TYPE: i32 = 3;
const SOCK_STREAM: i32 = 1;

/// Opaque instance pointer; the header declares it incomplete.
pub struct XsvInstance {
    server: Server,
    v2: bool,
    _formats: Vec<XsvFormatV2>,
}

fn status(status: Status) -> u32 {
    status.code()
}

fn read_config(config: *const XsvConfig) -> Result<(Vec<u8>, u32, u32, Limits, u32), ()> {
    if config.is_null() {
        return Err(());
    }
    // SAFETY: the caller promises a readable record of at least its `size`.
    // Only the version 1 prefix is referenced here; the appended field is read
    // below once `size` proves it exists (C-26, C-32).
    let raw = unsafe { &*config.cast::<XsvConfigV1>() };
    if raw.size < CONFIG_V1_BYTES as u32 {
        return Err(());
    }
    let enabled_extensions = match raw.abi_version {
        CONFIG_VERSION => 0,
        CONFIG_VERSION_EXTENSIONS => {
            if raw.size < CONFIG_V2_BYTES as u32 {
                return Err(());
            }
            // SAFETY: `size` covers the appended field (C-32).
            unsafe {
                (config as *const u8)
                    .add(CONFIG_V1_BYTES)
                    .cast::<u32>()
                    .read_unaligned()
            }
        }
        _ => return Err(()),
    };
    if raw.reserved != 0
        || raw.root_width == 0
        || raw.root_height == 0
        || raw.root_width > u32::from(u16::MAX)
        || raw.root_height > u32::from(u16::MAX)
    {
        return Err(());
    }
    if raw.max_clients == 0
        || raw.max_clients > u32::from(u16::MAX)
        || raw.max_request_units < MIN_REQUEST_UNITS
        || raw.max_request_units > u32::from(u16::MAX)
        || raw.max_pixmap_bytes == 0
        || raw.max_surfaces == 0
        || raw.frame_credit == 0
        || raw.max_leases == 0
        || raw.max_queued_input == 0
        || raw.max_output_bytes == 0
    {
        return Err(());
    }
    let cookie = if raw.cookie_len == 0 {
        Vec::new()
    } else {
        if raw.cookie.is_null() || raw.cookie_len > 4096 {
            return Err(());
        }
        // SAFETY: the caller provides `cookie_len` readable bytes.
        unsafe { std::slice::from_raw_parts(raw.cookie, raw.cookie_len as usize) }.to_vec()
    };
    let limits = Limits {
        max_clients: raw.max_clients as usize,
        max_request_units: raw.max_request_units as u16,
        max_pixmap_bytes: raw.max_pixmap_bytes as usize,
        max_surfaces: raw.max_surfaces as usize,
        frame_credit: raw.frame_credit as usize,
        max_leases: raw.max_leases as usize,
        max_queued_input: raw.max_queued_input as usize,
        max_output_bytes: raw.max_output_bytes as usize,
        max_pending_events: 256,
    };
    Ok((
        cookie,
        raw.root_width,
        raw.root_height,
        limits,
        enabled_extensions,
    ))
}

fn check_fd(fd: RawFd) -> Result<(), ()> {
    if fd < 0 {
        return Err(());
    }
    // Validate before taking ownership so a failure leaves the fd with the
    // caller (C-14).
    // SAFETY: plain descriptor syscalls on the provided number.
    if unsafe { fcntl(fd, F_GETFD) } < 0 {
        return Err(());
    }
    let mut address = SockAddrUnix {
        family: 0,
        path: [0; 108],
    };
    let mut length = std::mem::size_of::<SockAddrUnix>() as u32;
    // SAFETY: `address` and `length` are live C-layout records.
    if unsafe { getsockname(fd, &mut address, &mut length) } < 0 || address.family != AF_UNIX {
        return Err(());
    }
    let mut socket_type: i32 = 0;
    let mut type_length = std::mem::size_of::<i32>() as u32;
    // A connected AF_UNIX socket of any type reaches the checks above, but
    // only a byte stream can carry the X11 wire protocol (ABI v2 contract).
    // SAFETY: `socket_type` and `type_length` are live C-layout records.
    if unsafe {
        getsockopt(
            fd,
            SOL_SOCKET,
            SO_TYPE,
            (&mut socket_type as *mut i32).cast(),
            &mut type_length,
        )
    } < 0
        || socket_type != SOCK_STREAM
    {
        return Err(());
    }
    let mut peer = SockAddrUnix {
        family: 0,
        path: [0; 108],
    };
    let mut peer_length = std::mem::size_of::<SockAddrUnix>() as u32;
    // SAFETY: same as above; an unconnected socket is a failure.
    if unsafe { getpeername(fd, &mut peer, &mut peer_length) } < 0 {
        return Err(());
    }
    Ok(())
}

fn prepare_fd(fd: RawFd) {
    // SAFETY: fcntl on a validated descriptor.
    unsafe {
        let flags = fcntl(fd, F_GETFL);
        if flags >= 0 {
            fcntl(fd, F_SETFL, flags | O_NONBLOCK);
        }
        let descriptor = fcntl(fd, F_GETFD);
        if descriptor >= 0 {
            fcntl(fd, F_SETFD, descriptor | FD_CLOEXEC);
        }
    }
}

/// ABI version of this library.  Only `xsv_config`, `xsv_input`, and
/// `xsv_event` carry a size and version prefix (C-26).
#[no_mangle]
pub extern "C" fn xsv_abi_version() -> u32 {
    ABI_VERSION
}

#[cfg(test)]
thread_local! {
    /// The glyph minor this thread's next `xsv_create` drops from the RENDER
    /// set, so the ABI suite can observe the creation entry refusing an
    /// incomplete selection.
    static STRIPPED_RENDER_MINOR: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

/// Create one embedded instance; the configuration is copied (C-26).
#[no_mangle]
pub extern "C" fn xsv_create(config: *const XsvConfig, out: *mut *mut XsvInstance) -> u32 {
    if out.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: `out` is writable per the caller contract.
    unsafe { *out = std::ptr::null_mut() };
    let Ok((cookie, width, height, limits, enabled_extensions)) = read_config(config) else {
        return status(Status::Invalid);
    };
    let Ok(selected) = xserver_core::profile::select(enabled_extensions) else {
        return status(Status::Invalid);
    };
    // Test-only: the ABI suite proves an incomplete selection maps to
    // `Invalid` with no instance.  Shipped builds compile no such hook.
    #[cfg(test)]
    let mut selected = selected;
    #[cfg(test)]
    if let Some(minor) = STRIPPED_RENDER_MINOR.with(|cell| cell.get()) {
        for descriptor in selected.iter_mut() {
            if descriptor.name == "RENDER" {
                descriptor
                    .request_minors
                    .retain(|declared| *declared != minor);
            }
        }
    }
    // Preflight the root allocation before creating the instance (C-24, C-25).
    let root_bytes = u64::from(width) * u64::from(height) * 4;
    if root_bytes > limits.max_pixmap_bytes as u64 {
        return status(Status::Invalid);
    }
    let mut server_config = ServerConfig::new(cookie);
    for descriptor in selected {
        if server_config.registry.register(descriptor).is_err() {
            return status(Status::Invalid);
        }
    }
    server_config.root_width = width as u16;
    server_config.root_height = height as u16;
    server_config.max_clients = limits.max_clients;
    server_config.max_request_units = limits.max_request_units;
    server_config.limits = limits;
    server_config.embedded = true;
    let Ok(server) = Server::new(server_config) else {
        return status(Status::Invalid);
    };
    let instance = Box::new(XsvInstance {
        server,
        v2: false,
        _formats: Vec::new(),
    });
    // SAFETY: `out` is writable per the caller contract.
    unsafe { *out = Box::into_raw(instance) };
    status(Status::Ok)
}

/// Take ownership of a connected nonblocking close-on-exec Unix stream.  On
/// failure the caller retains ownership.
#[no_mangle]
pub extern "C" fn xsv_adopt_client(instance: *mut XsvInstance, fd: RawFd) -> u32 {
    if instance.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    if unsafe { (*instance).v2 } {
        return status(Status::Invalid);
    }
    if check_fd(fd).is_err() {
        return status(Status::Invalid);
    }
    prepare_fd(fd);
    // SAFETY: `fd` was validated and ownership transfers to this call.
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    // SAFETY: the instance pointer is valid for this owner thread.
    let server = unsafe { &mut (*instance).server };
    match server.try_adopt(stream) {
        Ok(_) => status(Status::Ok),
        Err((stream, error)) => {
            // Hand the descriptor back unchanged.
            let _ = stream.into_raw_fd();
            match error {
                xserver_core::ServerError::TooManyClients => status(Status::Limit),
                _ => status(Status::Invalid),
            }
        }
    }
}

/// Borrowed level-triggered descriptor for the host poll loop.
#[no_mangle]
pub extern "C" fn xsv_poll_fd(instance: *const XsvInstance) -> i32 {
    if instance.is_null() {
        return -1;
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let server = unsafe { &(*instance).server };
    server.poll_descriptor()
}

/// Process at most `budget` work items without waiting on peer I/O.
#[no_mangle]
pub extern "C" fn xsv_dispatch(instance: *mut XsvInstance, budget: u32) -> u32 {
    if instance.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let server = unsafe { &mut (*instance).server };
    status(server.dispatch(budget))
}

/// Read one versioned host event.  Rejections leave the caller's storage and
/// the queue untouched.
#[no_mangle]
pub extern "C" fn xsv_next_event(instance: *mut XsvInstance, event: *mut XsvEvent) -> u32 {
    if instance.is_null() || event.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the caller provides an aligned record with a readable prefix.
    let header = unsafe { &*(event as *const XsvEventHeader) };
    if header.size < HEADER_BYTES as u32 || header.abi_version != ABI_VERSION {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    if unsafe { (*instance).v2 } {
        return status(Status::Invalid);
    }
    let server = unsafe { &mut (*instance).server };
    if server.is_failed() {
        return status(Status::Fatal);
    }
    let Some(queued) = server.peek_host_event() else {
        return status(Status::Again);
    };
    let tag = queued.tag();
    let minimum = match tag {
        EVENT_HIDE | EVENT_DESTROY => HEADER_BYTES as u32,
        EVENT_UPSERT => UPSERT_BYTES,
        EVENT_FRAME => FRAME_BYTES,
        _ => return status(Status::Invalid),
    };
    if header.size < minimum {
        return status(Status::Limit);
    }
    let surface = queued.surface().0;
    let upsert = match queued {
        HostEvent::Upsert { upsert, .. } => Some(*upsert),
        _ => None,
    };
    let frame = match queued {
        HostEvent::Frame {
            token,
            width,
            height,
            stride,
            pixels,
            damage,
            ..
        } => Some((
            token.0,
            pixels.as_ptr(),
            pixels.len() as u32,
            *width,
            *height,
            *stride,
            damage.clone(),
        )),
        _ => None,
    };
    let out = unsafe { &mut *event };
    out.header.tag = tag;
    out.header.reserved = 0;
    out.header.surface = surface;
    match (upsert, frame) {
        (Some(upsert), _) => {
            out.data.upsert = XsvEventUpsert {
                x: upsert.rect.x,
                y: upsert.rect.y,
                width: upsert.rect.width,
                height: upsert.rect.height,
                stacking: upsert.stacking,
                is_override_redirect: u32::from(upsert.is_override_redirect),
                transient_surface: upsert.transient.map(|id| id.0).unwrap_or(0),
            };
        }
        (_, Some((token, pixels, length, width, height, stride, damage))) => {
            let mut rects = [XsvRect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            }; MAX_DAMAGE_RECTS];
            for (slot, rect) in rects.iter_mut().zip(damage.iter()) {
                slot.x = rect.x;
                slot.y = rect.y;
                slot.width = rect.width;
                slot.height = rect.height;
            }
            out.data.frame = XsvEventFrame {
                token,
                pixels,
                length,
                width,
                height,
                stride,
                format: FRAME_FORMAT_BGRX8888,
                damage_count: damage.len().min(MAX_DAMAGE_RECTS) as u32,
                damage: rects,
            };
        }
        _ => {}
    }
    let _ = server.pop_host_event();
    status(Status::Ok)
}

/// Inject one seat record.  Ordinary input is refused while the seat is
/// inactive or cancelling (C-21).
#[no_mangle]
pub extern "C" fn xsv_inject_input(instance: *mut XsvInstance, input: *const XsvInput) -> u32 {
    if instance.is_null() || input.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the caller provides the full record for this version.
    let raw = unsafe { &*input };
    if raw.size < INPUT_BYTES as u32 || raw.abi_version != ABI_VERSION || raw.flags != 0 {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let server = unsafe { &mut (*instance).server };
    status(server.inject_input(raw.kind, raw.x, raw.y, raw.keycode, raw.button, raw.time))
}

/// Return a delivered frame lease after every reader finished (C-17, C-18).
#[no_mangle]
pub extern "C" fn xsv_frame_done(instance: *mut XsvInstance, token: u64, outcome: u32) -> u32 {
    if instance.is_null() {
        return status(Status::Invalid);
    }
    if outcome != PRESENTED && outcome != DROPPED {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    if unsafe { (*instance).v2 } {
        return status(Status::Invalid);
    }
    let server = unsafe { &mut (*instance).server };
    status(server.finish_frame(token))
}

/// Clean stop; idempotent and safe to call after a reported `FATAL` (C-19).
#[no_mangle]
pub extern "C" fn xsv_stop(instance: *mut XsvInstance) -> u32 {
    if instance.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let server = unsafe { &mut (*instance).server };
    status(server.stop_instance())
}

/// Free a stopped or failed instance.  Outstanding leases keep it alive and
/// report `BUSY` (C-19).
#[no_mangle]
pub extern "C" fn xsv_destroy(instance: *mut XsvInstance) -> u32 {
    if instance.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let server = unsafe { &mut (*instance).server };
    if !server.is_stopped() && !server.is_failed() {
        return status(Status::Invalid);
    }
    if server.leases_outstanding() != 0 {
        return status(Status::Busy);
    }
    // SAFETY: the caller gives up the pointer on `OK`.
    drop(unsafe { Box::from_raw(instance) });
    status(Status::Ok)
}

fn read_u32(ptr: *const u8, offset: usize) -> u32 {
    // SAFETY: the caller promised a readable record at least `offset + 4`
    // bytes long; unaligned reads accept the C record's natural packing.
    unsafe { ptr.add(offset).cast::<u32>().read_unaligned() }
}

fn format_v2_valid(format: &XsvFormatV2) -> bool {
    format.size >= FORMAT_V2_BYTES as u32
        && format.abi_version == ABI_VERSION_V2
        && format.reserved == 0
        && (1..=4).contains(&format.plane_count)
}

/// ABI major 2 version query.  Legacy `xsv_abi_version` always reports 1.
#[no_mangle]
pub extern "C" fn xsv_abi_version_v2() -> u32 {
    ABI_VERSION_V2
}

/// Create one ABI major 2 instance (X02, Profile admission).  Every record
/// field is validated before any resource is reserved.
#[no_mangle]
pub extern "C" fn xsv_create_v2(config: *const XsvConfigV2, out: *mut *mut XsvInstance) -> u32 {
    if out.is_null() {
        return V2_INVALID;
    }
    // SAFETY: `out` is writable per the caller contract.
    unsafe { *out = std::ptr::null_mut() };
    if config.is_null() {
        return V2_INVALID;
    }
    let size = read_u32(config.cast::<u8>(), 0);
    if size < CONFIG_V2_ABI_BYTES as u32 {
        return V2_INVALID;
    }
    if read_u32(config.cast::<u8>(), 4) != ABI_VERSION_V2 {
        return V2_INVALID;
    }
    // SAFETY: `size` proves the full record prefix is readable.
    let raw = unsafe { std::ptr::read_unaligned(config) };
    if raw.flags != 0 || raw.reserved != 0 {
        return V2_INVALID;
    }
    if raw.root_width == 0
        || raw.root_width > 65_535
        || raw.root_height == 0
        || raw.root_height > 65_535
        || raw.root_width_mm > 65_535
        || raw.root_height_mm > 65_535
    {
        return V2_INVALID;
    }
    if raw.cookie.is_null() || raw.cookie_len == 0 || raw.cookie_len > MAX_COOKIE_BYTES {
        return V2_INVALID;
    }
    let max_request_units = if raw.max_request_units == 0 {
        DEFAULT_MAX_REQUEST_UNITS
    } else if (4096..=65_535).contains(&raw.max_request_units) {
        raw.max_request_units
    } else {
        return V2_INVALID;
    };
    let max_output_bytes = if raw.max_output_bytes == 0 {
        DEFAULT_MAX_OUTPUT_BYTES
    } else if (1..=MAX_OUTPUT_BYTES_LIMIT).contains(&raw.max_output_bytes) {
        raw.max_output_bytes
    } else {
        return V2_INVALID;
    };
    let max_queued_input = if raw.max_queued_input == 0 {
        DEFAULT_MAX_QUEUED_INPUT
    } else if (1..=MAX_QUEUED_INPUT_LIMIT).contains(&raw.max_queued_input) {
        raw.max_queued_input
    } else {
        return V2_INVALID;
    };
    if raw.max_clients == 0 || raw.max_clients > 65_535 {
        return V2_INVALID;
    }
    if raw.max_windows == 0
        || raw.max_windows > HARD_MAX_WINDOWS
        || raw.max_pixmaps == 0
        || raw.max_pixmaps > HARD_MAX_PIXMAPS
        || raw.max_bytes == 0
        || raw.max_pending_events == 0
        || raw.max_pending_events > HARD_MAX_PENDING_EVENTS
        || raw.max_fds == 0
        || raw.max_fds > HARD_MAX_FDS
        || raw.max_xwm_resources == 0
        || raw.max_xwm_resources > HARD_MAX_XWM_RESOURCES
        || raw.max_buffer_bytes == 0
        || raw.max_buffer_bytes > HARD_MAX_BUFFER_BYTES
    {
        return V2_INVALID;
    }
    let Ok(profiles) = xserver_core::profile::admit_profiles(raw.enabled_profiles) else {
        return V2_INVALID;
    };
    let mut formats = Vec::new();
    if raw.format_count > 0 {
        if raw.formats.is_null() || raw.format_count > HARD_MAX_FORMATS {
            return V2_INVALID;
        }
        for index in 0..raw.format_count as usize {
            // SAFETY: the caller supplies `format_count` records; the record
            // prefix is read before trusting its declared size.
            let entry = unsafe { raw.formats.add(index) as *const u8 };
            if read_u32(entry, 0) < FORMAT_V2_BYTES as u32 || read_u32(entry, 4) != ABI_VERSION_V2 {
                return V2_INVALID;
            }
            // SAFETY: the entry's declared size covers the whole format.
            let format = unsafe { std::ptr::read_unaligned(entry.cast::<XsvFormatV2>()) };
            if !format_v2_valid(&format) {
                return V2_INVALID;
            }
            formats.push(format);
        }
    }
    // SAFETY: `cookie_len` was checked against the readable buffer bound.
    let cookie =
        unsafe { std::slice::from_raw_parts(raw.cookie, raw.cookie_len as usize) }.to_vec();
    let mut server_config = ServerConfig::new(cookie);
    if profiles & xserver_core::PROFILE_CORE_MODERN != 0
        && server_config
            .registry
            .register(xserver_core::big_requests_extension())
            .is_err()
    {
        return V2_INVALID;
    }
    let width = raw.root_width as u16;
    let height = raw.root_height as u16;
    server_config.root_width = width;
    server_config.root_height = height;
    server_config.root_width_mm = if raw.root_width_mm == 0 {
        width / 4
    } else {
        raw.root_width_mm as u16
    };
    server_config.root_height_mm = if raw.root_height_mm == 0 {
        height / 4
    } else {
        raw.root_height_mm as u16
    };
    server_config.max_clients = raw.max_clients as usize;
    server_config.max_request_units = max_request_units as u16;
    server_config.profiles = profiles;
    server_config.abi_major = 2;
    server_config.embedded = true;
    server_config.xwm_max_resources = raw.max_xwm_resources as usize;
    server_config.max_windows = raw.max_windows as usize;
    server_config.max_pixmaps = raw.max_pixmaps as usize;
    server_config.limits = Limits {
        max_clients: raw.max_clients as usize,
        max_request_units: max_request_units as u16,
        max_pixmap_bytes: raw.max_bytes as usize,
        max_surfaces: raw.max_windows as usize,
        frame_credit: (raw.max_pending_events as usize).min(2),
        max_leases: raw.max_pending_events as usize,
        max_queued_input: max_queued_input as usize,
        max_output_bytes: max_output_bytes as usize,
        max_pending_events: raw.max_pending_events as usize,
    };
    let Ok(server) = Server::new(server_config) else {
        return V2_INVALID;
    };
    let instance = Box::new(XsvInstance {
        server,
        v2: true,
        _formats: formats,
    });
    // SAFETY: `out` is writable per the caller contract.
    unsafe { *out = Box::into_raw(instance) };
    V2_OK
}

/// Adopt one already-connected `AF_UNIX` stream into a v2 instance.  Version,
/// role, profile and descriptor validation run before capacity checks; every
/// rejection leaves the descriptor with the caller.
#[no_mangle]
pub extern "C" fn xsv_adopt_client_v2(instance: *mut XsvInstance, fd: RawFd, role: u32) -> u32 {
    if instance.is_null() {
        return V2_INVALID;
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let inst = unsafe { &mut *instance };
    if !inst.v2 {
        return V2_INVALID;
    }
    if role != ROLE_APPLICATION && role != ROLE_XWM {
        return V2_INVALID;
    }
    if check_fd(fd).is_err() {
        return V2_INVALID;
    }
    let admission = inst.server.role_admission(role);
    if admission != V2_OK {
        return admission;
    }
    prepare_fd(fd);
    // SAFETY: `fd` was validated and ownership transfers to this call.
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    match inst.server.adopt_role_stream(stream, role) {
        Ok(_) => V2_OK,
        Err((stream, error)) => {
            let _ = stream.into_raw_fd();
            match error {
                xserver_core::ServerError::TooManyClients => V2_LIMIT,
                _ => V2_INVALID,
            }
        }
    }
}

/// Read one ABI major 2 host event.  `XSV_V2_LIMIT` leaves the event queued.
#[no_mangle]
pub extern "C" fn xsv_next_event_v2(instance: *mut XsvInstance, event: *mut XsvEventV2) -> u32 {
    if instance.is_null() || event.is_null() {
        return V2_INVALID;
    }
    // SAFETY: the record prefix is readable per the caller contract.
    let capacity = read_u32(event.cast::<u8>(), 0);
    if capacity < 8 {
        return V2_INVALID;
    }
    if read_u32(event.cast::<u8>(), 4) != ABI_VERSION_V2 {
        return V2_INVALID;
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let inst = unsafe { &mut *instance };
    if !inst.v2 {
        return V2_INVALID;
    }
    if inst.server.is_failed() {
        return V2_INVALID;
    }
    let Some(queued) = inst.server.peek_v2_event() else {
        return xserver_core::wm::V2_AGAIN;
    };
    let (tag, required, status_extra) = match &queued.event {
        V2Event::WindowRequest(_) => (
            EVENT_V2_WINDOW_REQUEST,
            EVENT_V2_PAYLOAD_OFFSET + WINDOW_REQUEST_V2_BYTES,
            0u32,
        ),
        V2Event::WindowCloseRequest(request) => (
            EVENT_V2_WINDOW_CLOSE_REQUEST,
            EVENT_V2_PAYLOAD_OFFSET + WINDOW_CLOSE_REQUEST_V2_BYTES,
            request.protocol,
        ),
        V2Event::SurfaceUpsert { .. } => (
            EVENT_V2_SURFACE_UPSERT,
            EVENT_V2_PAYLOAD_OFFSET + SURFACE_UPSERT_V2_BYTES,
            0u32,
        ),
        V2Event::SurfaceHide { .. } => (EVENT_V2_SURFACE_HIDE, EVENT_V2_PAYLOAD_OFFSET, 0u32),
        V2Event::SurfaceDestroy { .. } => (EVENT_V2_SURFACE_DESTROY, EVENT_V2_PAYLOAD_OFFSET, 0u32),
    };
    if (capacity as usize) < required {
        return V2_LIMIT;
    }
    let _ = inst.server.pop_v2_event();
    let (instance_generation, request_id, object_id, object_generation, xid, payload_size) =
        match &queued.event {
            V2Event::WindowRequest(request) => (
                request.instance_generation,
                request.request_id,
                u64::from(request.xid),
                request.window_generation,
                request.xid,
                WINDOW_REQUEST_V2_BYTES as u32,
            ),
            V2Event::WindowCloseRequest(request) => (
                request.instance_generation,
                request.request_id,
                u64::from(request.xid),
                request.window_generation,
                request.xid,
                WINDOW_CLOSE_REQUEST_V2_BYTES as u32,
            ),
            V2Event::SurfaceUpsert {
                instance_generation,
                surface,
                xid,
                window_generation,
                ..
            }
            | V2Event::SurfaceHide {
                instance_generation,
                surface,
                xid,
                window_generation,
            }
            | V2Event::SurfaceDestroy {
                instance_generation,
                surface,
                xid,
                window_generation,
            } => (
                *instance_generation,
                *surface,
                u64::from(*surface),
                *window_generation,
                *xid,
                if tag == EVENT_V2_SURFACE_UPSERT {
                    SURFACE_UPSERT_V2_BYTES as u32
                } else {
                    0
                },
            ),
        };
    // SAFETY: `required <= capacity`; only the selected record's bytes are
    // written and the caller's size byte is preserved.
    unsafe {
        std::ptr::write_bytes(event.cast::<u8>(), 0, required);
        let header = XsvEventV2Header {
            size: capacity,
            abi_version: ABI_VERSION_V2,
            tag,
            flags: 0,
            instance_generation,
            sequence: queued.sequence,
            request_id,
            object_id,
            object_generation,
            frame_sequence: 0,
            xid,
            status: status_extra,
            payload_size,
            fd_count: 0,
            monotonic_ns: queued.monotonic_ns,
            fds: [-1; 5],
            reserved: 0,
        };
        (event as *mut u8)
            .cast::<XsvEventV2Header>()
            .write_unaligned(header);
        let payload = (event as *mut u8).add(EVENT_V2_PAYLOAD_OFFSET);
        match &queued.event {
            V2Event::WindowRequest(request) => {
                payload
                    .cast::<XsvWindowRequestV2>()
                    .write_unaligned(XsvWindowRequestV2 {
                        size: WINDOW_REQUEST_V2_BYTES as u32,
                        abi_version: ABI_VERSION_V2,
                        request_kind: request.request_kind,
                        requested_state: request.requested_state,
                        state_mask: request.state_mask,
                        reserved: 0,
                        instance_generation: request.instance_generation,
                        request_id: request.request_id,
                        window_generation: request.window_generation,
                        expected_state_version: request.expected_state_version,
                        xid: request.xid,
                        x: request.x,
                        y: request.y,
                        width: request.width,
                        height: request.height,
                    });
            }
            V2Event::WindowCloseRequest(request) => {
                payload.cast::<XsvWindowCloseRequestV2>().write_unaligned(
                    XsvWindowCloseRequestV2 {
                        size: WINDOW_CLOSE_REQUEST_V2_BYTES as u32,
                        abi_version: ABI_VERSION_V2,
                        protocol: request.protocol,
                        reserved: 0,
                        instance_generation: request.instance_generation,
                        request_id: request.request_id,
                        window_generation: request.window_generation,
                        xid: request.xid,
                        reserved2: 0,
                        monotonic_ns: request.monotonic_ns,
                    },
                );
            }
            V2Event::SurfaceUpsert {
                instance_generation,
                flags,
                x,
                y,
                width,
                height,
                stacking,
                xid,
                window_generation,
                transient,
                ..
            } => {
                let (transient_generation, transient_xid, transient_window_generation) =
                    match transient {
                        Some((xid, generation)) => (*instance_generation, *xid, *generation),
                        None => (0, 0, 0),
                    };
                payload
                    .cast::<XsvSurfaceUpsertV2>()
                    .write_unaligned(XsvSurfaceUpsertV2 {
                        size: SURFACE_UPSERT_V2_BYTES as u32,
                        abi_version: ABI_VERSION_V2,
                        flags: *flags,
                        x: *x,
                        y: *y,
                        width: *width,
                        height: *height,
                        stacking: *stacking,
                        xid: *xid,
                        reserved: 0,
                        window_generation: *window_generation,
                        transient_instance_generation: transient_generation,
                        transient_xid,
                        transient_reserved: 0,
                        transient_window_generation,
                    });
            }
            V2Event::SurfaceHide { .. } | V2Event::SurfaceDestroy { .. } => {}
        }
    }
    V2_OK
}

/// Commit the host decision for one pending window request (X02).
#[no_mangle]
pub extern "C" fn xsv_resolve_window_v2(
    instance: *mut XsvInstance,
    result: *const XsvWindowResultV2,
) -> u32 {
    if instance.is_null() || result.is_null() {
        return V2_INVALID;
    }
    // SAFETY: the record prefix is readable per the caller contract.
    let size = read_u32(result.cast::<u8>(), 0);
    if size < WINDOW_RESULT_V2_BYTES as u32 {
        return V2_INVALID;
    }
    if read_u32(result.cast::<u8>(), 4) != ABI_VERSION_V2 {
        return V2_INVALID;
    }
    // SAFETY: the declared size covers the whole fixed record.
    let raw = unsafe { std::ptr::read_unaligned(result) };
    if raw.reserved != 0 {
        return V2_INVALID;
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let inst = unsafe { &mut *instance };
    if !inst.v2 {
        return V2_INVALID;
    }
    let decision = raw.decision;
    inst.server.resolve_window_v2(&ResolveWindow {
        decision,
        state_mask: raw.state_mask,
        instance_generation: raw.instance_generation,
        request_id: raw.request_id,
        window_generation: raw.window_generation,
        xid: raw.xid,
        x: raw.x,
        y: raw.y,
        width: raw.width,
        height: raw.height,
        state: raw.state,
        focus: raw.focus,
    })
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod v2_tests;
