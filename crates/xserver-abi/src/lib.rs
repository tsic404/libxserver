//! C ABI for embedding libxserver (C-26, C-27).
//!
//! Ten exported functions drive one owner thread.  Records carry the caller's
//! byte capacity and the version reported by `xsv_abi_version`; only the
//! selected event's fields are written on success.  Invalid pointers are a
//! caller contract violation (C-24): nothing here unwinds across the boundary.

use std::os::unix::io::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

use xserver_core::display::{Output, OUTPUT_LIMIT};
use xserver_core::host::{HostEvent, Limits, Status, FRAME_FORMAT_BGRX8888, MAX_DAMAGE_RECTS};
use xserver_core::wm::{
    ResolveWindow, V2Event, V2_INVALID, V2_LIMIT, V2_NOT_FOUND, V2_OK, V2_STALE,
};
use xserver_core::{Server, ServerConfig};

pub const ABI_VERSION: u32 = 1;
pub const ABI_VERSION_V2: u32 = 2;

const CONFIG_V2_ABI_BYTES: usize = 112;
/// `sizeof(xsv_config_v2)` with the optional extension-selection tail.  A
/// zero-flag caller may still pass only the 112-byte prefix; a flag-one
/// caller must include both tail fields.
const CONFIG_V2_EXTENSION_TAIL_BYTES: usize = 128;
const FORMAT_V2_BYTES: usize = 40;
const WINDOW_REQUEST_V2_BYTES: usize = 80;
const WINDOW_CLOSE_REQUEST_V2_BYTES: usize = 56;
const SURFACE_UPSERT_V2_BYTES: usize = 72;
const WINDOW_RESULT_V2_BYTES: usize = 72;
/// `offsetof(xsv_event_v2, payload)`: the fixed prefix, `H` in ABI v2 event
/// capacity.
const EVENT_V2_PAYLOAD_OFFSET: usize = 112;
const CLIENT_REF_V2_BYTES: usize = 24;
const EVENT_ORIGIN_V2_BYTES: usize = 32;
const FRAME_DESCRIPTOR_V2_BYTES: usize = std::mem::size_of::<XsvFrameDescriptorV2>();
const DAMAGE_RECT_V2_BYTES: usize = std::mem::size_of::<XsvDamageRectV2>();
/// The core damage rectangle and the ABI record are the same four 32-bit
/// fields in the same order, which is why the lease array can be handed out.
const _: () = assert!(
    std::mem::size_of::<xserver_core::host::Damage>() == std::mem::size_of::<XsvDamageRectV2>()
);
const BUFFER_DESCRIPTOR_V2_BYTES: usize = std::mem::size_of::<XsvBufferDescriptorV2>();
const GPU_CONFIG_V2_BYTES: usize = std::mem::size_of::<XsvGpuConfigV2>();
const OUTPUT_V2_BYTES: usize = std::mem::size_of::<XsvOutputV2>();
const TOPOLOGY_V2_BYTES: usize = std::mem::size_of::<XsvTopologyV2>();
const DISPLAY_CONFIG_REQUEST_V2_BYTES: usize = std::mem::size_of::<XsvDisplayConfigRequestV2>();
const DISPLAY_CONFIG_V2_BYTES: usize = std::mem::size_of::<XsvDisplayConfigV2>();

const ROLE_APPLICATION: u32 = 1;
const ROLE_XWM: u32 = 2;

const EVENT_V2_WINDOW_REQUEST: u32 = 1;
const EVENT_V2_WINDOW_CLOSE_REQUEST: u32 = 2;
const EVENT_V2_DISPLAY_CONFIG_REQUEST: u32 = 3;
const EVENT_V2_TOPOLOGY_CHANGED: u32 = 4;
const EVENT_V2_SURFACE_UPSERT: u32 = 5;
const EVENT_V2_SURFACE_HIDE: u32 = 6;
const EVENT_V2_SURFACE_DESTROY: u32 = 7;
const EVENT_V2_BUFFER: u32 = 8;
const EVENT_V2_FRAME: u32 = 9;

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
const PRESS_FINISH_V2_BYTES: usize = 32;
const PRESS_RESULT_V2_BYTES: usize = 24;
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
const BUFFER_PRESENTED: u32 = 1;
const BUFFER_DROPPED: u32 = 2;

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
    pub size: u32,
    pub abi_version: u32,
    pub fourcc: u32,
    pub plane_count: u32,
    pub modifier: u64,
    pub color_model: u32,
    pub color_range: u32,
    pub sync_modes: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvCreateConfigV2 {
    pub size: u32,
    pub abi_version: u32,
    pub flags: u32,
    pub root_width: u32,
    pub root_height: u32,
    pub root_width_mm: u32,
    pub root_height_mm: u32,
    pub max_clients: u32,
    pub max_windows: u32,
    pub max_pixmaps: u32,
    pub max_bytes: u32,
    pub max_pending_events: u32,
    pub max_fds: u32,
    pub max_xwm_resources: u32,
    pub max_request_units: u32,
    pub max_output_bytes: u32,
    pub max_queued_input: u32,
    pub cookie_len: u32,
    pub format_count: u32,
    pub reserved: u32,
    pub enabled_profiles: u64,
    pub max_buffer_bytes: u64,
    pub cookie: *const u8,
    pub formats: *const XsvFormatV2,
    pub xresource_name_len: u32,
    pub xresource_name: *const u8,
}

const _: () = assert!(std::mem::size_of::<XsvCreateConfigV2>() == CONFIG_V2_EXTENSION_TAIL_BYTES);
const _: () = assert!(std::mem::offset_of!(XsvCreateConfigV2, formats) == 104);
const _: () =
    assert!(std::mem::offset_of!(XsvCreateConfigV2, xresource_name_len) == CONFIG_V2_ABI_BYTES);
const _: () = assert!(std::mem::offset_of!(XsvCreateConfigV2, xresource_name) == 120);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvWindowRequestV2 {
    pub size: u32,
    pub abi_version: u32,
    pub request_kind: u32,
    pub requested_state: u32,
    pub state_mask: u32,
    pub reserved: u32,
    pub instance_generation: u64,
    pub request_id: u64,
    pub window_generation: u64,
    pub expected_state_version: u64,
    pub xid: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvWindowCloseRequestV2 {
    pub size: u32,
    pub abi_version: u32,
    pub protocol: u32,
    pub reserved: u32,
    pub instance_generation: u64,
    pub request_id: u64,
    pub window_generation: u64,
    pub xid: u32,
    pub reserved2: u32,
    pub monotonic_ns: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvSurfaceUpsertV2 {
    pub size: u32,
    pub abi_version: u32,
    pub flags: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub stacking: u32,
    pub xid: u32,
    pub reserved: u32,
    pub window_generation: u64,
    pub transient_instance_generation: u64,
    pub transient_xid: u32,
    pub transient_reserved: u32,
    pub transient_window_generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvDamageRectV2 {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Inline `XSV_EVENT_V2_FRAME` payload (C-X04-FRAME).  Field order and units
/// are frozen by the design.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvFrameDescriptorV2 {
    pub size: u32,
    pub abi_version: u32,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub damage_count: u32,
    pub reserved: u32,
    pub byte_len: u64,
    pub token: u64,
    pub pixels: *const u8,
    pub damage: *const XsvDamageRectV2,
}

/// Inline `XSV_EVENT_V2_BUFFER` payload.  A software frame never uses
/// it; `BUFFER` stays the GPU descriptor event.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvBufferDescriptorV2 {
    pub size: u32,
    pub abi_version: u32,
    pub fourcc: u32,
    pub width: u32,
    pub height: u32,
    pub plane_count: u32,
    pub flags: u32,
    pub fd_count: u32,
    pub modifier: u64,
    pub buffer_id: u64,
    pub buffer_generation: u64,
    pub acquire_sync_value: u64,
    pub plane_fd_index: [u32; 4],
    pub offset_bytes: [u32; 4],
    pub stride_bytes: [u32; 4],
    pub acquire_sync_fd_index: u32,
    pub reserved: u32,
    pub damage_count: u32,
    pub color_model: u32,
    pub color_range: u32,
    pub sync_mode: u32,
    pub token: u64,
    pub render_device_id: u64,
    pub device_generation: u64,
    pub present_id: u64,
    pub present_serial: u32,
    pub reserved2: u32,
    pub damage: *const XsvDamageRectV2,
}

const _: () = assert!(std::mem::size_of::<XsvBufferDescriptorV2>() == 184);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvGpuConfigV2 {
    pub size: u32,
    pub abi_version: u32,
    pub render_node_fd: i32,
    pub reserved: u32,
    pub device_generation: u64,
}

const _: () = assert!(std::mem::size_of::<XsvGpuConfigV2>() == 24);
const _: () = assert!(std::mem::offset_of!(XsvGpuConfigV2, render_node_fd) == 8);
const _: () = assert!(std::mem::offset_of!(XsvGpuConfigV2, device_generation) == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvWindowResultV2 {
    pub size: u32,
    pub abi_version: u32,
    pub decision: u32,
    pub state_mask: u32,
    pub instance_generation: u64,
    pub request_id: u64,
    pub window_generation: u64,
    pub xid: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub state: u32,
    pub focus: u32,
    pub reserved: u32,
}

/// `xsv_output_v2`: one output of a logical topology (C-X06-OUTPUT).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvOutputV2 {
    pub size: u32,
    pub abi_version: u32,
    pub output_id: u32,
    pub flags: u32,
    pub generation: u64,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub refresh_millihz: u32,
    pub scale_num: u32,
    pub scale_den: u32,
    pub rotation: u32,
    pub reserved: u32,
}

/// `xsv_topology_v2`: host topology submission and committed tag 4 payload.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvTopologyV2 {
    pub size: u32,
    pub abi_version: u32,
    pub output_count: u32,
    pub reserved: u32,
    pub topology_generation: u64,
    pub root_width: u32,
    pub root_height: u32,
    pub root_width_mm: u32,
    pub root_height_mm: u32,
    pub outputs: *const XsvOutputV2,
}

/// `xsv_display_config_request_v2`: tag 3 inline payload with the candidate
/// root appended (C-X06-ABI).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvDisplayConfigRequestV2 {
    pub size: u32,
    pub abi_version: u32,
    pub request_kind: u32,
    pub output_count: u32,
    pub request_id: u64,
    pub expected_topology_generation: u64,
    pub deadline_monotonic_ns: u64,
    pub outputs: *const XsvOutputV2,
    pub root_width: u32,
    pub root_height: u32,
    pub root_width_mm: u32,
    pub root_height_mm: u32,
}

