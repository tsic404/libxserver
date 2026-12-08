//! C ABI for embedding libxserver (C-26, C-27).
//!
//! Ten exported functions drive one owner thread.  Records carry the caller's
//! byte capacity and the version reported by `xsv_abi_version`; only the
//! selected event's fields are written on success.  Invalid pointers are a
//! caller contract violation (C-24): nothing here unwinds across the boundary.

use std::os::unix::io::{FromRawFd, IntoRawFd, RawFd};
use std::os::unix::net::UnixStream;

use xserver_core::host::{HostEvent, Limits, Status, FRAME_FORMAT_BGRX8888, MAX_DAMAGE_RECTS};
use xserver_core::{Server, ServerConfig};

pub const ABI_VERSION: u32 = 1;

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
struct SockAddrUnix {
    family: u16,
    path: [u8; 108],
}

extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn getsockname(fd: i32, addr: *mut SockAddrUnix, len: *mut u32) -> i32;
    fn getpeername(fd: i32, addr: *mut SockAddrUnix, len: *mut u32) -> i32;
}

const F_GETFD: i32 = 1;
const F_SETFD: i32 = 2;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const FD_CLOEXEC: i32 = 1;
const O_NONBLOCK: i32 = 0o4000;

/// Opaque instance pointer; the header declares it incomplete.
pub struct XsvInstance {
    server: Server,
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
    let instance = Box::new(XsvInstance { server });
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

#[cfg(test)]
mod tests {
    use super::*;
    use xserver_core::profile::{ENABLED_XC_MISC, ENABLED_XKB};

    const COOKIE: &[u8] = b"abi-cookie";

    fn config(version: u32, size: u32) -> XsvConfig {
        XsvConfig {
            v1: XsvConfigV1 {
                size,
                abi_version: version,
                root_width: 640,
                root_height: 480,
                max_clients: 4,
                max_request_units: MIN_REQUEST_UNITS,
                max_pixmap_bytes: 640 * 480 * 4,
                max_surfaces: 4,
                frame_credit: 1,
                max_leases: 4,
                max_queued_input: 4,
                max_output_bytes: 4096,
                cookie: COOKIE.as_ptr(),
                cookie_len: COOKIE.len() as u32,
                reserved: 0,
            },
            enabled_extensions: 0,
        }
    }

    fn create(config: &XsvConfig) -> Result<*mut XsvInstance, u32> {
        let mut out = std::ptr::null_mut();
        let code = xsv_create(config, &mut out);
        if code == status(Status::Ok) {
            Ok(out)
        } else {
            assert!(out.is_null(), "a rejected create returned an instance");
            Err(code)
        }
    }

    fn teardown(instance: *mut XsvInstance) {
        assert_eq!(xsv_stop(instance), status(Status::Ok));
        assert_eq!(xsv_destroy(instance), status(Status::Ok));
    }

    #[test]
    fn version_1_record__ignores_trailing_bytes_and_creates_core_only() {
        // Version 1 callers stop at the v0 record; the appended field is not
        // read even when the storage carries it (C-32).
        let mut cfg = config(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
        cfg.enabled_extensions = u32::MAX;
        let instance = create(&cfg).expect("version 1 record");
        // SAFETY: `create` returned a live instance for this owner thread.
        assert!(unsafe { (*instance).server.registry().extensions().is_empty() });
        assert_eq!(xsv_abi_version(), ABI_VERSION);
        teardown(instance);
    }

    #[test]
    fn version_2_zero_selection__creates_core_only_instance() {
        let cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
        let instance = create(&cfg).expect("selection 0");
        // SAFETY: `create` returned a live instance for this owner thread.
        assert!(unsafe { (*instance).server.registry().extensions().is_empty() });
        teardown(instance);
    }

    #[test]
    fn version_2_xc_misc_selection__creates_instance_with_xc_misc() {
        let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
        cfg.enabled_extensions = ENABLED_XC_MISC;
        let instance = create(&cfg).expect("XC-MISC selection");
        // SAFETY: `create` returned a live instance for this owner thread.
        let registry = unsafe { &(*instance).server.registry() };
        let extensions = registry.extensions();
        assert_eq!(extensions.len(), 1);
        assert_eq!(extensions[0].descriptor.name, "XC-MISC");
        assert_eq!(extensions[0].descriptor.major_version, 1);
        assert_eq!(extensions[0].descriptor.minor_version, 1);
        teardown(instance);
    }

    #[test]
    fn version_2_xkb_selection__creates_instance_with_xkeyboard() {
        let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
        cfg.enabled_extensions = ENABLED_XKB;
        let instance = create(&cfg).expect("XKEYBOARD selection");
        // SAFETY: `create` returned a live instance for this owner thread.
        let registry = unsafe { &(*instance).server.registry() };
        let extensions = registry.extensions();
        assert_eq!(extensions.len(), 1);
        assert_eq!(extensions[0].descriptor.name, "XKEYBOARD");
        assert_eq!(extensions[0].descriptor.major_version, 1);
        assert_eq!(extensions[0].descriptor.minor_version, 0);
        assert_eq!(extensions[0].descriptor.request_minors.len(), 12);
        teardown(instance);
    }

    #[test]
    fn version_2_randr_selection__creates_instance_with_randr() {
        let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
        cfg.enabled_extensions = xserver_core::ENABLED_RANDR;
        let instance = create(&cfg).expect("RANDR selection");
        // SAFETY: `create` returned a live instance for this owner thread.
        let registry = unsafe { &(*instance).server.registry() };
        let extensions = registry.extensions();
        assert_eq!(extensions.len(), 1);
        assert_eq!(extensions[0].descriptor.name, "RANDR");
        assert_eq!(extensions[0].descriptor.major_version, 1);
        assert_eq!(extensions[0].descriptor.minor_version, 6);
        assert_eq!(extensions[0].descriptor.request_minors.len(), 17);
        teardown(instance);
    }

    #[test]
    fn version_2_xi2_selection__creates_instance_with_the_shared_envelope() {
        // The `xi2` bit selects XInputExtension plus the shared Generic Event
        // Extension and depends on no other bit (C-174).
        let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
        cfg.enabled_extensions = xserver_core::ENABLED_XI2;
        let instance = create(&cfg).expect("xi2 selection");
        // SAFETY: `create` returned a live instance for this owner thread.
        let registry = unsafe { &(*instance).server.registry() };
        let names: Vec<&str> = registry
            .extensions()
            .iter()
            .map(|extension| extension.descriptor.name.as_str())
            .collect();
        assert_eq!(names, ["Generic Event Extension", "XInputExtension"]);
        let xinput = registry
            .find_name(b"XInputExtension")
            .expect("XInputExtension registered");
        assert_eq!(xinput.descriptor.major_version, 2);
        assert_eq!(xinput.descriptor.minor_version, 0);
        assert_eq!(xinput.descriptor.error_range, 5);
        assert_eq!(xinput.event_base, None);
        teardown(instance);

        // Both producers on one selection still register the envelope once.
        cfg.enabled_extensions = xserver_core::ENABLED_XI2
            | xserver_core::ENABLED_PRESENT
            | xserver_core::ENABLED_XFIXES_DAMAGE;
        let instance = create(&cfg).expect("xi2 with present");
        // SAFETY: `create` returned a live instance for this owner thread.
        let registry = unsafe { &(*instance).server.registry() };
        let names: Vec<&str> = registry
            .extensions()
            .iter()
            .map(|extension| extension.descriptor.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "DAMAGE",
                "Generic Event Extension",
                "Present",
                "XFIXES",
                "XInputExtension"
            ]
        );
        teardown(instance);
    }

    #[test]
    fn version_2_unknown_bits__return_invalid_without_instance() {
        let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
        cfg.enabled_extensions = 1 << 31;
        assert!(matches!(
            create(&cfg),
            Err(code) if code == status(Status::Invalid)
        ));
    }

    #[test]
    fn present_selection__needs_the_xfixes_pair_and_registers_the_envelope() {
        // The Present bit alone does not select its XFIXES dependency (C-100).
        let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
        cfg.enabled_extensions = xserver_core::ENABLED_PRESENT;
        assert!(matches!(
            create(&cfg),
            Err(code) if code == status(Status::Invalid)
        ));
        cfg.enabled_extensions =
            xserver_core::ENABLED_PRESENT | xserver_core::ENABLED_XFIXES_DAMAGE;
        let instance = create(&cfg).expect("present selection");
        // SAFETY: `create` returned a live instance for this owner thread.
        let registry = unsafe { &(*instance).server.registry() };
        let names: Vec<&str> = registry
            .extensions()
            .iter()
            .map(|extension| extension.descriptor.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["DAMAGE", "Generic Event Extension", "Present", "XFIXES"]
        );
        teardown(instance);
    }

    #[test]
    fn version_2_truncated_record__returns_invalid_without_instance() {
        // The version 2 record requires the appended field (C-32).
        let cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V1_BYTES as u32);
        assert!(matches!(
            create(&cfg),
            Err(code) if code == status(Status::Invalid)
        ));
    }

    #[test]
    fn public_config_record__matches_header_offsets() {
        assert_eq!(std::mem::size_of::<XsvConfigV1>(), CONFIG_V1_BYTES);
        // `enabled_extensions` follows the v1 prefix, and the C record pads to
        // its pointer alignment.
        assert_eq!(std::mem::size_of::<XsvConfig>(), CONFIG_V2_BYTES + 4);
    }
}