/// `xsv_display_config_v2`: one host decision for a pending config request.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvDisplayConfigV2 {
    pub size: u32,
    pub abi_version: u32,
    pub decision: u32,
    pub output_count: u32,
    pub request_id: u64,
    pub expected_topology_generation: u64,
    pub new_topology_generation: u64,
    pub outputs: *const XsvOutputV2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvPressFinishV2 {
    size: u32,
    abi_version: u32,
    press_id: u64,
    time_ms: u64,
    mode: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvPressResultV2 {
    size: u32,
    abi_version: u32,
    outcome: u32,
    reason: u32,
    release_count: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvHostInputKeyGroupV2 {
    kind: u32,
    symbols: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct XsvHostInputKeyV2 {
    real_mods: u8,
    reserved: [u8; 3],
    groups: [XsvHostInputKeyGroupV2; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvHostInputV2 {
    size: u32,
    abi_version: u32,
    kind: u32,
    device_id: u32,
    time_ms: u64,
    root_x: i32,
    root_y: i32,
    detail: u32,
    reserved: u32,
    delta: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvHostInputKeymapV2 {
    size: u32,
    abi_version: u32,
    num_groups: u32,
    reserved: u32,
    revision: u64,
    group_names: [[u8; 32]; 4],
    keys: [XsvHostInputKeyV2; 248],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union XsvEventPayloadV2 {
    pub window_request: XsvWindowRequestV2,
    pub window_close_request: XsvWindowCloseRequestV2,
    pub surface_upsert: XsvSurfaceUpsertV2,
    pub frame: XsvFrameDescriptorV2,
    pub buffer: XsvBufferDescriptorV2,
    pub display_config_request: XsvDisplayConfigRequestV2,
    pub topology: XsvTopologyV2,
    pub reserved: [u64; 23],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvEventV2Header {
    pub size: u32,
    pub abi_version: u32,
    pub tag: u32,
    pub flags: u32,
    pub instance_generation: u64,
    pub sequence: u64,
    pub request_id: u64,
    pub object_id: u64,
    pub object_generation: u64,
    pub frame_sequence: u64,
    pub xid: u32,
    pub status: u32,
    pub payload_size: u32,
    pub fd_count: u32,
    pub monotonic_ns: u64,
    pub fds: [i32; 5],
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvEventV2 {
    pub header: XsvEventV2Header,
    pub payload: XsvEventPayloadV2,
}

const _: () = assert!(std::mem::size_of::<XsvClientRefV2>() == CLIENT_REF_V2_BYTES);
const _: () = assert!(std::mem::size_of::<XsvEventOriginV2>() == EVENT_ORIGIN_V2_BYTES);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvClientRefV2 {
    pub size: u32,
    pub abi_version: u32,
    pub instance_generation: u64,
    pub connection_ref: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XsvEventOriginV2 {
    pub size: u32,
    pub abi_version: u32,
    pub window_generation: u64,
    pub window_owner_ref: u64,
    pub request_client_ref: u64,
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
    /// Thread that created the instance.  Every v2 entry point is defined on
    /// this owner thread only (ABI v2 event capacity); a call from another
    /// thread is rejected before it touches the queue or a lease.
    owner: std::thread::ThreadId,
    input_pairing: bool,
    _formats: Vec<XsvFormatV2>,
    /// Event-owned output array for the last delivered tag 3/4, valid until
    /// the next ABI call on this instance (C-X06-ABI).
    event_outputs: Vec<XsvOutputV2>,
    /// Event-owned damage array for the last delivered `BUFFER`, valid until
    /// the next ABI call on this instance (C-X03-ABI).
    event_damage: Vec<XsvDamageRectV2>,
}

/// Whether the caller may use `instance` at all.  `owner` and `v2` are written
/// once by `xsv_create_v2`, so they are read through raw pointers: a foreign
/// thread must not form a borrow of an instance the owner thread is using
/// (ABI v2 owner thread).
fn usable_by_caller(instance: *mut XsvInstance) -> bool {
    // SAFETY: both fields are initialised at creation and never mutated after.
    let owner = unsafe { std::ptr::read(std::ptr::addr_of!((*instance).owner)) };
    let v2 = unsafe { std::ptr::read(std::ptr::addr_of!((*instance).v2)) };
    v2 && owner == std::thread::current().id()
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
        // ABI major 1 has no software frame pool: its frames stay bounded by
        // `frame_credit` and `max_leases` exactly as before.
        max_frame_bytes: 0,
        max_surfaces: raw.max_surfaces as usize,
        frame_credit: raw.frame_credit as usize,
        max_leases: raw.max_leases as usize,
        max_queued_input: raw.max_queued_input as usize,
        max_output_bytes: raw.max_output_bytes as usize,
        max_pending_events: 256,
        max_fds: 64,
        max_buffer_bytes: 0,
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
        owner: std::thread::current().id(),
        input_pairing: false,
        _formats: Vec::new(),
        event_outputs: Vec::new(),
        event_damage: Vec::new(),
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

/// Test harness hook, not part of the C ABI: pin this instance's monotonic
/// clock so logical-display deadline boundaries are deterministic.
#[doc(hidden)]
pub fn set_test_monotonic_clock_ns(instance: *mut XsvInstance, now_ns: u64) {
    if instance.is_null() || !usable_by_caller(instance) {
        return;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &mut *instance };
    inst.server.set_test_monotonic_clock_ns(now_ns);
}

/// Test harness hook, not part of the C ABI: force root backing allocation to
/// take the allocator error path on this instance.
#[doc(hidden)]
pub fn set_test_root_backing_allocation_failure(instance: *mut XsvInstance, fail: bool) {
    if instance.is_null() || !usable_by_caller(instance) {
        return;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &mut *instance };
    inst.server.set_test_root_backing_allocation_failure(fail);
}

#[cfg(test)]
thread_local! {
    /// Fresh Atom IDs left for the next `xsv_create_v2` XRes preload.  The
    /// hook lets the ABI suite exercise the create-time `XSV_V2_LIMIT` path.
    static TEST_XRESOURCE_ATOM_HEADROOM: std::cell::Cell<Option<u32>> =
        const { std::cell::Cell::new(None) };

    /// A request minor this thread's next explicit XRes selection drops, so
    /// the ABI suite can observe the creation entry refusing an incomplete
    /// selected handler set.
    static STRIPPED_XRESOURCE_MINOR: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

/// Test harness hook, not part of the C ABI: cap the number of fresh Atom IDs
/// available to the next XRes type-name preload during `xsv_create_v2`.
#[cfg(test)]
#[doc(hidden)]
pub fn set_test_xresource_atom_headroom(headroom: Option<u32>) {
    TEST_XRESOURCE_ATOM_HEADROOM.with(|cell| cell.set(headroom));
}

/// Test harness hook, not part of the C ABI: remove one minor from the next
/// explicit XRes descriptor.
#[cfg(test)]
#[doc(hidden)]
pub fn set_test_stripped_xresource_minor(minor: Option<u8>) {
    STRIPPED_XRESOURCE_MINOR.with(|cell| cell.set(minor));
}

/// Test harness hook, not part of the C ABI: return the production poll timer
/// delay computed for this instance.
#[doc(hidden)]
pub fn test_poll_timer_delay_ns(instance: *const XsvInstance) -> Option<u64> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return None;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.poll_timer_delay_ns()
}

/// Test harness hook: external descriptors currently registered for
/// readiness wakeups on this instance.
#[doc(hidden)]
pub fn test_poll_fence_fds(instance: *const XsvInstance) -> Vec<i32> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return Vec::new();
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.poll_fence_fds()
}

/// Test harness hook: whether the readiness descriptor is currently armed.
#[doc(hidden)]
pub fn test_poll_armed(instance: *const XsvInstance) -> bool {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return false;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.poll_armed()
}

/// Test harness hook: set one mock timeline syncobj point on this instance.
#[doc(hidden)]
pub fn set_test_syncobj_point(instance: *mut XsvInstance, syncobj: u32, point: u64) -> bool {
    if instance.is_null() || !usable_by_caller(instance) {
        return false;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &mut *instance };
    inst.server.set_test_syncobj_point(syncobj, point)
}

/// Test harness hook: read one mock timeline syncobj point on this instance.
#[doc(hidden)]
pub fn test_syncobj_point(instance: *const XsvInstance, syncobj: u32) -> Option<u64> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return None;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_syncobj_point(syncobj)
}

/// Test harness hook: read `(bytes_used, bytes_reserved, gpu_copies,
/// source_copies, cpu_readbacks)` from the instance's GPU broker.
#[doc(hidden)]
pub fn test_gpu_metrics(instance: *const XsvInstance) -> (u64, u64, u64, u64, u64) {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return (0, 0, 0, 0, 0);
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_gpu_metrics()
}

/// Test harness hook: read `(software_bytes, frame_pool_bytes,
/// v2_queued_frames, leases)` from the instance's software budget.
#[doc(hidden)]
pub fn test_software_budget(instance: *const XsvInstance) -> (usize, usize, usize, usize) {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return (0, 0, 0, 0);
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_software_budget()
}

/// Test harness hook: backend GPU operations recorded at the operation
/// boundary (C-X03-FALLBACK verification).
#[doc(hidden)]
pub fn test_gpu_ops(instance: *const XsvInstance) -> Vec<xserver_core::gpu::GpuOp> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return Vec::new();
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_gpu_ops()
}

/// Test harness hook: readbacks that are initiated but not yet complete.
#[doc(hidden)]
pub fn test_pending_readbacks(instance: *const XsvInstance) -> usize {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return 0;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_pending_readbacks()
}

/// Test harness hook: active bounded readback workers.
#[doc(hidden)]
pub fn test_active_readbacks(instance: *const XsvInstance) -> usize {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return 0;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_active_readbacks()
}

/// Test harness hook: live billed GPU allocations as `(key, kernel length)`.
#[doc(hidden)]
pub fn test_allocations(instance: *const XsvInstance) -> Vec<((u64, u64), u64)> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return Vec::new();
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_allocations()
}

/// Test harness hook: completion fence descriptors of unsettled base readers.
#[doc(hidden)]
pub fn test_base_reader_fences(instance: *const XsvInstance) -> Vec<i32> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return Vec::new();
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_base_reader_fences()
}

/// Test harness hook: source readbacks waiting for a bounded readback slot.
#[doc(hidden)]
pub fn test_source_readbacks_queued(instance: *const XsvInstance) -> usize {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return 0;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_source_readbacks_queued()
}

/// Test harness hook: live source readbacks, cancelled PBOs awaiting a
/// native fence, unproven PBOs, and unsettled retired workers.
#[doc(hidden)]
pub fn test_readback_holds(instance: *const XsvInstance) -> (usize, usize, usize, usize) {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return (0, 0, 0, 0);
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_readback_holds()
}

/// Test harness hook: software reservations whose refund still waits for a
/// pending hold, as `(reservation id, bytes)`.
#[doc(hidden)]
pub fn test_pending_software_refunds(instance: *const XsvInstance) -> Vec<(u64, usize)> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return Vec::new();
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_pending_software_refunds()
}

/// Test harness hook: identity of the queued undelivered v2 BUFFER for a
/// window's Surface as `(token, frame_sequence, present_serial)`.
#[doc(hidden)]
pub fn test_queued_v2_buffer_identity(
    instance: *const XsvInstance,
    window: u32,
) -> Option<(u64, u64, u32)> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return None;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_queued_v2_buffer_identity(window)
}

/// Test harness hook: scratch allocations that actually participated in a
/// compose/export as `(key, kernel length)`.
#[doc(hidden)]
pub fn test_scratch_usage(instance: *const XsvInstance) -> Vec<((u64, u64), u64)> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return Vec::new();
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_scratch_usage()
}

/// Test harness hook: number of kernel or scratch allocation entry calls.
#[doc(hidden)]
pub fn test_allocation_attempts(instance: *const XsvInstance) -> u64 {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return 0;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_allocation_attempts()
}

/// Test harness hook: per-call allocation entry `(attempt, used, reserved)`.
#[doc(hidden)]
pub fn test_allocation_trace(instance: *const XsvInstance) -> Vec<(u64, u64, u64)> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return Vec::new();
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_allocation_trace()
}

/// Test harness hook: verified XRGB8888 snapshot target bound for a size.
#[doc(hidden)]
pub fn test_snapshot_bound_bytes(
    instance: *const XsvInstance,
    width: u32,
    height: u32,
) -> Option<u64> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return None;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_snapshot_bound_bytes(width, height)
}

/// Test harness hook: frozen per-device allocation bound basis and domain.
#[doc(hidden)]
pub fn test_gpu_bound_report(instance: *const XsvInstance) -> Option<String> {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return None;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_bound_report()
}

/// Test harness hook: number of backend readbacks actually submitted.
#[doc(hidden)]
pub fn test_readback_submissions(instance: *const XsvInstance) -> u64 {
    if instance.is_null() || !usable_by_caller(instance as *mut XsvInstance) {
        return 0;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &*instance };
    inst.server.test_readback_submissions()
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
            format,
            ..
        } => Some((
            token.0,
            pixels.as_ptr(),
            pixels.len() as u32,
            *width,
            *height,
            *stride,
            damage.clone(),
            FRAME_FORMAT_BGRX8888,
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
        (_, Some((token, pixels, length, width, height, stride, damage, format))) => {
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
                format,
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
    server.reap_for_destroy();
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

fn read_pointer<T>(ptr: *const u8, offset: usize) -> *const T {
    // SAFETY: same contract as `read_u32`; the field is a C pointer.
    unsafe { ptr.add(offset).cast::<*const T>().read_unaligned() }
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

/// Create one ABI major 2 instance (Profile admission).  Every record
/// field is validated before any resource is reserved.
#[no_mangle]
pub extern "C" fn xsv_create_v2(
    config: *const XsvCreateConfigV2,
    out: *mut *mut XsvInstance,
) -> u32 {
    create_v2_instance(config, out, false, None)
}

/// Create an ABI major 2 instance that also exports `input_pairing_v2`.
#[no_mangle]
pub extern "C" fn xsv_create_input_pairing_v2(
    config: *const XsvCreateConfigV2,
    out: *mut *mut XsvInstance,
) -> u32 {
    create_v2_instance(config, out, true, None)
}

/// Create one ABI major 2 instance behind an explicit host render-node
/// authorization (C-X03-ADMIT).  Only this symbol admits profile bits 4/5.
#[no_mangle]
pub extern "C" fn xsv_create_gpu_v2(
    config: *const XsvCreateConfigV2,
    gpu: *const XsvGpuConfigV2,
    out: *mut *mut XsvInstance,
) -> u32 {
    if gpu.is_null() {
        if !out.is_null() {
            // SAFETY: `out` is writable per the caller contract.
            unsafe { *out = std::ptr::null_mut() };
        }
        return V2_INVALID;
    }
    create_v2_instance(config, out, false, Some(gpu))
}

fn create_v2_instance(
    config: *const XsvCreateConfigV2,
    out: *mut *mut XsvInstance,
    input_pairing: bool,
    gpu_config: Option<*const XsvGpuConfigV2>,
) -> u32 {
    if out.is_null() {
        return V2_INVALID;
    }
    // SAFETY: `out` is writable per the caller contract.
    unsafe { *out = std::ptr::null_mut() };
    if config.is_null() {
        return V2_INVALID;
    }
    let raw = config.cast::<u8>();
    let size = read_u32(raw, 0);
    if size < CONFIG_V2_ABI_BYTES as u32 {
        return V2_INVALID;
    }
    if read_u32(raw, 4) != ABI_VERSION_V2 {
        return V2_INVALID;
    }
    let flags = read_u32(raw, 8);
    let allowed_flags = if input_pairing { 0 } else { 1 };
    if flags & !allowed_flags != 0 || read_u32(raw, 76) != 0 {
        return V2_INVALID;
    }
    let enabled_profiles = read_u64(raw, 80);
    if gpu_config.is_none() {
        // C-X03-ADMIT: GPU profiles are only reachable through
        // `xsv_create_gpu_v2`.
        if enabled_profiles
            & (xserver_core::PROFILE_DRI3_DMABUF | xserver_core::PROFILE_PRESENT_TIMELINE)
            != 0
        {
            return V2_INVALID;
        }
    } else if enabled_profiles & xserver_core::PROFILE_DRI3_DMABUF == 0 {
        return V2_INVALID;
    }
    if flags == 1 {
        if size < CONFIG_V2_EXTENSION_TAIL_BYTES as u32 || enabled_profiles == 0 {
            return V2_INVALID;
        }
        let name_len = read_u32(raw, 112);
        let name_ptr = read_pointer::<u8>(raw, 120);
        if name_len != 10 || name_ptr.is_null() {
            return V2_INVALID;
        }
        // SAFETY: the caller promises `xresource_name` is readable for its declared
        // length during this call; only the exact ten name bytes are read.
        let name = unsafe { std::slice::from_raw_parts(name_ptr, 10) };
        if name != b"X-Resource" {
            return V2_INVALID;
        }
    }
    let root_width = read_u32(raw, 12);
    let root_height = read_u32(raw, 16);
    let root_width_mm = read_u32(raw, 20);
    let root_height_mm = read_u32(raw, 24);
    let max_clients = read_u32(raw, 28);
    let max_windows = read_u32(raw, 32);
    let max_pixmaps = read_u32(raw, 36);
    let max_bytes = read_u32(raw, 40);
    let max_pending_events = read_u32(raw, 44);
    let max_fds = read_u32(raw, 48);
    let max_xwm_resources = read_u32(raw, 52);
    let max_request_units = read_u32(raw, 56);
    let max_output_bytes = read_u32(raw, 60);
    let max_queued_input = read_u32(raw, 64);
    let cookie_len = read_u32(raw, 68);
    let format_count = read_u32(raw, 72);
    let max_buffer_bytes = read_u64(raw, 88);
    let cookie_ptr = read_pointer::<u8>(raw, 96);
    let formats_ptr = read_pointer::<XsvFormatV2>(raw, 104);
    if root_width == 0
        || root_width > 65_535
        || root_height == 0
        || root_height > 65_535
        || root_width_mm > 65_535
        || root_height_mm > 65_535
    {
        return V2_INVALID;
    }
    if cookie_ptr.is_null() || cookie_len == 0 || cookie_len > MAX_COOKIE_BYTES {
        return V2_INVALID;
    }
    let max_request_units = if max_request_units == 0 {
        DEFAULT_MAX_REQUEST_UNITS
    } else if (4096..=65_535).contains(&max_request_units) {
        max_request_units
    } else {
        return V2_INVALID;
    };
    let max_output_bytes = if max_output_bytes == 0 {
        DEFAULT_MAX_OUTPUT_BYTES
    } else if (1..=MAX_OUTPUT_BYTES_LIMIT).contains(&max_output_bytes) {
        max_output_bytes
    } else {
        return V2_INVALID;
    };
    let max_queued_input = if max_queued_input == 0 {
        DEFAULT_MAX_QUEUED_INPUT
    } else if (1..=MAX_QUEUED_INPUT_LIMIT).contains(&max_queued_input) {
        max_queued_input
    } else {
        return V2_INVALID;
    };
    if max_clients == 0 || max_clients > 65_535 {
        return V2_INVALID;
    }
    if max_windows == 0
        || max_windows > HARD_MAX_WINDOWS
        || max_pixmaps == 0
        || max_pixmaps > HARD_MAX_PIXMAPS
        || max_bytes == 0
        || max_pending_events == 0
        || max_pending_events > HARD_MAX_PENDING_EVENTS
        || max_fds == 0
        || max_fds > HARD_MAX_FDS
        || max_xwm_resources == 0
        || max_xwm_resources > HARD_MAX_XWM_RESOURCES
        || max_buffer_bytes == 0
        || max_buffer_bytes > HARD_MAX_BUFFER_BYTES
    {
        return V2_INVALID;
    }
    let Ok(profiles) = xserver_core::profile::admit_profiles(enabled_profiles) else {
        return V2_INVALID;
    };
    if input_pairing
        && profiles & (xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_XWM_ICCCM_EWMH)
            != (xserver_core::PROFILE_CORE_MODERN | xserver_core::PROFILE_XWM_ICCCM_EWMH)
    {
        return V2_INVALID;
    }
    let mut formats = Vec::new();
    if format_count > 0 {
        if formats_ptr.is_null() || format_count > HARD_MAX_FORMATS {
            return V2_INVALID;
        }
        for index in 0..format_count as usize {
            // SAFETY: the caller supplies `format_count` records; the record
            // prefix is read before trusting its declared size.
            let entry = unsafe { formats_ptr.add(index) as *const u8 };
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
    let gpu_broker = match gpu_config {
        Some(gpu) => {
            let raw_gpu = gpu.cast::<u8>();
            let gpu_size = read_u32(raw_gpu, 0);
            let gpu_abi = read_u32(raw_gpu, 4);
            if gpu_size < GPU_CONFIG_V2_BYTES as u32 || gpu_abi != ABI_VERSION_V2 {
                return V2_INVALID;
            }
            let render_node_fd = read_i32(raw_gpu, 8);
            let reserved = read_u32(raw_gpu, 12);
            let device_generation = read_u64(raw_gpu, 16);
            if reserved != 0 || device_generation == 0 || render_node_fd < 0 {
                return V2_INVALID;
            }
            let gpu_formats = formats
                .iter()
                .map(|format| xserver_core::gpu::GpuFormat {
                    fourcc: format.fourcc,
                    plane_count: format.plane_count,
                    modifier: format.modifier,
                    color_model: format.color_model,
                    color_range: format.color_range,
                    sync_modes: format.sync_modes,
                })
                .collect();
            let gpu = xserver_core::gpu::GpuConfig {
                render_node_fd,
                device_generation,
                formats: gpu_formats,
                timeline: profiles & xserver_core::PROFILE_PRESENT_TIMELINE != 0,
                render_argb: profiles & xserver_core::PROFILE_RENDER_ARGB != 0,
            };
            match xserver_core::gpu::GpuBroker::new(gpu, max_buffer_bytes) {
                Ok(broker) => Some(broker),
                Err(xserver_core::gpu::GpuCreateError::Invalid) => return V2_INVALID,
                Err(xserver_core::gpu::GpuCreateError::Limit) => return V2_LIMIT,
            }
        }
        None => None,
    };
    // SAFETY: `cookie_len` was checked against the readable buffer bound.
    let cookie = unsafe { std::slice::from_raw_parts(cookie_ptr, cookie_len as usize) }.to_vec();
    let mut server_config = ServerConfig::new(cookie);
    // A profile selection also admits the request sets it depends on,
    // because an ABI major 2 instance has no separate `enabled_extensions`.
    let Ok(profile_extensions) = xserver_core::profile::profile_extensions(profiles) else {
        return V2_INVALID;
    };
    let mut descriptors = Vec::new();
    if profiles & xserver_core::PROFILE_CORE_MODERN != 0 {
        descriptors.push(xserver_core::big_requests_extension());
    }
    descriptors.extend(profile_extensions);
    if profiles & xserver_core::PROFILE_XI2_MODERN != 0 {
        descriptors.push(xserver_core::xinput_modern_extension());
        descriptors.push(xserver_core::generic_event_extension());
        descriptors.push(xserver_core::xkb_extension_with_latch_lock_state());
    }
    if flags == 1 {
        descriptors.push(xserver_core::xresource_extension());
    }
    #[cfg(test)]
    if let Some(minor) = STRIPPED_XRESOURCE_MINOR.with(|cell| cell.get()) {
        for descriptor in descriptors.iter_mut() {
            if descriptor.name == "X-Resource" {
                descriptor
                    .request_minors
                    .retain(|declared| *declared != minor);
            }
        }
    }
    for descriptor in descriptors {
        if server_config
            .registry
            .find_name(descriptor.name.as_bytes())
            .is_some()
        {
            continue;
        }
        if server_config.registry.register(descriptor).is_err() {
            return V2_INVALID;
        }
    }
    let width = root_width as u16;
    let height = root_height as u16;
    server_config.root_width = width;
    server_config.root_height = height;
    server_config.root_width_mm = if root_width_mm == 0 {
        width / 4
    } else {
        root_width_mm as u16
    };
    server_config.root_height_mm = if root_height_mm == 0 {
        height / 4
    } else {
        root_height_mm as u16
    };
    server_config.max_clients = max_clients as usize;
    server_config.max_request_units = max_request_units as u16;
    server_config.profiles = profiles;
    server_config.abi_major = 2;
    server_config.embedded = true;
    server_config.input_pairing = input_pairing;
    server_config.xwm_max_resources = max_xwm_resources as usize;
    server_config.max_windows = max_windows as usize;
    server_config.max_pixmaps = max_pixmaps as usize;
    server_config.limits = Limits {
        max_clients: max_clients as usize,
        max_request_units: max_request_units as u16,
        max_pixmap_bytes: max_bytes as usize,
        max_frame_bytes: max_bytes as usize,
        max_surfaces: max_windows as usize,
        frame_credit: max_pending_events as usize,
        max_leases: max_pending_events as usize,
        max_queued_input: max_queued_input as usize,
        max_output_bytes: max_output_bytes as usize,
        max_pending_events: max_pending_events as usize,
        max_fds: max_fds as usize,
        max_buffer_bytes,
    };
    server_config.gpu = gpu_broker;
    let Ok(mut server) = Server::new(server_config) else {
        return V2_INVALID;
    };
    #[cfg(test)]
    if let Some(headroom) = TEST_XRESOURCE_ATOM_HEADROOM.with(|cell| cell.get()) {
        server.set_test_atom_headroom(headroom);
    }
    if flags == 1 {
        if server.preload_xresource_type_atoms().is_err() {
            return V2_LIMIT;
        }
    }
    let instance = Box::new(XsvInstance {
        server,
        v2: true,
        owner: std::thread::current().id(),
        input_pairing,
        _formats: formats,
        event_outputs: Vec::new(),
        event_damage: Vec::new(),
    });
    // SAFETY: `out` is writable per the caller contract.
    unsafe { *out = Box::into_raw(instance) };
    V2_OK
}

/// Queue one tracked button or key press and return its process-unique
/// credential (C-XINPUT-PRESS).
#[no_mangle]
pub extern "C" fn xsv_inject_tracked_press_v2(
    instance: *mut XsvInstance,
    input: *const XsvInput,
    press_id: *mut u64,
) -> u32 {
    if instance.is_null() || input.is_null() || press_id.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let inst = unsafe { &mut *instance };
    if !inst.input_pairing {
        return status(Status::Invalid);
    }
    // SAFETY: the caller provides the full record for this version.
    let raw = unsafe { &*input };
    if raw.size < INPUT_BYTES as u32 || raw.abi_version != ABI_VERSION || raw.flags != 0 {
        return status(Status::Invalid);
    }
    match inst.server.inject_tracked_press(
        raw.kind,
        raw.x,
        raw.y,
        raw.keycode,
        raw.button,
        raw.time,
    ) {
        Ok(id) => {
            // SAFETY: `press_id` was checked non-null above.
            unsafe { *press_id = id };
            status(Status::Ok)
        }
        Err(error) => status(error),
    }
}

/// Finish or cancel one tracked press (C-XINPUT-END).
#[no_mangle]
pub extern "C" fn xsv_finish_tracked_press_v2(
    instance: *mut XsvInstance,
    finish: *const XsvPressFinishV2,
    result: *mut XsvPressResultV2,
) -> u32 {
    if instance.is_null() || finish.is_null() || result.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let inst = unsafe { &mut *instance };
    if !inst.input_pairing {
        return status(Status::Invalid);
    }
    let finish_ptr = finish.cast::<u8>();
    if read_u32(finish_ptr, 0) < PRESS_FINISH_V2_BYTES as u32
        || read_u32(finish_ptr, 4) != ABI_VERSION_V2
    {
        return status(Status::Invalid);
    }
    // SAFETY: the declared size covers the full fixed record.
    let raw = unsafe { std::ptr::read_unaligned(finish) };
    if raw.press_id == 0 || raw.reserved != 0 || (raw.mode != 1 && raw.mode != 2) {
        return status(Status::Invalid);
    }
    let result_ptr = result.cast::<u8>();
    if read_u32(result_ptr, 0) < PRESS_RESULT_V2_BYTES as u32
        || read_u32(result_ptr, 4) != ABI_VERSION_V2
    {
        return status(Status::Invalid);
    }
    match inst
        .server
        .finish_tracked_press(raw.press_id, raw.time_ms, raw.mode)
    {
        Ok(outcome) => {
            // SAFETY: `result` was validated and is writable on success.
            let target = unsafe { &mut *result };
            target.outcome = outcome.outcome;
            target.reason = outcome.reason;
            target.release_count = outcome.release_count;
            target.reserved = 0;
            status(Status::Ok)
        }
        Err(error) => status(error),
    }
}

const HOST_INPUT_V2_BYTES: usize = 48;
const HOST_INPUT_KEYMAP_V2_BYTES: usize = 20_984;

/// Submit one host input record (C-X05-ABI, C-X05-ADMIT).
#[no_mangle]
pub extern "C" fn xsv_submit_host_input_v2(
    instance: *mut XsvInstance,
    input: *const XsvHostInputV2,
    press_id: *mut u64,
) -> u32 {
    if instance.is_null() || input.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let inst = unsafe { &mut *instance };
    if !inst.v2 || !inst.server.host_input_enabled() {
        return status(Status::Invalid);
    }
    let ptr = input.cast::<u8>();
    if read_u32(ptr, 0) < HOST_INPUT_V2_BYTES as u32 || read_u32(ptr, 4) != ABI_VERSION_V2 {
        return status(Status::Invalid);
    }
    // SAFETY: the declared size covers the full fixed record.
    let raw = unsafe { std::ptr::read_unaligned(input) };
    let tracked = !press_id.is_null();
    match inst.server.submit_host_input(
        raw.kind,
        raw.device_id,
        raw.time_ms,
        raw.root_x,
        raw.root_y,
        raw.detail,
        raw.reserved,
        raw.delta,
        if tracked { Some(0) } else { None },
    ) {
        Ok(id) => {
            if !tracked {
                return status(Status::Ok);
            }
            let Some(id) = id else {
                return status(Status::Limit);
            };
            // SAFETY: `press_id` was checked non-null above.
            unsafe { *press_id = id };
            status(Status::Ok)
        }
        Err(error) => status(error),
    }
}

/// Replace the host input keymap snapshot (C-X05-XKB).
#[no_mangle]
pub extern "C" fn xsv_set_host_keymap_v2(
    instance: *mut XsvInstance,
    keymap: *const XsvHostInputKeymapV2,
) -> u32 {
    if instance.is_null() || keymap.is_null() {
        return status(Status::Invalid);
    }
    // SAFETY: the instance pointer is valid for this owner thread.
    let inst = unsafe { &mut *instance };
    if !inst.v2 || !inst.server.host_input_enabled() {
        return status(Status::Invalid);
    }
    let ptr = keymap.cast::<u8>();
    if read_u32(ptr, 0) < HOST_INPUT_KEYMAP_V2_BYTES as u32 || read_u32(ptr, 4) != ABI_VERSION_V2 {
        return status(Status::Invalid);
    }
    // SAFETY: the declared size covers the full fixed record.
    let raw = unsafe { std::ptr::read_unaligned(keymap) };
    if raw.reserved != 0
        || raw.num_groups == 0
        || raw.num_groups > 4
        || raw.keys.iter().any(|key| key.reserved != [0; 3])
    {
        return status(Status::Invalid);
    }
    let keys = std::array::from_fn(|index| {
        let key = raw.keys[index];
        xserver_core::HostInputKeyData {
            real_mods: key.real_mods,
            groups: std::array::from_fn(|group| {
                let entry = key.groups[group];
                xserver_core::HostInputKeyGroupData {
                    kind: entry.kind.min(u32::from(u8::MAX)) as u8,
                    symbols: entry.symbols,
                }
            }),
        }
    });
    let data = xserver_core::HostInputKeymapData {
        revision: raw.revision,
        num_groups: raw.num_groups as u8,
        group_names: raw.group_names,
        keys,
    };
    match inst.server.set_host_input_keymap(data) {
        Status::Ok => status(Status::Ok),
        error => status(error),
    }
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

/// Adopt one already-connected application stream and issue its connection
/// reference in the same call (C-V2-CLIENT-REF).  Every failure leaves the
/// descriptor, the client registry and `out` untouched.
#[no_mangle]
pub extern "C" fn xsv_adopt_application_ref_v2(
    instance: *mut XsvInstance,
    fd: RawFd,
    out: *mut XsvClientRefV2,
) -> u32 {
    if instance.is_null() || out.is_null() {
        return V2_INVALID;
    }
    if !(out as usize).is_multiple_of(std::mem::align_of::<XsvClientRefV2>()) {
        return V2_INVALID;
    }
    // SAFETY: only the caller-visible prefix of `out` is read.
    if (read_u32(out.cast::<u8>(), 0) as usize) < CLIENT_REF_V2_BYTES
        || read_u32(out.cast::<u8>(), 4) != ABI_VERSION_V2
    {
        return V2_INVALID;
    }
    if !usable_by_caller(instance) {
        return V2_INVALID;
    }
    if check_fd(fd).is_err() {
        return V2_INVALID;
    }
    // SAFETY: owner thread, v2 instance and writable prefix were verified.
    let inst = unsafe { &mut *instance };
    if inst.server.is_stopped() || inst.server.is_failed() {
        return V2_STALE;
    }
    let admission = inst.server.role_admission(ROLE_APPLICATION);
    if admission != V2_OK {
        return admission;
    }
    prepare_fd(fd);
    // SAFETY: `fd` was validated and ownership transfers to this call.
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    match inst.server.adopt_application_ref_stream(stream) {
        Ok(connection_ref) => {
            let instance_generation = inst.server.instance_generation();
            // SAFETY: the record prefix was validated writable; only the two
            // defined fields are written and the caller's prefix is preserved.
            unsafe {
                out.cast::<u8>()
                    .add(8)
                    .cast::<u64>()
                    .write_unaligned(instance_generation);
                out.cast::<u8>()
                    .add(16)
                    .cast::<u64>()
                    .write_unaligned(connection_ref);
            }
            V2_OK
        }
        Err((stream, error)) => {
            let _ = stream.into_raw_fd();
            match error {
                xserver_core::ServerError::TooManyClients => V2_LIMIT,
                _ => V2_INVALID,
            }
        }
    }
}

/// Report the liveness of one issued connection reference (C-V2-CLIENT-REF).
/// Read-only: no dispatch, no event consumption and no pointer retention.
#[no_mangle]
pub extern "C" fn xsv_client_ref_state_v2(
    instance: *mut XsvInstance,
    reference: *const XsvClientRefV2,
) -> u32 {
    if instance.is_null() || reference.is_null() {
        return V2_INVALID;
    }
    if !(reference as usize).is_multiple_of(std::mem::align_of::<XsvClientRefV2>()) {
        return V2_INVALID;
    }
    let raw = reference.cast::<u8>();
    // SAFETY: only the caller-visible prefix and the two key fields are read.
    if (read_u32(raw, 0) as usize) < CLIENT_REF_V2_BYTES || read_u32(raw, 4) != ABI_VERSION_V2 {
        return V2_INVALID;
    }
    if !usable_by_caller(instance) {
        return V2_INVALID;
    }
    let instance_generation = read_u64(raw, 8);
    let connection_ref = read_u64(raw, 16);
    if connection_ref == 0 {
        return V2_INVALID;
    }
    // SAFETY: owner thread and v2 instance were verified.
    let inst = unsafe { &*instance };
    inst.server
        .connection_ref_state(instance_generation, connection_ref)
}

/// Bytes the inline payload of `tag` occupies, or `None` for an unknown tag.
/// The ABI v2 event capacity rule keys the required capacity on this value.
fn v2_payload_bytes(tag: u32) -> Option<usize> {
    match tag {
        EVENT_V2_WINDOW_REQUEST => Some(WINDOW_REQUEST_V2_BYTES),
        EVENT_V2_WINDOW_CLOSE_REQUEST => Some(WINDOW_CLOSE_REQUEST_V2_BYTES),
        EVENT_V2_DISPLAY_CONFIG_REQUEST => Some(DISPLAY_CONFIG_REQUEST_V2_BYTES),
        EVENT_V2_TOPOLOGY_CHANGED => Some(TOPOLOGY_V2_BYTES),
        EVENT_V2_SURFACE_UPSERT => Some(SURFACE_UPSERT_V2_BYTES),
        EVENT_V2_SURFACE_HIDE | EVENT_V2_SURFACE_DESTROY => Some(0),
        EVENT_V2_BUFFER => Some(BUFFER_DESCRIPTOR_V2_BYTES),
        EVENT_V2_FRAME => Some(FRAME_DESCRIPTOR_V2_BYTES),
        _ => None,
    }
}

/// Read one ABI major 2 host event.  `size` is the caller's writable capacity:
/// a record shorter than `H = offsetof(xsv_event_v2, payload)` is
/// `XSV_V2_INVALID`, a capacity below the head tag's inline-payload end is
/// `XSV_V2_LIMIT`, and both leave the record, the queue, the leases and the
/// fds untouched (ABI v2 event capacity).
#[no_mangle]
pub extern "C" fn xsv_next_event_v2(instance: *mut XsvInstance, event: *mut XsvEventV2) -> u32 {
    if instance.is_null() || event.is_null() {
        return V2_INVALID;
    }
    // The caller must pass a naturally aligned record; an unaligned address
    // is rejected before any field is read (ABI v2 event capacity).
    if !(event as usize).is_multiple_of(std::mem::align_of::<XsvEventV2>()) {
        return V2_INVALID;
    }
    // SAFETY: the record prefix is readable per the caller contract.
    let capacity = read_u32(event.cast::<u8>(), 0) as usize;
    if capacity < EVENT_V2_PAYLOAD_OFFSET || read_u32(event.cast::<u8>(), 4) != ABI_VERSION_V2 {
        return V2_INVALID;
    }
    if !usable_by_caller(instance) {
        return V2_INVALID;
    }
    deliver_next_event(instance, event, capacity, None)
}

/// Dequeue one v2 event and, when `origin` is given, fill the connection
/// attribution captured when the event was determined (C-V2-EVENT-ORIGIN).
fn deliver_next_event(
    instance: *mut XsvInstance,
    event: *mut XsvEventV2,
    capacity: usize,
    origin: Option<*mut XsvEventOriginV2>,
) -> u32 {
    // SAFETY: the caller owns the instance, so the exclusive borrow is sound.
    let inst = unsafe { &mut *instance };
    if inst.server.is_stopped() || inst.server.is_failed() {
        // A stopped or retired instance has no events left to hand out; its
        // delivered leases settle through the same return entry.
        return xserver_core::wm::V2_AGAIN;
    }
    let Some(peeked) = inst.server.peek_v2_event() else {
        return xserver_core::wm::V2_AGAIN;
    };
    let tag = match &peeked.event {
        V2Event::WindowRequest(_) => EVENT_V2_WINDOW_REQUEST,
        V2Event::WindowCloseRequest(_) => EVENT_V2_WINDOW_CLOSE_REQUEST,
        V2Event::DisplayConfigRequest(_) => EVENT_V2_DISPLAY_CONFIG_REQUEST,
        V2Event::TopologyChanged(_) => EVENT_V2_TOPOLOGY_CHANGED,
        V2Event::SurfaceUpsert { .. } => EVENT_V2_SURFACE_UPSERT,
        V2Event::SurfaceHide { .. } => EVENT_V2_SURFACE_HIDE,
        V2Event::SurfaceDestroy { .. } => EVENT_V2_SURFACE_DESTROY,
        V2Event::Buffer(_) => EVENT_V2_BUFFER,
        V2Event::Frame(_) => EVENT_V2_FRAME,
    };
    let Some(payload_bytes) = v2_payload_bytes(tag) else {
        return V2_INVALID;
    };
    let damage_count = match &peeked.event {
        V2Event::Frame(frame) => frame.damage.len(),
        V2Event::Buffer(event) => event.damage.len(),
        _ => 0,
    };
    // The damage array and the pixels live outside the caller's record, so the
    // required capacity is the inline payload end only (ABI v2 event capacity).
    let required = EVENT_V2_PAYLOAD_OFFSET + payload_bytes;
    if capacity < required {
        return V2_LIMIT;
    }
    let mut buffer_fds: Option<Vec<OwnedFd>> = match &peeked.event {
        V2Event::Buffer(event) => match event.snapshot.copy_fds() {
            Some(fds) if fds.len() <= 5 => Some(fds),
            Some(_) => return V2_LIMIT,
            None => return V2_LIMIT,
        },
        _ => None,
    };
    let Some(queued) = inst.server.pop_v2_event() else {
        drop(buffer_fds);
        return xserver_core::wm::V2_AGAIN;
    };
    let event_outputs: Option<&[Output]> = match &queued.event {
        V2Event::DisplayConfigRequest(request) => Some(&request.outputs),
        V2Event::TopologyChanged(event) => Some(&event.outputs),
        _ => None,
    };
    let (output_count, outputs_ptr) = match event_outputs {
        Some(outputs) => {
            inst.event_outputs.clear();
            inst.event_outputs.reserve(outputs.len());
            for output in outputs {
                inst.event_outputs.push(output_to_v2(output));
            }
            let ptr = if outputs.is_empty() {
                std::ptr::null()
            } else {
                inst.event_outputs.as_ptr()
            };
            (outputs.len() as u32, ptr)
        }
        None => (0, std::ptr::null()),
    };
    let mut header = XsvEventV2Header {
        size: capacity as u32,
        abi_version: ABI_VERSION_V2,
        tag,
        flags: 0,
        instance_generation: 0,
        sequence: queued.sequence,
        request_id: 0,
        object_id: 0,
        object_generation: 0,
        frame_sequence: 0,
        xid: 0,
        status: 0,
        payload_size: 0,
        fd_count: 0,
        monotonic_ns: queued.monotonic_ns,
        fds: [-1; 5],
        reserved: 0,
    };
    let mut frame_descriptor: Option<XsvFrameDescriptorV2> = None;
    let mut buffer_descriptor: Option<XsvBufferDescriptorV2> = None;
    match &queued.event {
        V2Event::WindowRequest(request) => {
            header.instance_generation = request.instance_generation;
            header.request_id = request.request_id;
            header.object_id = u64::from(request.xid);
            header.object_generation = request.window_generation;
            header.xid = request.xid;
            header.payload_size = WINDOW_REQUEST_V2_BYTES as u32;
        }
        V2Event::WindowCloseRequest(request) => {
            header.instance_generation = request.instance_generation;
            header.request_id = request.request_id;
            header.object_id = u64::from(request.xid);
            header.object_generation = request.window_generation;
            header.xid = request.xid;
            header.status = request.protocol;
            header.payload_size = WINDOW_CLOSE_REQUEST_V2_BYTES as u32;
        }
        V2Event::DisplayConfigRequest(request) => {
            header.instance_generation = request.instance_generation;
            header.request_id = request.request_id;
            header.sequence = request.sequence;
            header.payload_size =
                (DISPLAY_CONFIG_REQUEST_V2_BYTES as u32) + output_count * OUTPUT_V2_BYTES as u32;
            header.fds = [0; 5];
        }
        V2Event::TopologyChanged(event) => {
            header.instance_generation = event.instance_generation;
            header.request_id = 0;
            header.sequence = 0;
            header.payload_size =
                (TOPOLOGY_V2_BYTES as u32) + output_count * OUTPUT_V2_BYTES as u32;
            header.fds = [0; 5];
        }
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
            ..
        }
        | V2Event::SurfaceDestroy {
            instance_generation,
            surface,
            xid,
            window_generation,
            ..
        } => {
            header.instance_generation = *instance_generation;
            header.request_id = *surface;
            header.object_id = *surface;
            header.object_generation = *window_generation;
            header.xid = *xid;
            if tag == EVENT_V2_SURFACE_UPSERT {
                header.payload_size = SURFACE_UPSERT_V2_BYTES as u32;
            }
        }
        V2Event::Frame(frame) => {
            header.instance_generation = frame.instance_generation;
            header.object_id = frame.surface;
            header.object_generation = frame.window_generation;
            header.frame_sequence = frame.frame_sequence;
            header.xid = frame.xid;
            header.status = V2_OK;
            header.payload_size =
                (FRAME_DESCRIPTOR_V2_BYTES + damage_count * DAMAGE_RECT_V2_BYTES) as u32;
            let pixels = inst
                .server
                .frame_pixels(frame.token)
                .expect("delivered lease owns pixels");
            let damage = inst
                .server
                .lease_damage(frame.token)
                .expect("delivered lease owns damage");
            debug_assert_eq!(pixels.len() as u64, frame.byte_len);
            frame_descriptor = Some(XsvFrameDescriptorV2 {
                size: FRAME_DESCRIPTOR_V2_BYTES as u32,
                abi_version: ABI_VERSION_V2,
                format: frame.format,
                width: frame.width,
                height: frame.height,
                stride_bytes: frame.stride,
                damage_count: damage_count as u32,
                reserved: 0,
                byte_len: pixels.len() as u64,
                token: frame.token,
                pixels: pixels.as_ptr(),
                damage: damage.as_ptr().cast::<XsvDamageRectV2>(),
            });
        }
        V2Event::Buffer(event) => {
            header.instance_generation = event.instance_generation;
            header.request_id = 0;
            header.object_id = event.surface;
            header.object_generation = event.window_generation;
            header.frame_sequence = event.frame_sequence;
            header.xid = event.xid;
            header.status = V2_OK;
            header.payload_size =
                (BUFFER_DESCRIPTOR_V2_BYTES + damage_count * DAMAGE_RECT_V2_BYTES) as u32;
            let fds = buffer_fds.as_ref().expect("buffer fds duplicated");
            debug_assert_eq!(fds.len(), event.snapshot.fd_count() as usize);
            header.fd_count = fds.len() as u32;
            for (index, fd) in fds.iter().enumerate() {
                header.fds[index] = fd.as_raw_fd();
            }
            inst.event_damage.clear();
            inst.event_damage
                .extend(event.damage.iter().map(|rect| XsvDamageRectV2 {
                    x: rect.x as u32,
                    y: rect.y as u32,
                    width: rect.width,
                    height: rect.height,
                }));
            let damage_ptr = if damage_count == 0 {
                std::ptr::null()
            } else {
                inst.event_damage.as_ptr()
            };
            let snapshot = &event.snapshot;
            buffer_descriptor = Some(XsvBufferDescriptorV2 {
                size: BUFFER_DESCRIPTOR_V2_BYTES as u32,
                abi_version: ABI_VERSION_V2,
                fourcc: snapshot.fourcc(),
                width: snapshot.width(),
                height: snapshot.height(),
                plane_count: snapshot.plane_count(),
                flags: 0,
                fd_count: header.fd_count,
                modifier: snapshot.modifier(),
                buffer_id: snapshot.buffer_id(),
                buffer_generation: snapshot.buffer_generation(),
                acquire_sync_value: snapshot.acquire_sync_value(),
                plane_fd_index: snapshot.plane_fd_index(),
                offset_bytes: snapshot.offset_bytes(),
                stride_bytes: snapshot.stride_bytes(),
                acquire_sync_fd_index: snapshot.acquire_sync_fd_index(),
                reserved: 0,
                damage_count: damage_count as u32,
                color_model: snapshot.color_model(),
                color_range: snapshot.color_range(),
                sync_mode: snapshot.sync_mode(),
                token: event.token,
                render_device_id: snapshot.render_device_id(),
                device_generation: snapshot.device_generation(),
                present_id: event.present_id,
                present_serial: event.present_serial,
                reserved2: 0,
                damage: damage_ptr,
            });
        }
    }
    // SAFETY: `required <= capacity` held, so every byte written lies inside
    // the caller's record; the input prefix is preserved.
    unsafe {
        std::ptr::write_bytes(event.cast::<u8>(), 0, required);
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
            V2Event::DisplayConfigRequest(request) => {
                payload.cast::<XsvDisplayConfigRequestV2>().write_unaligned(
                    XsvDisplayConfigRequestV2 {
                        size: DISPLAY_CONFIG_REQUEST_V2_BYTES as u32,
                        abi_version: ABI_VERSION_V2,
                        request_kind: request.request_kind,
                        output_count,
                        request_id: request.request_id,
                        expected_topology_generation: request.expected_topology_generation,
                        deadline_monotonic_ns: request.deadline_monotonic_ns,
                        outputs: outputs_ptr,
                        root_width: request.root_width,
                        root_height: request.root_height,
                        root_width_mm: request.root_width_mm,
                        root_height_mm: request.root_height_mm,
                    },
                );
            }
            V2Event::TopologyChanged(event) => {
                payload
                    .cast::<XsvTopologyV2>()
                    .write_unaligned(XsvTopologyV2 {
                        size: TOPOLOGY_V2_BYTES as u32,
                        abi_version: ABI_VERSION_V2,
                        output_count,
                        reserved: 0,
                        topology_generation: event.topology_generation,
                        root_width: event.root_width,
                        root_height: event.root_height,
                        root_width_mm: event.root_width_mm,
                        root_height_mm: event.root_height_mm,
                        outputs: outputs_ptr,
                    });
            }
            V2Event::SurfaceHide { .. } | V2Event::SurfaceDestroy { .. } => {}
            V2Event::Frame(_) => {
                payload
                    .cast::<XsvFrameDescriptorV2>()
                    .write_unaligned(frame_descriptor.expect("frame descriptor"));
            }
            V2Event::Buffer(_) => {
                payload
                    .cast::<XsvBufferDescriptorV2>()
                    .write_unaligned(buffer_descriptor.expect("buffer descriptor"));
            }
        }
    }
    if let Some(origin) = origin {
        let source = queued.event.origin();
        let origin = origin.cast::<u8>();
        // SAFETY: the origin prefix was validated writable; only the three
        // defined fields are written and the caller's prefix is preserved.
        unsafe {
            origin
                .add(8)
                .cast::<u64>()
                .write_unaligned(source.window_generation);
            origin
                .add(16)
                .cast::<u64>()
                .write_unaligned(source.window_owner_ref);
            origin
                .add(24)
                .cast::<u64>()
                .write_unaligned(source.request_client_ref);
        }
    }
    if let Some(fds) = buffer_fds.take() {
        // Ownership of the duplicated descriptors moves to the caller; the
        // raw numbers are now embedded in the event header.
        for fd in fds {
            let _ = fd.into_raw_fd();
        }
    }
    V2_OK
}

/// Dequeue one v2 event together with its connection attribution record.
/// Both output records are validated before the queue head is inspected, and
/// neither is written on failure (C-V2-EVENT-ORIGIN).
#[no_mangle]
pub extern "C" fn xsv_next_event_origin_v2(
    instance: *mut XsvInstance,
    event: *mut XsvEventV2,
    origin: *mut XsvEventOriginV2,
) -> u32 {
    if instance.is_null() || event.is_null() || origin.is_null() {
        return V2_INVALID;
    }
    if !(event as usize).is_multiple_of(std::mem::align_of::<XsvEventV2>()) {
        return V2_INVALID;
    }
    // SAFETY: the event record prefix is readable per the caller contract.
    let event_capacity = read_u32(event.cast::<u8>(), 0) as usize;
    if event_capacity < EVENT_V2_PAYLOAD_OFFSET || read_u32(event.cast::<u8>(), 4) != ABI_VERSION_V2
    {
        return V2_INVALID;
    }
    if !(origin as usize).is_multiple_of(std::mem::align_of::<XsvEventOriginV2>()) {
        return V2_INVALID;
    }
    // SAFETY: the origin record prefix is readable per the caller contract.
    let origin_capacity = read_u32(origin.cast::<u8>(), 0) as usize;
    if origin_capacity < EVENT_ORIGIN_V2_BYTES || read_u32(origin.cast::<u8>(), 4) != ABI_VERSION_V2
    {
        return V2_INVALID;
    }
    let Some(event_end) = (event as usize).checked_add(event_capacity) else {
        return V2_INVALID;
    };
    let Some(origin_end) = (origin as usize).checked_add(origin_capacity) else {
        return V2_INVALID;
    };
    if (event as usize) < origin_end && (origin as usize) < event_end {
        return V2_INVALID;
    }
    if !usable_by_caller(instance) {
        return V2_INVALID;
    }
    deliver_next_event(instance, event, event_capacity, Some(origin))
}

/// Return one delivered ABI major 2 lease.  `FRAME` accepts only `-1`, since a
/// software snapshot holds no device work; a known token with any other
/// descriptor returns `XSV_V2_INVALID` and keeps the lease and the caller's fd.
#[no_mangle]
pub extern "C" fn xsv_buffer_done_v2(
    instance: *mut XsvInstance,
    token: u64,
    outcome: u32,
    release_sync_fd: i32,
) -> u32 {
    if instance.is_null() {
        return V2_INVALID;
    }
    if outcome != BUFFER_PRESENTED && outcome != BUFFER_DROPPED {
        return V2_INVALID;
    }
    if !usable_by_caller(instance) {
        return V2_INVALID;
    }
    // SAFETY: the caller owns the instance, so the exclusive borrow is sound.
    let inst = unsafe { &mut *instance };
    inst.server.finish_lease_v2(token, release_sync_fd)
}

/// Request one on-demand full-damage CPU `FRAME` for a delivered `BUFFER`
/// snapshot (C-X03-FALLBACK).  The original `BUFFER` token stays unsettled.
#[no_mangle]
pub extern "C" fn xsv_buffer_fallback_v2(
    instance: *mut XsvInstance,
    token: u64,
    frame_sequence_out: *mut u64,
) -> u32 {
    if instance.is_null() || frame_sequence_out.is_null() {
        return V2_INVALID;
    }
    if !usable_by_caller(instance) {
        return V2_INVALID;
    }
    // SAFETY: the caller owns the instance, so the exclusive borrow is sound.
    let inst = unsafe { &mut *instance };
    let mut sequence = 0u64;
    let code = inst.server.buffer_fallback_v2(token, &mut sequence);
    if code == V2_OK {
        // SAFETY: `frame_sequence_out` is writable per the caller contract.
        unsafe { *frame_sequence_out = sequence };
    }
    code
}

/// Commit the host decision for one pending window request.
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
    if !usable_by_caller(instance) {
        return V2_INVALID;
    }
    // SAFETY: the caller owns the instance, so the exclusive borrow is sound.
    let inst = unsafe { &mut *instance };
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

fn read_u64(ptr: *const u8, offset: usize) -> u64 {
    // SAFETY: the caller promised a readable record at least `offset + 8`
    // bytes long.
    unsafe { ptr.add(offset).cast::<u64>().read_unaligned() }
}

fn read_i32(ptr: *const u8, offset: usize) -> i32 {
    read_u32(ptr, offset) as i32
}

/// Convert one committed output into its ABI record (C-X06-OUTPUT).
fn output_to_v2(output: &Output) -> XsvOutputV2 {
    XsvOutputV2 {
        size: OUTPUT_V2_BYTES as u32,
        abi_version: ABI_VERSION_V2,
        output_id: output.output_id,
        flags: output.flags,
        generation: output.generation,
        x: output.x,
        y: output.y,
        width: output.width,
        height: output.height,
        pixel_width: output.pixel_width,
        pixel_height: output.pixel_height,
        refresh_millihz: output.refresh_millihz,
        scale_num: output.scale_num,
        scale_den: output.scale_den,
        rotation: output.rotation,
        reserved: 0,
    }
}

/// Read `count` ABI output records starting at `ptr`, validating each record
/// prefix and reserved field (C-X06-OUTPUT).
unsafe fn read_output_array(ptr: *const XsvOutputV2, count: usize) -> Result<Vec<Output>, ()> {
    let mut outputs = Vec::with_capacity(count);
    for index in 0..count {
        let entry = ptr.add(index).cast::<u8>();
        if read_u32(entry, 0) < OUTPUT_V2_BYTES as u32 || read_u32(entry, 4) != ABI_VERSION_V2 {
            return Err(());
        }
        if read_u32(entry, 64) != 0 {
            return Err(());
        }
        outputs.push(Output {
            output_id: read_u32(entry, 8),
            flags: read_u32(entry, 12),
            generation: read_u64(entry, 16),
            x: read_i32(entry, 24),
            y: read_i32(entry, 28),
            width: read_u32(entry, 32),
            height: read_u32(entry, 36),
            pixel_width: read_u32(entry, 40),
            pixel_height: read_u32(entry, 44),
            refresh_millihz: read_u32(entry, 48),
            scale_num: read_u32(entry, 52),
            scale_den: read_u32(entry, 56),
            rotation: read_u32(entry, 60),
        });
    }
    Ok(outputs)
}

/// Host-initiated full topology submission (C-X06-ABI).
#[no_mangle]
pub extern "C" fn xsv_submit_topology_v2(
    instance: *mut XsvInstance,
    expected_topology_generation: u64,
    topology: *const XsvTopologyV2,
) -> u32 {
    if instance.is_null() {
        return V2_INVALID;
    }
    // Version, profile and owner thread are checked before any layout read.
    if !usable_by_caller(instance) {
        return V2_INVALID;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &mut *instance };
    if !inst.server.logical_display_enabled() || !inst.server.is_running() {
        return V2_INVALID;
    }
    if topology.is_null() {
        return V2_INVALID;
    }
    let raw = topology.cast::<u8>();
    if read_u32(raw, 0) < TOPOLOGY_V2_BYTES as u32 || read_u32(raw, 4) != ABI_VERSION_V2 {
        return V2_INVALID;
    }
    if read_u32(raw, 12) != 0 {
        return V2_INVALID;
    }
    let output_count = read_u32(raw, 8) as usize;
    if output_count > OUTPUT_LIMIT || expected_topology_generation == 0 {
        return V2_INVALID;
    }
    let outputs_ptr = unsafe { raw.add(40).cast::<*const XsvOutputV2>().read_unaligned() };
    if (output_count == 0) != outputs_ptr.is_null() {
        return V2_INVALID;
    }
    if inst
        .server
        .submit_topology_expected(expected_topology_generation)
        != V2_OK
    {
        return V2_STALE;
    }
    let outputs = if output_count == 0 {
        Vec::new()
    } else {
        // SAFETY: the caller supplies `output_count` records at the pointer.
        match unsafe { read_output_array(outputs_ptr, output_count) } {
            Ok(outputs) => outputs,
            Err(()) => return V2_INVALID,
        }
    };
    let new_generation = read_u64(raw, 16);
    let root = [
        read_u32(raw, 24),
        read_u32(raw, 28),
        read_u32(raw, 32),
        read_u32(raw, 36),
    ];
    inst.server
        .submit_topology_v2(new_generation, root, outputs)
}

/// Host decision for one pending RandR configuration request (C-X06-WRITE).
#[no_mangle]
pub extern "C" fn xsv_resolve_display_config_v2(
    instance: *mut XsvInstance,
    result: *const XsvDisplayConfigV2,
) -> u32 {
    if instance.is_null() || result.is_null() {
        return V2_INVALID;
    }
    if !usable_by_caller(instance) {
        return V2_INVALID;
    }
    // SAFETY: the caller owns the instance on this thread.
    let inst = unsafe { &mut *instance };
    if !inst.server.logical_display_enabled() || !inst.server.is_running() {
        return V2_INVALID;
    }
    let raw = result.cast::<u8>();
    if read_u32(raw, 0) < DISPLAY_CONFIG_V2_BYTES as u32 || read_u32(raw, 4) != ABI_VERSION_V2 {
        return V2_INVALID;
    }
    let decision = read_u32(raw, 8);
    if decision > 1 {
        return V2_INVALID;
    }
    let output_count = read_u32(raw, 12) as usize;
    if output_count > OUTPUT_LIMIT {
        return V2_INVALID;
    }
    let request_id = read_u64(raw, 16);
    let expected = read_u64(raw, 24);
    let new_generation = read_u64(raw, 32);
    if request_id == 0 || expected == 0 {
        return V2_INVALID;
    }
    let outputs_ptr = unsafe { raw.add(40).cast::<*const XsvOutputV2>().read_unaligned() };
    if (output_count == 0) != outputs_ptr.is_null() {
        return V2_INVALID;
    }
    let stage = inst.server.display_resolve_classify(request_id, expected);
    if stage != V2_OK {
        return stage;
    }
    if decision == 0 {
        if new_generation != 0 || output_count != 0 {
            return V2_INVALID;
        }
        return inst
            .server
            .resolve_display_config_v2(0, request_id, expected, 0, Vec::new());
    }
    let outputs = if output_count == 0 {
        Vec::new()
    } else {
        // SAFETY: the caller supplies `output_count` records at the pointer.
        match unsafe { read_output_array(outputs_ptr, output_count) } {
            Ok(outputs) => outputs,
            Err(()) => return V2_INVALID,
        }
    };
    inst.server
        .resolve_display_config_v2(1, request_id, expected, new_generation, outputs)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod v2_tests;
