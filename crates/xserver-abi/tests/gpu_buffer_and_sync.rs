//! Unit and contract tests for GPU buffers, DRI3 1.2/1.4, Present
//! 1.2/1.4, SYNC 3.1 parked waits, budget accounting and on-demand CPU
//! fallback (C-X03-ADMIT through C-X03-EVIDENCE).

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use xserver::{
    set_test_monotonic_clock_ns, set_test_syncobj_point, test_active_readbacks,
    test_allocation_attempts, test_allocation_trace, test_allocations, test_base_reader_fences,
    test_gpu_bound_report, test_gpu_metrics, test_gpu_ops, test_pending_readbacks,
    test_pending_software_refunds, test_poll_armed, test_poll_fence_fds, test_poll_timer_delay_ns,
    test_queued_v2_buffer_identity, test_readback_holds, test_readback_submissions,
    test_scratch_usage, test_snapshot_bound_bytes, test_software_budget,
    test_source_readbacks_queued, test_syncobj_point, xsv_adopt_application_ref_v2,
    xsv_adopt_client_v2, xsv_buffer_done_v2, xsv_buffer_fallback_v2, xsv_create_gpu_v2,
    xsv_create_input_pairing_v2, xsv_create_v2, xsv_destroy, xsv_dispatch,
    xsv_next_event_origin_v2, xsv_next_event_v2, xsv_resolve_window_v2, xsv_stop,
    xsv_submit_topology_v2, XsvBufferDescriptorV2, XsvClientRefV2, XsvCreateConfigV2,
    XsvDamageRectV2, XsvEventOriginV2, XsvEventV2, XsvFormatV2, XsvGpuConfigV2, XsvInstance,
    XsvSurfaceUpsertV2, XsvTopologyV2, XsvWindowResultV2,
};
use xserver_core::gpu::{
    clear_test_hooks, release_test_snapshot_acquires, release_test_snapshot_readbacks,
    set_test_allocation_bound_profile, set_test_base_reader_dup_fail, set_test_block_pbo_readback,
    set_test_block_snapshot_acquire, set_test_block_snapshot_readback,
    set_test_block_source_readback, set_test_fail_base_import, set_test_fail_gpu_imports,
    set_test_fence_export_fail, set_test_gpu_mock, set_test_hold_blocked_worker,
    set_test_no_compose_shadow, set_test_partial_compose_fail, set_test_readback_limit,
    set_test_readback_sync_fail, set_test_release_fence, set_test_release_fence_unknown,
    set_test_reservation_extra_hold, set_test_snapshot_padding, set_test_snapshot_scratch,
    set_test_source_outcome, set_test_source_pbo_fence_export_fail, set_test_sync_file_query_fail,
    set_test_syncobj_errors, set_test_syncobj_fd, set_test_syncobj_foreign,
    set_test_timeline_unavailable, set_test_unproven_readback_proof, settle_test_release_fence,
    test_syncobj_signal_calls, GpuOp, SourceOutcome, TestAllocationBoundProfile, COLOR_MODEL_RGB,
    COLOR_RANGE_FULL, FORMAT_ARGB8888, FORMAT_XRGB8888, MODIFIER_INVALID, MODIFIER_LINEAR,
    SYNC_MODE_IMPLICIT, SYNC_MODE_SYNC_FILE, SYNC_MODE_TIMELINE,
};
use xserver_core::wm::{
    EVENT_TAG_SURFACE_DESTROY, EVENT_TAG_SURFACE_HIDE, EVENT_TAG_SURFACE_UPSERT, V2_AGAIN,
    V2_INVALID, V2_LIMIT, V2_NOT_FOUND, V2_OK, V2_STALE,
};
use xserver_core::{
    PROFILE_CORE_MODERN, PROFILE_DRI3_DMABUF, PROFILE_PRESENT_SOFTWARE, PROFILE_PRESENT_TIMELINE,
    PROFILE_RANDR_LOGICAL, PROFILE_RENDER_ARGB, PROFILE_XWM_ICCCM_EWMH,
};
use xserver_wire::present::{decode_event as decode_present_event, PresentEvent};
use xserver_wire::ByteOrder;

const COOKIE: &[u8] = b"x03-cookie";
const ROLE_APPLICATION: u32 = 1;
const EVENT_V2_WINDOW_REQUEST: u32 = 1;
const EVENT_V2_BUFFER: u32 = 8;
const EVENT_V2_FRAME: u32 = 9;
const BUFFER_PRESENTED: u32 = 1;
const BUFFER_DROPPED: u32 = 2;
const EVENT_H: usize = 112;
const BUFFER_B: usize = std::mem::size_of::<XsvBufferDescriptorV2>();
const DAMAGE_R: usize = std::mem::size_of::<XsvDamageRectV2>();
const CONFIG_V2_BYTES: u32 = 112;
const FORMAT_V2_BYTES: u32 = std::mem::size_of::<XsvFormatV2>() as u32;
const GPU_CONFIG_V2_BYTES: u32 = std::mem::size_of::<XsvGpuConfigV2>() as u32;
const ROOT_WINDOW: u32 = xserver_core::setup::ROOT_WINDOW;
const EXPLICIT_SNAPSHOT_MODIFIER: u64 = 7;
const EXPLICIT_SNAPSHOT_LAYOUTS: [(u32, u64, u32); 1] =
    [(FORMAT_XRGB8888, EXPLICIT_SNAPSHOT_MODIFIER, 1)];

const F_GETFD: i32 = 1;
const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;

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
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
    fn pipe(fds: *mut i32) -> i32;
    fn sendmsg(fd: i32, msg: *const MsgHdr, flags: i32) -> isize;
    fn recvmsg(fd: i32, msg: *mut MsgHdr, flags: i32) -> isize;
    fn memfd_create(name: *const i8, flags: u32) -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 1;
const SYNC_IOC_FILE_INFO: u64 = 0xC038_3E04;

#[repr(C)]
struct SyncFileInfo {
    name: [u8; 32],
    status: i32,
    flags: u32,
    num_fences: u32,
    pad: u32,
    sync_fence_info: u64,
}

fn create_real_syncobj_fd(render_fd: i32) -> File {
    #[repr(C)]
    struct DrmSyncobjCreate {
        handle: u32,
        flags: u32,
    }
    #[repr(C)]
    struct DrmSyncobjHandle {
        handle: u32,
        flags: u32,
        fd: i32,
        pad: u32,
        point: u64,
    }
    #[repr(C)]
    struct DrmSyncobjDestroy {
        handle: u32,
        pad: u32,
    }
    const DRM_IOCTL_SYNCOBJ_CREATE: u64 = 0xC008_64BF;
    const DRM_IOCTL_SYNCOBJ_DESTROY: u64 = 0xC008_64C0;
    const DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD: u64 = 0xC018_64C1;
    let mut create = DrmSyncobjCreate {
        handle: 0,
        flags: 0,
    };
    assert_eq!(
        unsafe { ioctl(render_fd, DRM_IOCTL_SYNCOBJ_CREATE, &mut create) },
        0,
        "DRM_IOCTL_SYNCOBJ_CREATE"
    );
    let mut export = DrmSyncobjHandle {
        handle: create.handle,
        flags: 0,
        fd: -1,
        pad: 0,
        point: 0,
    };
    let rc = unsafe { ioctl(render_fd, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &mut export) };
    let mut destroy = DrmSyncobjDestroy {
        handle: create.handle,
        pad: 0,
    };
    unsafe {
        ioctl(render_fd, DRM_IOCTL_SYNCOBJ_DESTROY, &mut destroy);
    }
    assert_eq!(rc, 0, "DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD");
    assert!(export.fd >= 0);
    unsafe { File::from_raw_fd(export.fd) }
}

const F_DUPFD_CLOEXEC: i32 = 1030;

/// Reset thread-local GPU test hooks even if an assertion unwinds.
struct HookGuard;

impl Drop for HookGuard {
    fn drop(&mut self) {
        clear_test_hooks();
    }
}

fn open_mock_render_node() -> (File, u64, HookGuard) {
    clear_test_hooks();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")
        .expect("open /dev/null");
    let rdev = file.metadata().expect("stat /dev/null").rdev();
    set_test_gpu_mock(Some(rdev));
    (file, rdev, HookGuard)
}

fn open_real_render_nodes() -> Vec<(File, u64, String, String)> {
    clear_test_hooks();
    let mut nodes = Vec::new();
    for path in ["/dev/dri/renderD128", "/dev/dri/renderD129"] {
        if let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
        {
            let rdev = file.metadata().expect("stat render node").rdev();
            let node = path.rsplit('/').next().unwrap_or(path);
            let driver = std::fs::read_link(format!("/sys/class/drm/{node}/device/driver"))
                .ok()
                .and_then(|link| {
                    link.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "unknown".into());
            let pci_id = std::fs::read_to_string(format!("/sys/class/drm/{node}/device/uevent"))
                .ok()
                .and_then(|text| {
                    text.lines()
                        .find_map(|line| line.strip_prefix("PCI_ID=").map(str::to_owned))
                })
                .unwrap_or_else(|| "unknown".into());
            let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .map(|s| s.trim().to_owned())
                .unwrap_or_else(|_| "unknown".into());
            let major = (rdev >> 8) & 0xff;
            let minor = rdev & 0xff;
            eprintln!(
                "[REAL_DEVICE] node={path} rdev={major:x}:{minor:x} driver={driver} pci={pci_id} kernel={kernel}"
            );
            nodes.push((file, rdev, driver, path.to_owned()));
        }
    }
    if nodes.is_empty() {
        eprintln!("[SKIP_NO_RENDER_NODE] no readable/writable /dev/dri/renderD128..129");
    }
    nodes
}

fn open_real_render_node() -> Option<(File, u64)> {
    open_real_render_nodes()
        .into_iter()
        .next()
        .map(|(file, rdev, _, _)| (file, rdev))
}

fn open_fds_with_target(target: &str) -> usize {
    let wanted = std::path::Path::new(target);
    std::fs::read_dir("/proc/self/fd")
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| {
                    std::fs::read_link(entry.path())
                        .ok()
                        .as_deref()
                        .is_some_and(|path| path == wanted)
                })
                .count()
        })
        .unwrap_or(0)
}

fn fd_is_open(fd: i32) -> bool {
    // SAFETY: fcntl only inspects descriptor validity.
    unsafe { fcntl(fd, F_GETFD) >= 0 }
}

fn close_raw_fds(fds: &[i32]) {
    for &fd in fds {
        if fd >= 0 {
            // SAFETY: test owns each returned descriptor.
            unsafe { close(fd) };
        }
    }
}

fn make_pipe() -> (File, File) {
    let mut fds = [-1i32; 2];
    // SAFETY: two-slot C array.
    assert_eq!(unsafe { pipe(fds.as_mut_ptr()) }, 0, "pipe");
    // SAFETY: fresh descriptors from pipe.
    unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
}

fn memfd_with_len(len: usize, fill: u8) -> File {
    const MFD_CLOEXEC: u32 = 1;
    // SAFETY: static name, no borrowed pointers.
    let fd = unsafe { memfd_create(c"x03-dmabuf".as_ptr(), MFD_CLOEXEC) };
    assert!(fd >= 0, "memfd_create");
    // SAFETY: fresh owned descriptor.
    let mut file = unsafe { File::from_raw_fd(fd) };
    if len > 0 {
        let chunk = vec![fill; len.min(65_536)];
        let mut remaining = len;
        while remaining > 0 {
            let step = remaining.min(chunk.len());
            file.write_all(&chunk[..step]).expect("write memfd");
            remaining -= step;
        }
        file.seek(SeekFrom::Start(0)).expect("rewind memfd");
    }
    file
}

fn shared_x_fence(initially_triggered: bool) -> File {
    let file = memfd_with_len(4, 0);
    if initially_triggered {
        file.write_at(&1u32.to_le_bytes(), 0)
            .expect("trigger shared fence");
    }
    file
}

fn trigger_shared_fence(file: &File) {
    file.write_at(&1u32.to_le_bytes(), 0)
        .expect("trigger shared fence");
}

fn reset_shared_fence(file: &File) {
    file.write_at(&0u32.to_le_bytes(), 0)
        .expect("reset shared fence");
}

fn memfd_with_pixels(pixels: &[u32]) -> File {
    let mut bytes = Vec::with_capacity(pixels.len() * 4);
    for pixel in pixels {
        bytes.extend_from_slice(&pixel.to_le_bytes());
    }
    const MFD_CLOEXEC: u32 = 1;
    let fd = unsafe { memfd_create(c"x03-pixels".as_ptr(), MFD_CLOEXEC) };
    assert!(fd >= 0, "memfd_create");
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(&bytes).expect("write pixels");
    file.seek(SeekFrom::Start(0)).expect("rewind");
    file
}

/// Linear source whose row stride exceeds `width * 4`, so the readback keeps
/// the raw `stride * height` buffer and its packed copy alive together.
fn memfd_with_padded_pixels(width: usize, height: usize, stride: usize, color: u32) -> File {
    const MFD_CLOEXEC: u32 = 1;
    let fd = unsafe { memfd_create(c"x03-padded".as_ptr(), MFD_CLOEXEC) };
    assert!(fd >= 0, "memfd_create");
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.set_len((stride * height) as u64).expect("set_len");
    let mut row = Vec::with_capacity(width * 4);
    for _ in 0..width {
        row.extend_from_slice(&color.to_le_bytes());
    }
    for y in 0..height {
        file.write_at(&row, (y * stride) as u64)
            .expect("write padded row");
    }
    file
}

fn read_fd_bytes(fd: i32, len: usize) -> Vec<u8> {
    let mut file = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    file.seek(SeekFrom::Start(0)).expect("seek");
    let mut out = vec![0u8; len];
    file.read_exact(&mut out).expect("read");
    out
}

fn fd_length(fd: i32) -> u64 {
    let mut file = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    let position = file.stream_position().ok();
    let length = file.seek(SeekFrom::End(0)).expect("seek fd length");
    if let Some(position) = position {
        let _ = file.seek(SeekFrom::Start(position));
    }
    length
}

fn dup_fd(fd: i32) -> i32 {
    // SAFETY: fcntl duplicates a live descriptor with CLOEXEC.
    let dup = unsafe { fcntl(fd, F_DUPFD_CLOEXEC, 0) };
    assert!(dup >= 0, "dup fd");
    dup
}

fn shared_fence_word(file: &File) -> u32 {
    let bytes = read_fd_bytes(file.as_raw_fd(), 4);
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn pump_until(instance: *mut XsvInstance, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if ready() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_packet(instance: *mut XsvInstance, client: &mut Client) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if let Some(packet) = client.try_read_packet(10) {
            return packet;
        }
        assert!(Instant::now() < deadline, "timed out waiting for packet");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn format_entry(fourcc: u32, plane_count: u32, modifier: u64, sync_modes: u32) -> XsvFormatV2 {
    XsvFormatV2 {
        size: FORMAT_V2_BYTES,
        abi_version: 2,
        fourcc,
        plane_count,
        modifier,
        color_model: COLOR_MODEL_RGB,
        color_range: COLOR_RANGE_FULL,
        sync_modes,
        reserved: 0,
    }
}

fn full_bound_profile(extra_layouts: &'static [(u32, u64, u32)]) -> TestAllocationBoundProfile {
    TestAllocationBoundProfile {
        guaranteed: true,
        max_width: u16::MAX as u32,
        max_height: u16::MAX as u32,
        target: true,
        scratch: true,
        auxiliary: true,
        extra_layouts,
    }
}

fn base_config(cookie: &[u8]) -> XsvCreateConfigV2 {
    XsvCreateConfigV2 {
        size: CONFIG_V2_BYTES,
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
        max_buffer_bytes: 16 * 1024 * 1024,
        cookie: cookie.as_ptr(),
        formats: std::ptr::null(),
        xresource_name_len: 0,
        xresource_name: std::ptr::null(),
    }
}

fn gpu_config(fd: i32, generation: u64) -> XsvGpuConfigV2 {
    XsvGpuConfigV2 {
        size: GPU_CONFIG_V2_BYTES,
        abi_version: 2,
        render_node_fd: fd,
        reserved: 0,
        device_generation: generation,
    }
}

fn create_gpu_instance(
    profiles: u64,
    formats: &[XsvFormatV2],
    render_fd: i32,
    generation: u64,
    max_buffer_bytes: u64,
    max_pending_events: u32,
) -> *mut XsvInstance {
    let (code, out) = try_create_gpu_instance(
        profiles,
        formats,
        render_fd,
        generation,
        max_buffer_bytes,
        max_pending_events,
    );
    assert_eq!(code, V2_OK, "xsv_create_gpu_v2 failed with {code}");
    assert!(!out.is_null());
    out
}

fn try_create_gpu_instance(
    profiles: u64,
    formats: &[XsvFormatV2],
    render_fd: i32,
    generation: u64,
    max_buffer_bytes: u64,
    max_pending_events: u32,
) -> (u32, *mut XsvInstance) {
    let mut config = base_config(COOKIE);
    config.enabled_profiles = profiles;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_buffer_bytes = max_buffer_bytes;
    config.max_pending_events = max_pending_events;
    let gpu = gpu_config(render_fd, generation);
    let mut out = std::ptr::null_mut();
    let code = xsv_create_gpu_v2(&config, &gpu, &mut out);
    (code, out)
}

#[allow(clippy::too_many_arguments)]
fn create_gpu_instance_with_limits(
    profiles: u64,
    formats: &[XsvFormatV2],
    render_fd: i32,
    generation: u64,
    root_width: u32,
    root_height: u32,
    max_bytes: u32,
    max_buffer_bytes: u64,
    max_pending_events: u32,
) -> *mut XsvInstance {
    let mut config = base_config(COOKIE);
    config.root_width = root_width;
    config.root_height = root_height;
    config.max_bytes = max_bytes;
    config.enabled_profiles = profiles;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_buffer_bytes = max_buffer_bytes;
    config.max_pending_events = max_pending_events;
    let gpu = gpu_config(render_fd, generation);
    let mut out = std::ptr::null_mut();
    assert_eq!(
        xsv_create_gpu_v2(&config, &gpu, &mut out),
        V2_OK,
        "create with software limits"
    );
    assert!(!out.is_null());
    out
}

fn teardown(instance: *mut XsvInstance) {
    assert_eq!(xsv_stop(instance), 0, "stop");
    assert_eq!(xsv_destroy(instance), 0, "destroy");
}

fn pump(instance: *mut XsvInstance) {
    for _ in 0..16 {
        assert_eq!(xsv_dispatch(instance, 4096), 0, "dispatch");
    }
}

/// Let the real-time Present tick advance before dispatching, so tests prove
/// a blocked condition rather than merely an unripe due tick.
fn pump_due(instance: *mut XsvInstance) {
    // Present ticks are 60 Hz; wait longer than one tick so a pending
    // operation is blocked by its condition, not by an unripe tick.
    std::thread::sleep(Duration::from_millis(20));
    pump(instance);
}

fn next_with_capacity(instance: *mut XsvInstance, capacity: usize) -> (u32, XsvEventV2) {
    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = capacity as u32;
    event.header.abi_version = 2;
    let code = xsv_next_event_v2(instance, &mut event);
    (code, event)
}

/// Call the public entry point through a raw C-layout buffer filled with a
/// sentinel, returning the record before/after and the decoded event on OK.
fn next_raw_capacity(
    instance: *mut XsvInstance,
    capacity: usize,
) -> (u32, Vec<u8>, Vec<u8>, XsvEventV2) {
    let record_bytes = std::mem::size_of::<XsvEventV2>();
    let byte_len = record_bytes.max(capacity + 32);
    let mut storage = vec![0xA5u64; byte_len.div_ceil(8)];
    let raw = storage.as_mut_ptr().cast::<u8>();
    // SAFETY: the aligned storage is large enough for the header prefix.
    unsafe {
        raw.cast::<u32>().write_unaligned(capacity as u32);
        raw.add(4).cast::<u32>().write_unaligned(2);
    }
    // SAFETY: the buffer spans `byte_len` initialised bytes.
    let before = unsafe { std::slice::from_raw_parts(raw, byte_len) }.to_vec();
    let code = xsv_next_event_v2(instance, raw.cast::<XsvEventV2>());
    // SAFETY: the buffer remains live and initialised after the call.
    let after = unsafe { std::slice::from_raw_parts(raw, byte_len) }.to_vec();
    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    if code == V2_OK {
        let copied = capacity.min(record_bytes);
        // SAFETY: the caller provided `capacity` writable bytes, so the
        // record's used prefix is valid and `event` is large enough.
        unsafe {
            std::ptr::copy_nonoverlapping(
                raw,
                (&mut event as *mut XsvEventV2).cast::<u8>(),
                copied,
            );
        }
    }
    (code, before, after, event)
}

fn drain_events_raw(instance: *mut XsvInstance) -> Vec<XsvEventV2> {
    let mut out = Vec::new();
    loop {
        let (code, event) = next_with_capacity(instance, std::mem::size_of::<XsvEventV2>());
        if code == V2_OK {
            out.push(event);
        } else {
            assert_eq!(code, V2_AGAIN, "unexpected next_event_v2 code {code}");
            break;
        }
    }
    out
}

fn settle_event(instance: *mut XsvInstance, event: &XsvEventV2) {
    match event.header.tag {
        EVENT_V2_FRAME => {
            let token = unsafe { event.payload.frame.token };
            let code = xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1);
            assert!(code == V2_OK || code == V2_STALE, "frame done {code}");
        }
        EVENT_V2_BUFFER => {
            let token = unsafe { event.payload.buffer.token };
            let count = event.header.fd_count as usize;
            close_raw_fds(&event.header.fds[..count]);
            let code = xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1);
            assert!(code == V2_OK || code == V2_STALE, "buffer done {code}");
        }
        _ => {}
    }
}

fn drain_and_settle(instance: *mut XsvInstance) -> Vec<XsvEventV2> {
    let events = drain_events_raw(instance);
    for event in &events {
        settle_event(instance, event);
    }
    events
}

/// Pump until the host event queue and asynchronous readbacks go quiet, so a
/// later `test_poll_armed` reflects only the action under test.
fn drain_until_quiet(instance: *mut XsvInstance) {
    let mut quiet = 0;
    for _ in 0..40 {
        pump(instance);
        let events = drain_events_raw(instance);
        for event in &events {
            if event.header.tag == EVENT_V2_FRAME || event.header.tag == EVENT_V2_BUFFER {
                settle_event(instance, event);
            }
        }
        if events.is_empty() {
            quiet += 1;
            if quiet >= 3 {
                return;
            }
        } else {
            quiet = 0;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_for_buffer_event(instance: *mut XsvInstance) -> (XsvEventV2, Vec<XsvDamageRectV2>) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        loop {
            let (code, event) = next_with_capacity(instance, std::mem::size_of::<XsvEventV2>());
            if code == V2_AGAIN {
                break;
            }
            assert_eq!(code, V2_OK, "next_event_v2 {code}");
            if event.header.tag == EVENT_V2_BUFFER {
                let desc = unsafe { event.payload.buffer };
                let damage = if desc.damage_count == 0 {
                    Vec::new()
                } else {
                    assert!(!desc.damage.is_null());
                    unsafe {
                        std::slice::from_raw_parts(desc.damage, desc.damage_count as usize).to_vec()
                    }
                };
                return (event, damage);
            }
            settle_event(instance, &event);
        }
        assert!(Instant::now() < deadline, "timed out waiting for BUFFER");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_frame_event(instance: *mut XsvInstance) -> (XsvEventV2, Vec<u8>, Vec<XsvDamageRectV2>) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        loop {
            let (code, event) = next_with_capacity(instance, std::mem::size_of::<XsvEventV2>());
            if code == V2_AGAIN {
                break;
            }
            assert_eq!(code, V2_OK, "next_event_v2 {code}");
            if event.header.tag == EVENT_V2_FRAME {
                let desc = unsafe { event.payload.frame };
                let pixels = unsafe {
                    std::slice::from_raw_parts(desc.pixels, desc.byte_len as usize).to_vec()
                };
                let damage = if desc.damage_count == 0 {
                    Vec::new()
                } else {
                    unsafe {
                        std::slice::from_raw_parts(desc.damage, desc.damage_count as usize).to_vec()
                    }
                };
                return (event, pixels, damage);
            }
            settle_event(instance, &event);
        }
        assert!(Instant::now() < deadline, "timed out waiting for FRAME");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn next_event_with_origin(instance: *mut XsvInstance) -> (u32, XsvEventV2, XsvEventOriginV2) {
    let mut event: XsvEventV2 = unsafe { std::mem::zeroed() };
    event.header.size = std::mem::size_of::<XsvEventV2>() as u32;
    event.header.abi_version = 2;
    let mut origin = XsvEventOriginV2 {
        size: std::mem::size_of::<XsvEventOriginV2>() as u32,
        abi_version: 2,
        window_generation: 0,
        window_owner_ref: 0,
        request_client_ref: 0,
    };
    let code = xsv_next_event_origin_v2(instance, &mut event, &mut origin);
    (code, event, origin)
}

fn drain_events_with_origin(instance: *mut XsvInstance) -> Vec<(XsvEventV2, XsvEventOriginV2)> {
    let mut events = Vec::new();
    loop {
        let (code, event, origin) = next_event_with_origin(instance);
        if code == V2_OK {
            events.push((event, origin));
        } else {
            assert_eq!(
                code, V2_AGAIN,
                "unexpected next_event_origin_v2 code {code}"
            );
            break;
        }
    }
    events
}

fn drain_and_settle_with_origin(instance: *mut XsvInstance) -> Vec<(XsvEventV2, XsvEventOriginV2)> {
    let events = drain_events_with_origin(instance);
    for (event, _) in &events {
        settle_event(instance, event);
    }
    events
}

fn wait_for_tag_with_origin(
    instance: *mut XsvInstance,
    wanted_tag: u32,
) -> (XsvEventV2, XsvEventOriginV2) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        loop {
            let (code, event, origin) = next_event_with_origin(instance);
            if code == V2_AGAIN {
                break;
            }
            assert_eq!(code, V2_OK, "next_event_origin_v2 {code}");
            if event.header.tag == wanted_tag {
                return (event, origin);
            }
            settle_event(instance, &event);
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for event tag {wanted_tag}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct MockPresentFixture {
    _guard: HookGuard,
    _render_file: File,
    instance: *mut XsvInstance,
    client: Client,
    order: ByteOrder,
    pmajor: u8,
    win: u32,
    pix_green: u32,
    pix_blue: u32,
    pix_red: u32,
    reg_right: u32,
}

struct PrimedGpuBase {
    source_keys: Vec<(u64, u64)>,
    source_bytes: u64,
    snapshot_bytes: u64,
    base_key: (u64, u64),
}

/// Deliver one GPU Present, settle its token and write fence, and leave the
/// snapshot as the authoritative base for the next Present.
fn prime_settled_gpu_base(fixture: &mut MockPresentFixture) -> PrimedGpuBase {
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    let source_allocations = test_allocations(fixture.instance);
    let source_keys: Vec<(u64, u64)> = source_allocations.iter().map(|(key, _)| *key).collect();
    let source_bytes: u64 = source_allocations.iter().map(|(_, len)| *len).sum();

    set_test_block_snapshot_acquire(true);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_green,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (first, _) = wait_for_buffer_event(fixture.instance);
    let first_desc = unsafe { first.payload.buffer };
    let first_pixels = read_fd_bytes(
        first.header.fds[first_desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    assert_eq!(pixel(&first_pixels, 0, 0), 0x0000_ff00);
    settle_event(fixture.instance, &first);
    release_test_snapshot_acquires();
    pump(fixture.instance);
    let (base_key, snapshot_bytes) = test_allocations(fixture.instance)
        .into_iter()
        .find(|(key, _)| !source_keys.contains(key))
        .expect("authoritative base allocation");
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        source_bytes + snapshot_bytes,
        "the settled authoritative base is the only extra allocation"
    );
    PrimedGpuBase {
        source_keys,
        source_bytes,
        snapshot_bytes,
        base_key,
    }
}

/// Wait for the one bounded CPU fallback frame and reject any BUFFER that
/// would claim the authoritative base failure produced a GPU snapshot.
fn wait_for_single_fallback_frame(instance: *mut XsvInstance) -> XsvEventV2 {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        let mut found = None;
        for event in drain_events_raw(instance) {
            match event.header.tag {
                EVENT_V2_FRAME => {
                    assert!(
                        found.is_none(),
                        "one fallback recovery must not publish two FRAMEs"
                    );
                    found = Some(event);
                }
                EVENT_V2_BUFFER => panic!("base failure must not publish BUFFER"),
                _ => {}
            }
        }
        if let Some(event) = found {
            return event;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for fallback FRAME"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn mock_present_fixture() -> MockPresentFixture {
    let (render_file, _rdev, guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    let pix_red = client.base | 4;
    for (pix, color) in [
        (pix_green, 0x0000_ff00u32),
        (pix_blue, 0x0000_00ffu32),
        (pix_red, 0x00ff_0000u32),
    ] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);
    MockPresentFixture {
        _guard: guard,
        _render_file: render_file,
        instance,
        client,
        order,
        pmajor,
        win,
        pix_green,
        pix_blue,
        pix_red,
        reg_right,
    }
}

fn drain_present_host_events(instance: *mut XsvInstance) -> Vec<u32> {
    let events = drain_events_raw(instance);
    let mut tags = Vec::new();
    for event in &events {
        if event.header.tag == EVENT_V2_BUFFER || event.header.tag == EVENT_V2_FRAME {
            tags.push(event.header.tag);
            settle_event(instance, event);
        }
    }
    tags
}

fn drain_present_client_events(
    client: &mut Client,
    order: ByteOrder,
    major: u8,
) -> Vec<PresentEvent> {
    let mut events = Vec::new();
    while let Some(packet) = client.try_read_packet(50) {
        assert_eq!(
            packet[0], 35,
            "unexpected wire packet type {} while checking Present events",
            packet[0]
        );
        events.push(decode_present_event(order, major, &packet).expect("present event"));
    }
    events
}

fn drain_present_packets(
    client: &mut Client,
    order: ByteOrder,
    major: u8,
) -> (Vec<(u8, u16)>, Vec<PresentEvent>) {
    let mut errors = Vec::new();
    let mut events = Vec::new();
    while let Some(packet) = client.try_read_packet(10) {
        if packet[0] == 0 {
            errors.push((packet[1], order.u16([packet[2], packet[3]])));
        } else {
            assert_eq!(
                packet[0], 35,
                "unexpected wire packet type {} while checking Present packets",
                packet[0]
            );
            events.push(decode_present_event(order, major, &packet).expect("present event"));
        }
    }
    (errors, events)
}

#[allow(clippy::too_many_arguments)]
fn present_buffer_damage(
    instance: *mut XsvInstance,
    client: &mut Client,
    order: ByteOrder,
    pmajor: u8,
    window: u32,
    pixmap: u32,
    serial: u32,
    valid: u32,
    update: u32,
    x_off: i16,
    y_off: i16,
) -> Vec<(u32, u32, u32, u32)> {
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, window, pixmap, serial, valid, update, x_off, y_off, 0, 0, 0, 0,
        ),
    );
    let (event, damage) = wait_for_buffer_event(instance);
    let rects = damage
        .iter()
        .map(|rect| (rect.x, rect.y, rect.width, rect.height))
        .collect();
    settle_event(instance, &event);
    rects
}

// ----------------------------------------------------------------- wire client

fn wire_request(order: ByteOrder, opcode: u8, data: u8, body: &[u8]) -> Vec<u8> {
    let units = 1 + body.len().div_ceil(4);
    let mut bytes = vec![opcode, data];
    bytes.extend_from_slice(&order.put_u16(units as u16));
    bytes.extend_from_slice(body);
    bytes.resize(units * 4, 0);
    bytes
}

fn send_frame_with_fds(stream: &mut UnixStream, bytes: &[u8], fds: &[i32]) {
    let mut iov = IoVec {
        base: bytes.as_ptr() as *mut u8,
        len: bytes.len(),
    };
    let mut control = [0u8; 64];
    let (control_ptr, controllen) = if fds.is_empty() {
        (std::ptr::null_mut(), 0)
    } else {
        let payload = fds.len() * 4;
        let cmsg_len = 16 + payload;
        control[0..8].copy_from_slice(&cmsg_len.to_ne_bytes());
        control[8..12].copy_from_slice(&SOL_SOCKET.to_ne_bytes());
        control[12..16].copy_from_slice(&SCM_RIGHTS.to_ne_bytes());
        for (index, fd) in fds.iter().enumerate() {
            control[16 + index * 4..20 + index * 4].copy_from_slice(&fd.to_ne_bytes());
        }
        (control.as_mut_ptr(), cmsg_len)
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
    let count = unsafe { sendmsg(stream.as_raw_fd(), &message, 0) };
    assert_eq!(count as usize, bytes.len(), "sendmsg delivered full frame");
}

fn recv_packet_with_fds(stream: &mut UnixStream, order: ByteOrder) -> (Vec<u8>, Vec<i32>) {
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
    let count = unsafe { recvmsg(stream.as_raw_fd(), &mut message, 0) };
    assert!(count >= 8, "expected packet, got {count}");
    let mut packet = buffer[..count as usize].to_vec();
    let mut fds = Vec::new();
    let control_len = message.controllen.min(control.len());
    let mut offset = 0usize;
    while offset + 16 <= control_len {
        let len = usize::from_ne_bytes(control[offset..offset + 8].try_into().unwrap());
        let level = i32::from_ne_bytes(control[offset + 8..offset + 12].try_into().unwrap());
        let kind = i32::from_ne_bytes(control[offset + 12..offset + 16].try_into().unwrap());
        if len < 16 || offset + len > control_len {
            break;
        }
        if level == SOL_SOCKET && kind == SCM_RIGHTS {
            let mut cursor = offset + 16;
            while cursor + 4 <= offset + len {
                fds.push(i32::from_ne_bytes(
                    control[cursor..cursor + 4].try_into().unwrap(),
                ));
                cursor += 4;
            }
        }
        offset += (len + 7) & !7;
    }
    let needed = if packet[0] == 1 || packet[0] == 35 {
        let units = order.u32([packet[4], packet[5], packet[6], packet[7]]) as usize;
        32 + units * 4
    } else {
        32
    };
    if packet.len() < needed {
        let mut rest = vec![0u8; needed - packet.len()];
        stream.read_exact(&mut rest).expect("packet tail");
        packet.extend_from_slice(&rest);
    }
    (packet, fds)
}

struct ErrorPacket {
    code: u8,
}

struct Client {
    stream: UnixStream,
    order: ByteOrder,
    base: u32,
    next_sequence: u16,
}

impl Client {
    fn connect(instance: *mut XsvInstance, order: ByteOrder) -> Self {
        Self::connect_role(instance, order, ROLE_APPLICATION)
    }

    fn connect_role(instance: *mut XsvInstance, order: ByteOrder, role: u32) -> Self {
        let (server_end, client_end) = UnixStream::pair().expect("pair");
        assert_eq!(
            xsv_adopt_client_v2(instance, server_end.into_raw_fd(), role),
            V2_OK,
            "adopt"
        );
        Self::finish_setup(instance, client_end, order)
    }

    fn connect_ref(instance: *mut XsvInstance, order: ByteOrder) -> (Self, XsvClientRefV2) {
        let (server_end, client_end) = UnixStream::pair().expect("pair");
        let mut reference = XsvClientRefV2 {
            size: std::mem::size_of::<XsvClientRefV2>() as u32,
            abi_version: 2,
            instance_generation: 0,
            connection_ref: 0,
        };
        assert_eq!(
            xsv_adopt_application_ref_v2(instance, server_end.into_raw_fd(), &mut reference),
            V2_OK,
            "adopt application ref"
        );
        (Self::finish_setup(instance, client_end, order), reference)
    }

    fn finish_setup(
        instance: *mut XsvInstance,
        mut client_end: UnixStream,
        order: ByteOrder,
    ) -> Self {
        let mut setup = Vec::new();
        setup.push(match order {
            ByteOrder::Little => b'l',
            ByteOrder::Big => b'B',
        });
        setup.push(0);
        setup.extend_from_slice(&order.put_u16(11));
        setup.extend_from_slice(&order.put_u16(0));
        let name = b"MIT-MAGIC-COOKIE-1";
        setup.extend_from_slice(&order.put_u16(name.len() as u16));
        setup.extend_from_slice(&order.put_u16(COOKIE.len() as u16));
        setup.extend_from_slice(&order.put_u16(0));
        setup.extend_from_slice(name);
        while !setup.len().is_multiple_of(4) {
            setup.push(0);
        }
        setup.extend_from_slice(COOKIE);
        while !setup.len().is_multiple_of(4) {
            setup.push(0);
        }
        client_end.write_all(&setup).expect("write setup");
        pump(instance);
        client_end
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("timeout");
        let mut head = [0u8; 8];
        client_end.read_exact(&mut head).expect("setup head");
        assert_eq!(head[0], 1, "setup accepted");
        let units = order.u16([head[6], head[7]]) as usize;
        let mut body = vec![0u8; units * 4];
        client_end.read_exact(&mut body).expect("setup body");
        let base = order.u32([body[4], body[5], body[6], body[7]]);
        Self {
            stream: client_end,
            order,
            base,
            next_sequence: 1,
        }
    }

    fn send_raw(&mut self, bytes: &[u8]) -> u16 {
        let seq = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.stream.write_all(bytes).expect("write");
        seq
    }

    fn send(&mut self, instance: *mut XsvInstance, bytes: &[u8]) -> u16 {
        let seq = self.send_raw(bytes);
        pump(instance);
        seq
    }

    fn send_with_fds(&mut self, instance: *mut XsvInstance, bytes: &[u8], fds: &[i32]) -> u16 {
        let seq = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        send_frame_with_fds(&mut self.stream, bytes, fds);
        pump(instance);
        seq
    }

    fn read_packet(&mut self) -> Vec<u8> {
        self.stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("timeout");
        let mut head = [0u8; 8];
        self.stream.read_exact(&mut head).expect("packet head");
        let extra = if head[0] == 1 || head[0] == 35 {
            let units = self.order.u32([head[4], head[5], head[6], head[7]]) as usize;
            24 + units * 4
        } else {
            24
        };
        let mut packet = head.to_vec();
        let mut rest = vec![0u8; extra];
        self.stream.read_exact(&mut rest).expect("packet body");
        packet.extend_from_slice(&rest);
        packet
    }

    fn try_read_packet(&mut self, timeout_ms: u64) -> Option<Vec<u8>> {
        self.stream
            .set_read_timeout(Some(Duration::from_millis(timeout_ms)))
            .expect("timeout");
        let mut head = [0u8; 8];
        match self.stream.read_exact(&mut head) {
            Ok(()) => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return None;
            }
            Err(error) => panic!("read_packet failed: {error}"),
        }
        let extra = if head[0] == 1 || head[0] == 35 {
            let units = self.order.u32([head[4], head[5], head[6], head[7]]) as usize;
            24 + units * 4
        } else {
            24
        };
        let mut packet = head.to_vec();
        let mut rest = vec![0u8; extra];
        self.stream.read_exact(&mut rest).expect("packet body");
        packet.extend_from_slice(&rest);
        Some(packet)
    }

    fn reply(&mut self, instance: *mut XsvInstance, bytes: &[u8]) -> (u16, Vec<u8>) {
        let seq = self.send(instance, bytes);
        let packet = self.read_packet();
        assert_eq!(
            packet[0], 1,
            "expected reply, got type {} ({packet:?})",
            packet[0]
        );
        assert_eq!(self.order.u16([packet[2], packet[3]]), seq);
        (seq, packet)
    }

    fn reply_with_fds(
        &mut self,
        instance: *mut XsvInstance,
        bytes: &[u8],
    ) -> (u16, Vec<u8>, Vec<i32>) {
        let seq = self.send(instance, bytes);
        let (packet, fds) = recv_packet_with_fds(&mut self.stream, self.order);
        assert_eq!(packet[0], 1, "expected reply, got type {}", packet[0]);
        assert_eq!(self.order.u16([packet[2], packet[3]]), seq);
        (seq, packet, fds)
    }

    fn expect_error(&mut self, instance: *mut XsvInstance, bytes: &[u8]) -> ErrorPacket {
        let seq = self.send(instance, bytes);
        let packet = self.read_packet();
        assert_eq!(packet[0], 0, "expected error, got type {}", packet[0]);
        let error = ErrorPacket { code: packet[1] };
        assert_eq!(
            self.order.u16([packet[2], packet[3]]),
            seq,
            "error sequence mismatch"
        );
        error
    }

    fn expect_error_with_fds(
        &mut self,
        instance: *mut XsvInstance,
        bytes: &[u8],
        fds: &[i32],
    ) -> ErrorPacket {
        let seq = self.send_with_fds(instance, bytes, fds);
        let packet = self.read_packet();
        assert_eq!(packet[0], 0, "expected error, got type {}", packet[0]);
        let error = ErrorPacket { code: packet[1] };
        assert_eq!(
            self.order.u16([packet[2], packet[3]]),
            seq,
            "error sequence mismatch"
        );
        error
    }

    fn query_extension(&mut self, instance: *mut XsvInstance, name: &[u8]) -> (u8, u8, u8, u8) {
        let mut body = Vec::new();
        body.extend_from_slice(&self.order.put_u16(name.len() as u16));
        body.extend_from_slice(&self.order.put_u16(0));
        body.extend_from_slice(name);
        while !body.len().is_multiple_of(4) {
            body.push(0);
        }
        let (_, reply) = self.reply(instance, &wire_request(self.order, 98, 0, &body));
        (reply[8], reply[9], reply[10], reply[11])
    }

    fn get_geometry(&mut self, instance: *mut XsvInstance, drawable: u32) -> (u16, u16) {
        let (_, reply) = self.reply(
            instance,
            &wire_request(self.order, 14, 0, &self.order.put_u32(drawable)),
        );
        (
            self.order.u16([reply[16], reply[17]]),
            self.order.u16([reply[18], reply[19]]),
        )
    }

    fn get_image_pixels(
        &mut self,
        instance: *mut XsvInstance,
        drawable: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) -> Vec<u32> {
        let mut body = Vec::new();
        body.extend_from_slice(&self.order.put_u32(drawable));
        body.extend_from_slice(&self.order.put_u16(x as u16));
        body.extend_from_slice(&self.order.put_u16(y as u16));
        body.extend_from_slice(&self.order.put_u16(width));
        body.extend_from_slice(&self.order.put_u16(height));
        body.extend_from_slice(&self.order.put_u32(0xffff_ffff));
        let (_, reply) = self.reply(instance, &wire_request(self.order, 73, 2, &body));
        let data = &reply[32..32 + usize::from(width) * usize::from(height) * 4];
        data.chunks_exact(4)
            .map(|c| self.order.u32([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    fn create_window(
        &mut self,
        instance: *mut XsvInstance,
        wid: u32,
        parent: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) {
        let mut body = Vec::new();
        body.extend_from_slice(&self.order.put_u32(wid));
        body.extend_from_slice(&self.order.put_u32(parent));
        body.extend_from_slice(&self.order.put_u16(x as u16));
        body.extend_from_slice(&self.order.put_u16(y as u16));
        body.extend_from_slice(&self.order.put_u16(width));
        body.extend_from_slice(&self.order.put_u16(height));
        body.extend_from_slice(&self.order.put_u16(0));
        body.extend_from_slice(&self.order.put_u16(1));
        body.extend_from_slice(&self.order.put_u32(0));
        body.extend_from_slice(&self.order.put_u32(0));
        self.send(instance, &wire_request(self.order, 1, 0, &body));
    }

    fn configure_window(&mut self, instance: *mut XsvInstance, wid: u32, width: u16, height: u16) {
        let mut body = Vec::new();
        body.extend_from_slice(&self.order.put_u32(wid));
        body.extend_from_slice(&self.order.put_u16((1 << 2) | (1 << 3)));
        body.extend_from_slice(&self.order.put_u16(0));
        body.extend_from_slice(&self.order.put_u32(u32::from(width)));
        body.extend_from_slice(&self.order.put_u32(u32::from(height)));
        self.send(instance, &wire_request(self.order, 12, 0, &body));
    }

    fn map_window(&mut self, instance: *mut XsvInstance, wid: u32) {
        self.send(
            instance,
            &wire_request(self.order, 8, 0, &self.order.put_u32(wid)),
        );
    }

    fn map_subwindows(&mut self, instance: *mut XsvInstance, parent: u32) {
        self.send(
            instance,
            &wire_request(self.order, 9, 0, &self.order.put_u32(parent)),
        );
    }

    fn unmap_window(&mut self, instance: *mut XsvInstance, wid: u32) {
        self.send(
            instance,
            &wire_request(self.order, 10, 0, &self.order.put_u32(wid)),
        );
    }

    fn destroy_window(&mut self, instance: *mut XsvInstance, wid: u32) {
        self.send(
            instance,
            &wire_request(self.order, 4, 0, &self.order.put_u32(wid)),
        );
    }

    fn create_gc_fg(&mut self, instance: *mut XsvInstance, gc: u32, drawable: u32, fg: u32) {
        let mut body = Vec::new();
        body.extend_from_slice(&self.order.put_u32(gc));
        body.extend_from_slice(&self.order.put_u32(drawable));
        body.extend_from_slice(&self.order.put_u32(4)); // GC_FOREGROUND
        body.extend_from_slice(&self.order.put_u32(fg));
        self.send(instance, &wire_request(self.order, 55, 0, &body));
    }

    fn fill_rect(
        &mut self,
        instance: *mut XsvInstance,
        drawable: u32,
        gc: u32,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
    ) {
        let mut body = Vec::new();
        body.extend_from_slice(&self.order.put_u32(drawable));
        body.extend_from_slice(&self.order.put_u32(gc));
        body.extend_from_slice(&self.order.put_u16(x as u16));
        body.extend_from_slice(&self.order.put_u16(y as u16));
        body.extend_from_slice(&self.order.put_u16(w));
        body.extend_from_slice(&self.order.put_u16(h));
        self.send(instance, &wire_request(self.order, 70, 0, &body));
    }

    fn create_pixmap(
        &mut self,
        instance: *mut XsvInstance,
        depth: u8,
        pid: u32,
        drawable: u32,
        w: u16,
        h: u16,
    ) {
        let mut body = Vec::new();
        body.extend_from_slice(&self.order.put_u32(pid));
        body.extend_from_slice(&self.order.put_u32(drawable));
        body.extend_from_slice(&self.order.put_u16(w));
        body.extend_from_slice(&self.order.put_u16(h));
        self.send(instance, &wire_request(self.order, 53, depth, &body));
    }

    fn free_pixmap(&mut self, instance: *mut XsvInstance, pid: u32) {
        self.send(
            instance,
            &wire_request(self.order, 54, 0, &self.order.put_u32(pid)),
        );
    }

    fn create_region(
        &mut self,
        instance: *mut XsvInstance,
        xfixes_major: u8,
        region: u32,
        rects: &[(i16, i16, u16, u16)],
    ) {
        let mut body = Vec::new();
        body.extend_from_slice(&self.order.put_u32(region));
        for &(x, y, w, h) in rects {
            body.extend_from_slice(&self.order.put_u16(x as u16));
            body.extend_from_slice(&self.order.put_u16(y as u16));
            body.extend_from_slice(&self.order.put_u16(w));
            body.extend_from_slice(&self.order.put_u16(h));
        }
        self.send(instance, &wire_request(self.order, xfixes_major, 5, &body));
    }
}

// ------------------------------------------------------- extension request builders

fn version_u32_request(order: ByteOrder, major: u8, vmajor: u32, vminor: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(vmajor));
    body.extend_from_slice(&order.put_u32(vminor));
    wire_request(order, major, 0, &body)
}

fn dri3_open_request(order: ByteOrder, major: u8, drawable: u32, provider: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(drawable));
    body.extend_from_slice(&order.put_u32(provider));
    wire_request(order, major, 1, &body)
}

fn dri3_pixmap_from_buffer_request(
    order: ByteOrder,
    major: u8,
    pixmap: u32,
    drawable: u32,
    size: u32,
    width: u16,
    height: u16,
    stride: u16,
    depth: u8,
    bpp: u8,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(pixmap));
    body.extend_from_slice(&order.put_u32(drawable));
    body.extend_from_slice(&order.put_u32(size));
    body.extend_from_slice(&order.put_u16(width));
    body.extend_from_slice(&order.put_u16(height));
    body.extend_from_slice(&order.put_u16(stride));
    body.push(depth);
    body.push(bpp);
    wire_request(order, major, 2, &body)
}

fn dri3_buffer_from_pixmap_request(order: ByteOrder, major: u8, pixmap: u32) -> Vec<u8> {
    wire_request(order, major, 3, &order.put_u32(pixmap))
}

fn dri3_fence_from_fd_request(
    order: ByteOrder,
    major: u8,
    drawable: u32,
    fence: u32,
    initially_triggered: bool,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(drawable));
    body.extend_from_slice(&order.put_u32(fence));
    body.push(u8::from(initially_triggered));
    body.extend_from_slice(&[0, 0, 0]);
    wire_request(order, major, 4, &body)
}

fn dri3_fd_from_fence_request(order: ByteOrder, major: u8, drawable: u32, fence: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(drawable));
    body.extend_from_slice(&order.put_u32(fence));
    wire_request(order, major, 5, &body)
}

fn dri3_get_supported_modifiers_request(
    order: ByteOrder,
    major: u8,
    window: u32,
    depth: u8,
    bpp: u8,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(window));
    body.push(depth);
    body.push(bpp);
    body.extend_from_slice(&[0, 0]);
    wire_request(order, major, 6, &body)
}

#[allow(clippy::too_many_arguments)]
fn dri3_pixmap_from_buffers_request(
    order: ByteOrder,
    major: u8,
    pixmap: u32,
    window: u32,
    num_buffers: u8,
    width: u16,
    height: u16,
    strides: [u32; 4],
    offsets: [u32; 4],
    depth: u8,
    bpp: u8,
    modifier: u64,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(pixmap));
    body.extend_from_slice(&order.put_u32(window));
    body.push(num_buffers);
    body.extend_from_slice(&[0, 0, 0]);
    body.extend_from_slice(&order.put_u16(width));
    body.extend_from_slice(&order.put_u16(height));
    for index in 0..4 {
        body.extend_from_slice(&order.put_u32(strides[index]));
        body.extend_from_slice(&order.put_u32(offsets[index]));
    }
    body.push(depth);
    body.push(bpp);
    body.extend_from_slice(&[0, 0]);
    body.extend_from_slice(&order.put_u64(modifier));
    wire_request(order, major, 7, &body)
}

fn dri3_buffers_from_pixmap_request(order: ByteOrder, major: u8, pixmap: u32) -> Vec<u8> {
    wire_request(order, major, 8, &order.put_u32(pixmap))
}

fn dri3_set_drm_device_request(
    order: ByteOrder,
    major: u8,
    window: u32,
    drm_major: u32,
    drm_minor: u32,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(window));
    body.extend_from_slice(&order.put_u32(drm_major));
    body.extend_from_slice(&order.put_u32(drm_minor));
    wire_request(order, major, 9, &body)
}

fn dri3_import_syncobj_request(
    order: ByteOrder,
    major: u8,
    syncobj: u32,
    drawable: u32,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(syncobj));
    body.extend_from_slice(&order.put_u32(drawable));
    wire_request(order, major, 10, &body)
}

fn dri3_free_syncobj_request(order: ByteOrder, major: u8, syncobj: u32) -> Vec<u8> {
    wire_request(order, major, 11, &order.put_u32(syncobj))
}

fn present_select_input_request(
    order: ByteOrder,
    major: u8,
    eid: u32,
    window: u32,
    mask: u32,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(eid));
    body.extend_from_slice(&order.put_u32(window));
    body.extend_from_slice(&order.put_u32(mask));
    wire_request(order, major, 3, &body)
}

fn present_query_capabilities_request(order: ByteOrder, major: u8, target: u32) -> Vec<u8> {
    wire_request(order, major, 4, &order.put_u32(target))
}

#[allow(clippy::too_many_arguments)]
fn present_pixmap_request(
    order: ByteOrder,
    major: u8,
    window: u32,
    pixmap: u32,
    serial: u32,
    valid: u32,
    update: u32,
    x_off: i16,
    y_off: i16,
    wait_fence: u32,
    idle_fence: u32,
    options: u32,
    target_msc: u64,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(window));
    body.extend_from_slice(&order.put_u32(pixmap));
    body.extend_from_slice(&order.put_u32(serial));
    body.extend_from_slice(&order.put_u32(valid));
    body.extend_from_slice(&order.put_u32(update));
    body.extend_from_slice(&order.put_u16(x_off as u16));
    body.extend_from_slice(&order.put_u16(y_off as u16));
    body.extend_from_slice(&order.put_u32(0)); // target_crtc
    body.extend_from_slice(&order.put_u32(wait_fence));
    body.extend_from_slice(&order.put_u32(idle_fence));
    body.extend_from_slice(&order.put_u32(options));
    body.extend_from_slice(&[0; 4]);
    body.extend_from_slice(&order.put_u64(target_msc));
    body.extend_from_slice(&order.put_u64(0));
    body.extend_from_slice(&order.put_u64(0));
    wire_request(order, major, 1, &body)
}

#[allow(clippy::too_many_arguments)]
fn present_pixmap_synced_request(
    order: ByteOrder,
    major: u8,
    window: u32,
    pixmap: u32,
    serial: u32,
    acquire_syncobj: u32,
    release_syncobj: u32,
    acquire_point: u64,
    release_point: u64,
    options: u32,
    target_msc: u64,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(window));
    body.extend_from_slice(&order.put_u32(pixmap));
    body.extend_from_slice(&order.put_u32(serial));
    body.extend_from_slice(&order.put_u32(0)); // valid
    body.extend_from_slice(&order.put_u32(0)); // update
    body.extend_from_slice(&order.put_u16(0)); // x_off
    body.extend_from_slice(&order.put_u16(0)); // y_off
    body.extend_from_slice(&order.put_u32(0)); // target_crtc
    body.extend_from_slice(&order.put_u32(acquire_syncobj));
    body.extend_from_slice(&order.put_u32(release_syncobj));
    body.extend_from_slice(&order.put_u64(acquire_point));
    body.extend_from_slice(&order.put_u64(release_point));
    body.extend_from_slice(&order.put_u32(options));
    body.extend_from_slice(&[0; 4]);
    body.extend_from_slice(&order.put_u64(target_msc));
    body.extend_from_slice(&order.put_u64(0));
    body.extend_from_slice(&order.put_u64(0));
    wire_request(order, major, 5, &body)
}

#[allow(clippy::too_many_arguments)]
fn shape_rectangles_request(
    order: ByteOrder,
    major: u8,
    operation: u8,
    kind: u8,
    window: u32,
    x_off: i16,
    y_off: i16,
    rects: &[(i16, i16, u16, u16)],
) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(operation);
    body.push(kind);
    body.push(0);
    body.push(0);
    body.extend_from_slice(&order.put_u32(window));
    body.extend_from_slice(&order.put_u16(x_off as u16));
    body.extend_from_slice(&order.put_u16(y_off as u16));
    for &(x, y, width, height) in rects {
        body.extend_from_slice(&order.put_u16(x as u16));
        body.extend_from_slice(&order.put_u16(y as u16));
        body.extend_from_slice(&order.put_u16(width));
        body.extend_from_slice(&order.put_u16(height));
    }
    wire_request(order, major, 1, &body)
}

fn sync_initialize_request(order: ByteOrder, major: u8, vmajor: u8, vminor: u8) -> Vec<u8> {
    wire_request(order, major, 0, &[vmajor, vminor, 0, 0])
}

fn sync_list_system_counters_request(order: ByteOrder, major: u8) -> Vec<u8> {
    wire_request(order, major, 1, &[])
}

fn sync_create_counter_request(order: ByteOrder, major: u8, id: u32, value: i64) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(id));
    body.extend_from_slice(&order.put_u32((value >> 32) as i32 as u32));
    body.extend_from_slice(&order.put_u32(value as u32));
    wire_request(order, major, 2, &body)
}

fn sync_set_counter_request(order: ByteOrder, major: u8, counter: u32, value: i64) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(counter));
    body.extend_from_slice(&order.put_u32((value >> 32) as i32 as u32));
    body.extend_from_slice(&order.put_u32(value as u32));
    wire_request(order, major, 3, &body)
}

fn sync_change_counter_request(order: ByteOrder, major: u8, counter: u32, delta: i64) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(counter));
    body.extend_from_slice(&order.put_u32((delta >> 32) as i32 as u32));
    body.extend_from_slice(&order.put_u32(delta as u32));
    wire_request(order, major, 4, &body)
}

fn sync_query_counter_request(order: ByteOrder, major: u8, counter: u32) -> Vec<u8> {
    wire_request(order, major, 5, &order.put_u32(counter))
}

fn sync_destroy_counter_request(order: ByteOrder, major: u8, counter: u32) -> Vec<u8> {
    wire_request(order, major, 6, &order.put_u32(counter))
}

fn sync_await_request(order: ByteOrder, major: u8, conditions: &[(u32, u32, i64, u32)]) -> Vec<u8> {
    let mut body = Vec::new();
    for &(counter, wait_type, wait_value, test_type) in conditions {
        body.extend_from_slice(&order.put_u32(counter));
        body.extend_from_slice(&order.put_u32(wait_type));
        body.extend_from_slice(&order.put_u32((wait_value >> 32) as i32 as u32));
        body.extend_from_slice(&order.put_u32(wait_value as u32));
        body.extend_from_slice(&order.put_u32(test_type));
        body.extend_from_slice(&order.put_u32(0));
        body.extend_from_slice(&order.put_u32(0));
    }
    wire_request(order, major, 7, &body)
}

fn sync_create_fence_request(
    order: ByteOrder,
    major: u8,
    drawable: u32,
    fence: u32,
    initially_triggered: bool,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&order.put_u32(drawable));
    body.extend_from_slice(&order.put_u32(fence));
    body.push(u8::from(initially_triggered));
    body.extend_from_slice(&[0, 0, 0]);
    wire_request(order, major, 14, &body)
}

fn sync_trigger_fence_request(order: ByteOrder, major: u8, fence: u32) -> Vec<u8> {
    wire_request(order, major, 15, &order.put_u32(fence))
}

fn sync_reset_fence_request(order: ByteOrder, major: u8, fence: u32) -> Vec<u8> {
    wire_request(order, major, 16, &order.put_u32(fence))
}

fn sync_destroy_fence_request(order: ByteOrder, major: u8, fence: u32) -> Vec<u8> {
    wire_request(order, major, 17, &order.put_u32(fence))
}

fn sync_query_fence_request(order: ByteOrder, major: u8, fence: u32) -> Vec<u8> {
    wire_request(order, major, 18, &order.put_u32(fence))
}

fn sync_await_fence_request(order: ByteOrder, major: u8, fences: &[u32]) -> Vec<u8> {
    let mut body = Vec::new();
    for &fence in fences {
        body.extend_from_slice(&order.put_u32(fence));
    }
    wire_request(order, major, 19, &body)
}

// ================================================================ C-X03-ADMIT

#[test]
fn gpu_admit_rejects_unauthorized_and_malformed_configs_and_preserves_caller_fd() {
    let (render_file, expected_rdev, _guard) = open_mock_render_node();
    let valid_formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let dmabuf_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let timeline_profiles = dmabuf_profiles | PROFILE_PRESENT_TIMELINE;

    // Legacy xsv_create_v2 and xsv_create_input_pairing_v2 refuse GPU profile bits.
    for profiles in [dmabuf_profiles, timeline_profiles] {
        let mut config = base_config(COOKIE);
        config.enabled_profiles = profiles;
        config.formats = valid_formats.as_ptr();
        config.format_count = valid_formats.len() as u32;
        let mut out = std::ptr::null_mut();
        assert_eq!(xsv_create_v2(&config, &mut out), V2_INVALID);
        assert!(out.is_null());
        assert_eq!(xsv_create_input_pairing_v2(&config, &mut out), V2_INVALID);
        assert!(out.is_null());
    }

    // Null gpu record or missing bit 4 or missing dependency bit 3.
    {
        let mut config = base_config(COOKIE);
        config.enabled_profiles = dmabuf_profiles;
        config.formats = valid_formats.as_ptr();
        config.format_count = valid_formats.len() as u32;
        let mut out = std::ptr::null_mut();
        assert_eq!(
            xsv_create_gpu_v2(&config, std::ptr::null(), &mut out),
            V2_INVALID
        );
        assert!(out.is_null());
    }
    for bad_profiles in [
        0u64,
        PROFILE_PRESENT_SOFTWARE,
        PROFILE_DRI3_DMABUF,
        PROFILE_PRESENT_SOFTWARE | PROFILE_PRESENT_TIMELINE,
    ] {
        let mut config = base_config(COOKIE);
        config.enabled_profiles = bad_profiles;
        config.formats = valid_formats.as_ptr();
        config.format_count = valid_formats.len() as u32;
        let gpu = gpu_config(render_file.as_raw_fd(), 1);
        let mut out = std::ptr::null_mut();
        assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut out), V2_INVALID);
        assert!(out.is_null());
        assert!(fd_is_open(render_file.as_raw_fd()));
    }

    // Bad render node fd: -1, regular file (memfd), wrong device rdev, zero generation, reserved != 0, short size.
    let regular = memfd_with_len(4096, 0);
    let wrong_char = File::open("/dev/zero").expect("open /dev/zero");
    let read_only = File::open("/dev/null").expect("open /dev/null read-only");
    let bad_gpu_records = [
        gpu_config(-1, 1),
        gpu_config(regular.as_raw_fd(), 1),
        gpu_config(wrong_char.as_raw_fd(), 1),
        gpu_config(read_only.as_raw_fd(), 1),
        gpu_config(render_file.as_raw_fd(), 0),
        XsvGpuConfigV2 {
            reserved: 1,
            ..gpu_config(render_file.as_raw_fd(), 1)
        },
        XsvGpuConfigV2 {
            size: GPU_CONFIG_V2_BYTES - 4,
            ..gpu_config(render_file.as_raw_fd(), 1)
        },
        XsvGpuConfigV2 {
            abi_version: 1,
            ..gpu_config(render_file.as_raw_fd(), 1)
        },
    ];
    for gpu in bad_gpu_records {
        let mut config = base_config(COOKIE);
        config.enabled_profiles = dmabuf_profiles;
        config.formats = valid_formats.as_ptr();
        config.format_count = valid_formats.len() as u32;
        let mut out = std::ptr::null_mut();
        assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut out), V2_INVALID);
        assert!(out.is_null());
    }
    assert!(fd_is_open(regular.as_raw_fd()));
    assert!(fd_is_open(wrong_char.as_raw_fd()));
    assert!(fd_is_open(read_only.as_raw_fd()));
    assert!(fd_is_open(render_file.as_raw_fd()));

    // Malformed / mixed format tables: every invalid case returns V2_INVALID.
    let bad_format_cases: Vec<(u64, Vec<XsvFormatV2>)> = vec![
        // Empty format list
        (dmabuf_profiles, vec![]),
        // Mixed valid + unsupported fourcc
        (
            dmabuf_profiles,
            vec![
                valid_formats[0],
                format_entry(0x3231_564e, 2, MODIFIER_LINEAR, SYNC_MODE_SYNC_FILE),
            ],
        ),
        // ARGB without render_argb profile
        (
            dmabuf_profiles,
            vec![format_entry(
                FORMAT_ARGB8888,
                1,
                MODIFIER_LINEAR,
                SYNC_MODE_SYNC_FILE,
            )],
        ),
        // Undefined sync_modes bit
        (
            dmabuf_profiles,
            vec![format_entry(
                FORMAT_XRGB8888,
                1,
                MODIFIER_LINEAR,
                SYNC_MODE_SYNC_FILE | 8,
            )],
        ),
        // Bit 4 missing sync_file
        (
            dmabuf_profiles,
            vec![format_entry(
                FORMAT_XRGB8888,
                1,
                MODIFIER_LINEAR,
                SYNC_MODE_IMPLICIT,
            )],
        ),
        // Timeline bit without bit 5
        (
            dmabuf_profiles,
            vec![format_entry(
                FORMAT_XRGB8888,
                1,
                MODIFIER_LINEAR,
                SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
            )],
        ),
        // Bit 5 missing timeline bit
        (
            timeline_profiles,
            vec![format_entry(
                FORMAT_XRGB8888,
                1,
                MODIFIER_LINEAR,
                SYNC_MODE_SYNC_FILE,
            )],
        ),
        // Invalid color_model
        (
            dmabuf_profiles,
            vec![XsvFormatV2 {
                color_model: 2,
                ..valid_formats[0]
            }],
        ),
        // Invalid color_range
        (
            dmabuf_profiles,
            vec![XsvFormatV2 {
                color_range: 2,
                ..valid_formats[0]
            }],
        ),
        // MODIFIER_INVALID with multi-plane
        (
            dmabuf_profiles,
            vec![format_entry(
                FORMAT_XRGB8888,
                2,
                MODIFIER_INVALID,
                SYNC_MODE_SYNC_FILE,
            )],
        ),
    ];
    for (profiles, formats) in bad_format_cases {
        let mut config = base_config(COOKIE);
        config.enabled_profiles = profiles;
        config.formats = if formats.is_empty() {
            std::ptr::null()
        } else {
            formats.as_ptr()
        };
        config.format_count = formats.len() as u32;
        let gpu = gpu_config(render_file.as_raw_fd(), 2);
        let mut out = std::ptr::null_mut();
        assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut out), V2_INVALID);
        assert!(out.is_null());
        assert!(fd_is_open(render_file.as_raw_fd()));
    }

    // Valid GPU create duplicates the render node; closing caller's fd leaves DRI3.Open working.
    let instance = create_gpu_instance(
        dmabuf_profiles,
        &valid_formats,
        render_file.as_raw_fd(),
        7,
        16 * 1024 * 1024,
        64,
    );
    assert!(fd_is_open(render_file.as_raw_fd()));
    drop(render_file);

    let mut client = Client::connect(instance, ByteOrder::Little);
    let (present, dri3_major, _, _) = client.query_extension(instance, b"DRI3");
    assert_eq!(present, 1);
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(
        instance,
        &version_u32_request(ByteOrder::Little, pmajor, 1, 2),
    );
    let (_, ver) = client.reply(
        instance,
        &version_u32_request(ByteOrder::Little, dri3_major, 1, 4),
    );
    assert_eq!(
        (
            ByteOrder::Little.u32([ver[8], ver[9], ver[10], ver[11]]),
            ByteOrder::Little.u32([ver[12], ver[13], ver[14], ver[15]])
        ),
        (1, 2)
    );
    let (_, reply, fds) = client.reply_with_fds(
        instance,
        &dri3_open_request(ByteOrder::Little, dri3_major, ROOT_WINDOW, 0),
    );
    assert_eq!(reply[1], 1, "nfd == 1");
    assert_eq!(fds.len(), 1);
    let opened = unsafe { File::from_raw_fd(fds[0]) };
    assert_eq!(
        opened.metadata().expect("stat opened").rdev(),
        expected_rdev
    );

    // The caller's render fd is gone; the broker must still own its duplicate
    // for import, snapshot, export and fallback (C-X03-ADMIT, review 5017527099).
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0012_3456u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            ByteOrder::Little,
            dri3_major,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    let (_, _, exported) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(ByteOrder::Little, dri3_major, pix),
    );
    assert_eq!(exported.len(), 1, "BuffersFromPixmap still works");
    close_raw_fds(&exported);
    client.send(
        instance,
        &present_pixmap_request(
            ByteOrder::Little,
            pmajor,
            win,
            pix,
            7,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    let desc = unsafe { buffer.payload.buffer };
    assert_eq!(desc.render_device_id, expected_rdev);
    assert_eq!(desc.present_serial, 7);
    let snapshot = read_fd_bytes(
        buffer.header.fds[desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    assert_eq!(
        u32::from_le_bytes([snapshot[0], snapshot[1], snapshot[2], snapshot[3]]) & 0x00ff_ffff,
        0x0012_3456
    );
    let mut seq_out = 0u64;
    assert_eq!(
        xsv_buffer_fallback_v2(instance, desc.token, &mut seq_out),
        V2_AGAIN,
        "fallback registers after the caller fd was closed"
    );
    let fallback_deadline = Instant::now() + Duration::from_secs(2);
    let fallback_status = loop {
        pump(instance);
        let status = xsv_buffer_fallback_v2(instance, desc.token, &mut seq_out);
        if status != V2_AGAIN {
            break status;
        }
        assert!(
            Instant::now() < fallback_deadline,
            "fallback readback did not complete"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(fallback_status, V2_OK);
    let (fallback_frame, _, _) = wait_for_frame_event(instance);
    assert_eq!(fallback_frame.header.frame_sequence, seq_out);
    settle_event(instance, &fallback_frame);
    settle_event(instance, &buffer);
    teardown(instance);
}

#[test]
fn gpu_creation_requires_backend_bounds_covering_every_allocation_path_and_size() {
    let _guard = HookGuard;
    clear_test_hooks();
    let render_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/ptmx")
        .expect("open /dev/ptmx as a controlled render node");
    let render_fd = render_file.as_raw_fd();
    let rdev = render_file.metadata().expect("stat /dev/ptmx").rdev();
    set_test_gpu_mock(Some(rdev));
    let caller_fds_before = open_fds_with_target("/dev/ptmx");
    assert_eq!(caller_fds_before, 1);

    let profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let full = full_bound_profile(&[]);
    let incomplete = [
        (
            "device_neutral_estimate",
            TestAllocationBoundProfile {
                guaranteed: false,
                ..full
            },
        ),
        (
            "small_size_sample_only",
            TestAllocationBoundProfile {
                max_width: 2,
                max_height: 2,
                ..full
            },
        ),
        (
            "missing_target_path",
            TestAllocationBoundProfile {
                target: false,
                ..full
            },
        ),
        (
            "missing_scratch_path",
            TestAllocationBoundProfile {
                scratch: false,
                ..full
            },
        ),
        (
            "missing_auxiliary_path",
            TestAllocationBoundProfile {
                auxiliary: false,
                ..full
            },
        ),
    ];
    for (case, profile) in incomplete {
        set_test_allocation_bound_profile(Some(profile));
        let (code, out) =
            try_create_gpu_instance(profiles, &formats, render_fd, 1, 16 * 1024 * 1024, 64);
        assert_eq!(code, V2_INVALID, "{case}: creation must be INVALID");
        assert!(out.is_null(), "{case}: out must be NULL");
        assert!(fd_is_open(render_fd), "{case}: caller fd must remain open");
        assert_eq!(
            open_fds_with_target("/dev/ptmx"),
            caller_fds_before,
            "{case}: no duplicated render fd may leak"
        );
        eprintln!(
            "[BOUND_ADMISSION] case={case} result=INVALID out=NULL caller_fd_open=true leaked_fds=0"
        );
    }

    // A layout the backend guarantee does not list is an uncovered path.
    let explicit_formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        EXPLICIT_SNAPSHOT_MODIFIER,
        SYNC_MODE_SYNC_FILE,
    )];
    set_test_allocation_bound_profile(Some(full));
    let (code, out) = try_create_gpu_instance(
        profiles,
        &explicit_formats,
        render_fd,
        2,
        16 * 1024 * 1024,
        64,
    );
    assert_eq!(code, V2_INVALID, "missing explicit layout coverage");
    assert!(out.is_null());
    assert!(fd_is_open(render_fd));
    assert_eq!(open_fds_with_target("/dev/ptmx"), caller_fds_before);
    eprintln!(
        "[BOUND_ADMISSION] case=missing_explicit_layout result=INVALID out=NULL caller_fd_open=true leaked_fds=0"
    );

    // The same device and configuration create successfully once every
    // required path and the full surface-size domain are guaranteed.
    set_test_allocation_bound_profile(Some(full));
    let instance = create_gpu_instance(profiles, &formats, render_fd, 3, 16 * 1024 * 1024, 64);
    let report = test_gpu_bound_report(instance).expect("bound report");
    assert!(report.contains("device_id="));
    assert!(report.contains("generation=3"));
    assert!(report.contains("guaranteed=true"));
    assert!(report.contains("domain=1..=65535x1..=65535"));
    assert!(report.contains("Target:34325258"));
    assert!(report.contains("Scratch:34325258"));
    assert!(report.contains("PlaneAuxiliary:34325258"));
    eprintln!("[BOUND_ADMISSION] case=complete_coverage result=OK report={report}");
    teardown(instance);
    assert_eq!(
        open_fds_with_target("/dev/ptmx"),
        caller_fds_before,
        "destroy must release the broker render-node duplicate"
    );

    set_test_allocation_bound_profile(Some(full_bound_profile(&EXPLICIT_SNAPSHOT_LAYOUTS)));
    let explicit_instance = create_gpu_instance(
        profiles,
        &explicit_formats,
        render_fd,
        4,
        16 * 1024 * 1024,
        64,
    );
    let explicit_report = test_gpu_bound_report(explicit_instance).expect("explicit bound report");
    assert!(explicit_report.contains(":7:"));
    eprintln!("[BOUND_ADMISSION] case=explicit_layout_complete result=OK report={explicit_report}");
    teardown(explicit_instance);
    assert_eq!(open_fds_with_target("/dev/ptmx"), caller_fds_before);

    // Failure to admit a GPU profile does not remove the software fallback.
    let mut software_config = base_config(COOKIE);
    software_config.enabled_profiles = PROFILE_PRESENT_SOFTWARE;
    let mut software = std::ptr::null_mut();
    assert_eq!(xsv_create_v2(&software_config, &mut software), V2_OK);
    let order = ByteOrder::Little;
    let mut client = Client::connect(software, order);
    let (_, pmajor, _, _) = client.query_extension(software, b"Present");
    client.reply(software, &version_u32_request(order, pmajor, 1, 0));
    let win = client.base | 1;
    client.create_window(software, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(software, win);
    pump(software);
    drain_and_settle(software);
    let pix = client.base | 2;
    client.create_pixmap(software, 24, pix, ROOT_WINDOW, 8, 8);
    let gc = client.base | 3;
    client.create_gc_fg(software, gc, pix, 0x0011_2233);
    client.fill_rect(software, pix, gc, 0, 0, 8, 8);
    client.send(
        software,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (frame, pixels, _) = wait_for_frame_event(software);
    assert_eq!(frame.header.tag, EVENT_V2_FRAME);
    assert_eq!(
        u32::from_le_bytes([pixels[0], pixels[1], pixels[2], pixels[3]]) & 0x00ff_ffff,
        0x0011_2233
    );
    settle_event(software, &frame);
    client.free_pixmap(software, pix);
    teardown(software);

    drop(render_file);
    assert_eq!(
        open_fds_with_target("/dev/ptmx"),
        0,
        "caller owns the original render fd and closes it; no duplicate outlives the instance"
    );
}

// ================================================================ C-X03-WIRE

#[test]
fn wire_tiers_capabilities_modifiers_and_minor_gating_in_both_byte_orders() {
    let (render_file, expected_rdev, _guard) = open_mock_render_node();
    for order in [ByteOrder::Little, ByteOrder::Big] {
        // Tier 1: software-only Present 1.0, no DRI3, capabilities == 0.
        {
            let mut config = base_config(COOKIE);
            config.enabled_profiles = PROFILE_PRESENT_SOFTWARE;
            let mut instance = std::ptr::null_mut();
            assert_eq!(xsv_create_v2(&config, &mut instance), V2_OK);
            let mut client = Client::connect(instance, order);
            assert_eq!(client.query_extension(instance, b"DRI3").0, 0);
            assert_eq!(client.query_extension(instance, b"SYNC").0, 0);
            let (p, pmajor, _, _) = client.query_extension(instance, b"Present");
            assert_eq!(p, 1);
            let (_, ver) = client.reply(instance, &version_u32_request(order, pmajor, 1, 4));
            assert_eq!(
                (
                    order.u32([ver[8], ver[9], ver[10], ver[11]]),
                    order.u32([ver[12], ver[13], ver[14], ver[15]])
                ),
                (1, 0)
            );
            let (_, caps) = client.reply(
                instance,
                &present_query_capabilities_request(order, pmajor, ROOT_WINDOW),
            );
            assert_eq!(order.u32([caps[8], caps[9], caps[10], caps[11]]), 0);
            // Minor 5 rejected on software tier.
            let err = client.expect_error(
                instance,
                &present_pixmap_synced_request(order, pmajor, ROOT_WINDOW, 0, 1, 0, 0, 0, 0, 0, 0),
            );
            assert_eq!(
                err.code, 1,
                "BadRequest for Present minor 5 on software tier"
            );
            teardown(instance);
        }

        // Tier 2: dri3_dmabuf (DRI3 1.2, Present 1.2, capabilities == 2).
        {
            let formats_a = [
                format_entry(FORMAT_XRGB8888, 1, 7, SYNC_MODE_SYNC_FILE),
                format_entry(FORMAT_XRGB8888, 1, MODIFIER_LINEAR, SYNC_MODE_SYNC_FILE),
                format_entry(FORMAT_XRGB8888, 1, 7, SYNC_MODE_SYNC_FILE),
                format_entry(
                    FORMAT_XRGB8888,
                    1,
                    MODIFIER_INVALID,
                    SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
                ),
            ];
            let formats_b = [
                format_entry(FORMAT_XRGB8888, 1, MODIFIER_LINEAR, SYNC_MODE_SYNC_FILE),
                format_entry(FORMAT_XRGB8888, 1, 7, SYNC_MODE_SYNC_FILE),
                format_entry(
                    FORMAT_XRGB8888,
                    1,
                    MODIFIER_INVALID,
                    SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
                ),
            ];
            let inst_a = create_gpu_instance(
                PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
                &formats_a,
                render_file.as_raw_fd(),
                1,
                4 * 1024 * 1024,
                64,
            );
            let inst_b = create_gpu_instance(
                PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
                &formats_b,
                render_file.as_raw_fd(),
                1,
                4 * 1024 * 1024,
                64,
            );
            let mut ca = Client::connect(inst_a, order);
            let mut cb = Client::connect(inst_b, order);
            let (dp, dmajor, _, _) = ca.query_extension(inst_a, b"DRI3");
            let (pp, pmajor, _, _) = ca.query_extension(inst_a, b"Present");
            let (sp, smajor, _, _) = ca.query_extension(inst_a, b"SYNC");
            assert_eq!((dp, pp, sp), (1, 1, 1));
            // Before version negotiation, DRI3 minor 1 fails BadRequest.
            let err = ca.expect_error(inst_a, &dri3_open_request(order, dmajor, ROOT_WINDOW, 0));
            assert_eq!(err.code, 1);
            // Negotiate DRI3 1.0 -> minor 6 fails BadRequest; negotiate 1.2 -> succeeds.
            let (_, v10) = ca.reply(inst_a, &version_u32_request(order, dmajor, 1, 0));
            assert_eq!(order.u32([v10[12], v10[13], v10[14], v10[15]]), 0);
            let err = ca.expect_error(
                inst_a,
                &dri3_get_supported_modifiers_request(order, dmajor, ROOT_WINDOW, 24, 32),
            );
            assert_eq!(err.code, 1);
            let (_, v12) = ca.reply(inst_a, &version_u32_request(order, dmajor, 1, 4));
            assert_eq!(
                (
                    order.u32([v12[8], v12[9], v12[10], v12[11]]),
                    order.u32([v12[12], v12[13], v12[14], v12[15]])
                ),
                (1, 2)
            );
            // Minor 9 and 10 rejected on 1.2 tier.
            assert_eq!(
                ca.expect_error(
                    inst_a,
                    &dri3_set_drm_device_request(order, dmajor, ROOT_WINDOW, 0, 0)
                )
                .code,
                1
            );
            assert_eq!(
                ca.expect_error(
                    inst_a,
                    &dri3_free_syncobj_request(order, dmajor, ca.base | 1)
                )
                .code,
                1
            );
            // Open with non-zero provider -> BadValue; bad drawable -> BadDrawable.
            assert_eq!(
                ca.expect_error(inst_a, &dri3_open_request(order, dmajor, ROOT_WINDOW, 1))
                    .code,
                2
            );
            assert_eq!(
                ca.expect_error(inst_a, &dri3_open_request(order, dmajor, 0xdeadbeef, 0))
                    .code,
                9
            );
            // GetSupportedModifiers: [7, 0, 7] -> [0, 7] in both lists, byte-identical to reordered input.
            let (_, mods_a) = ca.reply(
                inst_a,
                &dri3_get_supported_modifiers_request(order, dmajor, ROOT_WINDOW, 24, 32),
            );
            let (_, dmajor_b, _, _) = cb.query_extension(inst_b, b"DRI3");
            cb.reply(inst_b, &version_u32_request(order, dmajor_b, 1, 2));
            let (_, mods_b) = cb.reply(
                inst_b,
                &dri3_get_supported_modifiers_request(order, dmajor_b, ROOT_WINDOW, 24, 32),
            );
            assert_eq!(
                mods_a[8..],
                mods_b[8..],
                "reordered format tables match byte-for-byte"
            );
            assert_eq!(order.u32([mods_a[8], mods_a[9], mods_a[10], mods_a[11]]), 2);
            assert_eq!(
                order.u32([mods_a[12], mods_a[13], mods_a[14], mods_a[15]]),
                2
            );
            let m0 = order.u64(mods_a[32..40].try_into().unwrap());
            let m1 = order.u64(mods_a[40..48].try_into().unwrap());
            let s0 = order.u64(mods_a[48..56].try_into().unwrap());
            let s1 = order.u64(mods_a[56..64].try_into().unwrap());
            assert_eq!((m0, m1, s0, s1), (0, 7, 0, 7));
            // Bad depth/bpp -> BadMatch (8); bad window -> BadWindow (3).
            assert_eq!(
                ca.expect_error(
                    inst_a,
                    &dri3_get_supported_modifiers_request(order, dmajor, ROOT_WINDOW, 16, 16)
                )
                .code,
                8
            );
            assert_eq!(
                ca.expect_error(
                    inst_a,
                    &dri3_get_supported_modifiers_request(order, dmajor, 0xdeadbeef, 24, 32)
                )
                .code,
                3
            );
            // Present 1.2 cap & capabilities == 2.
            let (_, pv) = ca.reply(inst_a, &version_u32_request(order, pmajor, 1, 4));
            assert_eq!(
                (
                    order.u32([pv[8], pv[9], pv[10], pv[11]]),
                    order.u32([pv[12], pv[13], pv[14], pv[15]])
                ),
                (1, 2)
            );
            let (_, pc) = ca.reply(
                inst_a,
                &present_query_capabilities_request(order, pmajor, ROOT_WINDOW),
            );
            assert_eq!(order.u32([pc[8], pc[9], pc[10], pc[11]]), 2);
            // SYNC 3.1 + empty system counters + unsupported alarm minor -> BadRequest.
            let (_, sv) = ca.reply(inst_a, &sync_initialize_request(order, smajor, 3, 5));
            assert_eq!((sv[8], sv[9]), (3, 1));
            let (_, sc) = ca.reply(inst_a, &sync_list_system_counters_request(order, smajor));
            assert_eq!(order.u32([sc[8], sc[9], sc[10], sc[11]]), 0);
            let err = ca.expect_error(inst_a, &wire_request(order, smajor, 8, &[0; 4]));
            assert_eq!(err.code, 1, "SYNC alarm minor rejected");
            teardown(inst_a);
            teardown(inst_b);
        }

        // Tier 3: present_timeline (DRI3 1.4, Present 1.4, capabilities 2 at Present 1.2, 18 at Present 1.4).
        {
            let formats = [format_entry(
                FORMAT_XRGB8888,
                1,
                MODIFIER_LINEAR,
                SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
            )];
            let instance = create_gpu_instance(
                PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF | PROFILE_PRESENT_TIMELINE,
                &formats,
                render_file.as_raw_fd(),
                3,
                4 * 1024 * 1024,
                64,
            );
            let mut client = Client::connect(instance, order);
            let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
            let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
            // Negotiate Present 1.2 -> capabilities == 2.
            client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
            let (_, c12) = client.reply(
                instance,
                &present_query_capabilities_request(order, pmajor, ROOT_WINDOW),
            );
            assert_eq!(order.u32([c12[8], c12[9], c12[10], c12[11]]), 2);
            // Negotiate Present 1.4 -> capabilities == 18 (Fence | Syncobj).
            let (_, pv) = client.reply(instance, &version_u32_request(order, pmajor, 1, 4));
            assert_eq!(order.u32([pv[12], pv[13], pv[14], pv[15]]), 4);
            let (_, c14) = client.reply(
                instance,
                &present_query_capabilities_request(order, pmajor, ROOT_WINDOW),
            );
            assert_eq!(order.u32([c14[8], c14[9], c14[10], c14[11]]), 18);
            // Present minor 5 still requires DRI3 >= 1.4.
            assert_eq!(
                client
                    .expect_error(
                        instance,
                        &present_pixmap_synced_request(
                            order,
                            pmajor,
                            ROOT_WINDOW,
                            0,
                            1,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0
                        ),
                    )
                    .code,
                1
            );
            // DRI3 minor 9: at 1.2 -> BadRequest; at 1.3+ -> BadWindow on invalid window, BadAccess on live window.
            client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
            assert_eq!(
                client
                    .expect_error(
                        instance,
                        &dri3_set_drm_device_request(order, dmajor, ROOT_WINDOW, 0, 0)
                    )
                    .code,
                1
            );
            // Negotiate exactly 1.3: the minor-9 gate is 1.3, not 1.4.
            let (_, dv13) = client.reply(instance, &version_u32_request(order, dmajor, 1, 3));
            assert_eq!(order.u32([dv13[12], dv13[13], dv13[14], dv13[15]]), 3);
            assert_eq!(
                client
                    .expect_error(
                        instance,
                        &dri3_set_drm_device_request(order, dmajor, 0xdeadbeef, 0, 0)
                    )
                    .code,
                3,
                "BadWindow before BadAccess"
            );
            assert_eq!(
                client
                    .expect_error(
                        instance,
                        &dri3_set_drm_device_request(order, dmajor, ROOT_WINDOW, 0, 0)
                    )
                    .code,
                10,
                "BadAccess on live window"
            );
            let (_, open_reply, opened_fds) =
                client.reply_with_fds(instance, &dri3_open_request(order, dmajor, ROOT_WINDOW, 0));
            assert_eq!(open_reply[1], 1);
            assert_eq!(opened_fds.len(), 1);
            let opened = unsafe { File::from_raw_fd(opened_fds[0]) };
            assert_eq!(
                opened.metadata().expect("stat opened").rdev(),
                expected_rdev,
                "minor 9 errors leave device authorization unchanged"
            );
            let (_, dv) = client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
            assert_eq!(order.u32([dv[12], dv[13], dv[14], dv[15]]), 4);
            assert_eq!(
                client
                    .expect_error(
                        instance,
                        &dri3_set_drm_device_request(order, dmajor, 0xdeadbeef, 0, 0)
                    )
                    .code,
                3,
                "BadWindow before BadAccess"
            );
            assert_eq!(
                client
                    .expect_error(
                        instance,
                        &dri3_set_drm_device_request(order, dmajor, ROOT_WINDOW, 0, 0)
                    )
                    .code,
                10,
                "BadAccess on live window"
            );
            teardown(instance);
        }
    }
}

// ================================================ C-X03-ABI & C-X03-COMMIT

#[test]
fn buffer_abi_capacity_subtree_damage_and_canonical_union() {
    let (render_file, expected_rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        11,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));

    // 8x6 top-level window with a 2x2 red child at (2, 3).
    let top = client.base | 1;
    let child = client.base | 2;
    let gc = client.base | 3;
    client.create_window(instance, top, ROOT_WINDOW, 0, 0, 8, 6);
    client.create_window(instance, child, top, 2, 3, 2, 2);
    client.map_window(instance, top);
    client.map_window(instance, child);
    client.create_gc_fg(instance, gc, child, 0x00ff_0000);
    client.fill_rect(instance, child, gc, 0, 0, 2, 2);
    pump(instance);
    let initial = drain_and_settle(instance);
    assert!(
        initial
            .iter()
            .any(|e| e.header.tag == EVENT_TAG_SURFACE_UPSERT),
        "UPSERT precedes frames"
    );

    // Import two DMA-BUF pixmaps and export one: none of these produce a BUFFER.
    let blue_pixels = vec![0x0000_00ffu32; 8 * 6];
    let green_pixels = vec![0x0000_ff00u32; 8 * 6];
    let blue_fd = memfd_with_pixels(&blue_pixels);
    let green_fd = memfd_with_pixels(&green_pixels);
    let pix1 = client.base | 10;
    let pix2 = client.base | 11;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix1,
            top,
            1,
            8,
            6,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[blue_fd.as_raw_fd()],
    );
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix2,
            top,
            1,
            8,
            6,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[green_fd.as_raw_fd()],
    );
    let (_, _, exported_fds) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, pix1),
    );
    close_raw_fds(&exported_fds);
    assert!(
        drain_events_raw(instance).is_empty(),
        "DRI3 import and export produce no host frame"
    );

    // First GPU Present switches from FRAME to BUFFER -> full-surface damage (8x6).
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, top, pix1, 100, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (ev1, dmg1) = wait_for_buffer_event(instance);
    let d1 = unsafe { ev1.payload.buffer };
    assert_eq!(d1.width, 8);
    assert_eq!(d1.height, 6);
    assert_eq!(d1.render_device_id, expected_rdev);
    assert_eq!(d1.device_generation, 11);
    assert_eq!(d1.present_serial, 100);
    assert_ne!(d1.present_id, 0);
    assert_eq!(dmg1.len(), 1);
    assert_eq!(
        (dmg1[0].x, dmg1[0].y, dmg1[0].width, dmg1[0].height),
        (0, 0, 8, 6)
    );
    settle_event(instance, &ev1);

    // Second GPU Present: update={(0,0,2,2),(4,0,2,2)}, valid=None, offset=(1,0).
    // Expected canonical damage: (1,0,2,2) and (5,0,2,2).
    let update_reg = client.base | 20;
    client.create_region(
        instance,
        xfixes_major,
        update_reg,
        &[(0, 0, 2, 2), (4, 0, 2, 2)],
    );
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, top, pix2, 101, 0, update_reg, 1, 0, 0, 0, 0, 0,
        ),
    );
    // Wait until the BUFFER is queued without consuming it, then test H+B-1,
    // the old BUFFER capacity H+120, and the exact H+B boundary through the
    // public C layout with sentinel bytes around the record.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        let (code, before, after, _) = next_raw_capacity(instance, EVENT_H + BUFFER_B - 1);
        if code == V2_LIMIT {
            assert_eq!(
                before, after,
                "H+B-1 leaves output, tag and fd slots intact"
            );
            break;
        }
        assert_eq!(code, V2_AGAIN, "unexpected code {code}");
        assert!(
            Instant::now() < deadline,
            "timed out waiting for queued BUFFER"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let (code, before, after, _) = next_raw_capacity(instance, EVENT_H + 120);
    assert_eq!(code, V2_LIMIT, "old BUFFER capacity stays LIMIT");
    assert_eq!(
        before, after,
        "old capacity leaves output and fd slots intact"
    );
    // Exact capacity H+B succeeds even though H+B < H+B+2*R.
    let exact = EVENT_H + BUFFER_B;
    let (code, before, after, ev2) = next_raw_capacity(instance, exact);
    assert_eq!(code, V2_OK);
    assert_eq!(
        after[exact..],
        before[exact..],
        "exact capacity writes no byte past H+B"
    );
    assert_eq!(ev2.header.tag, EVENT_V2_BUFFER);
    assert_eq!(ev2.header.flags, 0);
    assert_eq!(ev2.header.request_id, 0);
    assert_eq!(ev2.header.status, V2_OK);
    assert_eq!(ev2.header.payload_size as usize, BUFFER_B + 2 * DAMAGE_R);
    let d2 = unsafe { ev2.payload.buffer };
    assert_eq!(d2.size as usize, BUFFER_B);
    assert_eq!(d2.abi_version, 2);
    assert_eq!(d2.damage_count, 2);
    assert_eq!(d2.color_model, COLOR_MODEL_RGB);
    assert_eq!(d2.color_range, COLOR_RANGE_FULL);
    assert_eq!(d2.present_serial, 101);
    assert_ne!(d2.present_id, d1.present_id);
    assert_ne!(d2.token, d1.token);
    assert_eq!(ev2.header.fd_count, d2.fd_count);
    assert!(ev2.header.fd_count >= 1);
    for index in 0..ev2.header.fd_count as usize {
        assert!(
            fd_is_open(ev2.header.fds[index]),
            "exact H+B transferred the snapshot fd slots"
        );
    }
    if d2.sync_mode == SYNC_MODE_SYNC_FILE {
        assert!(d2.acquire_sync_fd_index < ev2.header.fd_count);
    } else {
        assert_eq!(d2.acquire_sync_fd_index, u32::MAX);
    }
    let dmg2 = unsafe { std::slice::from_raw_parts(d2.damage, 2).to_vec() };
    assert_eq!(
        dmg2.iter()
            .map(|r| (r.x, r.y, r.width, r.height))
            .collect::<Vec<_>>(),
        vec![(1, 0, 2, 2), (5, 0, 2, 2)]
    );
    // Inspect the snapshot pixels: green at (1,0), blue at (0,0), red child preserved at (2,3).
    let snap_bytes = read_fd_bytes(ev2.header.fds[d2.plane_fd_index[0] as usize], 8 * 6 * 4);
    let px = |x: usize, y: usize| -> u32 {
        let i = (y * 8 + x) * 4;
        u32::from_le_bytes([
            snap_bytes[i],
            snap_bytes[i + 1],
            snap_bytes[i + 2],
            snap_bytes[i + 3],
        ])
    };
    assert_eq!(
        px(1, 0) & 0x00ff_ffff,
        0x0000_ff00,
        "updated pixel is green"
    );
    assert_eq!(
        px(5, 0) & 0x00ff_ffff,
        0x0000_ff00,
        "second update rect is green"
    );
    assert_eq!(
        px(0, 0) & 0x00ff_ffff,
        0x0000_00ff,
        "uncovered pixel stays blue"
    );
    assert_eq!(
        px(2, 3) & 0x00ff_ffff,
        0x00ff_0000,
        "child red block preserved"
    );
    // Consumed once.
    assert_eq!(next_with_capacity(instance, EVENT_H + BUFFER_B).0, V2_AGAIN);
    settle_event(instance, &ev2);

    // Same pixmap + same serial again -> new present_id, new frame_sequence, new token.
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, top, pix2, 101, 0, update_reg, 1, 0, 0, 0, 0, 0,
        ),
    );
    let (ev3, _) = wait_for_buffer_event(instance);
    let d3 = unsafe { ev3.payload.buffer };
    assert_ne!(d3.present_id, d2.present_id);
    assert_ne!(d3.token, d2.token);
    assert!(ev3.header.frame_sequence > ev2.header.frame_sequence);
    // Mutating the source fd does not mutate the already-delivered snapshot.
    {
        let mut f = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(green_fd.as_raw_fd()) });
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(&[0x55; 8 * 6 * 4]).unwrap();
    }
    let snap3 = read_fd_bytes(ev3.header.fds[d3.plane_fd_index[0] as usize], 8 * 6 * 4);
    let p3_1_0 = u32::from_le_bytes([snap3[4], snap3[5], snap3[6], snap3[7]]);
    assert_eq!(
        p3_1_0 & 0x00ff_ffff,
        0x0000_ff00,
        "delivered snapshot is immutable"
    );
    settle_event(instance, &ev3);

    // HIDE retires delivered tokens and drops undelivered candidates.
    client.unmap_window(instance, top);
    pump(instance);
    let hidden = drain_and_settle(instance);
    assert!(hidden
        .iter()
        .any(|e| e.header.tag == EVENT_TAG_SURFACE_HIDE));
    client.destroy_window(instance, top);
    pump(instance);
    let destroyed = drain_and_settle(instance);
    assert!(destroyed
        .iter()
        .any(|e| e.header.tag == EVENT_TAG_SURFACE_DESTROY));

    teardown(instance);
}

#[test]
fn buffer_and_readback_origins_follow_window_creator() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        11,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let (mut owner, owner_ref) = Client::connect_ref(instance, order);
    let top = owner.base | 1;
    owner.create_window(instance, top, ROOT_WINDOW, 0, 0, 8, 6);
    owner.map_window(instance, top);
    pump(instance);
    let initial = drain_and_settle_with_origin(instance);
    let (_, upsert_origin) = initial
        .iter()
        .find(|(event, _)| event.header.tag == EVENT_TAG_SURFACE_UPSERT)
        .expect("map queues UPSERT");
    let window_generation = upsert_origin.window_generation;
    assert_ne!(window_generation, 0);
    assert_eq!(upsert_origin.window_owner_ref, owner_ref.connection_ref);
    assert_eq!(upsert_origin.request_client_ref, 0);
    let (first_frame, first_origin) = initial
        .iter()
        .find(|(event, _)| event.header.tag == EVENT_V2_FRAME)
        .expect("map queues a software frame");
    assert_eq!(first_origin.window_generation, window_generation);
    assert_eq!(first_origin.window_owner_ref, owner_ref.connection_ref);
    assert_eq!(first_origin.request_client_ref, 0);
    assert_eq!(first_frame.header.object_generation, window_generation);

    let (mut drawer, drawer_ref) = Client::connect_ref(instance, order);
    assert_ne!(drawer_ref.connection_ref, owner_ref.connection_ref);
    let (_, dmajor, _, _) = drawer.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = drawer.query_extension(instance, b"Present");
    drawer.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    drawer.reply(instance, &version_u32_request(order, pmajor, 1, 2));

    let native_pixmap = drawer.base | 10;
    let native_fd = memfd_with_pixels(&vec![0x0000_00ffu32; 8 * 6]);
    drawer.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            native_pixmap,
            top,
            1,
            8,
            6,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[native_fd.as_raw_fd()],
    );
    drawer.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            top,
            native_pixmap,
            77,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (buffer_event, buffer_origin) = wait_for_tag_with_origin(instance, EVENT_V2_BUFFER);
    assert_eq!(buffer_event.header.object_generation, window_generation);
    assert_eq!(buffer_origin.window_generation, window_generation);
    assert_eq!(buffer_origin.window_owner_ref, owner_ref.connection_ref);
    assert_eq!(buffer_origin.request_client_ref, 0);
    settle_event(instance, &buffer_event);

    set_test_source_outcome(Some(SourceOutcome::CpuReadback));
    let fallback_pixmap = drawer.base | 11;
    let fallback_fd = memfd_with_pixels(&vec![0x0000_ff00u32; 8 * 6]);
    drawer.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            fallback_pixmap,
            top,
            1,
            8,
            6,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fallback_fd.as_raw_fd()],
    );
    set_test_source_outcome(None);
    drawer.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            top,
            fallback_pixmap,
            78,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (frame_event, frame_origin) = wait_for_tag_with_origin(instance, EVENT_V2_FRAME);
    assert_eq!(frame_event.header.object_generation, window_generation);
    assert_eq!(frame_origin.window_generation, window_generation);
    assert_eq!(frame_origin.window_owner_ref, owner_ref.connection_ref);
    assert_eq!(frame_origin.request_client_ref, 0);
    assert!(frame_event.header.frame_sequence > first_frame.header.frame_sequence);
    settle_event(instance, &frame_event);

    teardown(instance);
}

// ================================================================ C-X03-BUDGET

#[test]
fn budget_dedups_unique_allocations_tracks_release_fences_and_bounds_snapshots() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [
        format_entry(FORMAT_XRGB8888, 1, MODIFIER_LINEAR, SYNC_MODE_SYNC_FILE),
        format_entry(FORMAT_XRGB8888, 2, MODIFIER_LINEAR, SYNC_MODE_SYNC_FILE),
    ];
    let limit: u64 = 16_384;
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        limit,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));

    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 64, 32);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    // Allocation of length L=16384 shared across 2 planes: charged once (L).
    let alloc_l = memfd_with_len(limit as usize, 0x11);
    let pix1 = client.base | 10;
    let pix_alias = client.base | 11;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix1,
            win,
            2,
            64,
            32,
            [256, 256, 0, 0],
            [0, 8192, 0, 0],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[alloc_l.as_raw_fd(), alloc_l.as_raw_fd()],
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        limit,
        "two planes on one object charged once"
    );

    // Alias import of same kernel object does not recharge.
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_alias,
            win,
            1,
            64,
            32,
            [256, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[alloc_l.as_raw_fd()],
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        limit,
        "alias import keeps single charge"
    );

    // Second distinct allocation of length A=4096 exceeds L -> BadAlloc (11).
    let alloc_a = memfd_with_len(4096, 0x22);
    let pix_over = client.base | 12;
    let err = client.expect_error_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_over,
            win,
            1,
            32,
            32,
            [128, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[alloc_a.as_raw_fd()],
    );
    assert_eq!(err.code, 11, "BadAlloc when total exceeds max_buffer_bytes");

    // Plane extent out of bounds -> BadValue (2); unsupported modifier -> BadMatch (8).
    let small = memfd_with_len(128, 0);
    assert_eq!(
        client
            .expect_error_with_fds(
                instance,
                &dri3_pixmap_from_buffers_request(
                    order,
                    dmajor,
                    client.base | 13,
                    win,
                    1,
                    64,
                    32,
                    [256, 0, 0, 0],
                    [0; 4],
                    24,
                    32,
                    MODIFIER_LINEAR,
                ),
                &[small.as_raw_fd()],
            )
            .code,
        2
    );
    assert_eq!(
        client
            .expect_error_with_fds(
                instance,
                &dri3_pixmap_from_buffers_request(
                    order,
                    dmajor,
                    client.base | 14,
                    win,
                    1,
                    32,
                    32,
                    [128, 0, 0, 0],
                    [0; 4],
                    24,
                    32,
                    999,
                ),
                &[alloc_a.as_raw_fd()],
            )
            .code,
        8
    );

    // Freeing one alias does not refund; freeing both refunds to 0.
    client.free_pixmap(instance, pix1);
    assert_eq!(test_gpu_metrics(instance).0, limit);
    client.free_pixmap(instance, pix_alias);
    assert_eq!(test_gpu_metrics(instance).0, 0);

    // Now import a 4096-byte source, Present a 32x32 (4096-byte) surface, and return the
    // BUFFER token with an unready release fence: charge stays until the fence signals.
    let win_small = client.base | 20;
    client.create_window(instance, win_small, ROOT_WINDOW, 0, 0, 32, 32);
    client.map_window(instance, win_small);
    pump(instance);
    drain_and_settle(instance);
    let pix_small = client.base | 21;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_small,
            win_small,
            1,
            32,
            32,
            [128, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[alloc_a.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win_small, pix_small, 1, 0, 0, 0, 0, 0, 0, 0, 0,
        ),
    );
    let (buf_ev, _) = wait_for_buffer_event(instance);
    let desc = unsafe { buf_ev.payload.buffer };
    close_raw_fds(&buf_ev.header.fds[..buf_ev.header.fd_count as usize]);
    client.free_pixmap(instance, pix_small);
    // Snapshot is still charged (4096 bytes). Return token with an unready pipe as release fence.
    let rel_read = memfd_with_len(4, 0);
    let rel_fd = rel_read.as_raw_fd();
    set_test_release_fence(rel_fd);
    assert_eq!(
        xsv_buffer_done_v2(
            instance,
            desc.token,
            BUFFER_PRESENTED,
            rel_read.into_raw_fd()
        ),
        V2_OK
    );
    pump(instance);
    // Unmapping drops the retained window backing; only the unready release
    // fence keeps the snapshot charged from here (C-X03-BUDGET).
    client.unmap_window(instance, win_small);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        4096,
        "unready release fence keeps snapshot charged"
    );
    // Fill remaining 12288 bytes -> another 4096-byte import fails BadAlloc until release fence signals.
    let filler = memfd_with_len(12_288, 0x33);
    let pix_fill = client.base | 22;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_fill,
            win_small,
            1,
            32,
            96,
            [128, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[filler.as_raw_fd()],
    );
    assert_eq!(test_gpu_metrics(instance).0, limit);
    let extra = memfd_with_len(4096, 0x44);
    assert_eq!(
        client
            .expect_error_with_fds(
                instance,
                &dri3_pixmap_from_buffers_request(
                    order,
                    dmajor,
                    client.base | 23,
                    win_small,
                    1,
                    32,
                    32,
                    [128, 0, 0, 0],
                    [0; 4],
                    24,
                    32,
                    MODIFIER_LINEAR,
                ),
                &[extra.as_raw_fd()],
            )
            .code,
        11
    );
    // Signal release fence -> snapshot reaped -> import now succeeds.
    settle_test_release_fence(rel_fd);
    pump(instance);
    assert_eq!(test_gpu_metrics(instance).0, 12_288);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            client.base | 24,
            win_small,
            1,
            32,
            32,
            [128, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[extra.as_raw_fd()],
    );
    assert_eq!(test_gpu_metrics(instance).0, limit);
    teardown(instance);
}

#[test]
fn snapshot_capacity_boundary_rejects_first_oversized_reservation_and_bounds_concurrency() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    // TC-X03 exact boundary: S = F = 8_294_400 (1920x1080x4), L = 15 MiB -> L - S < F -> BadAlloc.
    let l_15mib: u64 = 15 * 1024 * 1024;
    let mut cfg = base_config(COOKIE);
    cfg.root_width = 1920;
    cfg.root_height = 1080;
    cfg.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    cfg.formats = formats.as_ptr();
    cfg.format_count = formats.len() as u32;
    cfg.max_buffer_bytes = l_15mib;
    cfg.max_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&cfg, &gpu, &mut instance), V2_OK);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));

    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 1920, 1080);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let src_bytes: usize = 1920 * 1080 * 4;
    assert_eq!(src_bytes, 8_294_400);
    let src = memfd_with_len(src_bytes, 0);
    let pix = client.base | 2;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            1920,
            1080,
            [1920 * 4, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[src.as_raw_fd()],
    );
    assert_eq!(test_gpu_metrics(instance).0, src_bytes as u64);
    let err = client.expect_error(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    assert_eq!(
        err.code, 11,
        "first snapshot reservation exceeds 15 MiB -> BadAlloc"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "no BUFFER on rejected Present"
    );
    teardown(instance);

    // Concurrency boundary: S = F = 4096, L = 12288 -> floor((12288 - 4096) / 4096) = 2 snapshots.
    let inst2 = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        2,
        12_288,
        64,
    );
    let mut c2 = Client::connect(inst2, order);
    let (_, dm2, _, _) = c2.query_extension(inst2, b"DRI3");
    let (_, pm2, _, _) = c2.query_extension(inst2, b"Present");
    c2.reply(inst2, &version_u32_request(order, dm2, 1, 2));
    c2.reply(inst2, &version_u32_request(order, pm2, 1, 2));
    let w2 = c2.base | 1;
    c2.create_window(inst2, w2, ROOT_WINDOW, 0, 0, 32, 32);
    c2.map_window(inst2, w2);
    pump(inst2);
    drain_and_settle(inst2);
    let s2 = memfd_with_len(4096, 0x77);
    let p2 = c2.base | 2;
    c2.send_with_fds(
        inst2,
        &dri3_pixmap_from_buffers_request(
            order,
            dm2,
            p2,
            w2,
            1,
            32,
            32,
            [128, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[s2.as_raw_fd()],
    );
    c2.send(
        inst2,
        &present_pixmap_request(order, pm2, w2, p2, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (b1, _) = wait_for_buffer_event(inst2);
    c2.send(
        inst2,
        &present_pixmap_request(order, pm2, w2, p2, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (b2, _) = wait_for_buffer_event(inst2);
    assert_eq!(
        test_gpu_metrics(inst2).2,
        2,
        "two full-surface GPU copies recorded"
    );
    // Third concurrent snapshot must fail BadAlloc while both leases remain held.
    assert_eq!(
        c2.expect_error(
            inst2,
            &present_pixmap_request(order, pm2, w2, p2, 3, 0, 0, 0, 0, 0, 0, 0, 0),
        )
        .code,
        11
    );
    settle_event(inst2, &b1);
    settle_event(inst2, &b2);
    teardown(inst2);
}

// ================================================================ C-X03-FALLBACK

#[test]
fn source_outcomes_and_on_demand_buffer_fallback_lifecycle() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));

    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 16, 16);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let import_with = |client: &mut Client, pid: u32, outcome: SourceOutcome, color: u32| {
        set_test_source_outcome(Some(outcome));
        let fd = memfd_with_pixels(&vec![color; 16 * 16]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pid,
                win,
                1,
                16,
                16,
                [64, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
        set_test_source_outcome(None);
    };

    // 1. Native -> BUFFER.
    let p_native = client.base | 10;
    import_with(&mut client, p_native, SourceOutcome::Native, 0x0011_2233);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_native, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (ev_native, _) = wait_for_buffer_event(instance);
    settle_event(instance, &ev_native);

    // 2. GpuCopy -> BUFFER (at most one source copy counted).
    let p_copy = client.base | 11;
    import_with(&mut client, p_copy, SourceOutcome::GpuCopy, 0x0022_3344);
    let before_copies = test_gpu_metrics(instance).3;
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_copy, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (ev_copy, _) = wait_for_buffer_event(instance);
    assert_eq!(test_gpu_metrics(instance).3, before_copies + 1);
    settle_event(instance, &ev_copy);

    // 3. CpuReadback -> FRAME (one CPU readback counted).
    let p_cpu = client.base | 12;
    import_with(&mut client, p_cpu, SourceOutcome::CpuReadback, 0x0033_4455);
    let before_rb = test_gpu_metrics(instance).4;
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_cpu, 3, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (ev_cpu, pixels_cpu, _) = wait_for_frame_event(instance);
    assert_eq!(test_gpu_metrics(instance).4, before_rb + 1);
    assert_eq!(
        u32::from_le_bytes([pixels_cpu[0], pixels_cpu[1], pixels_cpu[2], pixels_cpu[3]])
            & 0x00ff_ffff,
        0x0033_4455
    );
    // Calling fallback on a FRAME token is INVALID.
    let frame_token = unsafe { ev_cpu.payload.frame.token };
    let mut seq_out = 99u64;
    assert_eq!(
        xsv_buffer_fallback_v2(instance, frame_token, &mut seq_out),
        V2_INVALID
    );
    assert_eq!(seq_out, 99);
    settle_event(instance, &ev_cpu);

    // 4. Unreadable -> BadMatch (8), no frame.
    let p_bad = client.base | 13;
    import_with(&mut client, p_bad, SourceOutcome::Unreadable, 0x0044_5566);
    assert_eq!(
        client
            .expect_error(
                instance,
                &present_pixmap_request(order, pmajor, win, p_bad, 4, 0, 0, 0, 0, 0, 0, 0, 0),
            )
            .code,
        8
    );
    assert!(drain_events_raw(instance).is_empty());

    // 5. On-demand fallback with blocked acquire: AGAIN -> other client works -> release -> OK -> FRAME.
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_native, 5, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (ev_blocked, _) = wait_for_buffer_event(instance);
    set_test_block_snapshot_acquire(false);
    let blocked_desc = unsafe { ev_blocked.payload.buffer };
    assert_eq!(blocked_desc.sync_mode, SYNC_MODE_SYNC_FILE);
    assert_eq!(blocked_desc.acquire_sync_fd_index, 1);
    assert_eq!(ev_blocked.header.fd_count, 2);

    // Null output pointer -> INVALID; unknown token -> NOT_FOUND.
    assert_eq!(
        xsv_buffer_fallback_v2(instance, blocked_desc.token, std::ptr::null_mut()),
        V2_INVALID
    );
    assert_eq!(
        xsv_buffer_fallback_v2(instance, 0xdead_beef, &mut seq_out),
        V2_NOT_FOUND
    );
    // First call registers once and returns AGAIN without touching seq_out.
    seq_out = 777;
    assert_eq!(
        xsv_buffer_fallback_v2(instance, blocked_desc.token, &mut seq_out),
        V2_AGAIN
    );
    assert_eq!(seq_out, 777);
    // Second call reuses the same pending readback.
    assert_eq!(
        xsv_buffer_fallback_v2(instance, blocked_desc.token, &mut seq_out),
        V2_AGAIN
    );
    // Other connection stays responsive while fallback waits.
    let mut other = Client::connect(instance, order);
    assert_eq!(other.get_geometry(instance, ROOT_WINDOW), (320, 240));
    // Release acquire -> dispatch completes readback -> fallback returns OK with new sequence.
    release_test_snapshot_acquires();
    let fallback_deadline = Instant::now() + Duration::from_secs(2);
    let fallback_status = loop {
        pump(instance);
        let status = xsv_buffer_fallback_v2(instance, blocked_desc.token, &mut seq_out);
        if status != V2_AGAIN {
            break status;
        }
        assert!(
            Instant::now() < fallback_deadline,
            "fallback readback did not complete"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(fallback_status, V2_OK);
    assert!(seq_out > ev_blocked.header.frame_sequence);
    // Calling fallback again on the same token -> NOT_FOUND.
    assert_eq!(
        xsv_buffer_fallback_v2(instance, blocked_desc.token, &mut seq_out),
        V2_NOT_FOUND
    );
    let (fb_frame, fb_pixels, fb_dmg) = wait_for_frame_event(instance);
    assert_eq!(fb_frame.header.frame_sequence, seq_out);
    assert_eq!(fb_dmg.len(), 1);
    assert_eq!(
        (fb_dmg[0].x, fb_dmg[0].y, fb_dmg[0].width, fb_dmg[0].height),
        (0, 0, 16, 16)
    );
    assert_eq!(
        u32::from_le_bytes([fb_pixels[0], fb_pixels[1], fb_pixels[2], fb_pixels[3]]) & 0x00ff_ffff,
        0x0011_2233
    );
    settle_event(instance, &fb_frame);
    // Original BUFFER token still settles cleanly.
    settle_event(instance, &ev_blocked);

    // 6. 30-second fallback deadline -> cached INVALID terminal, no FRAME produced.
    let used_before_timeout = test_gpu_metrics(instance).0;
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_native, 6, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (ev_timeout, _) = wait_for_buffer_event(instance);
    set_test_block_snapshot_acquire(false);
    let td = unsafe { ev_timeout.payload.buffer };
    assert_eq!(
        xsv_buffer_fallback_v2(instance, td.token, &mut seq_out),
        V2_AGAIN
    );
    set_test_monotonic_clock_ns(instance, 31_000_000_001);
    pump(instance);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, td.token, &mut seq_out),
        V2_INVALID
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "timed-out fallback emits no FRAME"
    );
    let count = ev_timeout.header.fd_count as usize;
    close_raw_fds(&ev_timeout.header.fds[..count]);
    assert_eq!(
        xsv_buffer_done_v2(instance, td.token, BUFFER_DROPPED, -1),
        V2_OK
    );
    pump(instance);
    // Withdraw both the window backing reference and the returned token while
    // the acquire fence is still unsignalled: the cancelled snapshot must stay
    // charged until the fence actually signals (C-X03-BUDGET, review
    // 5026226175).
    client.unmap_window(instance, win);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        used_before_timeout + 16 * 16 * 4,
        "window and token removal without acquire signal keeps the snapshot and its base reader charged"
    );
    release_test_snapshot_acquires();
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        used_before_timeout - 16 * 16 * 4,
        "the cancelled snapshot is reclaimed only after its acquire settles"
    );
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    // 7. Newer content makes an in-flight fallback STALE with no late FRAME.
    set_test_monotonic_clock_ns(instance, 40_000_000_000);
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_native, 7, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (ev_stale, _) = wait_for_buffer_event(instance);
    set_test_block_snapshot_acquire(false);
    let sd = unsafe { ev_stale.payload.buffer };
    assert_eq!(
        xsv_buffer_fallback_v2(instance, sd.token, &mut seq_out),
        V2_AGAIN
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_copy, 8, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (ev_newer, _) = wait_for_buffer_event(instance);
    release_test_snapshot_acquires();
    pump(instance);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, sd.token, &mut seq_out),
        V2_STALE
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "stale fallback emits no late FRAME"
    );
    settle_event(instance, &ev_stale);
    settle_event(instance, &ev_newer);

    teardown(instance);
}

// ========================================= Present wait/idle fence & options

#[test]
fn present_wait_fence_idle_fence_options_and_timeline_pixmap_synced() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF | PROFILE_PRESENT_TIMELINE,
        &formats,
        render_file.as_raw_fd(),
        5,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let mut other = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, smajor, _, _) = client.query_extension(instance, b"SYNC");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
    client.reply(instance, &sync_initialize_request(order, smajor, 3, 1));

    let win_a = client.base | 1;
    let win_b = client.base | 2;
    client.create_window(instance, win_a, ROOT_WINDOW, 0, 0, 8, 8);
    client.create_window(instance, win_b, ROOT_WINDOW, 20, 0, 8, 8);
    client.map_window(instance, win_a);
    client.map_window(instance, win_b);
    pump(instance);
    drain_and_settle(instance);

    let pix_a = client.base | 10;
    let pix_b = client.base | 11;
    let fd_a = memfd_with_pixels(&vec![0x00aa_0000u32; 64]);
    let fd_b = memfd_with_pixels(&vec![0x0000_bb00u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_a,
            win_a,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd_a.as_raw_fd()],
    );
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_b,
            win_b,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd_b.as_raw_fd()],
    );

    // Present options gating: at Present 1.0, Suboptimal(8) -> BadValue.
    client.reply(instance, &version_u32_request(order, pmajor, 1, 0));
    assert_eq!(
        client
            .expect_error(
                instance,
                &present_pixmap_request(order, pmajor, win_a, pix_a, 1, 0, 0, 0, 0, 0, 0, 8, 0),
            )
            .code,
        2
    );
    // At Present 1.4, None(0), Copy(2), Suboptimal(8) accepted; unknown bit 4 -> BadValue.
    client.reply(instance, &version_u32_request(order, pmajor, 1, 4));
    assert_eq!(
        client
            .expect_error(
                instance,
                &present_pixmap_request(order, pmajor, win_a, pix_a, 2, 0, 0, 0, 0, 0, 0, 4, 0),
            )
            .code,
        2
    );

    // Select CompleteNotify(2) | IdleNotify(4) on win_a.
    let eid = client.base | 30;
    client.send(
        instance,
        &present_select_input_request(order, pmajor, eid, win_a, 2 | 4),
    );

    // Create wait_fence (via DRI3.FenceFromFD backed by a shared X fence)
    // and idle_fence (via SYNC.CreateFence).
    let wf_read = shared_x_fence(false);
    let wait_fence = client.base | 40;
    let idle_fence = client.base | 41;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win_a, wait_fence, false),
        &[wf_read.as_raw_fd()],
    );
    // FDFromFence exports a live descriptor.
    let (_, _, exported_fence_fds) = client.reply_with_fds(
        instance,
        &dri3_fd_from_fence_request(order, dmajor, win_a, wait_fence),
    );
    assert_eq!(exported_fence_fds.len(), 1);
    close_raw_fds(&exported_fence_fds);
    client.send(
        instance,
        &sync_create_fence_request(order, smajor, win_a, idle_fence, false),
    );

    // Queue Present on win_a with untriggered wait_fence, followed by another Present on win_a,
    // and a ready Present on win_b.
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win_a, pix_a, 50, 0, 0, 0, 0, wait_fence, idle_fence, 8, 0,
        ),
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win_a, pix_b, 51, 0, 0, 0, 0, 0, 0, 2, 0),
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win_b, pix_b, 60, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    // Wait past one tick: win_b produces its BUFFER, while win_a produces nothing and stays black.
    let (ev_b, _) = wait_for_buffer_event(instance);
    assert_eq!(
        ev_b.header.xid, win_b,
        "other target proceeds while win_a waits"
    );
    settle_event(instance, &ev_b);
    // Both connections remain responsive while win_a is waiting.
    assert_eq!(client.get_geometry(instance, win_a), (8, 8));
    assert_eq!(other.get_geometry(instance, ROOT_WINDOW), (320, 240));
    assert!(
        client.try_read_packet(40).is_none(),
        "no Present events before wait_fence triggers"
    );
    assert_eq!(
        client.get_image_pixels(instance, win_a, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0
    );

    // Trigger wait_fence: both queued Presents on win_a commit in order; Idle + Complete arrive;
    // idle_fence is now triggered.
    trigger_shared_fence(&wf_read);
    let (ev_a, _) = wait_for_buffer_event(instance);
    assert_eq!(ev_a.header.xid, win_a);
    settle_event(instance, &ev_a);
    let mut saw_idle_50 = false;
    let mut saw_complete_50 = false;
    let mut saw_complete_51 = false;
    for _ in 0..8 {
        let Some(pkt) = client.try_read_packet(50) else {
            break;
        };
        if pkt[0] == 35 {
            match decode_present_event(order, pmajor, &pkt).expect("present event") {
                PresentEvent::Idle(idle) if idle.serial == 50 => {
                    assert_eq!(idle.idle_fence, idle_fence);
                    saw_idle_50 = true;
                }
                PresentEvent::Complete(comp) if comp.serial == 50 => {
                    assert_eq!(comp.mode, 0, "Complete mode is Copy");
                    saw_complete_50 = true;
                }
                PresentEvent::Complete(comp) if comp.serial == 51 => {
                    saw_complete_51 = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_idle_50 && saw_complete_50 && saw_complete_51);
    let (_, qf) = client.reply(
        instance,
        &sync_query_fence_request(order, smajor, idle_fence),
    );
    assert_eq!(qf[8], 1, "idle_fence triggered");

    // Unselect IdleNotify: idle_fence still triggers even when IdleNotify is not selected.
    client.send(
        instance,
        &sync_reset_fence_request(order, smajor, idle_fence),
    );
    client.send(
        instance,
        &present_select_input_request(order, pmajor, eid, win_a, 0),
    );
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win_a, pix_a, 52, 0, 0, 0, 0, 0, idle_fence, 0, 0,
        ),
    );
    let (ev_a2, _) = wait_for_buffer_event(instance);
    settle_event(instance, &ev_a2);
    let (_, qf2) = client.reply(
        instance,
        &sync_query_fence_request(order, smajor, idle_fence),
    );
    assert_eq!(qf2[8], 1, "idle_fence triggers without IdleNotify selected");

    // Timeline PixmapSynced: import acquire & release syncobjs, wait for acquire point 3,
    // signal release point 7 on commit.
    let acq_r = memfd_with_len(4, 0);
    let rel_r = memfd_with_len(4, 0);
    set_test_syncobj_fd(acq_r.as_raw_fd());
    set_test_syncobj_fd(rel_r.as_raw_fd());
    let acq_obj = client.base | 60;
    let rel_obj = client.base | 61;
    // Foreign syncobj fails BadMatch (8).
    set_test_syncobj_foreign(true);
    assert_eq!(
        client
            .expect_error_with_fds(
                instance,
                &dri3_import_syncobj_request(order, dmajor, client.base | 59, win_a),
                &[acq_r.as_raw_fd()],
            )
            .code,
        8
    );
    set_test_syncobj_foreign(false);
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, acq_obj, win_a),
        &[acq_r.as_raw_fd()],
    );
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, rel_obj, win_a),
        &[rel_r.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_synced_request(
            order, pmajor, win_a, pix_a, 70, acq_obj, rel_obj, 3, 7, 0, 0,
        ),
    );
    std::thread::sleep(Duration::from_millis(25));
    pump(instance);
    assert!(
        drain_events_raw(instance).is_empty(),
        "PixmapSynced waits until acquire_point >= 3"
    );
    assert_eq!(test_syncobj_point(instance, rel_obj), Some(0));
    assert!(set_test_syncobj_point(instance, acq_obj, 3));
    let (ev_sync, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { ev_sync.payload.buffer.present_serial }, 70);
    assert_eq!(test_syncobj_point(instance, rel_obj), Some(7));
    settle_event(instance, &ev_sync);
    client.send(instance, &dri3_free_syncobj_request(order, dmajor, acq_obj));
    client.send(instance, &dri3_free_syncobj_request(order, dmajor, rel_obj));

    teardown(instance);
}

// ==================================================== SYNC 3.1 parked waits

#[test]
fn sync_await_parks_without_blocking_other_clients_executes_in_order_and_enforces_deadline() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 10_000_000_000);
    let order = ByteOrder::Little;
    let mut a = Client::connect(instance, order);
    let mut b = Client::connect(instance, order);
    let (_, smajor, _, _) = a.query_extension(instance, b"SYNC");
    a.reply(instance, &sync_initialize_request(order, smajor, 3, 1));
    b.reply(instance, &sync_initialize_request(order, smajor, 3, 1));

    // Counter lifecycle: create, query, change, await (positive comparison), wake via set.
    let counter = a.base | 1;
    a.send(
        instance,
        &sync_create_counter_request(order, smajor, counter, 5),
    );
    let (_, qc) = a.reply(
        instance,
        &sync_query_counter_request(order, smajor, counter),
    );
    assert_eq!(order.u32([qc[12], qc[13], qc[14], qc[15]]), 5);
    a.send(
        instance,
        &sync_change_counter_request(order, smajor, counter, 2),
    );
    let (_, qc2) = a.reply(
        instance,
        &sync_query_counter_request(order, smajor, counter),
    );
    assert_eq!(order.u32([qc2[12], qc2[13], qc2[14], qc2[15]]), 7);
    a.send(
        instance,
        &sync_set_counter_request(order, smajor, counter, 50),
    );
    let (_, qc3) = a.reply(
        instance,
        &sync_query_counter_request(order, smajor, counter),
    );
    assert_eq!(order.u32([qc3[12], qc3[13], qc3[14], qc3[15]]), 50);

    // AwaitFence with untriggered pipe-backed DRI3 fence parks A, buffers subsequent GetGeometry,
    // while B continues to be served.
    let (_, dmajor, _, _) = a.query_extension(instance, b"DRI3");
    a.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    let f_read = shared_x_fence(false);
    let fence = a.base | 2;
    a.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, ROOT_WINDOW, fence, false),
        &[f_read.as_raw_fd()],
    );
    let _await_seq = a.send_raw(&sync_await_fence_request(order, smajor, &[fence]));
    let geom_seq = a.send_raw(&wire_request(order, 14, 0, &order.put_u32(ROOT_WINDOW)));
    pump(instance);
    // A's GetGeometry is parked; B is served normally.
    assert!(
        a.try_read_packet(30).is_none(),
        "parked client A does not execute GetGeometry yet"
    );
    assert_eq!(b.get_geometry(instance, ROOT_WINDOW), (320, 240));
    // Signal pipe -> A wakes and executes parked GetGeometry at its original sequence.
    trigger_shared_fence(&f_read);
    pump(instance);
    let reply = a.read_packet();
    assert_eq!(reply[0], 1);
    assert_eq!(order.u16([reply[2], reply[3]]), geom_seq);

    // Untriggered Await hits 30s deadline -> BadImplementation (17) at original Await sequence,
    // followed by parked GetGeometry reply.
    let await_seq2 = a.send_raw(&sync_await_request(order, smajor, &[(counter, 0, 100, 2)]));
    let geom_seq2 = a.send_raw(&wire_request(order, 14, 0, &order.put_u32(ROOT_WINDOW)));
    pump(instance);
    assert!(a.try_read_packet(30).is_none());
    set_test_monotonic_clock_ns(instance, 40_000_000_001);
    pump(instance);
    let err_pkt = a.read_packet();
    assert_eq!(err_pkt[0], 0, "deadline ends with error");
    assert_eq!(err_pkt[1], 17, "BadImplementation");
    assert_eq!(order.u16([err_pkt[2], err_pkt[3]]), await_seq2);
    let geom_reply = a.read_packet();
    assert_eq!(geom_reply[0], 1);
    assert_eq!(order.u16([geom_reply[2], geom_reply[3]]), geom_seq2);

    // Destroying a counter / fence cleans up cleanly.
    let sync_fence = a.base | 3;
    a.send(
        instance,
        &sync_create_fence_request(order, smajor, ROOT_WINDOW, sync_fence, false),
    );
    let (_, qf0) = a.reply(
        instance,
        &sync_query_fence_request(order, smajor, sync_fence),
    );
    assert_eq!(qf0[8], 0, "newly created fence is not triggered");
    a.send(
        instance,
        &sync_trigger_fence_request(order, smajor, sync_fence),
    );
    let (_, qf1) = a.reply(
        instance,
        &sync_query_fence_request(order, smajor, sync_fence),
    );
    assert_eq!(qf1[8], 1, "triggered fence reports triggered");
    a.send(
        instance,
        &sync_destroy_fence_request(order, smajor, sync_fence),
    );
    a.send(
        instance,
        &sync_destroy_counter_request(order, smajor, counter),
    );
    a.send(instance, &sync_destroy_fence_request(order, smajor, fence));
    teardown(instance);
}

#[test]
fn sync_global_waiter_limit_caps_at_256_and_disconnect_releases_slot() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let mut cfg = base_config(COOKIE);
    cfg.max_clients = 300;
    cfg.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    cfg.formats = formats.as_ptr();
    cfg.format_count = formats.len() as u32;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&cfg, &gpu, &mut instance), V2_OK);
    let order = ByteOrder::Little;
    let mut clients = Vec::with_capacity(257);
    let mut smajor = 0u8;
    for i in 0..256 {
        let mut c = Client::connect(instance, order);
        if i == 0 {
            smajor = c.query_extension(instance, b"SYNC").1;
        }
        let fence = c.base | 1;
        c.send(
            instance,
            &sync_create_fence_request(order, smajor, ROOT_WINDOW, fence, false),
        );
        c.send(instance, &sync_await_fence_request(order, smajor, &[fence]));
        clients.push(c);
    }
    // 257th waiter hits global limit -> BadAlloc (11).
    let mut extra = Client::connect(instance, order);
    let ef = extra.base | 1;
    extra.send(
        instance,
        &sync_create_fence_request(order, smajor, ROOT_WINDOW, ef, false),
    );
    assert_eq!(
        extra
            .expect_error(instance, &sync_await_fence_request(order, smajor, &[ef]))
            .code,
        11,
        "257th global waiter fails BadAlloc"
    );
    // Disconnecting one parked client releases its waiter slot.
    drop(clients.pop());
    pump(instance);
    extra.send(instance, &sync_await_fence_request(order, smajor, &[ef]));
    assert!(
        extra.try_read_packet(20).is_none(),
        "extra client is now parked"
    );
    drop(extra);
    drop(clients);
    pump(instance);
    teardown(instance);
}

#[test]
fn software_pixmap_dri3_export_charges_gpu_budget_and_roundtrips_pixels() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));

    // Create software pixmap, paint it, export via legacy BufferFromPixmap and BuffersFromPixmap.
    let pix = client.base | 1;
    let gc = client.base | 2;
    client.create_pixmap(instance, 24, pix, ROOT_WINDOW, 4, 4);
    client.create_gc_fg(instance, gc, pix, 0x0012_3456);
    client.fill_rect(instance, pix, gc, 0, 0, 4, 4);
    let (_, rep, fds) = client.reply_with_fds(
        instance,
        &dri3_buffer_from_pixmap_request(order, dmajor, pix),
    );
    assert_eq!(rep[1], 1);
    assert_eq!(order.u16([rep[12], rep[13]]), 4);
    assert_eq!(order.u16([rep[14], rep[15]]), 4);
    assert_eq!(order.u16([rep[16], rep[17]]), 16);
    assert_eq!(fds.len(), 1);
    let exported = read_fd_bytes(fds[0], 64);
    assert_eq!(
        u32::from_le_bytes([exported[0], exported[1], exported[2], exported[3]]) & 0x00ff_ffff,
        0x0012_3456
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        64,
        "software export charged to GPU budget"
    );
    // A later software draw is reflected by the next export, while the fd
    // already handed to the client keeps its original immutable content.
    let gc2 = client.base | 4;
    client.create_gc_fg(instance, gc2, pix, 0x0065_4321);
    client.fill_rect(instance, pix, gc2, 0, 0, 4, 4);
    let (_, _, fds_refreshed) = client.reply_with_fds(
        instance,
        &dri3_buffer_from_pixmap_request(order, dmajor, pix),
    );
    let refreshed = read_fd_bytes(fds_refreshed[0], 64);
    assert_eq!(
        u32::from_le_bytes([refreshed[0], refreshed[1], refreshed[2], refreshed[3]]) & 0x00ff_ffff,
        0x0065_4321,
        "software export reflects pixels drawn after the first export"
    );
    let still_old = read_fd_bytes(fds[0], 64);
    assert_eq!(
        u32::from_le_bytes([still_old[0], still_old[1], still_old[2], still_old[3]]) & 0x00ff_ffff,
        0x0012_3456,
        "an exported fd is not rewritten by a later export"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        64,
        "a replacement export releases the prior server-held allocation"
    );
    close_raw_fds(&fds);
    close_raw_fds(&fds_refreshed);

    // Legacy PixmapFromBuffer import round-trip.
    let legacy_fd = memfd_with_pixels(&vec![0x0065_4321u32; 16]);
    let pix_leg = client.base | 3;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffer_request(order, dmajor, pix_leg, ROOT_WINDOW, 64, 4, 4, 16, 24, 32),
        &[legacy_fd.as_raw_fd()],
    );
    let (_, rep2, fds2) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, pix_leg),
    );
    assert_eq!(rep2[1], 1);
    let data2 = read_fd_bytes(fds2[0], 64);
    assert_eq!(
        u32::from_le_bytes([data2[0], data2[1], data2[2], data2[3]]) & 0x00ff_ffff,
        0x0065_4321
    );
    close_raw_fds(&fds2);
    client.free_pixmap(instance, pix);
    client.free_pixmap(instance, pix_leg);
    assert_eq!(test_gpu_metrics(instance).0, 0);
    teardown(instance);
}

#[test]
fn software_pixmap_export_scratch_is_billed_by_identity_and_length() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    // The request is smaller than the 4x4 Surface tight length (64), so the
    // actual export temporary must round up and be billed as T (C-X03-BUDGET,
    // review 5026226153).
    set_test_snapshot_scratch(Some(32));
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    let pix = client.base | 1;
    let gc = client.base | 2;
    client.create_pixmap(instance, 24, pix, ROOT_WINDOW, 4, 4);
    client.create_gc_fg(instance, gc, pix, 0x0012_3456);
    client.fill_rect(instance, pix, gc, 0, 0, 4, 4);
    let (_, rep, fds) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, pix),
    );
    assert_eq!(rep[1], 1);
    assert_eq!(fds.len(), 1);
    let exported = read_fd_bytes(fds[0], 64);
    assert_eq!(
        u32::from_le_bytes([exported[0], exported[1], exported[2], exported[3]]) & 0x00ff_ffff,
        0x0012_3456
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        128,
        "export charges the immutable target F plus real scratch T"
    );
    let usage = test_scratch_usage(instance);
    assert_eq!(usage.len(), 1);
    let (scratch_key, scratch_len) = usage[0];
    assert_eq!(scratch_len, 64, "export scratch kernel length");
    let live = test_allocations(instance);
    assert!(
        live.iter()
            .any(|(key, len)| *key == scratch_key && *len == scratch_len),
        "export scratch identity is the live billed allocation"
    );
    assert_eq!(
        live.iter().map(|(_, len)| *len).sum::<u64>(),
        128,
        "export F + T recomputes from live allocation identities"
    );
    close_raw_fds(&fds);
    client.free_pixmap(instance, pix);
    pump(instance);
    assert_eq!(test_gpu_metrics(instance).0, 0);
    teardown(instance);
}

#[test]
fn gpu_present_damage_clips_valid_shape_bounds_and_collapses_large_unions() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_RENDER_ARGB | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        13,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    let (_, shape_major, _, _) = client.query_extension(instance, b"SHAPE");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    client.reply(instance, &wire_request(order, shape_major, 0, &[]));

    let win = client.base | 1;
    let big = client.base | 2;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 16, 16);
    client.map_window(instance, win);
    client.create_window(instance, big, ROOT_WINDOW, 20, 0, 64, 64);
    client.map_window(instance, big);
    pump(instance);
    drain_and_settle(instance);

    let pix_win_fd = memfd_with_pixels(&vec![0x0011_2200u32; 16 * 16]);
    let pix_win = client.base | 10;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_win,
            win,
            1,
            16,
            16,
            [64, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pix_win_fd.as_raw_fd()],
    );
    let pix_small_fd = memfd_with_pixels(&vec![0x0022_3300u32; 8 * 8]);
    let pix_small = client.base | 11;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_small,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pix_small_fd.as_raw_fd()],
    );
    let pix_big_fd = memfd_with_pixels(&vec![0x0033_4400u32; 64 * 64]);
    let pix_big = client.base | 12;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_big,
            big,
            1,
            64,
            64,
            [256, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pix_big_fd.as_raw_fd()],
    );

    // First Present on each surface is FRAME -> BUFFER: full-surface damage.
    assert_eq!(
        present_buffer_damage(
            instance,
            &mut client,
            order,
            pmajor,
            win,
            pix_win,
            1,
            0,
            0,
            0,
            0
        ),
        vec![(0, 0, 16, 16)]
    );
    assert_eq!(
        present_buffer_damage(
            instance,
            &mut client,
            order,
            pmajor,
            big,
            pix_big,
            2,
            0,
            0,
            0,
            0
        ),
        vec![(0, 0, 64, 64)]
    );

    // valid intersects update, negative offset shifts the result into bounds.
    let update = client.base | 20;
    let valid = client.base | 21;
    client.create_region(
        instance,
        xfixes_major,
        update,
        &[(0, 0, 8, 8), (14, 12, 8, 8)],
    );
    client.create_region(instance, xfixes_major, valid, &[(4, 4, 8, 8)]);
    assert_eq!(
        present_buffer_damage(
            instance,
            &mut client,
            order,
            pmajor,
            win,
            pix_win,
            3,
            valid,
            update,
            -4,
            -4
        ),
        vec![(0, 0, 4, 4)]
    );

    // Update extending past the window interior is clipped.
    let update_oob = client.base | 22;
    client.create_region(instance, xfixes_major, update_oob, &[(12, 12, 8, 8)]);
    assert_eq!(
        present_buffer_damage(
            instance,
            &mut client,
            order,
            pmajor,
            win,
            pix_win,
            4,
            0,
            update_oob,
            0,
            0
        ),
        vec![(12, 12, 4, 4)]
    );

    // Empty destination produces Complete (Copy) and no BUFFER/FRAME.
    let update_empty = client.base | 25;
    client.create_region(instance, xfixes_major, update_empty, &[(0, 0, 4, 4)]);
    let eid = client.base | 30;
    client.send(
        instance,
        &present_select_input_request(order, pmajor, eid, win, 2),
    );
    client.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            win,
            pix_win,
            5,
            0,
            update_empty,
            -8,
            -8,
            0,
            0,
            0,
            0,
        ),
    );
    std::thread::sleep(Duration::from_millis(25));
    pump(instance);
    let host_tags = drain_present_host_events(instance);
    assert!(host_tags.is_empty(), "unexpected host events {host_tags:?}");
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert_eq!(events.len(), 1);
    match &events[0] {
        PresentEvent::Complete(complete) => {
            assert_eq!(complete.serial, 5);
            assert_eq!(complete.mode, 0, "Complete mode Copy");
        }
        other => panic!("unexpected Present event {other:?}"),
    }

    // Shape clip change emits a full-damage FRAME (BUFFER -> FRAME); the next
    // Present switches FRAME -> BUFFER with full damage, then a second Present
    // with the same geometry observes the clip.
    client.send(
        instance,
        &shape_rectangles_request(order, shape_major, 0, 1, win, 0, 0, &[(4, 4, 4, 4)]),
    );
    pump(instance);
    let (shape_frame, _pixels, shape_damage) = wait_for_frame_event(instance);
    let shape_rects: Vec<_> = shape_damage
        .iter()
        .map(|rect| (rect.x, rect.y, rect.width, rect.height))
        .collect();
    assert_eq!(shape_rects, vec![(0, 0, 16, 16)]);
    settle_event(instance, &shape_frame);
    assert_eq!(
        present_buffer_damage(
            instance,
            &mut client,
            order,
            pmajor,
            win,
            pix_win,
            6,
            0,
            0,
            0,
            0
        ),
        vec![(0, 0, 16, 16)],
        "FRAME -> BUFFER switch forces full damage"
    );
    let update_shape = client.base | 23;
    client.create_region(instance, xfixes_major, update_shape, &[(0, 0, 8, 8)]);
    assert_eq!(
        present_buffer_damage(
            instance,
            &mut client,
            order,
            pmajor,
            win,
            pix_win,
            7,
            0,
            update_shape,
            0,
            0
        ),
        vec![(4, 4, 4, 4)]
    );

    // Resize emits a full new-size FRAME; the following Present is full size.
    client.configure_window(instance, win, 8, 8);
    pump(instance);
    let (resize_frame, _pixels, resize_damage) = wait_for_frame_event(instance);
    let resize_rects: Vec<_> = resize_damage
        .iter()
        .map(|rect| (rect.x, rect.y, rect.width, rect.height))
        .collect();
    assert_eq!(resize_rects, vec![(0, 0, 8, 8)]);
    settle_event(instance, &resize_frame);
    assert_eq!(
        present_buffer_damage(
            instance,
            &mut client,
            order,
            pmajor,
            win,
            pix_small,
            8,
            0,
            0,
            0,
            0
        ),
        vec![(0, 0, 8, 8)]
    );

    // More than 256 disjoint damage rectangles collapse to their bounding box.
    let mut checker: Vec<(i16, i16, u16, u16)> = Vec::with_capacity(257);
    for row in 0..16 {
        for col in 0..16 {
            checker.push(((col * 2) as i16, (row * 2) as i16, 1, 1));
        }
    }
    checker.push((0, 32, 1, 1));
    let update_many = client.base | 24;
    client.create_region(instance, xfixes_major, update_many, &checker);
    assert_eq!(
        present_buffer_damage(
            instance,
            &mut client,
            order,
            pmajor,
            big,
            pix_big,
            9,
            0,
            update_many,
            0,
            0
        ),
        vec![(0, 0, 31, 33)]
    );

    teardown(instance);
}

#[test]
fn present_wait_fence_cancels_on_target_destroy_disconnect_and_fence_destroy() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, smajor, _, _) = client.query_extension(instance, b"SYNC");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &sync_initialize_request(order, smajor, 3, 1));

    // Destroying the target cancels the queued Present; a late fence signal
    // produces neither a host BUFFER/FRAME nor a Present event.
    let win_a = client.base | 1;
    client.create_window(instance, win_a, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win_a);
    pump(instance);
    drain_and_settle(instance);
    let pix_a = client.base | 10;
    let fd_a = memfd_with_pixels(&vec![0x00aa_0000u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_a,
            win_a,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd_a.as_raw_fd()],
    );
    let eid_a = client.base | 30;
    client.send(
        instance,
        &present_select_input_request(order, pmajor, eid_a, win_a, 2),
    );
    let fence_read_a = shared_x_fence(false);
    let fence_a = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win_a, fence_a, false),
        &[fence_read_a.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win_a, pix_a, 1, 0, 0, 0, 0, fence_a, 0, 0, 0),
    );
    pump(instance);
    assert!(drain_present_host_events(instance).is_empty());
    assert!(drain_present_client_events(&mut client, order, pmajor).is_empty());
    client.destroy_window(instance, win_a);
    pump(instance);
    trigger_shared_fence(&fence_read_a);
    pump(instance);
    assert!(
        drain_present_host_events(instance).is_empty(),
        "destroyed target cancels late wait_fence"
    );
    assert!(drain_present_client_events(&mut client, order, pmajor).is_empty());

    // Disconnecting the requester cancels its queued Present.
    let mut late = Client::connect(instance, order);
    let (_, late_dmajor, _, _) = late.query_extension(instance, b"DRI3");
    let (_, late_pmajor, _, _) = late.query_extension(instance, b"Present");
    late.reply(instance, &version_u32_request(order, late_dmajor, 1, 2));
    late.reply(instance, &version_u32_request(order, late_pmajor, 1, 2));
    let win_b = late.base | 1;
    late.create_window(instance, win_b, ROOT_WINDOW, 20, 0, 8, 8);
    late.map_window(instance, win_b);
    pump(instance);
    drain_and_settle(instance);
    let pix_b = late.base | 10;
    let fd_b = memfd_with_pixels(&vec![0x00bb_0000u32; 64]);
    late.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            late_dmajor,
            pix_b,
            win_b,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd_b.as_raw_fd()],
    );
    let eid_b = late.base | 30;
    late.send(
        instance,
        &present_select_input_request(order, late_pmajor, eid_b, win_b, 2),
    );
    let fence_read_b = shared_x_fence(false);
    let fence_b = late.base | 40;
    late.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, late_dmajor, win_b, fence_b, false),
        &[fence_read_b.as_raw_fd()],
    );
    late.send(
        instance,
        &present_pixmap_request(
            order,
            late_pmajor,
            win_b,
            pix_b,
            2,
            0,
            0,
            0,
            0,
            fence_b,
            0,
            0,
            0,
        ),
    );
    pump(instance);
    assert!(drain_present_host_events(instance).is_empty());
    drop(late);
    pump(instance);
    trigger_shared_fence(&fence_read_b);
    pump(instance);
    assert!(
        drain_present_host_events(instance).is_empty(),
        "disconnected requester cancels late wait_fence"
    );
    assert_eq!(client.get_geometry(instance, ROOT_WINDOW), (320, 240));

    // Destroying the wait fence itself cancels the pending Present.
    let win_c = client.base | 2;
    client.create_window(instance, win_c, ROOT_WINDOW, 40, 0, 8, 8);
    client.map_window(instance, win_c);
    pump(instance);
    drain_and_settle(instance);
    let pix_c = client.base | 12;
    let fd_c = memfd_with_pixels(&vec![0x00cc_0000u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_c,
            win_c,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd_c.as_raw_fd()],
    );
    let eid_c = client.base | 31;
    client.send(
        instance,
        &present_select_input_request(order, pmajor, eid_c, win_c, 2),
    );
    let fence_read_c = shared_x_fence(false);
    let fence_c = client.base | 41;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win_c, fence_c, false),
        &[fence_read_c.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win_c, pix_c, 3, 0, 0, 0, 0, fence_c, 0, 0, 0),
    );
    pump(instance);
    assert!(drain_present_host_events(instance).is_empty());
    client.send(
        instance,
        &sync_destroy_fence_request(order, smajor, fence_c),
    );
    pump(instance);
    trigger_shared_fence(&fence_read_c);
    pump(instance);
    assert!(
        drain_present_host_events(instance).is_empty(),
        "destroyed wait_fence cancels pending Present"
    );
    assert!(drain_present_client_events(&mut client, order, pmajor).is_empty());

    teardown(instance);
}

#[test]
fn disconnect_cancels_present_waiting_on_owned_syncobj() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF | PROFILE_PRESENT_TIMELINE,
        &formats,
        render_file.as_raw_fd(),
        7,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut owner = Client::connect(instance, order);
    let (_, omajor, _, _) = owner.query_extension(instance, b"Present");
    owner.reply(instance, &version_u32_request(order, omajor, 1, 4));
    let win = owner.base | 1;
    owner.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    owner.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let software_pixmap = owner.base | 2;
    let gc = owner.base | 3;
    owner.create_pixmap(instance, 24, software_pixmap, ROOT_WINDOW, 8, 8);
    owner.create_gc_fg(instance, gc, software_pixmap, 0x0012_3456);
    owner.fill_rect(instance, software_pixmap, gc, 0, 0, 8, 8);

    let mut guest = Client::connect(instance, order);
    let (_, gdri3, _, _) = guest.query_extension(instance, b"DRI3");
    let (_, gpresent, _, _) = guest.query_extension(instance, b"Present");
    guest.reply(instance, &version_u32_request(order, gdri3, 1, 4));
    guest.reply(instance, &version_u32_request(order, gpresent, 1, 4));
    let pixmap = guest.base | 10;
    let fd = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    guest.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            gdri3,
            pixmap,
            ROOT_WINDOW,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd.as_raw_fd()],
    );
    let sync_read = memfd_with_len(4, 0);
    set_test_syncobj_fd(sync_read.as_raw_fd());
    let acquire = guest.base | 11;
    guest.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, gdri3, acquire, ROOT_WINDOW),
        &[sync_read.as_raw_fd()],
    );
    guest.send(
        instance,
        &present_pixmap_synced_request(order, gpresent, win, pixmap, 1, acquire, 0, 3, 0, 0, 0),
    );
    pump(instance);
    assert!(
        test_gpu_metrics(instance).1 > 0,
        "the queued PixmapSynced reserves snapshot bytes"
    );
    assert!(drain_events_raw(instance).is_empty());

    drop(guest);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).1,
        0,
        "disconnect cancels the syncobj wait and releases its reservation"
    );

    owner.send(
        instance,
        &present_pixmap_request(
            order,
            omajor,
            win,
            software_pixmap,
            2,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (frame, _, _) = wait_for_frame_event(instance);
    settle_event(instance, &frame);
    teardown(instance);
}

#[test]
fn present_queue_backpressure_defers_until_host_drains_events() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        1,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));

    let win = client.base | 1;
    let other_win = client.base | 2;
    let gc = client.base | 3;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    client.create_window(instance, other_win, ROOT_WINDOW, 20, 0, 8, 8);
    client.map_window(instance, other_win);
    for _ in 0..16 {
        pump(instance);
        if drain_and_settle(instance).is_empty() {
            break;
        }
    }
    let pix = client.base | 10;
    let fd = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd.as_raw_fd()],
    );

    // Occupy the single host queue slot with a software FRAME on another
    // surface so the incoming Present on `win` cannot merge into it.
    client.create_gc_fg(instance, gc, other_win, 0x00ff_0000);
    client.fill_rect(instance, other_win, gc, 0, 0, 8, 8);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    std::thread::sleep(Duration::from_millis(25));
    pump(instance);
    assert!(
        client.try_read_packet(10).is_none(),
        "Present is deferred, not rejected"
    );
    let mut other = Client::connect(instance, order);
    assert_eq!(other.get_geometry(instance, ROOT_WINDOW), (320, 240));
    let queued = drain_events_raw(instance);
    assert_eq!(queued.len(), 1, "only the software FRAME is queued");
    assert_eq!(queued[0].header.tag, EVENT_V2_FRAME);
    settle_event(instance, &queued[0]);

    // Draining frees the slot: the deferred GPU Present commits.
    let (buffer, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { buffer.payload.buffer.present_serial }, 1);
    settle_event(instance, &buffer);
    teardown(instance);
}

// ============================================ Review repair coverage

#[test]
fn shared_x_fence_drives_wait_and_idle_trigger_semantics() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0000_00ffu32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );

    // FenceFromFD accepts a 4-byte shared-memory word (xshmfence) and rejects
    // pipes, named files, wrong-sized memfds and read-only duplicates.
    let (pipe_read, pipe_write) = make_pipe();
    let named = std::env::temp_dir().join(format!("x03-shared-fence-{}", std::process::id()));
    {
        let mut file = File::create(&named).expect("named fence file");
        file.write_all(&[0u8; 4]).expect("named fence bytes");
    }
    let named_file = File::open(&named).expect("open named fence");
    let wrong_size = memfd_with_len(8, 0);
    let shared_for_ro = shared_x_fence(false);
    let read_only = File::open(format!("/proc/self/fd/{}", shared_for_ro.as_raw_fd()))
        .expect("read-only duplicate");
    let rejected = [
        (pipe_read.as_raw_fd(), client.base | 40),
        (pipe_write.as_raw_fd(), client.base | 41),
        (named_file.as_raw_fd(), client.base | 42),
        (wrong_size.as_raw_fd(), client.base | 43),
        (read_only.as_raw_fd(), client.base | 44),
    ];
    for (fd, fence) in rejected {
        let err = client.expect_error_with_fds(
            instance,
            &dri3_fence_from_fd_request(order, dmajor, win, fence, false),
            &[fd],
        );
        assert_eq!(err.code, 2, "illegal shared fence fd is BadValue");
        if fd >= 0 {
            assert!(fd_is_open(fd), "rejected fd stays with the caller");
        }
        assert_eq!(
            client
                .expect_error(
                    instance,
                    &dri3_fd_from_fence_request(order, dmajor, win, fence),
                )
                .code,
            2,
            "rejected fence was not created"
        );
    }
    let no_fd_fence = client.base | 45;
    assert_eq!(
        client
            .expect_error(
                instance,
                &dri3_fence_from_fd_request(order, dmajor, win, no_fd_fence, false),
            )
            .code,
        2,
        "missing shared fence fd is BadValue"
    );
    std::fs::remove_file(&named).ok();

    // Initially-triggered import sets the shared word to 1, and FDFromFence
    // exports a descriptor observing the same object.
    let pretriggered = shared_x_fence(false);
    let pretriggered_fence = client.base | 46;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, pretriggered_fence, true),
        &[pretriggered.as_raw_fd()],
    );
    assert_eq!(shared_fence_word(&pretriggered), 1);
    let (_, _, pre_export) = client.reply_with_fds(
        instance,
        &dri3_fd_from_fence_request(order, dmajor, win, pretriggered_fence),
    );
    assert_eq!(pre_export.len(), 1);
    assert_eq!(read_fd_bytes(pre_export[0], 4), 1u32.to_le_bytes());
    close_raw_fds(&pre_export);

    let wait_shared = shared_x_fence(false);
    let wait_fence = client.base | 50;
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 51;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, wait_fence, false),
        &[wait_shared.as_raw_fd()],
    );
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    let (_, _, idle_export) = client.reply_with_fds(
        instance,
        &dri3_fd_from_fence_request(order, dmajor, win, idle_fence),
    );
    assert_eq!(idle_export.len(), 1);
    assert_eq!(shared_fence_word(&wait_shared), 0);
    assert_eq!(shared_fence_word(&idle_shared), 0);

    let copies_before = test_gpu_metrics(instance).2;
    let ops_before = test_gpu_ops(instance).len();
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 2),
    );
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix, 1, 0, 0, 0, 0, wait_fence, idle_fence, 0, 0,
        ),
    );
    pump_due(instance);
    for _ in 0..3 {
        pump(instance);
    }
    assert_eq!(shared_fence_word(&wait_shared), 0);
    assert_eq!(shared_fence_word(&idle_shared), 0);
    assert_eq!(
        test_gpu_metrics(instance).2,
        copies_before,
        "untriggered wait fence performs no source read or snapshot copy"
    );
    assert_eq!(
        test_gpu_ops(instance).len(),
        ops_before,
        "untriggered wait fence issues no backend operation"
    );
    assert!(drain_events_raw(instance).is_empty());
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0,
        "target pixels stay unchanged while waiting"
    );

    // The client triggers the shared wait fence through the shared word; no
    // IdleNotify was selected, yet the idle fence word must signal exactly once.
    trigger_shared_fence(&wait_shared);
    let (buffer, damage) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { buffer.payload.buffer.present_serial }, 1);
    assert_eq!(damage.len(), 1);
    assert_eq!(
        test_gpu_metrics(instance).2,
        copies_before + 1,
        "wait/idle trigger commits exactly one snapshot copy"
    );
    assert_eq!(
        shared_fence_word(&idle_shared),
        1,
        "idle shared fence word signals even without IdleNotify"
    );
    assert_eq!(
        read_fd_bytes(idle_export[0], 4),
        1u32.to_le_bytes(),
        "FDFromFence descriptor observes the server trigger"
    );
    assert_eq!(
        shared_fence_word(&wait_shared),
        1,
        "server does not reset the client's wait fence"
    );
    let mut saw_complete = false;
    for _ in 0..4 {
        if let Some(packet) = client.try_read_packet(30) {
            if packet[0] == 35 {
                if let PresentEvent::Complete(complete) =
                    decode_present_event(order, pmajor, &packet).expect("present event")
                {
                    if complete.serial == 1 {
                        saw_complete = true;
                    }
                }
            }
        }
    }
    assert!(saw_complete, "one CompleteNotify follows the commit");
    assert_eq!(
        next_with_capacity(instance, EVENT_H + BUFFER_B).0,
        V2_AGAIN,
        "only one BUFFER is emitted for the triggered Present"
    );
    settle_event(instance, &buffer);
    pump(instance);
    assert!(
        drain_events_raw(instance).is_empty(),
        "no second frame after the fence settled"
    );
    teardown(instance);
}

#[test]
fn reused_shared_x_fence_waits_for_current_shared_word() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0000_00ffu32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    let wait_shared = shared_x_fence(false);
    let wait_fence = client.base | 50;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, wait_fence, false),
        &[wait_shared.as_raw_fd()],
    );

    // Round 1: the shared word gates the Present.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, wait_fence, 0, 0, 0),
    );
    pump_due(instance);
    pump(instance);
    assert!(drain_events_raw(instance).is_empty());
    trigger_shared_fence(&wait_shared);
    let (first, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { first.payload.buffer.present_serial }, 1);
    settle_event(instance, &first);
    let copies_after_first = test_gpu_metrics(instance).2;

    // Round 2: the client resets the shared word; the cached ready flag must
    // not keep the reused fence triggered (C-X03-WIRE).
    reset_shared_fence(&wait_shared);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 2, 0, 0, 0, 0, wait_fence, 0, 0, 0),
    );
    pump_due(instance);
    for _ in 0..3 {
        pump(instance);
    }
    assert_eq!(
        test_gpu_metrics(instance).2,
        copies_after_first,
        "reset shared fence performs no source read or snapshot copy"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "reset shared fence produces no BUFFER"
    );
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0x0000_00ff,
        "target keeps the first round's pixels until the reused fence triggers"
    );

    trigger_shared_fence(&wait_shared);
    let (second, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { second.payload.buffer.present_serial }, 2);
    assert_eq!(
        test_gpu_metrics(instance).2,
        copies_after_first + 1,
        "re-triggered shared fence commits exactly one snapshot copy"
    );
    assert_eq!(
        next_with_capacity(instance, EVENT_H + BUFFER_B).0,
        V2_AGAIN,
        "only one BUFFER is emitted after re-trigger"
    );
    settle_event(instance, &second);
    teardown(instance);
}

#[test]
fn timeline_requires_probed_capability_and_syncobj_errors_block_settlement() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let timeline_formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
    )];
    let plain_formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let dmabuf_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let timeline_profiles = dmabuf_profiles | PROFILE_PRESENT_TIMELINE;

    // A device without timeline point/sync_file and signal support must not
    // advertise the timeline tier; the non-timeline tier still creates.
    set_test_timeline_unavailable(true);
    {
        let mut config = base_config(COOKIE);
        config.enabled_profiles = timeline_profiles;
        config.formats = timeline_formats.as_ptr();
        config.format_count = timeline_formats.len() as u32;
        let gpu = gpu_config(render_file.as_raw_fd(), 1);
        let mut out = std::ptr::null_mut();
        assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut out), V2_INVALID);
        assert!(
            out.is_null(),
            "timeline capability refusal leaves no instance"
        );
        assert!(fd_is_open(render_file.as_raw_fd()));
    }
    let non_timeline = create_gpu_instance(
        dmabuf_profiles,
        &plain_formats,
        render_file.as_raw_fd(),
        2,
        4 * 1024 * 1024,
        64,
    );
    teardown(non_timeline);
    set_test_timeline_unavailable(false);

    let instance = create_gpu_instance(
        timeline_profiles,
        &timeline_formats,
        render_file.as_raw_fd(),
        3,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 4));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    let eid = client.base | 30;
    client.send(
        instance,
        &present_select_input_request(order, pmajor, eid, win, 2),
    );

    let acq_r = memfd_with_len(4, 0);
    let rel_r = memfd_with_len(4, 0);
    set_test_syncobj_fd(acq_r.as_raw_fd());
    set_test_syncobj_fd(rel_r.as_raw_fd());
    let acq_obj = client.base | 60;
    let rel_obj = client.base | 61;
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, acq_obj, win),
        &[acq_r.as_raw_fd()],
    );
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, rel_obj, win),
        &[rel_r.as_raw_fd()],
    );

    // A failed point query must not be treated as point zero: the legal zero
    // point waits until the device actually answers.
    set_test_syncobj_errors(true, false);
    client.send(
        instance,
        &present_pixmap_synced_request(order, pmajor, win, pix, 1, acq_obj, rel_obj, 0, 5, 0, 0),
    );
    pump_due(instance);
    assert!(
        drain_events_raw(instance).is_empty(),
        "query failure blocks even point 0"
    );
    assert_eq!(test_syncobj_point(instance, rel_obj), Some(0));
    set_test_syncobj_errors(false, false);
    let (zero_point, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { zero_point.payload.buffer.present_serial }, 1);
    assert_eq!(test_syncobj_point(instance, rel_obj), Some(5));
    settle_event(instance, &zero_point);

    // A device signal error leaves the release point unchanged and sends no
    // CompleteNotify; a later request with healthy signal settles normally.
    set_test_syncobj_errors(false, true);
    client.send(
        instance,
        &present_pixmap_synced_request(order, pmajor, win, pix, 2, acq_obj, rel_obj, 0, 9, 0, 0),
    );
    let (failed_signal, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { failed_signal.payload.buffer.present_serial }, 2);
    assert_eq!(
        test_syncobj_point(instance, rel_obj),
        Some(5),
        "failed signal must not advance the release point"
    );
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 2)),
        "failed release signal must not send CompleteNotify"
    );
    settle_event(instance, &failed_signal);
    set_test_syncobj_errors(false, false);
    client.send(
        instance,
        &present_pixmap_synced_request(order, pmajor, win, pix, 3, acq_obj, rel_obj, 0, 9, 0, 0),
    );
    let (settled, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { settled.payload.buffer.present_serial }, 3);
    assert_eq!(test_syncobj_point(instance, rel_obj), Some(9));
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 3)),
        "healthy signal sends CompleteNotify"
    );
    settle_event(instance, &settled);
    client.send(instance, &dri3_free_syncobj_request(order, dmajor, acq_obj));
    client.send(instance, &dri3_free_syncobj_request(order, dmajor, rel_obj));
    teardown(instance);
}

#[test]
fn gpu_present_paths_record_backend_operations_and_never_read_back_in_dispatch() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [
        format_entry(FORMAT_XRGB8888, 1, MODIFIER_LINEAR, SYNC_MODE_SYNC_FILE),
        format_entry(FORMAT_XRGB8888, 2, MODIFIER_LINEAR, SYNC_MODE_SYNC_FILE),
    ];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let mut other = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let import_one = |client: &mut Client, pid: u32, outcome: SourceOutcome, color: u32| {
        set_test_source_outcome(Some(outcome));
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pid,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
        set_test_source_outcome(None);
    };

    // Native direct import: one compose, no GBM import, no CPU readback.
    let p_native = client.base | 10;
    import_one(&mut client, p_native, SourceOutcome::Native, 0x0011_2233);
    let ops_before = test_gpu_ops(instance).len();
    let metrics_before = test_gpu_metrics(instance);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_native, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (native_buf, _) = wait_for_buffer_event(instance);
    let ops = test_gpu_ops(instance);
    assert_eq!(
        &ops[ops_before..],
        &[GpuOp::DirectImport, GpuOp::Compose],
        "native path imports directly and composes once"
    );
    let metrics = test_gpu_metrics(instance);
    assert_eq!(metrics.2, metrics_before.2 + 1, "one GPU copy recorded");
    assert_eq!(metrics.3, metrics_before.3, "native path copies no source");
    assert_eq!(metrics.4, metrics_before.4, "native path never reads back");
    let native_desc = unsafe { native_buf.payload.buffer };
    let native_snapshot = read_fd_bytes(
        native_buf.header.fds[native_desc.plane_fd_index[0] as usize],
        4,
    );
    assert_eq!(
        u32::from_le_bytes([
            native_snapshot[0],
            native_snapshot[1],
            native_snapshot[2],
            native_snapshot[3]
        ]) & 0x00ff_ffff,
        0x0011_2233,
        "native snapshot keeps independent source pixels"
    );
    settle_event(instance, &native_buf);

    // GBM import + one verifiable device copy: exactly one GpuCopy op.
    let p_copy = client.base | 11;
    import_one(&mut client, p_copy, SourceOutcome::GpuCopy, 0x0022_3344);
    let ops_before = test_gpu_ops(instance).len();
    let metrics_before = test_gpu_metrics(instance);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_copy, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (copy_buf, _) = wait_for_buffer_event(instance);
    let ops = test_gpu_ops(instance);
    assert_eq!(
        &ops[ops_before..],
        &[
            GpuOp::DirectImport,
            GpuOp::GbmImport,
            GpuOp::GpuCopy,
            GpuOp::Compose,
        ],
        "GpuCopy path performs exactly one device copy after direct import fails"
    );
    let metrics = test_gpu_metrics(instance);
    assert_eq!(metrics.2, metrics_before.2 + 1);
    assert_eq!(metrics.3, metrics_before.3 + 1, "one source copy accounted");
    assert_eq!(metrics.4, metrics_before.4);
    let copy_desc = unsafe { copy_buf.payload.buffer };
    let copy_snapshot = read_fd_bytes(copy_buf.header.fds[copy_desc.plane_fd_index[0] as usize], 4);
    assert_eq!(
        u32::from_le_bytes([
            copy_snapshot[0],
            copy_snapshot[1],
            copy_snapshot[2],
            copy_snapshot[3]
        ]) & 0x00ff_ffff,
        0x0022_3344,
        "GpuCopy snapshot keeps independent source pixels"
    );
    settle_event(instance, &copy_buf);
    // Extra dispatch cycles never re-probe or repeat the copy.
    let ops_after_copy = test_gpu_ops(instance).len();
    for _ in 0..3 {
        pump(instance);
    }
    assert_eq!(test_gpu_ops(instance).len(), ops_after_copy);

    // CPU-only readable source: one synchronised readback delivers FRAME.
    let p_cpu = client.base | 12;
    import_one(&mut client, p_cpu, SourceOutcome::CpuReadback, 0x0033_4455);
    let ops_before = test_gpu_ops(instance).len();
    let metrics_before = test_gpu_metrics(instance);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_cpu, 3, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (cpu_frame, cpu_pixels, _) = wait_for_frame_event(instance);
    let ops = test_gpu_ops(instance);
    assert_eq!(
        &ops[ops_before..],
        &[GpuOp::DirectImport, GpuOp::GbmImport, GpuOp::CpuReadback],
        "CPU fallback attempts direct and GBM import before one readback"
    );
    let metrics = test_gpu_metrics(instance);
    assert_eq!(metrics.4, metrics_before.4 + 1, "one CPU readback counted");
    assert_eq!(
        u32::from_le_bytes([cpu_pixels[0], cpu_pixels[1], cpu_pixels[2], cpu_pixels[3]])
            & 0x00ff_ffff,
        0x0033_4455
    );
    settle_event(instance, &cpu_frame);
    let old_pixel = client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff;
    assert_eq!(old_pixel, 0x0033_4455, "previous valid content is retained");

    // Unreadable sources are rejected at admission without any backend op.
    let p_bad = client.base | 13;
    import_one(&mut client, p_bad, SourceOutcome::Unreadable, 0x0044_5566);
    let ops_before = test_gpu_ops(instance).len();
    assert_eq!(
        client
            .expect_error(
                instance,
                &present_pixmap_request(order, pmajor, win, p_bad, 4, 0, 0, 0, 0, 0, 0, 0, 0),
            )
            .code,
        8
    );
    assert_eq!(test_gpu_ops(instance).len(), ops_before);
    assert!(drain_events_raw(instance).is_empty());
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        old_pixel
    );

    // A CPU-path layout that cannot be safely mapped (two planes) is rejected
    // with BadMatch instead of guessing plane zero, preserving old content.
    let two_plane_pix = client.base | 14;
    let plane0 = memfd_with_len(8 * 8 * 4, 0x11);
    let plane1 = memfd_with_len(8 * 8 * 4, 0x22);
    set_test_source_outcome(Some(SourceOutcome::CpuReadback));
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            two_plane_pix,
            win,
            2,
            8,
            8,
            [32, 32, 0, 0],
            [0, 0, 0, 0],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[plane0.as_raw_fd(), plane1.as_raw_fd()],
    );
    set_test_source_outcome(None);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, two_plane_pix, 5, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let error = wait_for_packet(instance, &mut client);
    assert_eq!(error[0], 0, "expected BadMatch error packet");
    assert_eq!(error[1], 8, "unsafe CPU layout is BadMatch");
    assert!(drain_events_raw(instance).is_empty());
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        old_pixel,
        "unreadable fallback retains the previous valid content"
    );

    // Blocked GPU completion must not stall dispatch or other connections.
    set_test_block_snapshot_acquire(true);
    let ops_before = test_gpu_ops(instance).len();
    let metrics_before = test_gpu_metrics(instance);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, p_native, 6, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (blocked, _) = wait_for_buffer_event(instance);
    set_test_block_snapshot_acquire(false);
    let blocked_desc = unsafe { blocked.payload.buffer };
    assert_eq!(blocked_desc.sync_mode, SYNC_MODE_SYNC_FILE);
    let ops = test_gpu_ops(instance);
    assert_eq!(
        &ops[ops_before..],
        &[GpuOp::DirectImport, GpuOp::Compose],
        "blocked acquire still only composes asynchronously"
    );
    assert_eq!(test_gpu_metrics(instance).4, metrics_before.4);
    let mut seq_out = 0u64;
    assert_eq!(
        xsv_buffer_fallback_v2(instance, blocked_desc.token, &mut seq_out),
        V2_AGAIN
    );
    for _ in 0..4 {
        pump(instance);
        assert_eq!(other.get_geometry(instance, ROOT_WINDOW), (320, 240));
        assert_eq!(client.get_geometry(instance, win), (8, 8));
    }
    assert_eq!(
        test_gpu_metrics(instance).4,
        metrics_before.4,
        "dispatch never synchronously reads back while GPU work is unsettled"
    );
    assert!(drain_events_raw(instance).is_empty());
    assert_eq!(
        xsv_buffer_fallback_v2(instance, blocked_desc.token, &mut seq_out),
        V2_AGAIN,
        "registered fallback keeps waiting on the device fence"
    );
    // Advancing past the 30-second deadline yields INVALID and never a late FRAME.
    set_test_monotonic_clock_ns(instance, 31_000_000_001);
    pump(instance);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, blocked_desc.token, &mut seq_out),
        V2_INVALID
    );
    assert!(drain_events_raw(instance).is_empty());
    release_test_snapshot_acquires();
    pump(instance);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, blocked_desc.token, &mut seq_out),
        V2_INVALID,
        "late acquire completion does not revive an expired fallback"
    );
    assert!(drain_events_raw(instance).is_empty());
    settle_event(instance, &blocked);
    teardown(instance);
}

#[test]
fn padded_snapshot_and_scratch_are_charged_before_commit_and_overflow_is_atomic() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let source_bytes: u64 = 32 * 32 * 4;
    let padding: u64 = 2048;
    // The compose/export scratch is a full-Surface temporary target, so a
    // smaller request must be rounded up to the tight Surface length
    // (C-X03-BUDGET, review 5026226153).
    let scratch: u64 = source_bytes;
    let snapshot_bytes = source_bytes + padding;
    let limit = source_bytes + snapshot_bytes + scratch;
    // Exercise non-tight padded F and a non-zero billed scratch T before the
    // real allocation exists (C-X03-BUDGET, review 5017527150).
    set_test_snapshot_padding(padding);
    set_test_snapshot_scratch(Some(scratch));
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        limit,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 32, 32);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    assert_eq!(test_gpu_metrics(instance).0, 0);

    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0011_2233u32; 32 * 32]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            32,
            32,
            [128, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes,
        "source allocation S is charged on import"
    );

    // Reservations cover padded snapshot F plus scratch T before commit.
    let wait_shared = shared_x_fence(false);
    let wait_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, wait_fence, false),
        &[wait_shared.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, wait_fence, 0, 0, 0),
    );
    pump(instance);
    let metrics = test_gpu_metrics(instance);
    assert_eq!(metrics.0, source_bytes);
    assert_eq!(
        metrics.1,
        snapshot_bytes + scratch,
        "admission reserves padded F + scratch T, not tight bytes"
    );
    assert!(drain_events_raw(instance).is_empty());

    trigger_shared_fence(&wait_shared);
    let (first, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { first.payload.buffer.present_serial }, 1);
    let metrics = test_gpu_metrics(instance);
    assert_eq!(
        metrics.0, limit,
        "commit charges actual padded allocation length and scratch"
    );
    assert_eq!(metrics.1, 0, "reservation converted atomically");

    // While the delivered snapshot and source remain charged, the next
    // Present must fail BadAlloc without changing pixels, events or bills.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let error = wait_for_packet(instance, &mut client);
    assert_eq!(error[0], 0, "expected BadAlloc error packet");
    assert_eq!(error[1], 11, "padded allocation overflow is BadAlloc");
    let metrics = test_gpu_metrics(instance);
    assert_eq!((metrics.0, metrics.1), (limit, 0));
    assert!(
        drain_events_raw(instance).is_empty(),
        "rejected Present emits no BUFFER"
    );
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0x0011_2233
    );

    settle_event(instance, &first);
    // Unmapping releases the retained window backing; the token return then
    // frees F + T so the next present can be admitted at `limit`.
    client.unmap_window(instance, win);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes,
        "the returned token and unmapping free F + T"
    );
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (second, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { second.payload.buffer.present_serial }, 2);
    assert_eq!(test_gpu_metrics(instance).0, limit);
    settle_event(instance, &second);
    teardown(instance);

    // A limit that fits the tight snapshot but not the padded allocation must
    // reject at admission: the old buggy code reserved tight bytes, wrote the
    // target, then turned the later BadAlloc into a successful FRAME/Complete.
    let tight_limit = source_bytes + source_bytes + scratch + 1024;
    assert!(tight_limit < limit);
    let tight_instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        2,
        tight_limit,
        64,
    );
    let mut tight_client = Client::connect(tight_instance, order);
    let (_, tight_dmajor, _, _) = tight_client.query_extension(tight_instance, b"DRI3");
    let (_, tight_pmajor, _, _) = tight_client.query_extension(tight_instance, b"Present");
    tight_client.reply(
        tight_instance,
        &version_u32_request(order, tight_dmajor, 1, 2),
    );
    tight_client.reply(
        tight_instance,
        &version_u32_request(order, tight_pmajor, 1, 2),
    );
    let tight_win = tight_client.base | 1;
    tight_client.create_window(tight_instance, tight_win, ROOT_WINDOW, 0, 0, 32, 32);
    tight_client.map_window(tight_instance, tight_win);
    pump(tight_instance);
    drain_and_settle(tight_instance);
    let tight_pix = tight_client.base | 2;
    tight_client.send_with_fds(
        tight_instance,
        &dri3_pixmap_from_buffers_request(
            order,
            tight_dmajor,
            tight_pix,
            tight_win,
            1,
            32,
            32,
            [128, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    assert_eq!(test_gpu_metrics(tight_instance).0, source_bytes);
    tight_client.send(
        tight_instance,
        &present_pixmap_request(
            order,
            tight_pmajor,
            tight_win,
            tight_pix,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let error = wait_for_packet(tight_instance, &mut tight_client);
    assert_eq!(error[0], 0, "expected BadAlloc error packet");
    assert_eq!(
        error[1], 11,
        "padded snapshot over a tight-fitting limit is BadAlloc"
    );
    let metrics = test_gpu_metrics(tight_instance);
    assert_eq!(
        (metrics.0, metrics.1),
        (source_bytes, 0),
        "failed admission keeps only the source charge and releases the reservation"
    );
    assert!(drain_events_raw(tight_instance).is_empty());
    assert_eq!(
        tight_client.get_image_pixels(tight_instance, tight_win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0,
        "rejected padded snapshot leaves target pixels untouched"
    );
    teardown(tight_instance);
}

#[test]
fn allocation_bounds_block_requests_before_any_backend_allocation_entry() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let order = ByteOrder::Little;
    let profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let side = 64u16;
    let tight = u64::from(side) * u64::from(side) * 4;
    let padding = 8 * 1024;
    let target_bound = tight + padding;
    let scratch_bound = 24 * 1024;
    let verified_bound = target_bound + scratch_bound;
    let device_neutral_estimate = tight + tight;
    let existing_bytes = 40 * 1024;
    let limit = 80 * 1024;
    assert!(
        existing_bytes + device_neutral_estimate <= limit,
        "the device-neutral estimate would have fit"
    );
    assert!(
        existing_bytes + verified_bound > limit,
        "the verified bound exceeds the remaining 40 KiB quota"
    );

    set_test_snapshot_padding(padding);
    set_test_snapshot_scratch(Some(scratch_bound));
    set_test_allocation_bound_profile(Some(full_bound_profile(&[])));
    let instance = create_gpu_instance(profiles, &formats, render_file.as_raw_fd(), 1, limit, 64);
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, side, side);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    assert_eq!(test_gpu_metrics(instance).0, 0);

    // Existing billed object leaves exactly 40 KiB of quota.
    let occupancy = memfd_with_len(existing_bytes as usize, 0x11);
    let occupancy_pix = client.base | 2;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            occupancy_pix,
            win,
            1,
            side,
            side,
            [u32::from(side) * 4, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[occupancy.as_raw_fd()],
    );
    pump(instance);
    let metrics = test_gpu_metrics(instance);
    assert_eq!(
        (metrics.0, metrics.1),
        (existing_bytes, 0),
        "existing imported object leaves 40 KiB"
    );

    let software_pix = client.base | 3;
    let gc = client.base | 4;
    client.create_pixmap(instance, 24, software_pix, ROOT_WINDOW, side, side);
    client.create_gc_fg(instance, gc, software_pix, 0x0011_2233);
    client.fill_rect(instance, software_pix, gc, 0, 0, side, side);

    // 1. DRI3 export of a software pixmap needs target + scratch backing.
    let attempts_before = test_allocation_attempts(instance);
    let err = client.expect_error(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, software_pix),
    );
    assert_eq!(err.code, 11, "export over the remaining 40 KiB is BadAlloc");
    assert_eq!(
        test_allocation_attempts(instance),
        attempts_before,
        "rejected export makes zero allocation-entry calls"
    );
    let metrics = test_gpu_metrics(instance);
    assert_eq!((metrics.0, metrics.1), (existing_bytes, 0));
    assert!(drain_events_raw(instance).is_empty());
    assert_eq!(
        client.get_image_pixels(instance, software_pix, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0x0011_2233,
        "rejected export leaves source pixels unchanged"
    );
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0,
        "rejected export leaves target contents unchanged"
    );

    // Releasing the prior object through a normal path frees at least 8 KiB.
    client.free_pixmap(instance, occupancy_pix);
    pump(instance);
    let after_release = test_gpu_metrics(instance).0;
    assert!(
        existing_bytes - after_release >= 8 * 1024,
        "normal release frees at least 8 KiB of prior occupancy"
    );
    assert_eq!(after_release, 0);

    let attempts_before = test_allocation_attempts(instance);
    let (_, reply, fds) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, software_pix),
    );
    assert_eq!(reply[1], 1);
    assert_eq!(fds.len(), 1);
    assert_eq!(
        fd_length(fds[0]),
        target_bound,
        "exported target kernel length equals the verified backend bound"
    );
    assert_eq!(
        test_allocation_attempts(instance) - attempts_before,
        2,
        "successful export allocates target and scratch"
    );
    let trace: Vec<(u64, u64, u64)> = test_allocation_trace(instance)
        .into_iter()
        .filter(|(attempt, _, _)| *attempt > attempts_before)
        .collect();
    assert_eq!(trace.len(), 2);
    for (_, used, reserved) in &trace {
        assert_eq!(*used, 0, "allocations enter after the prior object left");
        assert_eq!(
            *reserved, verified_bound,
            "48 KiB is reserved atomically before the first allocation entry"
        );
    }
    let metrics = test_gpu_metrics(instance);
    assert_eq!(
        (metrics.0, metrics.1),
        (verified_bound, 0),
        "export settles to actual lengths and clears the reservation"
    );
    assert_eq!(
        test_scratch_usage(instance).last().map(|(_, len)| *len),
        Some(scratch_bound)
    );
    eprintln!(
        "[PREALLOC] case=dri3_export denied_attempts=0 success_trace={trace:?} used={} reserved={}",
        metrics.0, metrics.1
    );
    close_raw_fds(&fds);
    client.free_pixmap(instance, software_pix);
    pump(instance);
    assert_eq!(test_gpu_metrics(instance).0, 0);

    // 2. GPU Present allocates target and scratch for the full snapshot.
    let source = memfd_with_len(tight as usize, 0x22);
    let source_pix = client.base | 5;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            source_pix,
            win,
            1,
            side,
            side,
            [u32::from(side) * 4, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[source.as_raw_fd()],
    );
    pump(instance);
    assert_eq!(test_gpu_metrics(instance).0, tight);
    let occupancy2 = memfd_with_len(scratch_bound as usize, 0x33);
    let occupancy_pix2 = client.base | 6;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            occupancy_pix2,
            win,
            1,
            side,
            side,
            [u32::from(side) * 4, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[occupancy2.as_raw_fd()],
    );
    pump(instance);
    let metrics = test_gpu_metrics(instance);
    assert_eq!(
        (metrics.0, metrics.1),
        (tight + scratch_bound, 0),
        "source plus held object leaves 40 KiB"
    );

    let attempts_before = test_allocation_attempts(instance);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, source_pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let error = wait_for_packet(instance, &mut client);
    assert_eq!(error[0], 0, "expected BadAlloc error packet");
    assert_eq!(
        error[1], 11,
        "Present over the remaining 40 KiB is BadAlloc"
    );
    assert_eq!(
        test_allocation_attempts(instance),
        attempts_before,
        "rejected Present makes zero allocation-entry calls"
    );
    let metrics = test_gpu_metrics(instance);
    assert_eq!(
        (metrics.0, metrics.1),
        (tight + scratch_bound, 0),
        "rejected Present keeps the bill and reservation unchanged"
    );
    assert!(drain_events_raw(instance).is_empty());
    assert!(drain_present_client_events(&mut client, order, pmajor).is_empty());
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0,
        "rejected Present leaves target contents unchanged"
    );

    client.free_pixmap(instance, occupancy_pix2);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        tight,
        "releasing the held object frees 24 KiB"
    );

    let attempts_before = test_allocation_attempts(instance);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, source_pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    let desc = unsafe { buffer.payload.buffer };
    assert_eq!(desc.present_serial, 2);
    assert_eq!(
        test_allocation_attempts(instance) - attempts_before,
        2,
        "successful Present allocates target and scratch"
    );
    let trace: Vec<(u64, u64, u64)> = test_allocation_trace(instance)
        .into_iter()
        .filter(|(attempt, _, _)| *attempt > attempts_before)
        .collect();
    assert_eq!(trace.len(), 2);
    for (_, used, reserved) in &trace {
        assert_eq!(*used, tight, "the source remains billed during allocation");
        assert_eq!(
            *reserved, verified_bound,
            "48 KiB is reserved atomically before the first allocation entry"
        );
    }
    let metrics = test_gpu_metrics(instance);
    assert_eq!(
        (metrics.0, metrics.1),
        (tight + verified_bound, 0),
        "Present settles to actual lengths and clears the reservation"
    );
    assert_eq!(
        fd_length(buffer.header.fds[desc.plane_fd_index[0] as usize]),
        target_bound,
        "snapshot target kernel length equals the verified backend bound"
    );
    assert_eq!(
        test_scratch_usage(instance).last().map(|(_, len)| *len),
        Some(scratch_bound)
    );
    eprintln!(
        "[PREALLOC] case=gpu_present denied_attempts=0 success_trace={trace:?} used={} reserved={}",
        metrics.0, metrics.1
    );
    settle_event(instance, &buffer);
    client.free_pixmap(instance, source_pix);
    client.unmap_window(instance, win);
    pump(instance);
    assert_eq!(test_gpu_metrics(instance).0, 0);
    teardown(instance);
}

#[test]
fn replaced_returned_and_stopped_snapshots_stay_charged_until_acquire_settles() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let source_bytes: u64 = 8 * 8 * 4;
    let snapshot_bytes: u64 = 8 * 8 * 4;
    let order = ByteOrder::Little;
    let setup = |render_file: &File| {
        let instance = create_gpu_instance(
            PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
            &formats,
            render_file.as_raw_fd(),
            1,
            4 * 1024 * 1024,
            64,
        );
        let mut client = Client::connect(instance, order);
        let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
        let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
        client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
        client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
        let win = client.base | 1;
        client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
        client.map_window(instance, win);
        pump(instance);
        drain_and_settle(instance);
        let pix = client.base | 2;
        let fd = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
        (instance, client, pmajor, win, pix)
    };

    // 1. Replacing an undelivered BUFFER keeps the superseded snapshot
    // charged until its blocked acquire fence settles.
    let (instance, mut client, pmajor, win, pix) = setup(&render_file);
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_due(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "first undelivered candidate is charged"
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_due(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + 2 * snapshot_bytes,
        "replaced unsettled snapshot stays charged alongside the replacement"
    );
    let (replacement, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { replacement.payload.buffer.present_serial }, 2);
    release_test_snapshot_acquires();
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "superseded storage is reclaimed only after its acquire fence signals"
    );
    settle_event(instance, &replacement);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "the delivered snapshot remains the mapped window backing"
    );

    // 2. Returning a BUFFER with -1 does not release an unsettled snapshot
    // early either.
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 3, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (returned, _) = wait_for_buffer_event(instance);
    set_test_block_snapshot_acquire(false);
    let token = unsafe { returned.payload.buffer.token };
    close_raw_fds(&returned.header.fds[..returned.header.fd_count as usize]);
    assert_eq!(
        xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1),
        V2_OK
    );
    // Withdraw both the window backing reference and the returned token while
    // the acquire fence is still unsignalled: the returned snapshot remains
    // charged until the fence actually signals (C-X03-BUDGET, review
    // 5026226175).
    client.unmap_window(instance, win);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + 2 * snapshot_bytes,
        "unmap plus done(-1) without acquire signal keeps the snapshot and its base reader charged"
    );
    release_test_snapshot_acquires();
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes,
        "returned snapshot is reclaimed once its acquire fence signals"
    );
    teardown(instance);

    // 3. stop() retains undelivered BUFFER snapshots instead of dropping them.
    let (inst2, mut client2, pmajor2, win2, pix2) = setup(&render_file);
    set_test_block_snapshot_acquire(true);
    client2.send(
        inst2,
        &present_pixmap_request(order, pmajor2, win2, pix2, 4, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_due(inst2);
    assert_eq!(test_gpu_metrics(inst2).0, source_bytes + snapshot_bytes);
    assert_eq!(xsv_stop(inst2), 0);
    assert!(
        test_gpu_metrics(inst2).0 >= snapshot_bytes,
        "stop retains an undelivered snapshot while its write is unsettled"
    );
    set_test_block_snapshot_acquire(false);
    release_test_snapshot_acquires();
    assert_eq!(xsv_destroy(inst2), 0);
}

#[test]
fn buffer_return_accepts_only_minus_one_or_valid_release_sync_file() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let source_bytes: u64 = 8 * 8 * 4;
    let snapshot_bytes: u64 = 8 * 8 * 4;
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix = client.base | 2;
    let fd = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    let token = unsafe { buffer.payload.buffer.token };
    close_raw_fds(&buffer.header.fds[..buffer.header.fd_count as usize]);
    let charged = test_gpu_metrics(instance).0;
    assert_eq!(charged, source_bytes + snapshot_bytes);

    // Only -1 or a real release sync_file is accepted; pipes, memfds, named
    // files and negative descriptors other than -1 leave the caller fd, token
    // and bill untouched (C-X03-ABI, review 5017527171).
    let plain = memfd_with_len(4, 0);
    let (pipe_read, pipe_write) = make_pipe();
    let named = std::env::temp_dir().join(format!("x03-release-{}", std::process::id()));
    {
        let mut file = File::create(&named).expect("named release file");
        file.write_all(&[0u8; 4]).expect("named release bytes");
    }
    let named_file = File::open(&named).expect("open named release");
    let rejected = [
        plain.as_raw_fd(),
        pipe_read.as_raw_fd(),
        pipe_write.as_raw_fd(),
        named_file.as_raw_fd(),
        -2,
    ];
    for fd in rejected {
        assert_eq!(
            xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, fd),
            V2_INVALID,
            "release fd {fd} must be rejected"
        );
        if fd >= 0 {
            assert!(fd_is_open(fd), "caller keeps rejected fd {fd}");
        }
        assert_eq!(
            test_gpu_metrics(instance).0,
            charged,
            "rejected return leaves the bill unchanged"
        );
    }
    std::fs::remove_file(&named).ok();
    // The token is still active and settles cleanly with -1.
    assert_eq!(
        xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1),
        V2_OK
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "the delivered snapshot remains the mapped window backing"
    );
    assert_eq!(
        xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1),
        V2_NOT_FOUND
    );

    // Backend-boundary release fixtures distinguish waiting, unknown and
    // signalled states; unknown results stay charged until proven ready.
    {
        client.send(
            instance,
            &present_pixmap_request(order, pmajor, win, pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
        );
        let (buffer2, _) = wait_for_buffer_event(instance);
        let token2 = unsafe { buffer2.payload.buffer.token };
        close_raw_fds(&buffer2.header.fds[..buffer2.header.fd_count as usize]);
        let keep = memfd_with_len(4, 0);
        let pass = dup_fd(keep.as_raw_fd());
        set_test_release_fence(keep.as_raw_fd());
        assert_eq!(
            xsv_buffer_done_v2(instance, token2, BUFFER_PRESENTED, pass),
            V2_OK
        );
        // Release the mapped window backing so the release fence alone holds
        // the snapshot charged (C-X03-BUDGET).
        client.unmap_window(instance, win);
        pump(instance);
        assert_eq!(
            test_gpu_metrics(instance).0,
            source_bytes + snapshot_bytes,
            "waiting release fence keeps snapshot storage charged"
        );
        pump(instance);
        assert_eq!(test_gpu_metrics(instance).0, source_bytes + snapshot_bytes);
        set_test_release_fence_unknown(keep.as_raw_fd());
        pump(instance);
        assert_eq!(
            test_gpu_metrics(instance).0,
            source_bytes + snapshot_bytes,
            "unknown device result must not reduce the charge"
        );
        settle_test_release_fence(keep.as_raw_fd());
        pump(instance);
        assert_eq!(
            test_gpu_metrics(instance).0,
            source_bytes,
            "proven-ready release fence reclaims the snapshot"
        );
    }
    teardown(instance);
}

#[test]
fn queued_candidate_replacement_uses_new_identity_and_merges_damage() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    let gc = client.base | 2;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    let initial = drain_and_settle(instance);
    let first_frame = initial.iter().position(|event| {
        event.header.tag == EVENT_V2_BUFFER || event.header.tag == EVENT_V2_FRAME
    });
    let upsert = initial
        .iter()
        .position(|event| event.header.tag == EVENT_TAG_SURFACE_UPSERT);
    assert!(upsert.is_some(), "map announces SURFACE_UPSERT");
    assert!(
        first_frame.is_none_or(|frame| upsert.unwrap() < frame),
        "UPSERT precedes any frame"
    );

    let pix_a = client.base | 10;
    let pix_b = client.base | 11;
    let fd_a = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    let fd_b = memfd_with_pixels(&vec![0x0000_00ffu32; 64]);
    for (pix, fd) in [(pix_a, fd_a.as_raw_fd()), (pix_b, fd_b.as_raw_fd())] {
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd],
        );
    }

    // First delivered BUFFER stays valid while later candidates replace each
    // other and the queue slot is reused.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_a, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (base_buffer, _) = wait_for_buffer_event(instance);
    let base_desc = unsafe { base_buffer.payload.buffer };
    let base_seq = base_buffer.header.frame_sequence;

    let left = client.base | 20;
    let right = client.base | 21;
    client.create_region(instance, xfixes_major, left, &[(0, 0, 2, 2)]);
    client.create_region(instance, xfixes_major, right, &[(4, 0, 2, 2)]);
    // Same Pixmap and same serial twice while the host has not drained the
    // queue: the second replaces the first, gets a fresh present_id, token and
    // higher frame_sequence, and keeps the merged damage of both.
    let used_before_candidate = test_gpu_metrics(instance).0;
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_a, 10, 0, left, 0, 0, 0, 0, 0, 0),
    );
    pump_until(instance, || {
        test_gpu_metrics(instance).0 > used_before_candidate
    });
    let copies_after_first = test_gpu_metrics(instance).2;
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_b, 10, 0, right, 0, 0, 0, 0, 0, 0),
    );
    pump_until(instance, || {
        test_gpu_metrics(instance).2 > copies_after_first
    });
    let (merged, damage) = wait_for_buffer_event(instance);
    let merged_desc = unsafe { merged.payload.buffer };
    assert_eq!(merged_desc.present_serial, 10);
    assert_ne!(merged_desc.present_id, base_desc.present_id);
    assert_ne!(merged_desc.token, base_desc.token);
    assert!(
        merged.header.frame_sequence >= base_seq + 2,
        "replacement consumes a new unified sequence (hole allowed): base {base_seq}, replacement {}",
        merged.header.frame_sequence
    );
    assert_eq!(
        damage
            .iter()
            .map(|rect| (rect.x, rect.y, rect.width, rect.height))
            .collect::<Vec<_>>(),
        vec![(0, 0, 2, 2), (4, 0, 2, 2)],
        "replacement retains both candidates' damage"
    );
    let snapshot = read_fd_bytes(
        merged.header.fds[merged_desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    let pixel = |x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            snapshot[index],
            snapshot[index + 1],
            snapshot[index + 2],
            snapshot[index + 3],
        ]) & 0x00ff_ffff
    };
    assert_eq!(
        pixel(0, 0),
        0x0000_ff00,
        "first candidate's update survives"
    );
    assert_eq!(pixel(4, 0), 0x0000_00ff, "second candidate applied");
    assert_eq!(
        next_with_capacity(instance, std::mem::size_of::<XsvEventV2>()).0,
        V2_AGAIN,
        "the replaced candidate is not delivered"
    );
    // The previously delivered token was never cancelled by replacement.
    close_raw_fds(&base_buffer.header.fds[..base_buffer.header.fd_count as usize]);
    assert_eq!(
        xsv_buffer_done_v2(instance, base_desc.token, BUFFER_PRESENTED, -1),
        V2_OK
    );
    settle_event(instance, &merged);

    // FRAME -> BUFFER replacement (software frame queued, then GPU Present).
    client.create_gc_fg(instance, gc, win, 0x00ff_0000);
    client.fill_rect(instance, win, gc, 0, 0, 4, 4);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_b, 20, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (frame_to_buffer, switch_damage) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { frame_to_buffer.payload.buffer.present_serial }, 20);
    assert_eq!(
        switch_damage
            .iter()
            .map(|rect| (rect.x, rect.y, rect.width, rect.height))
            .collect::<Vec<_>>(),
        vec![(0, 0, 8, 8)],
        "FRAME->BUFFER switch emits full-Surface damage"
    );
    settle_event(instance, &frame_to_buffer);

    // BUFFER -> FRAME replacement (GPU buffer queued, then software draw).
    let copies_before_candidate = test_gpu_metrics(instance).2;
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_a, 21, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_until(instance, || {
        test_gpu_metrics(instance).2 > copies_before_candidate
    });
    client.fill_rect(instance, win, gc, 0, 0, 2, 2);
    let (buffer_to_frame, _, switch_damage) = wait_for_frame_event(instance);
    assert_eq!(
        switch_damage
            .iter()
            .map(|rect| (rect.x, rect.y, rect.width, rect.height))
            .collect::<Vec<_>>(),
        vec![(0, 0, 8, 8)],
        "BUFFER->FRAME switch emits full-Surface damage"
    );
    assert!(buffer_to_frame.header.frame_sequence > frame_to_buffer.header.frame_sequence);
    assert_eq!(
        next_with_capacity(instance, std::mem::size_of::<XsvEventV2>()).0,
        V2_AGAIN,
        "replaced BUFFER candidate is not delivered"
    );
    settle_event(instance, &buffer_to_frame);

    // HIDE drops undelivered candidates and retires already delivered tokens.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_a, 30, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (hidden_lease, _) = wait_for_buffer_event(instance);
    let hidden_desc = unsafe { hidden_lease.payload.buffer };
    close_raw_fds(&hidden_lease.header.fds[..hidden_lease.header.fd_count as usize]);
    client.unmap_window(instance, win);
    pump(instance);
    let hidden = drain_events_raw(instance);
    assert!(hidden
        .iter()
        .any(|event| event.header.tag == EVENT_TAG_SURFACE_HIDE));
    assert!(
        !hidden
            .iter()
            .any(|event| event.header.tag == EVENT_V2_BUFFER),
        "no old BUFFER after HIDE"
    );
    assert_eq!(
        xsv_buffer_done_v2(instance, hidden_desc.token, BUFFER_PRESENTED, -1),
        V2_STALE,
        "HIDE retires the delivered token"
    );
    pump(instance);
    assert!(drain_events_raw(instance).is_empty());
    teardown(instance);
}

#[test]
fn gpu_credit_limit_pauses_and_resumes_work_candidates_and_delivered_tokens() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        8 * 1024 * 1024,
        1,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let mut other = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win1 = client.base | 1;
    client.create_window(instance, win1, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win1);
    pump(instance);
    drain_and_settle(instance);
    let eid1 = client.base | 30;
    client.send(
        instance,
        &present_select_input_request(order, pmajor, eid1, win1, 2),
    );
    let pix_green = client.base | 10;
    let pix_blue = client.base | 11;
    let fd_green = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    let fd_blue = memfd_with_pixels(&vec![0x0000_00ffu32; 64]);
    for (pix, fd) in [
        (pix_green, fd_green.as_raw_fd()),
        (pix_blue, fd_blue.as_raw_fd()),
    ] {
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win1,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd],
        );
    }

    // Part A: one delivered token fills N=1 credit; the next GPU Present waits
    // without changing pixels or emitting Complete, and resumes exactly once.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win1, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    let first_desc = unsafe { first.payload.buffer };
    let first_events = drain_present_client_events(&mut client, order, pmajor);
    assert!(first_events
        .iter()
        .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 1)));
    assert_eq!(
        client.get_image_pixels(instance, win1, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0x0000_ff00
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win1, pix_blue, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    for _ in 0..4 {
        pump(instance);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        drain_events_raw(instance).is_empty(),
        "no host frame while delivered-token credit is full"
    );
    assert!(
        client.try_read_packet(20).is_none(),
        "no CompleteNotify while the connection is paused"
    );
    assert_eq!(
        other.get_image_pixels(instance, win1, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0x0000_ff00,
        "blocked Present leaves target pixels and previous content untouched"
    );
    assert_eq!(other.get_geometry(instance, ROOT_WINDOW), (320, 240));

    close_raw_fds(&first.header.fds[..first.header.fd_count as usize]);
    assert_eq!(
        xsv_buffer_done_v2(instance, first_desc.token, BUFFER_PRESENTED, -1),
        V2_OK
    );
    pump(instance);
    let (second, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { second.payload.buffer.present_serial }, 2);
    assert_eq!(
        test_gpu_metrics(instance).2,
        2,
        "the paused Present runs once after credit returns"
    );
    let second_events = drain_present_client_events(&mut client, order, pmajor);
    assert_eq!(
        second_events
            .iter()
            .filter(
                |event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 2)
            )
            .count(),
        1,
        "exactly one CompleteNotify for the resumed Present"
    );
    assert_eq!(
        other.get_image_pixels(instance, win1, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0x0000_00ff
    );
    assert_eq!(
        next_with_capacity(instance, std::mem::size_of::<XsvEventV2>()).0,
        V2_AGAIN,
        "no duplicate BUFFER after resume"
    );
    settle_event(instance, &second);
    pump(instance);
    assert!(drain_events_raw(instance).is_empty());

    // Part B: an undelivered snapshot fills N=1; same-Surface replacement
    // reuses the slot, while another Surface's Present pauses until a slot opens.
    let win2 = client.base | 2;
    client.create_window(instance, win2, ROOT_WINDOW, 20, 0, 8, 8);
    client.map_window(instance, win2);
    pump(instance);
    drain_and_settle(instance);
    let eid2 = client.base | 31;
    client.send(
        instance,
        &present_select_input_request(order, pmajor, eid2, win2, 2),
    );
    let copies_before = test_gpu_metrics(instance).2;
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win1, pix_green, 10, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_until(instance, || test_gpu_metrics(instance).2 > copies_before);
    let copies_after_ten = test_gpu_metrics(instance).2;
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win1, pix_green, 11, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_until(instance, || test_gpu_metrics(instance).2 > copies_after_ten);
    let _ = drain_present_client_events(&mut client, order, pmajor);
    // The queued candidate now occupies the single slot on win1.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win2, pix_blue, 20, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    for _ in 0..4 {
        pump(instance);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        client.try_read_packet(20).is_none(),
        "win2 Present waits while win1 holds the queued snapshot credit"
    );
    assert_eq!(
        other.get_image_pixels(instance, win2, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0
    );
    assert_eq!(other.get_geometry(instance, ROOT_WINDOW), (320, 240));
    // Draining the single host slot reveals only the replacement candidate.
    let queued = drain_events_raw(instance);
    assert_eq!(queued.len(), 1, "only one queued BUFFER for the Surface");
    assert_eq!(queued[0].header.xid, win1);
    let replaced_desc = unsafe { queued[0].payload.buffer };
    assert_eq!(replaced_desc.present_serial, 11);
    close_raw_fds(&queued[0].header.fds[..queued[0].header.fd_count as usize]);
    assert_eq!(
        xsv_buffer_done_v2(instance, replaced_desc.token, BUFFER_PRESENTED, -1),
        V2_OK
    );
    pump(instance);
    let (win2_buffer, _) = wait_for_buffer_event(instance);
    assert_eq!(win2_buffer.header.xid, win2);
    assert_eq!(unsafe { win2_buffer.payload.buffer.present_serial }, 20);
    let win2_events = drain_present_client_events(&mut client, order, pmajor);
    assert_eq!(
        win2_events
            .iter()
            .filter(
                |event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 20)
            )
            .count(),
        1
    );
    settle_event(instance, &win2_buffer);
    teardown(instance);
}

#[test]
fn sync_parked_present_replay_respects_gpu_credit() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        8 * 1024 * 1024,
        1,
    );
    let order = ByteOrder::Little;
    let mut leader = Client::connect(instance, order);
    let mut parked = Client::connect(instance, order);
    let mut other = Client::connect(instance, order);
    let (_, smajor, _, _) = parked.query_extension(instance, b"SYNC");
    parked.reply(instance, &sync_initialize_request(order, smajor, 3, 1));
    let (_, dmajor, _, _) = leader.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = leader.query_extension(instance, b"Present");
    leader.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    leader.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let (_, parked_dmajor, _, _) = parked.query_extension(instance, b"DRI3");
    let (_, parked_pmajor, _, _) = parked.query_extension(instance, b"Present");
    parked.reply(instance, &version_u32_request(order, parked_dmajor, 1, 2));
    parked.reply(instance, &version_u32_request(order, parked_pmajor, 1, 2));

    // Leader's delivered BUFFER fills the single GPU credit slot.
    let win1 = leader.base | 1;
    leader.create_window(instance, win1, ROOT_WINDOW, 0, 0, 8, 8);
    leader.map_window(instance, win1);
    pump(instance);
    drain_and_settle(instance);
    let eid1 = leader.base | 30;
    leader.send(
        instance,
        &present_select_input_request(order, pmajor, eid1, win1, 2),
    );
    let pix_green = leader.base | 10;
    let fd_green = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    leader.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_green,
            win1,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd_green.as_raw_fd()],
    );
    leader.send(
        instance,
        &present_pixmap_request(order, pmajor, win1, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (held, _) = wait_for_buffer_event(instance);
    let held_desc = unsafe { held.payload.buffer };

    // Parked connection keeps an untriggered shared fence await, then queues
    // two GPU Presents behind it.
    let win2 = parked.base | 1;
    parked.create_window(instance, win2, ROOT_WINDOW, 20, 0, 8, 8);
    parked.map_window(instance, win2);
    pump(instance);
    drain_and_settle(instance);
    let eid2 = parked.base | 31;
    parked.send(
        instance,
        &present_select_input_request(order, parked_pmajor, eid2, win2, 2),
    );
    let pix_blue = parked.base | 11;
    let fd_blue = memfd_with_pixels(&vec![0x0000_00ffu32; 64]);
    parked.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            parked_dmajor,
            pix_blue,
            win2,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd_blue.as_raw_fd()],
    );
    let await_fence = shared_x_fence(false);
    let fence = parked.base | 40;
    parked.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, parked_dmajor, win2, fence, false),
        &[await_fence.as_raw_fd()],
    );
    let _await_seq = parked.send_raw(&sync_await_fence_request(order, smajor, &[fence]));
    parked.send(
        instance,
        &present_pixmap_request(
            order,
            parked_pmajor,
            win2,
            pix_blue,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    parked.send(
        instance,
        &present_pixmap_request(
            order,
            parked_pmajor,
            win2,
            pix_blue,
            2,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    pump(instance);
    assert!(
        parked.try_read_packet(30).is_none(),
        "awaiting connection holds its Presents"
    );

    // Wake the parked connection: credit is still full, so the parked head
    // must stay parked instead of being replayed past the admission gate.
    trigger_shared_fence(&await_fence);
    for _ in 0..4 {
        pump(instance);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        test_gpu_metrics(instance).1,
        0,
        "parked Presents reserve nothing while GPU credit is full"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "parked Present commits nothing while GPU credit is full"
    );
    assert!(
        parked.try_read_packet(30).is_none(),
        "parked Present emits no CompleteNotify while credit is full"
    );
    assert_eq!(
        other.get_image_pixels(instance, win2, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0,
        "parked Present leaves target pixels untouched"
    );
    assert_eq!(other.get_geometry(instance, ROOT_WINDOW), (320, 240));

    // Freeing the single credit lets the parked Present run exactly once.
    close_raw_fds(&held.header.fds[..held.header.fd_count as usize]);
    assert_eq!(
        xsv_buffer_done_v2(instance, held_desc.token, BUFFER_PRESENTED, -1),
        V2_OK
    );
    let (first, _) = wait_for_buffer_event(instance);
    assert_eq!(first.header.xid, win2);
    assert_eq!(unsafe { first.payload.buffer.present_serial }, 1);
    let first_events = drain_present_client_events(&mut parked, order, parked_pmajor);
    assert_eq!(
        first_events
            .iter()
            .filter(
                |event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 1)
            )
            .count(),
        1,
        "the first parked Present commits once after credit returns"
    );
    assert_eq!(
        next_with_capacity(instance, std::mem::size_of::<XsvEventV2>()).0,
        V2_AGAIN,
        "the second parked Present waits behind the new token"
    );
    settle_event(instance, &first);
    let (second, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { second.payload.buffer.present_serial }, 2);
    let second_events = drain_present_client_events(&mut parked, order, parked_pmajor);
    assert_eq!(
        second_events
            .iter()
            .filter(
                |event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 2)
            )
            .count(),
        1,
        "the second parked Present commits once after the first settles"
    );
    settle_event(instance, &second);
    teardown(instance);
}

#[test]
fn deferred_source_end_waits_for_gpu_reader_and_unproven_signals() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    let source_bytes: u64 = 8 * 8 * 4;
    let snapshot_bytes: u64 = 8 * 8 * 4;

    // A plain Pixmap Present with an idle fence: the commit delivers the
    // BUFFER and Complete immediately, but the source stays charged and the
    // IdleNotify/idle fence wait until the broker's GPU reader settles
    // (C-X03-COMMIT, review 5022612460).
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 51;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, idle_fence, 0, 0),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { buffer.payload.buffer.present_serial }, 1);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "reader-pending commit keeps the source charged"
    );
    assert_eq!(
        shared_fence_word(&idle_shared),
        0,
        "idle fence stays untriggered while the GPU reader is unsettled"
    );
    let mut saw_complete = false;
    for _ in 0..4 {
        if let Some(packet) = client.try_read_packet(30) {
            if packet[0] == 35 {
                if let PresentEvent::Complete(complete) =
                    decode_present_event(order, pmajor, &packet).expect("present event")
                {
                    if complete.serial == 1 {
                        saw_complete = true;
                    }
                }
            }
        }
    }
    assert!(saw_complete, "Complete may precede the deferred source end");
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PresentEvent::Idle(_))),
        "no IdleNotify before the GPU reader finishes"
    );
    // Freeing the pixmap while the reader is pending must not reclaim the
    // source charge: the retained clone pins it until the reader settles
    // (C-108, C-25, C-X03-COMMIT).
    client.free_pixmap(instance, pix);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "a freed source stays charged while its reader is unsettled"
    );
    release_test_snapshot_acquires();
    pump(instance);
    assert_eq!(
        shared_fence_word(&idle_shared),
        1,
        "idle fence triggers once the reader settles"
    );
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 1)),
        "IdleNotify follows the settled reader"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        snapshot_bytes,
        "the freed source is reclaimed only after the reader settles"
    );
    settle_event(instance, &buffer);
    assert_eq!(
        test_gpu_metrics(instance).0,
        snapshot_bytes,
        "the delivered snapshot stays as the window backing after the token returns"
    );

    // A PixmapSynced Present whose release signal fails: the release point
    // stays unsignalled, no CompleteNotify is sent, and the source stays
    // charged until the signal actually succeeds (C-X03-COMMIT).
    let timeline_formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
    )];
    let synced = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF | PROFILE_PRESENT_TIMELINE,
        &timeline_formats,
        render_file.as_raw_fd(),
        2,
        4 * 1024 * 1024,
        64,
    );
    let mut synced_client = Client::connect(synced, order);
    let (_, sd_major, _, _) = synced_client.query_extension(synced, b"DRI3");
    let (_, sp_major, _, _) = synced_client.query_extension(synced, b"Present");
    synced_client.reply(synced, &version_u32_request(order, sd_major, 1, 4));
    synced_client.reply(synced, &version_u32_request(order, sp_major, 1, 4));
    let synced_win = synced_client.base | 1;
    synced_client.create_window(synced, synced_win, ROOT_WINDOW, 0, 0, 8, 8);
    synced_client.map_window(synced, synced_win);
    pump(synced);
    drain_and_settle(synced);
    let synced_pix = synced_client.base | 2;
    let synced_pixels = memfd_with_pixels(&vec![0x0022_3344u32; 64]);
    synced_client.send_with_fds(
        synced,
        &dri3_pixmap_from_buffers_request(
            order,
            sd_major,
            synced_pix,
            synced_win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[synced_pixels.as_raw_fd()],
    );
    let rel_r = memfd_with_len(4, 0);
    set_test_syncobj_fd(rel_r.as_raw_fd());
    let rel_obj = synced_client.base | 61;
    synced_client.send_with_fds(
        synced,
        &dri3_import_syncobj_request(order, sd_major, rel_obj, synced_win),
        &[rel_r.as_raw_fd()],
    );
    synced_client.send(
        synced,
        &present_select_input_request(order, sp_major, synced_client.base | 30, synced_win, 2),
    );
    set_test_syncobj_errors(false, true);
    set_test_block_snapshot_acquire(true);
    synced_client.send(
        synced,
        &present_pixmap_synced_request(
            order, sp_major, synced_win, synced_pix, 1, 0, rel_obj, 0, 5, 0, 0,
        ),
    );
    let (synced_buffer, _) = wait_for_buffer_event(synced);
    assert_eq!(unsafe { synced_buffer.payload.buffer.present_serial }, 1);
    assert_eq!(
        test_syncobj_point(synced, rel_obj),
        Some(0),
        "failed release signal does not advance the release point"
    );
    let events = drain_present_client_events(&mut synced_client, order, sp_major);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 1)),
        "failed release signal holds CompleteNotify"
    );
    assert_eq!(
        test_gpu_metrics(synced).0,
        source_bytes + snapshot_bytes,
        "unproven signal keeps the source charged"
    );
    synced_client.free_pixmap(synced, synced_pix);
    pump(synced);
    assert_eq!(
        test_gpu_metrics(synced).0,
        source_bytes + snapshot_bytes,
        "a freed source stays charged while its release signal is unproven"
    );
    set_test_syncobj_errors(false, false);
    release_test_snapshot_acquires();
    pump(synced);
    assert_eq!(
        test_syncobj_point(synced, rel_obj),
        Some(5),
        "healthy signal settles the deferred release point"
    );
    let events = drain_present_client_events(&mut synced_client, order, sp_major);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 1)),
        "CompleteNotify follows the settled release signal"
    );
    assert_eq!(
        test_gpu_metrics(synced).0,
        snapshot_bytes,
        "the freed source is reclaimed only after the release signal succeeds"
    );
    settle_event(synced, &synced_buffer);
    assert_eq!(
        test_gpu_metrics(synced).0,
        snapshot_bytes,
        "the delivered snapshot stays as the window backing after the token returns"
    );
    synced_client.send(synced, &dri3_free_syncobj_request(order, sd_major, rel_obj));
    teardown(synced);
    teardown(instance);
}

#[test]
fn fallback_readback_advances_on_readiness_not_inside_abi_retry() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let mut other = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    set_test_block_snapshot_acquire(false);
    release_test_snapshot_acquires();
    let desc = unsafe { buffer.payload.buffer };
    assert_eq!(desc.sync_mode, SYNC_MODE_SYNC_FILE);
    let token = desc.token;
    let mut seq_out = 0u64;

    // Hold the registered readback open: the ABI retry must return AGAIN
    // without touching the device, and dispatch must keep serving other
    // work instead of blocking on the readback (C-X03-FALLBACK, review
    // 5022612477).
    set_test_block_snapshot_readback(true);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token, &mut seq_out),
        V2_AGAIN
    );
    pump(instance);
    assert_eq!(
        test_pending_readbacks(instance),
        1,
        "the first fallback call actually initiates one backend readback"
    );
    let readbacks_before = test_gpu_metrics(instance).4;
    for _ in 0..4 {
        pump(instance);
        assert_eq!(
            other.get_geometry(instance, ROOT_WINDOW),
            (320, 240),
            "dispatch serves other work while the readback is held"
        );
        assert_eq!(
            client.get_geometry(instance, win),
            (8, 8),
            "the presenting connection keeps its ABI round-trips"
        );
    }
    assert_eq!(
        test_gpu_metrics(instance).4,
        readbacks_before,
        "dispatch never synchronously reads back while the readback is held"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "a held readback emits no FRAME"
    );
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token, &mut seq_out),
        V2_AGAIN,
        "the retry reuses the same pending readback"
    );

    // Releasing the readback lets poll readiness advance it exactly once.
    release_test_snapshot_readbacks();
    pump_until(instance, || test_pending_readbacks(instance) == 0);
    assert_eq!(xsv_buffer_fallback_v2(instance, token, &mut seq_out), V2_OK);
    assert!(seq_out > 0);
    let (frame, frame_pixels, _) = wait_for_frame_event(instance);
    assert_eq!(frame.header.frame_sequence, seq_out);
    assert_eq!(
        u32::from_le_bytes([
            frame_pixels[0],
            frame_pixels[1],
            frame_pixels[2],
            frame_pixels[3]
        ]) & 0x00ff_ffff,
        0x0011_2233
    );
    settle_event(instance, &frame);
    assert_eq!(
        test_gpu_metrics(instance).4,
        readbacks_before + 1,
        "the readback is billed exactly once"
    );

    // A readback that never settles expires at the deadline with INVALID and
    // never emits a late FRAME.
    let pix2 = client.base | 3;
    let pixels2 = memfd_with_pixels(&vec![0x0022_3344u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix2,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels2.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix2, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer2, _) = wait_for_buffer_event(instance);
    let token2 = unsafe { buffer2.payload.buffer.token };
    set_test_block_snapshot_readback(true);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token2, &mut seq_out),
        V2_AGAIN
    );
    pump(instance);
    assert_eq!(
        test_pending_readbacks(instance),
        1,
        "the timed-out fallback had a real in-flight readback"
    );
    set_test_monotonic_clock_ns(instance, 31_000_000_001);
    pump(instance);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token2, &mut seq_out),
        V2_INVALID
    );
    assert_eq!(
        test_pending_readbacks(instance),
        0,
        "the 30-second terminal stops tracking the in-flight readback"
    );
    release_test_snapshot_readbacks();
    pump(instance);
    assert!(
        drain_events_raw(instance).is_empty(),
        "a timed-out readback emits no late FRAME"
    );
    settle_event(instance, &buffer);
    settle_event(instance, &buffer2);

    // Present-triggered source readback (CpuReadback fallback) is also
    // bounded asynchronous work: while held, other clients keep round-tripping,
    // and a 30-second timeout delivers BadMatch with no late FRAME
    // (C-X03-FALLBACK, review 5026226145).
    let pix3 = client.base | 4;
    let pixels3 = memfd_with_pixels(&vec![0x0033_4455u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix3,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels3.as_raw_fd()],
    );
    set_test_monotonic_clock_ns(instance, 40_000_000_000);
    set_test_source_outcome(Some(SourceOutcome::CpuReadback));
    set_test_block_snapshot_readback(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix3, 3, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_due(instance);
    assert_eq!(
        test_pending_readbacks(instance),
        1,
        "source fallback initiates one bounded backend readback"
    );
    for _ in 0..4 {
        pump(instance);
        assert_eq!(
            other.get_geometry(instance, ROOT_WINDOW),
            (320, 240),
            "dispatch serves other clients while source readback is held"
        );
    }
    assert!(
        drain_events_raw(instance).is_empty(),
        "a held source readback emits no FRAME"
    );
    set_test_monotonic_clock_ns(instance, 70_000_000_001);
    let err = wait_for_packet(instance, &mut client);
    set_test_source_outcome(None);
    assert_eq!(err[0], 0, "timed-out source readback sends error");
    assert_eq!(err[1], 8, "timed-out source readback is BadMatch");
    assert_eq!(
        test_pending_readbacks(instance),
        0,
        "timed-out source readback clears pending tracking"
    );
    release_test_snapshot_readbacks();
    pump(instance);
    assert!(
        drain_events_raw(instance).is_empty(),
        "timed-out source readback emits no late FRAME"
    );
    teardown(instance);
}

#[test]
fn cpu_fallback_rejects_implicit_layout_and_sync_failure_without_partial_state() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let order = ByteOrder::Little;

    // Legacy implicit layout: MODIFIER_INVALID is not a verified linear
    // layout, so the CPU fallback must reject with BadMatch and keep the
    // previous content instead of mapping it (C-X03-FALLBACK, review
    // 5022612494).
    let implicit_formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_INVALID,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &implicit_formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let implicit_pix = client.base | 2;
    let implicit_fd = memfd_with_pixels(&vec![0x0044_5566u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffer_request(order, dmajor, implicit_pix, win, 64, 8, 8, 32, 24, 32),
        &[implicit_fd.as_raw_fd()],
    );
    set_test_source_outcome(Some(SourceOutcome::CpuReadback));
    let readbacks_before = test_gpu_metrics(instance).4;
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, implicit_pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let error = wait_for_packet(instance, &mut client);
    set_test_source_outcome(None);
    assert_eq!(error[0], 0, "expected BadMatch error packet");
    assert_eq!(error[1], 8, "implicit layout is BadMatch");
    assert_eq!(
        test_gpu_metrics(instance).4,
        readbacks_before,
        "an unsafe layout attempts no readback"
    );
    assert!(drain_events_raw(instance).is_empty());
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0,
        "rejected fallback leaves the target untouched"
    );
    teardown(instance);

    // A verified linear layout whose DMA-BUF sync fails at the backend
    // boundary is BadMatch too; the readback is billed once and a later
    // attempt with healthy sync delivers the FRAME.
    let linear_formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &linear_formats,
        render_file.as_raw_fd(),
        2,
        4 * 1024 * 1024,
        64,
    );
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    // Establish valid content a rejected fallback must preserve.
    let base_pix = client.base | 10;
    let base_fd = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            base_pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[base_fd.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, base_pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (base_buffer, _) = wait_for_buffer_event(instance);
    settle_event(instance, &base_buffer);
    let old_pixel = client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff;
    assert_eq!(old_pixel, 0x0011_2233);

    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0022_3344u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    set_test_source_outcome(Some(SourceOutcome::CpuReadback));
    let readbacks_before = test_gpu_metrics(instance).4;
    set_test_readback_sync_fail(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let error = wait_for_packet(instance, &mut client);
    set_test_readback_sync_fail(false);
    set_test_source_outcome(None);
    assert_eq!(error[0], 0, "expected BadMatch error packet");
    assert_eq!(error[1], 8, "sync failure at the backend is BadMatch");
    assert_eq!(
        test_gpu_metrics(instance).4,
        readbacks_before + 1,
        "the failed readback is billed exactly once"
    );
    assert!(drain_events_raw(instance).is_empty());
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        old_pixel,
        "a failed readback keeps the previous valid content"
    );
    // A healthy retry of the same source delivers exactly one FRAME.
    set_test_source_outcome(Some(SourceOutcome::CpuReadback));
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 3, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_due(instance);
    set_test_source_outcome(None);
    let (frame, frame_pixels, _) = wait_for_frame_event(instance);
    assert_eq!(
        u32::from_le_bytes([
            frame_pixels[0],
            frame_pixels[1],
            frame_pixels[2],
            frame_pixels[3]
        ]) & 0x00ff_ffff,
        0x0022_3344
    );
    settle_event(instance, &frame);
    assert_eq!(
        test_gpu_metrics(instance).4,
        readbacks_before + 2,
        "the retry bills one more readback, no more"
    );
    teardown(instance);
}

#[test]
fn snapshot_budget_covers_actual_allocation_and_real_scratch_before_commit() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    // S = 8x8 source, F = padded 8x8 snapshot, T = scratch, G = a second
    // retained source.  L - S - G = 2*(F+T) makes the design concurrency
    // boundary floor((L-S-T-G)/F) and the per-snapshot billing agree on 2
    // (C-X03-BUDGET, review 5022612508).
    let source_bytes: u64 = 8 * 8 * 4;
    let padding: u64 = 256;
    // A full-Surface temporary target is at least the tight Surface bytes; a
    // smaller configured scratch request must not under-reserve it.
    let scratch: u64 = source_bytes;
    let snapshot_bytes = source_bytes + padding;
    let other_source = source_bytes;
    let limit = source_bytes + other_source + 2 * (snapshot_bytes + scratch);
    // The design concurrency boundary is floor((L-S-T-G)/F); this fixture
    // must admit exactly two full snapshots before BadAlloc (C-X03-BUDGET).
    let admitted = (limit - source_bytes - scratch - other_source) / snapshot_bytes;
    assert_eq!(admitted, 2, "fixture concurrency boundary");
    set_test_snapshot_padding(padding);
    set_test_snapshot_scratch(Some(scratch));
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        limit,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let import_source = |client: &mut Client, pid: u32, color: u32| {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pid,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    };
    let pix = client.base | 2;
    import_source(&mut client, pix, 0x0011_2233);
    // G: a second retained source that is never presented.
    let other_pix = client.base | 3;
    import_source(&mut client, other_pix, 0x0022_3344);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + other_source,
        "S and G are charged on import"
    );

    // The reservation covers the padded snapshot plus scratch before any
    // allocation; the commit then bills the actual kernel lengths.
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let metrics = test_gpu_metrics(instance);
    assert_eq!(
        metrics.1,
        snapshot_bytes + scratch,
        "admission reserves padded F plus scratch T before allocation"
    );
    assert_eq!(metrics.0, source_bytes + other_source);
    pump_due(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + other_source + snapshot_bytes + scratch,
        "commit bills the actual padded allocation and real scratch"
    );
    assert_eq!(
        test_gpu_metrics(instance).1,
        0,
        "reservation converts atomically"
    );
    // The charged scratch is the actual allocation used by the compose, not
    // a separate estimate: its identity and kernel length must be live in the
    // ledger, and the live allocation lengths recompute the billed total.
    let scratch_usage = test_scratch_usage(instance);
    assert_eq!(scratch_usage.len(), 1);
    let (scratch_key, scratch_len) = scratch_usage[0];
    assert_eq!(scratch_len, scratch, "scratch kernel length");
    let live = test_allocations(instance);
    assert!(
        live.iter()
            .any(|(key, len)| *key == scratch_key && *len == scratch_len),
        "compose scratch is a live billed allocation"
    );
    assert_eq!(
        live.iter().map(|(_, len)| *len).sum::<u64>(),
        source_bytes + other_source + snapshot_bytes + scratch,
        "S + F + T + G recomputes from the live allocation identities"
    );

    // A second queued candidate replaces the first before any host delivery;
    // the superseded snapshot has no backing or candidate reference and stays
    // charged while its acquire fence is unready (C-X03-BUDGET).
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_due(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        limit,
        "S + G + 2*(F+T) bills the superseded and the queued snapshot"
    );
    let (second, damage) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { second.payload.buffer.present_serial }, 2);
    assert_eq!(
        damage
            .iter()
            .map(|rect| (rect.x, rect.y, rect.width, rect.height))
            .collect::<Vec<_>>(),
        vec![(0, 0, 8, 8)],
        "the replacement candidate covers the whole surface"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        limit,
        "the superseded snapshot keeps billing until its acquire settles"
    );
    let metrics = test_gpu_metrics(instance);
    assert_eq!(metrics.1, 0, "reservation converts atomically");

    // The third reservation exceeds the recomputed boundary while the
    // superseded snapshot is still unsettled and fails atomically: no event,
    // no pixel change, no partial charge.
    let allocations_before = test_allocations(instance);
    let scratch_before = test_scratch_usage(instance);
    let error = client.expect_error(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 3, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    assert_eq!(
        error.code, 11,
        "third snapshot exceeds the recomputed boundary"
    );
    let metrics = test_gpu_metrics(instance);
    assert_eq!((metrics.0, metrics.1), (limit, 0));
    assert_eq!(
        test_allocations(instance),
        allocations_before,
        "rejected snapshot leaves no partial allocation"
    );
    assert_eq!(
        test_scratch_usage(instance),
        scratch_before,
        "rejected snapshot never composes or consumes scratch"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "rejected snapshot emits no BUFFER"
    );
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0x0011_2233,
        "rejected snapshot leaves the target untouched"
    );

    // Releasing the superseded snapshot's acquire fence reclaims its snapshot
    // and scratch; the delivered snapshot becomes the mapped window backing
    // and stays charged after its token returns (C-X03-BUDGET).
    release_test_snapshot_acquires();
    pump(instance);
    set_test_block_snapshot_acquire(false);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + other_source + snapshot_bytes + scratch,
        "the superseded snapshot releases snapshot and scratch on acquire settle"
    );
    settle_event(instance, &second);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + other_source + snapshot_bytes + scratch,
        "the delivered snapshot stays as the mapped window backing"
    );

    // With the released budget the next present is admitted again; it
    // composes over the retained backing and replaces it on delivery.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 4, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (third, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { third.payload.buffer.present_serial }, 4);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + other_source + snapshot_bytes + scratch,
        "the replacement snapshot replaces the previous backing without double billing"
    );
    settle_event(instance, &third);
    client.unmap_window(instance, win);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + other_source,
        "unmapping releases the retained window backing"
    );
    teardown(instance);
}

#[test]
fn fence_export_failure_keeps_snapshot_unproven_and_charged() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let source_bytes: u64 = 8 * 8 * 4;
    let snapshot_bytes: u64 = 8 * 8 * 4;
    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );

    // The blit is submitted but this submission cannot export a completion
    // fence: the snapshot is not proven settled, so no BUFFER is published
    // and the storage stays billed until proven (C-X03-BUDGET, review
    // 5022612520).  A CPU fallback must not settle the GPU source reader
    // early either (review 5026226137).
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    set_test_fence_export_fail(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, idle_fence, 0, 0),
    );
    let (frame, frame_pixels, _) = wait_for_frame_event(instance);
    assert_eq!(
        u32::from_le_bytes([
            frame_pixels[0],
            frame_pixels[1],
            frame_pixels[2],
            frame_pixels[3]
        ]) & 0x00ff_ffff,
        0x0011_2233,
        "one CPU fallback delivers the pixels"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "an unproven snapshot publishes no BUFFER"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "the unproven snapshot keeps its storage charged alongside the source"
    );
    assert_eq!(
        shared_fence_word(&idle_shared),
        0,
        "the fallback must not settle the unproven GPU source reader"
    );
    settle_event(instance, &frame);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "settling the FRAME does not release an unproven snapshot"
    );
    // A timeout must not fake the fence as settled.
    set_test_monotonic_clock_ns(instance, 31_000_000_001);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "a deadline never fabricates completion"
    );
    assert!(drain_events_raw(instance).is_empty());

    // A second submission under the same hook keeps its own unproven storage.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (frame2, _, _) = wait_for_frame_event(instance);
    settle_event(instance, &frame2);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + 2 * snapshot_bytes,
        "each unproven snapshot stays billed"
    );

    // With healthy fence export the next Present publishes a real BUFFER.
    set_test_fence_export_fail(false);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 3, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { buffer.payload.buffer.present_serial }, 3);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + 2 * snapshot_bytes + snapshot_bytes,
        "the healthy snapshot is billed alongside the unproven ones"
    );
    settle_event(instance, &buffer);
    assert_eq!(
        shared_fence_word(&idle_shared),
        0,
        "later healthy work does not prove the earlier unproven reader"
    );
    // Freeing the source cannot release an identity still pinned by the
    // unproven fallback source end (C-X03-COMMIT, review 5026226137).
    client.free_pixmap(instance, pix);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + 3 * snapshot_bytes,
        "a freed source stays billed while its unproven reader end is deferred"
    );
    // The submitted-but-unproven snapshots stay isolated and billed; destroy
    // reports BUSY rather than fabricating completion (C-19, C-X03-BUDGET).
    assert_eq!(xsv_stop(instance), 0);
    assert_eq!(
        xsv_destroy(instance),
        4,
        "unproven storage keeps destroy busy"
    );

    // When fence export fails AND the CPU fallback readback also fails,
    // the request fails with BadMatch, emits neither Complete nor Idle, and
    // keeps both the unproven snapshot and the freed source charged
    // (C-X03-COMMIT, C-X03-BUDGET, review 5026226137).
    let instance2 = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        2,
        4 * 1024 * 1024,
        64,
    );
    let mut client2 = Client::connect(instance2, order);
    let (_, dmajor2, _, _) = client2.query_extension(instance2, b"DRI3");
    let (_, pmajor2, _, _) = client2.query_extension(instance2, b"Present");
    client2.reply(instance2, &version_u32_request(order, dmajor2, 1, 2));
    client2.reply(instance2, &version_u32_request(order, pmajor2, 1, 2));
    let win2 = client2.base | 1;
    client2.create_window(instance2, win2, ROOT_WINDOW, 0, 0, 8, 8);
    client2.map_window(instance2, win2);
    pump(instance2);
    drain_and_settle(instance2);
    client2.send(
        instance2,
        &present_select_input_request(order, pmajor2, client2.base | 30, win2, 6),
    );
    let pix2 = client2.base | 2;
    let pixels2 = memfd_with_pixels(&vec![0x0044_5566u32; 64]);
    client2.send_with_fds(
        instance2,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor2,
            pix2,
            win2,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels2.as_raw_fd()],
    );
    let idle_shared2 = shared_x_fence(false);
    let idle_fence2 = client2.base | 41;
    client2.send_with_fds(
        instance2,
        &dri3_fence_from_fd_request(order, dmajor2, win2, idle_fence2, false),
        &[idle_shared2.as_raw_fd()],
    );
    set_test_fence_export_fail(true);
    set_test_readback_sync_fail(true);
    client2.send(
        instance2,
        &present_pixmap_request(
            order,
            pmajor2,
            win2,
            pix2,
            1,
            0,
            0,
            0,
            0,
            0,
            idle_fence2,
            0,
            0,
        ),
    );
    let err = wait_for_packet(instance2, &mut client2);
    set_test_readback_sync_fail(false);
    set_test_fence_export_fail(false);
    assert_eq!(err[0], 0, "failed fallback returns an error packet");
    assert_eq!(err[1], 8, "failed fallback is BadMatch");
    assert!(
        drain_events_raw(instance2).is_empty(),
        "failed fallback publishes neither BUFFER nor FRAME"
    );
    assert_eq!(
        shared_fence_word(&idle_shared2),
        0,
        "failed fallback must not trigger the idle fence while the GPU reader is unproven"
    );
    assert!(
        drain_present_client_events(&mut client2, order, pmajor2).is_empty(),
        "failed fallback sends neither CompleteNotify nor IdleNotify"
    );
    client2.free_pixmap(instance2, pix2);
    pump(instance2);
    assert_eq!(
        test_gpu_metrics(instance2).0,
        source_bytes + snapshot_bytes,
        "failed fallback still keeps the freed source and unproven snapshot charged"
    );
    assert_eq!(xsv_stop(instance2), 0);
    assert_eq!(xsv_destroy(instance2), 4);
}

#[test]
fn partial_compose_failure_retains_unproven_snapshot_and_source() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let source_bytes: u64 = 8 * 8 * 4;
    let snapshot_bytes: u64 = 8 * 8 * 4;
    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );

    // The base blit is submitted before a later compose step fails.  There is
    // no completion proof, so the snapshot and source stay charged, the CPU
    // fallback is the only delivered frame, and the source never becomes
    // idle until the reader is actually proven finished (C-X03-BUDGET,
    // review 5026226160).
    set_test_partial_compose_fail(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, idle_fence, 0, 0),
    );
    let (frame, frame_pixels, _) = wait_for_frame_event(instance);
    assert_eq!(
        u32::from_le_bytes([
            frame_pixels[0],
            frame_pixels[1],
            frame_pixels[2],
            frame_pixels[3]
        ]) & 0x00ff_ffff,
        0x0011_2233,
        "one CPU fallback delivers the pixels"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "a partially submitted snapshot remains billed with its source"
    );
    assert_eq!(
        shared_fence_word(&idle_shared),
        0,
        "the idle fence does not trigger without a completion proof"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "no BUFFER is published for the unproven snapshot"
    );
    settle_event(instance, &frame);
    client.free_pixmap(instance, pix);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "freeing the source cannot refund a partially submitted reader"
    );
    set_test_monotonic_clock_ns(instance, 31_000_000_001);
    pump(instance);
    assert_eq!(
        shared_fence_word(&idle_shared),
        0,
        "a deadline cannot fabricate completion for a partial submit"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "unknown device result stays isolated and billed"
    );
    assert_eq!(xsv_stop(instance), 0);
    assert_eq!(
        xsv_destroy(instance),
        4,
        "unproven partial-submit storage keeps destroy busy"
    );
}

#[test]
fn partial_compose_failure_cancel_keeps_unproven_storage_charged() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let source_bytes: u64 = 8 * 8 * 4;
    let snapshot_bytes: u64 = 8 * 8 * 4;
    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );

    // The base blit is submitted before a later step fails, and the CPU
    // fallback readback is still pending.  Cancelling the target must not
    // refund the unproven snapshot or its source while no completion proof
    // exists (C-X03-BUDGET, review 5026226160).
    set_test_partial_compose_fail(true);
    set_test_block_snapshot_readback(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_due(instance);
    assert_eq!(
        test_pending_readbacks(instance),
        1,
        "the unproven submission holds a pending fallback readback"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "the partially submitted snapshot is billed before cancel"
    );
    client.destroy_window(instance, win);
    pump(instance);
    assert_eq!(
        test_pending_readbacks(instance),
        0,
        "cancelling the target drops the pending readback"
    );
    assert!(
        drain_present_host_events(instance).is_empty(),
        "cancelled unproven work emits neither BUFFER nor FRAME"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "cancelling cannot refund a partially submitted snapshot or its source"
    );
    assert_eq!(xsv_stop(instance), 0);
    assert_eq!(
        xsv_destroy(instance),
        4,
        "unproven storage cancelled without proof keeps destroy busy"
    );
}

#[test]
fn gpu_candidate_compose_preserves_previous_snapshot_content() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    // The real backend does not return a CPU composed shadow; the next
    // compose must base on the previous snapshot's own content, so two
    // disjoint GPU local updates both survive in the final full snapshot
    // (C-X03-COMMIT, review 5022612532).
    set_test_no_compose_shadow(true);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_a = client.base | 10;
    let pix_b = client.base | 11;
    let fd_a = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    let fd_b = memfd_with_pixels(&vec![0x0000_00ffu32; 64]);
    for (pix, fd) in [(pix_a, fd_a.as_raw_fd()), (pix_b, fd_b.as_raw_fd())] {
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd],
        );
    }

    // First candidate: a full-Surface green snapshot.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_a, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    let first_desc = unsafe { first.payload.buffer };
    let first_snapshot = read_fd_bytes(
        first.header.fds[first_desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    assert_eq!(
        pixel(&first_snapshot, 0, 0),
        0x0000_ff00,
        "first candidate is green"
    );

    // Second candidate: a blue update on a disjoint region replaces the
    // queued candidate; the final full snapshot keeps the green update and
    // applies the blue one.
    let left = client.base | 20;
    let right = client.base | 21;
    client.create_region(instance, xfixes_major, left, &[(0, 0, 2, 2)]);
    client.create_region(instance, xfixes_major, right, &[(4, 0, 2, 2)]);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_a, 10, 0, left, 0, 0, 0, 0, 0, 0),
    );
    pump_until(instance, || test_gpu_metrics(instance).0 > 0);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_b, 10, 0, right, 0, 0, 0, 0, 0, 0),
    );
    pump_until(instance, || test_gpu_metrics(instance).2 > 1);
    let (merged, damage) = wait_for_buffer_event(instance);
    let merged_desc = unsafe { merged.payload.buffer };
    assert_ne!(merged_desc.present_id, first_desc.present_id);
    assert_ne!(merged_desc.token, first_desc.token);
    assert_eq!(
        damage
            .iter()
            .map(|rect| (rect.x, rect.y, rect.width, rect.height))
            .collect::<Vec<_>>(),
        vec![(0, 0, 2, 2), (4, 0, 2, 2)],
        "the merged candidate keeps both candidates' damage"
    );
    let merged_snapshot = read_fd_bytes(
        merged.header.fds[merged_desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    assert_eq!(
        pixel(&merged_snapshot, 0, 0),
        0x0000_ff00,
        "the first candidate's GPU update survives in the final snapshot"
    );
    assert_eq!(
        pixel(&merged_snapshot, 4, 0),
        0x0000_00ff,
        "the second candidate's GPU update is applied"
    );
    assert_eq!(
        pixel(&merged_snapshot, 7, 7),
        0x0000_ff00,
        "un-updated regions keep the previous snapshot's content"
    );
    close_raw_fds(&first.header.fds[..first.header.fd_count as usize]);
    assert_eq!(
        xsv_buffer_done_v2(instance, first_desc.token, BUFFER_PRESENTED, -1),
        V2_OK
    );
    settle_event(instance, &merged);
    teardown(instance);
}

#[test]
fn mixed_gpu_and_software_updates_preserve_content_without_mock_shadow() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    // Disable the mock CPU shadow so GPU commits never write `window.pixels`:
    // software FRAME rebuilds and subsequent GPU BUFFER composes must both
    // read authoritative backing content (C-X03-COMMIT, review 5026226166).
    set_test_no_compose_shadow(true);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let pix_green = client.base | 10;
    let pix_red = client.base | 11;
    let fd_green = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    let fd_red = memfd_with_pixels(&vec![0x00ff_0000u32; 64]);
    for (pix, fd) in [
        (pix_green, fd_green.as_raw_fd()),
        (pix_red, fd_red.as_raw_fd()),
    ] {
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd],
        );
    }
    let reg_left = client.base | 20;
    let reg_mid = client.base | 21;
    client.create_region(instance, xfixes_major, reg_left, &[(0, 0, 2, 2)]);
    client.create_region(instance, xfixes_major, reg_mid, &[(2, 0, 2, 2)]);
    let gc_blue = client.base | 30;
    client.create_gc_fg(instance, gc_blue, win, 0x0000_00ff);

    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };

    // 1. GPU local update (0,0,2,2) -> BUFFER (green).
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_green, 1, 0, reg_left, 0, 0, 0, 0, 0, 0,
        ),
    );
    let (buf1, _) = wait_for_buffer_event(instance);
    let buf1_desc = unsafe { buf1.payload.buffer };
    let buf1_bytes = read_fd_bytes(
        buf1.header.fds[buf1_desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    assert_eq!(pixel(&buf1_bytes, 0, 0), 0x0000_ff00);
    assert_eq!(pixel(&buf1_bytes, 4, 0), 0);
    settle_event(instance, &buf1);

    // 2. Disjoint software draw (4,0,2,2) -> FRAME must preserve the prior GPU
    // green pixels alongside the new blue software pixels.
    client.fill_rect(instance, win, gc_blue, 4, 0, 2, 2);
    let (frame, frame_pixels, frame_damage) = wait_for_frame_event(instance);
    assert_eq!(
        frame_damage
            .iter()
            .map(|r| (r.x, r.y, r.width, r.height))
            .collect::<Vec<_>>(),
        vec![(0, 0, 8, 8)],
        "BUFFER -> FRAME path switch reports full-Surface damage"
    );
    assert_eq!(
        pixel(&frame_pixels, 0, 0),
        0x0000_ff00,
        "software FRAME preserves the prior GPU update"
    );
    assert_eq!(
        pixel(&frame_pixels, 4, 0),
        0x0000_00ff,
        "software FRAME applies the disjoint software update"
    );
    assert_eq!(
        pixel(&frame_pixels, 7, 7),
        0,
        "unmodified pixels stay clear"
    );
    settle_event(instance, &frame);

    // 3. Disjoint GPU local update (2,0,2,2) -> BUFFER must preserve the
    // earlier GPU green update, the intervening software blue update, and the
    // new GPU red update.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_red, 2, 0, reg_mid, 0, 0, 0, 0, 0, 0),
    );
    let (buf2, buf2_damage) = wait_for_buffer_event(instance);
    let buf2_desc = unsafe { buf2.payload.buffer };
    assert_eq!(
        buf2_damage
            .iter()
            .map(|r| (r.x, r.y, r.width, r.height))
            .collect::<Vec<_>>(),
        vec![(0, 0, 8, 8)],
        "FRAME -> BUFFER path switch reports full-Surface damage"
    );
    let buf2_bytes = read_fd_bytes(
        buf2.header.fds[buf2_desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    assert_eq!(
        pixel(&buf2_bytes, 0, 0),
        0x0000_ff00,
        "later BUFFER preserves the earlier GPU update across an intervening FRAME"
    );
    assert_eq!(
        pixel(&buf2_bytes, 4, 0),
        0x0000_00ff,
        "later BUFFER preserves the intervening software update"
    );
    assert_eq!(
        pixel(&buf2_bytes, 2, 0),
        0x00ff_0000,
        "later BUFFER applies the new GPU update"
    );
    settle_event(instance, &buf2);

    // 4. Undelivered BUFFER candidate replaced by a disjoint software draw:
    // the replacement FRAME keeps both the undelivered GPU pixels and the
    // software draw.
    let gc_cyan = client.base | 31;
    client.create_gc_fg(instance, gc_cyan, win, 0x0000_ffff);
    let reg_bot = client.base | 22;
    client.create_region(instance, xfixes_major, reg_bot, &[(0, 4, 2, 2)]);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_green, 3, 0, reg_bot, 0, 0, 0, 0, 0, 0,
        ),
    );
    let copies_before = test_gpu_metrics(instance).2;
    pump_until(instance, || test_gpu_metrics(instance).2 > copies_before);
    // Without dequeuing the queued BUFFER, draw a disjoint software rect.
    client.fill_rect(instance, win, gc_cyan, 4, 4, 2, 2);
    let (replaced_frame, replaced_pixels, _) = wait_for_frame_event(instance);
    assert_eq!(
        pixel(&replaced_pixels, 0, 4),
        0x0000_ff00,
        "replacement FRAME preserves the undelivered GPU candidate's update"
    );
    assert_eq!(
        pixel(&replaced_pixels, 4, 4),
        0x0000_ffff,
        "replacement FRAME applies the disjoint software update"
    );
    assert_eq!(
        pixel(&replaced_pixels, 2, 0),
        0x00ff_0000,
        "replacement FRAME retains earlier GPU updates too"
    );
    settle_event(instance, &replaced_frame);
    teardown(instance);
}

#[test]
fn policy_backlog_precedes_gpu_work_and_blocks_admission_under_n_credit() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN
            | PROFILE_XWM_ICCCM_EWMH
            | PROFILE_PRESENT_SOFTWARE
            | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        8 * 1024 * 1024,
        1,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let mut other = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win1 = client.base | 1;
    client.create_window(instance, win1, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win1);
    let mut request = None;
    for _ in 0..8 {
        pump(instance);
        for event in drain_and_settle(instance) {
            if event.header.tag == EVENT_V2_WINDOW_REQUEST {
                request = Some(unsafe { event.payload.window_request });
            }
        }
        if request.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let request = request.expect("managed map raises WINDOW_REQUEST");
    let result = XsvWindowResultV2 {
        size: std::mem::size_of::<XsvWindowResultV2>() as u32,
        abi_version: 2,
        decision: 1,
        state_mask: 0,
        instance_generation: request.instance_generation,
        request_id: request.request_id,
        window_generation: request.window_generation,
        xid: request.xid,
        x: 0,
        y: 0,
        width: request.width,
        height: request.height,
        state: 0,
        focus: 0,
        reserved: 0,
    };
    assert_eq!(xsv_resolve_window_v2(instance, &result), V2_OK);
    for _ in 0..8 {
        pump(instance);
        let events = drain_and_settle(instance);
        if events.is_empty() {
            break;
        }
    }
    let eid = client.base | 30;
    client.send(
        instance,
        &present_select_input_request(order, pmajor, eid, win1, 2),
    );
    let pix = client.base | 10;
    let fd = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win1,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd.as_raw_fd()],
    );
    let source_bytes = 8 * 8 * 4u64;
    assert_eq!(test_gpu_metrics(instance).0, source_bytes);
    // Two unmapped managed children mapped in one batch with N=1: one policy
    // event enters the queue and the remainder waits in P.
    client.create_window(instance, client.base | 2, ROOT_WINDOW, 20, 0, 8, 8);
    client.create_window(instance, client.base | 3, ROOT_WINDOW, 40, 0, 8, 8);
    client.map_subwindows(instance, ROOT_WINDOW);
    pump(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win1, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    for _ in 0..4 {
        pump(instance);
        std::thread::sleep(Duration::from_millis(5));
    }
    let metrics = test_gpu_metrics(instance);
    assert_eq!(metrics.0, source_bytes);
    assert_eq!(
        metrics.1, 0,
        "GPU work is not admitted or reserved while P/S backlog is pending"
    );
    assert!(
        client.try_read_packet(20).is_none(),
        "no CompleteNotify while policy requests are still owed"
    );
    assert_eq!(
        other.get_image_pixels(instance, win1, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0
    );
    assert_eq!(other.get_geometry(instance, ROOT_WINDOW), (320, 240));

    // First policy request: P moves into the single queue slot; the GPU
    // Present is admitted but must wait for queue room.
    let (_, first_policy) = next_with_capacity(instance, std::mem::size_of::<XsvEventV2>());
    assert_eq!(first_policy.header.tag, EVENT_V2_WINDOW_REQUEST);
    pump(instance);
    let metrics = test_gpu_metrics(instance);
    assert_eq!(
        metrics.1,
        8 * 8 * 4,
        "GPU Present reserves its snapshot but waits for a real slot"
    );
    assert_eq!(metrics.0, source_bytes);
    // Second policy request then frees the slot; the Present commits once.
    let (_, second_policy) = next_with_capacity(instance, std::mem::size_of::<XsvEventV2>());
    assert_eq!(second_policy.header.tag, EVENT_V2_WINDOW_REQUEST);
    let (buffer, damage) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { buffer.payload.buffer.present_serial }, 1);
    assert_eq!(damage.len(), 1);
    assert_eq!(
        (damage[0].x, damage[0].y, damage[0].width, damage[0].height),
        (0, 0, 8, 8)
    );
    let metrics = test_gpu_metrics(instance);
    assert_eq!(metrics.0, source_bytes + 8 * 8 * 4);
    assert_eq!(metrics.1, 0);
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert_eq!(
        events
            .iter()
            .filter(
                |event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 1)
            )
            .count(),
        1
    );
    settle_event(instance, &buffer);
    teardown(instance);
}

#[test]
fn narrow_event_capacity_failures_preserve_sentinels_and_other_tags_still_succeed() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);

    // SURFACE_UPSERT keeps its original (unchanged) threshold and never
    // writes past it; a short read leaves every sentinel byte untouched.
    let upsert_bytes = std::mem::size_of::<XsvSurfaceUpsertV2>();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        let (code, before, after, _) = next_raw_capacity(instance, EVENT_H + upsert_bytes - 1);
        if code == V2_LIMIT {
            assert_eq!(before, after, "short UPSERT read leaves output intact");
            break;
        }
        assert_eq!(code, V2_AGAIN, "unexpected code {code}");
        assert!(Instant::now() < deadline, "timed out waiting for UPSERT");
        std::thread::sleep(Duration::from_millis(5));
    }
    let exact = EVENT_H + upsert_bytes;
    let (code, before, after, event) = next_raw_capacity(instance, exact);
    assert_eq!(code, V2_OK, "SURFACE_UPSERT old capacity still succeeds");
    assert_eq!(event.header.tag, EVENT_TAG_SURFACE_UPSERT);
    assert_eq!(event.header.payload_size as usize, upsert_bytes);
    assert_eq!(after[exact..], before[exact..], "no byte past the old end");

    // A BUFFER with a fresh descriptor keeps the new expanded threshold while
    // its header-only prefix still fails cleanly.
    drain_and_settle(instance);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    let pix = client.base | 2;
    let fd = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        let (code, before, after, _) = next_raw_capacity(instance, EVENT_H);
        if code == V2_LIMIT {
            assert_eq!(
                before, after,
                "header-only BUFFER read leaves output intact"
            );
            break;
        }
        assert_eq!(code, V2_AGAIN, "unexpected code {code}");
        assert!(Instant::now() < deadline, "timed out waiting for BUFFER");
        std::thread::sleep(Duration::from_millis(5));
    }
    let (code, before, after, _) = next_raw_capacity(instance, EVENT_H + 120);
    assert_eq!(code, V2_LIMIT, "legacy BUFFER capacity stays LIMIT");
    assert_eq!(before, after, "legacy BUFFER capacity leaves output intact");
    let (code, before, after, _) = next_raw_capacity(instance, EVENT_H + BUFFER_B - 1);
    assert_eq!(code, V2_LIMIT, "H+B-1 stays LIMIT");
    assert_eq!(before, after, "H+B-1 leaves output intact");
    let exact = EVENT_H + BUFFER_B;
    let (code, before, after, buffer) = next_raw_capacity(instance, exact);
    assert_eq!(code, V2_OK);
    assert_eq!(buffer.header.tag, EVENT_V2_BUFFER);
    assert_eq!(after[exact..], before[exact..]);
    assert_eq!(next_with_capacity(instance, exact).0, V2_AGAIN);
    settle_event(instance, &buffer);
    teardown(instance);
}

#[test]
fn real_gpu_device_survives_caller_fd_close_and_presents_through_gbm() {
    clear_test_hooks();
    let (render_file, expected_rdev) = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/dri/renderD128")
    {
        Ok(file) => {
            let rdev = file.metadata().expect("stat render node").rdev();
            (file, rdev)
        }
        Err(_) => match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/dri/renderD129")
        {
            Ok(file) => {
                let rdev = file.metadata().expect("stat render node").rdev();
                (file, rdev)
            }
            Err(_) => return,
        },
    };
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 9);
    let mut instance = std::ptr::null_mut();
    assert_eq!(
        xsv_create_gpu_v2(&config, &gpu, &mut instance),
        V2_OK,
        "real render node creation must succeed when the node is present"
    );
    drop(render_file);
    // Occupy the closed caller descriptor so a backend that kept the caller's
    // raw fd instead of the library-owned duplicate cannot alias a fresh dup.
    let _caller_fd_hole = File::open("/dev/null").expect("occupy closed caller fd");

    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let (_, open_reply, opened_fds) =
        client.reply_with_fds(instance, &dri3_open_request(order, dmajor, ROOT_WINDOW, 0));
    assert_eq!(open_reply[1], 1);
    assert_eq!(opened_fds.len(), 1);
    let opened = unsafe { File::from_raw_fd(opened_fds[0]) };
    assert_eq!(
        opened.metadata().expect("stat opened").rdev(),
        expected_rdev
    );
    drop(opened);

    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    for _ in 0..16 {
        pump(instance);
        if drain_and_settle(instance).is_empty() {
            break;
        }
    }
    // Export a software Pixmap to a real GBM allocation, then re-import that
    // DMA-BUF and Present it.  This exercises real GBM/EGL import, compose and
    // snapshot allocation after the caller's render fd was closed.
    let src_pix = client.base | 3;
    let gc = client.base | 4;
    client.create_pixmap(instance, 24, src_pix, ROOT_WINDOW, 8, 8);
    client.create_gc_fg(instance, gc, src_pix, 0x0012_3456);
    client.fill_rect(instance, src_pix, gc, 0, 0, 8, 8);
    let (_, export_reply, export_fds) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, src_pix),
    );
    assert_eq!(export_fds.len(), 1);
    assert_eq!(order.u16([export_reply[8], export_reply[9]]), 8);
    assert_eq!(order.u16([export_reply[10], export_reply[11]]), 8);
    let modifier = order.u64(export_reply[16..24].try_into().unwrap());
    let stride = order.u32(export_reply[32..36].try_into().unwrap());
    let offset = order.u32(export_reply[36..40].try_into().unwrap());
    assert_eq!(modifier, MODIFIER_LINEAR, "real export is linear");
    let dma_pix = client.base | 5;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            dma_pix,
            win,
            1,
            8,
            8,
            [stride, 0, 0, 0],
            [offset, 0, 0, 0],
            24,
            32,
            modifier,
        ),
        &[export_fds[0]],
    );
    close_raw_fds(&export_fds);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer, damage) = wait_for_buffer_event(instance);
    let desc = unsafe { buffer.payload.buffer };
    assert_eq!(desc.present_serial, 1);
    assert_eq!(desc.render_device_id, expected_rdev);
    assert_eq!(desc.device_generation, 9);
    assert_eq!((desc.width, desc.height), (8, 8));
    assert_eq!(damage.len(), 1);
    let ops = test_gpu_ops(instance);
    assert!(
        ops.contains(&GpuOp::Compose),
        "real Present composed a GPU snapshot: {ops:?}"
    );
    assert!(
        !ops.contains(&GpuOp::CpuReadback),
        "real GPU Present is not forced through CPU readback: {ops:?}"
    );
    assert!(test_gpu_metrics(instance).2 >= 1);
    settle_event(instance, &buffer);
    client.free_pixmap(instance, dma_pix);
    client.free_pixmap(instance, src_pix);
    teardown(instance);
}

#[test]
fn padded_source_budget_peak_covers_actual_readback() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        200,
        200,
        200_000,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    let green = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_green,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[green.as_raw_fd()],
    );
    // 32 bytes of pixels in a 64-byte row: the raw 512-byte read buffer and
    // the 256-byte packed copy coexist while the fallback reads the source.
    let padded = memfd_with_padded_pixels(8, 8, 64, 0x0000_00ff);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_blue,
            win,
            1,
            8,
            8,
            [64, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[padded.as_raw_fd()],
    );
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    let budget_before = test_software_budget(instance).0;

    set_test_fail_base_import(true);
    set_test_block_source_readback(true);
    let submissions_before = test_readback_submissions(instance);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_blue, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_readback_submissions(instance) >= submissions_before + 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the padded fallback readback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);
    let reserved = test_software_budget(instance)
        .0
        .saturating_sub(budget_before);
    let source_raw = 64usize * 8;
    let source_packed = 32usize * 8;
    let base_packed = 32usize * 8;
    let readback_peak = base_packed + source_raw + source_packed;
    let staged_peak = 3 * base_packed + source_packed;
    assert!(
        reserved >= readback_peak.max(staged_peak),
        "peak reserved bytes must cover the source conversion copies and staged frames: reserved {reserved} < {}",
        readback_peak.max(staged_peak)
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "nothing publishes while the padded source readback is pending"
    );

    set_test_block_source_readback(false);
    let (frame, pixels, _) = wait_for_frame_event(instance);
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    assert_eq!(
        pixel(&pixels, 7, 0),
        0x0000_00ff,
        "padded rows unpack correctly"
    );
    assert_eq!(
        pixel(&pixels, 0, 0),
        0x0000_ff00,
        "the authoritative base survives outside the update"
    );
    settle_event(instance, &frame);
    assert_eq!(
        test_software_budget(instance).0,
        budget_before,
        "a successful padded fallback refunds the reservation once"
    );
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn pixmap_synced_holds_timeline_release_until_source_reader_settles() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
    )];
    let profiles = PROFILE_CORE_MODERN
        | PROFILE_PRESENT_SOFTWARE
        | PROFILE_DRI3_DMABUF
        | PROFILE_RANDR_LOGICAL
        | PROFILE_PRESENT_TIMELINE;
    let instance = create_gpu_instance(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    for (pix, color) in [(pix_green, 0x0000_ff00u32), (pix_blue, 0x0000_00ffu32)] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    let acq_r = memfd_with_len(4, 0);
    let rel_r = memfd_with_len(4, 0);
    set_test_syncobj_fd(acq_r.as_raw_fd());
    set_test_syncobj_fd(rel_r.as_raw_fd());
    let acq_obj = client.base | 60;
    let rel_obj = client.base | 61;
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, acq_obj, win),
        &[acq_r.as_raw_fd()],
    );
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, rel_obj, win),
        &[rel_r.as_raw_fd()],
    );
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);

    set_test_fail_base_import(true);
    set_test_block_source_readback(true);
    let signals_before = test_syncobj_signal_calls();
    let submissions_before = test_readback_submissions(instance);
    client.send(
        instance,
        &present_pixmap_synced_request(
            order, pmajor, win, pix_blue, 70, acq_obj, rel_obj, 0, 7, 0, 0,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_readback_submissions(instance) >= submissions_before + 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the PixmapSynced source readback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);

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
    assert_eq!(
        xsv_submit_topology_v2(instance, 1, &topology),
        V2_OK,
        "deactivate all logical outputs"
    );
    pump(instance);
    let first_batch = drain_events_raw(instance);
    assert!(
        first_batch
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "the first topology dispatch publishes no FRAME/BUFFER"
    );
    let mut complete_count = 0usize;
    let mut idle_count = 0usize;
    for event in drain_present_client_events(&mut client, order, pmajor) {
        match event {
            PresentEvent::Complete(complete) if complete.serial == 70 => complete_count += 1,
            PresentEvent::Idle(idle) if idle.serial == 70 => idle_count += 1,
            _ => {}
        }
    }
    assert_eq!(complete_count, 1, "Skip completes PixmapSynced once");
    assert_eq!(idle_count, 0, "PixmapSynced emits no legacy IdleNotify");
    assert_eq!(
        test_syncobj_point(instance, rel_obj),
        Some(0),
        "the timeline release point stays old while the source reader is pending"
    );
    assert_eq!(
        test_syncobj_signal_calls(),
        signals_before,
        "no release signal is issued while the source reader is pending"
    );
    for _ in 0..4 {
        pump(instance);
    }
    assert!(
        drain_events_raw(instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "no frame is published while the source reader settles"
    );
    assert_eq!(
        test_syncobj_point(instance, rel_obj),
        Some(0),
        "repeated dispatch does not signal the release point early"
    );
    assert_eq!(
        test_syncobj_signal_calls(),
        signals_before,
        "repeated dispatch issues no early release signal"
    );

    set_test_block_source_readback(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_syncobj_point(instance, rel_obj) == Some(7) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the settled release point"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);
    for event in drain_present_client_events(&mut client, order, pmajor) {
        match event {
            PresentEvent::Complete(complete) if complete.serial == 70 => complete_count += 1,
            PresentEvent::Idle(idle) if idle.serial == 70 => idle_count += 1,
            _ => {}
        }
    }
    assert_eq!(
        test_syncobj_point(instance, rel_obj),
        Some(7),
        "the release point signals once the real reader proof arrives"
    );
    assert_eq!(
        test_syncobj_signal_calls(),
        signals_before + 1,
        "the settled timeline release point is signalled exactly once"
    );
    assert_eq!(complete_count, 1, "Complete still settles only once");
    assert_eq!(idle_count, 0, "PixmapSynced never synthesizes IdleNotify");
    for _ in 0..4 {
        pump(instance);
    }
    assert_eq!(
        test_syncobj_signal_calls(),
        signals_before + 1,
        "later dispatch does not signal the release point again"
    );
    assert!(
        drain_events_raw(instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "no late frame follows the settled source reader"
    );
    set_test_fail_base_import(false);
    client.send(instance, &dri3_free_syncobj_request(order, dmajor, acq_obj));
    client.send(instance, &dri3_free_syncobj_request(order, dmajor, rel_obj));
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn pixmap_synced_without_acquire_fence_commits_normally() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
    )];
    let profiles = PROFILE_CORE_MODERN
        | PROFILE_PRESENT_SOFTWARE
        | PROFILE_DRI3_DMABUF
        | PROFILE_PRESENT_TIMELINE;
    let instance = create_gpu_instance(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 4));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_blue = client.base | 3;
    let pixels = memfd_with_pixels(&vec![0x0000_00ffu32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_blue,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    let rel_r = memfd_with_len(4, 0);
    set_test_syncobj_fd(rel_r.as_raw_fd());
    let rel_obj = client.base | 61;
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, rel_obj, win),
        &[rel_r.as_raw_fd()],
    );
    pump(instance);
    drain_and_settle(instance);

    // sync_mode=1 (no acquire syncobj): every write is already complete, so
    // the Present commits without any acquire wait and signals the release
    // point once without an IdleNotify.
    client.send(
        instance,
        &present_pixmap_synced_request(order, pmajor, win, pix_blue, 5, 0, rel_obj, 0, 3, 0, 0),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    let desc = unsafe { buffer.payload.buffer };
    assert_eq!(desc.present_serial, 5);
    assert_eq!(
        desc.sync_mode, SYNC_MODE_IMPLICIT,
        "a source without an acquire fence reports the implicit completed mode"
    );
    assert_eq!(desc.acquire_sync_fd_index, u32::MAX);
    assert_eq!(test_syncobj_point(instance, rel_obj), Some(3));
    settle_event(instance, &buffer);
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 5)),
        "PixmapSynced completes normally"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 5)),
        "PixmapSynced emits no legacy IdleNotify"
    );
    client.send(instance, &dri3_free_syncobj_request(order, dmajor, rel_obj));
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn pixmap_synced_unproven_fence_stays_isolated() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
    )];
    let profiles = PROFILE_CORE_MODERN
        | PROFILE_PRESENT_SOFTWARE
        | PROFILE_DRI3_DMABUF
        | PROFILE_PRESENT_TIMELINE;
    let instance = create_gpu_instance(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 4));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_blue = client.base | 3;
    let pixels = memfd_with_pixels(&vec![0x0000_00ffu32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_blue,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    let acq_r = memfd_with_len(4, 0);
    let rel_r = memfd_with_len(4, 0);
    set_test_syncobj_fd(acq_r.as_raw_fd());
    set_test_syncobj_fd(rel_r.as_raw_fd());
    let acq_obj = client.base | 60;
    let rel_obj = client.base | 61;
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, acq_obj, win),
        &[acq_r.as_raw_fd()],
    );
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, rel_obj, win),
        &[rel_r.as_raw_fd()],
    );
    pump(instance);
    drain_and_settle(instance);

    // The blit is submitted but no completion fence can be exported: the
    // snapshot is unproven, so PixmapSynced must not publish BUFFER, signal
    // its release point, send Complete or synthesize IdleNotify.
    set_test_fence_export_fail(true);
    client.send(
        instance,
        &present_pixmap_synced_request(
            order, pmajor, win, pix_blue, 71, acq_obj, rel_obj, 0, 9, 0, 0,
        ),
    );
    pump_due(instance);
    let mut saw_frame = false;
    for _ in 0..6 {
        pump(instance);
        for event in drain_events_raw(instance) {
            match event.header.tag {
                EVENT_V2_FRAME => {
                    settle_event(instance, &event);
                    saw_frame = true;
                }
                EVENT_V2_BUFFER => panic!("an unproven PixmapSynced must not publish BUFFER"),
                _ => {}
            }
        }
    }
    assert!(saw_frame, "the bounded CPU fallback still delivers pixels");
    assert_eq!(
        test_syncobj_point(instance, rel_obj),
        Some(0),
        "an unproven completion never signals the timeline release point"
    );
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        !events.iter().any(
            |event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 71)
        ),
        "an unproven PixmapSynced sends no Complete"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 71)),
        "PixmapSynced never synthesizes IdleNotify"
    );
    let charged = test_gpu_metrics(instance).0;
    set_test_monotonic_clock_ns(instance, 31_000_000_001);
    pump(instance);
    assert_eq!(
        test_syncobj_point(instance, rel_obj),
        Some(0),
        "a crossed deadline never fabricates completion"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        charged,
        "the unproven snapshot and its source stay billed"
    );
    assert!(
        drain_events_raw(instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "a crossed deadline publishes nothing new"
    );
    assert_eq!(xsv_stop(instance), 0);
    assert_eq!(
        xsv_destroy(instance),
        4,
        "unproven storage keeps destroy busy rather than fabricating completion"
    );
}

#[test]
fn padded_source_impossible_reservation_rejects_before_readback() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        200,
        200,
        4 * 1024 * 1024,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_huge = client.base | 3;
    let green = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_green,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[green.as_raw_fd()],
    );
    // A 1 MiB row stride over 8 rows is a 8 MiB raw readback, larger than the
    // 4 MiB software limit even though width*height*4 is 256 bytes.
    let huge = memfd_with_padded_pixels(8, 8, 1_048_576, 0x0000_00ff);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_huge,
            win,
            1,
            8,
            8,
            [1_048_576, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[huge.as_raw_fd()],
    );
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    let budget_before = test_software_budget(instance);
    let submissions_before = test_readback_submissions(instance);

    set_test_fail_base_import(true);
    let seq = client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_huge, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    pump_due(instance);
    let packet = wait_for_packet(instance, &mut client);
    assert_eq!(
        packet[0], 0,
        "an impossible padded reservation fails the Present"
    );
    assert_eq!(packet[1], 11, "the padded peak above max_bytes is BadAlloc");
    assert_eq!(order.u16([packet[2], packet[3]]), seq);
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before,
        "no readback starts when the padded peak cannot fit"
    );
    assert_eq!(
        test_software_budget(instance),
        budget_before,
        "the refused padded reservation leaves the software budget unchanged"
    );
    assert!(
        drain_events_raw(instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "the refused padded reservation publishes no frame"
    );
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_huge);
    teardown(instance);
}

#[test]
fn larger_source_smaller_target_charges_conversion_peak_before_commit() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        32,
        32,
        25_000,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    let green = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_green,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[green.as_raw_fd()],
    );
    // A 32x64 compact source (8192 bytes) presented into an 8x8 target:
    // the source conversion copy (2S) plus the retained base (B) exceeds the
    // old 3B+S formula.
    let blue = memfd_with_pixels(&vec![0x0000_00ffu32; 32 * 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_blue,
            win,
            1,
            32,
            64,
            [128, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[blue.as_raw_fd()],
    );
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    let budget_before = test_software_budget(instance).0;
    let submissions_before = test_readback_submissions(instance);

    set_test_fail_base_import(true);
    set_test_block_source_readback(true);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_blue, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_readback_submissions(instance) >= submissions_before + 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the larger-source fallback readback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);
    let target_packed = 8usize * 8 * 4;
    let source_packed = 32usize * 64 * 4;
    let source_conversion_peak = target_packed + 2 * source_packed;
    let staged_peak = 3 * target_packed + source_packed;
    let expected_peak = source_conversion_peak.max(staged_peak);
    let reserved = test_software_budget(instance)
        .0
        .saturating_sub(budget_before);
    assert_eq!(
        reserved, expected_peak,
        "the reservation must bill the larger source conversion copies and staged frames"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "nothing publishes while the larger source readback is pending"
    );

    set_test_block_source_readback(false);
    let (frame, pixels, _) = wait_for_frame_event(instance);
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    assert_eq!(
        pixel(&pixels, 7, 0),
        0x0000_00ff,
        "the larger source pixel applies"
    );
    assert_eq!(
        pixel(&pixels, 0, 0),
        0x0000_ff00,
        "the base survives outside the update"
    );
    settle_event(instance, &frame);
    assert_eq!(
        test_software_budget(instance).0,
        budget_before,
        "the larger-source fallback refunds the reservation once"
    );
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn larger_source_smaller_target_rejects_conversion_peak_before_readback() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    // Root (4096) and window (256) fit 14500, but the larger source's real
    // conversion peak (16640) can never fit; the old 3B+S formula (8960)
    // would have admitted it.
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        32,
        32,
        14_500,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    let green = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_green,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[green.as_raw_fd()],
    );
    let blue = memfd_with_pixels(&vec![0x0000_00ffu32; 32 * 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix_blue,
            win,
            1,
            32,
            64,
            [128, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[blue.as_raw_fd()],
    );
    pump(instance);
    drain_and_settle(instance);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 2 | 4),
    );

    // Deliver a first Present whose BUFFER stays undelivered on the Surface.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_until(instance, || test_software_budget(instance).2 == 1);
    let first_events = drain_present_client_events(&mut client, order, pmajor);
    assert_eq!(
        first_events
            .iter()
            .filter(
                |event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 1)
            )
            .count(),
        1,
        "the queued first Present already produced one Complete receipt"
    );
    let original =
        test_queued_v2_buffer_identity(instance, win).expect("the first candidate is queued");
    assert_ne!(original.0, 0, "the queued candidate has a token");
    let budget_before = test_software_budget(instance);
    let metrics_before = test_gpu_metrics(instance);
    let submissions_before = test_readback_submissions(instance);

    // The larger-source Present must be rejected before any readback while the
    // undelivered candidate on the same Surface is kept intact.
    set_test_fail_base_import(true);
    let seq = client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_blue, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_due(instance);
    pump(instance);
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before,
        "no readback starts for the larger-source conversion peak"
    );
    let packet = wait_for_packet(instance, &mut client);
    assert_eq!(packet[0], 0, "the larger-source peak rejects the Present");
    assert_eq!(
        packet[1], 11,
        "the larger-source peak above max_bytes is BadAlloc"
    );
    assert_eq!(order.u16([packet[2], packet[3]]), seq);
    while let Some(packet) = client.try_read_packet(20) {
        assert_eq!(packet[0], 35, "the rejection emits no further wire packet");
        let event = decode_present_event(order, pmajor, &packet).expect("present event");
        assert!(
            !matches!(event, PresentEvent::Complete(_) | PresentEvent::Idle(_)),
            "the rejected larger-source Present emits no Complete or Idle"
        );
    }
    assert_eq!(
        test_software_budget(instance),
        budget_before,
        "the rejected larger-source reservation leaves the software budget unchanged"
    );
    assert_eq!(
        test_gpu_metrics(instance),
        metrics_before,
        "the rejected larger-source reservation leaves GPU accounting unchanged"
    );
    assert_eq!(
        test_queued_v2_buffer_identity(instance, win),
        Some(original),
        "the rejection keeps the original candidate's token and sequence"
    );
    assert_eq!(
        test_software_budget(instance).2,
        1,
        "the rejection does not queue a second frame"
    );
    let (candidate, damage) = wait_for_buffer_event(instance);
    let desc = unsafe { candidate.payload.buffer };
    assert_eq!(
        desc.present_serial, 1,
        "the original candidate keeps its serial"
    );
    assert_eq!(
        candidate.header.frame_sequence, original.1,
        "the original candidate keeps its sequence"
    );
    assert_eq!(
        desc.token, original.0,
        "the original candidate keeps its token"
    );
    assert_eq!(
        damage
            .iter()
            .map(|rect| (rect.x, rect.y, rect.width, rect.height))
            .collect::<Vec<_>>(),
        vec![(0, 0, 8, 8)],
        "the original candidate keeps its damage"
    );
    let pixels = read_fd_bytes(
        candidate.header.fds[desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    assert_eq!(
        pixel(&pixels, 0, 0),
        0x0000_ff00,
        "the original candidate keeps its pixels"
    );
    assert_eq!(
        pixel(&pixels, 7, 7),
        0x0000_ff00,
        "the original candidate keeps every pixel"
    );
    assert_eq!(
        next_with_capacity(instance, std::mem::size_of::<XsvEventV2>()).0,
        V2_AGAIN,
        "the rejection publishes no second frame"
    );
    settle_event(instance, &candidate);
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn skip_cancels_queued_source_readback_before_normal_settlement() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN
        | PROFILE_PRESENT_SOFTWARE
        | PROFILE_DRI3_DMABUF
        | PROFILE_RANDR_LOGICAL;
    let instance = create_gpu_instance(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    for (pix, color) in [(pix_green, 0x0000_ff00u32), (pix_blue, 0x0000_00ffu32)] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    pump(instance);
    let baseline = test_software_budget(instance).0;

    set_test_fail_base_import(true);
    set_test_readback_limit(Some(1));
    set_test_block_snapshot_readback(true);
    set_test_hold_blocked_worker(true);
    let submissions_before = test_readback_submissions(instance);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_blue, 2, 0, reg_right, 0, 0, 0, idle_fence, 0, 0,
        ),
    );
    pump_until(instance, || {
        test_readback_submissions(instance) == submissions_before + 1
    });
    set_test_readback_limit(Some(0));
    release_test_snapshot_readbacks();
    set_test_hold_blocked_worker(false);
    pump_until(instance, || test_source_readbacks_queued(instance) == 1);
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before + 1,
        "only the base readback was submitted before the source queued"
    );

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
    assert_eq!(
        xsv_submit_topology_v2(instance, 1, &topology),
        V2_OK,
        "deactivate every output while the source readback is queued"
    );
    // Keep the readback slot held through the first topology dispatch and
    // its first event batch.
    pump(instance);
    let first_batch = drain_events_raw(instance);
    assert!(
        first_batch
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "the Skip topology dispatch publishes no FRAME/BUFFER"
    );
    assert_eq!(
        test_source_readbacks_queued(instance),
        0,
        "the queued source readback is removed before Skip settles"
    );
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert_eq!(
        events
            .iter()
            .filter(
                |event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 2)
            )
            .count(),
        1,
        "normal Skip completes once"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 2))
            .count(),
        1,
        "normal Skip emits Idle exactly once"
    );
    assert_eq!(
        shared_fence_word(&idle_shared),
        1,
        "normal Skip triggers the idle fence once"
    );
    assert_eq!(
        test_software_budget(instance).0,
        baseline,
        "the cancelled queued readback releases the reservation"
    );

    // Releasing the slot with fence export failure armed must not start a
    // late submission or duplicate any receipt.
    set_test_source_pbo_fence_export_fail(true);
    set_test_readback_limit(None);
    for _ in 0..4 {
        pump(instance);
        assert_eq!(
            test_readback_submissions(instance),
            submissions_before + 1,
            "no late source readback is submitted"
        );
        assert_eq!(test_source_readbacks_queued(instance), 0);
        assert!(
            drain_events_raw(instance)
                .iter()
                .all(|event| event.header.tag != EVENT_V2_FRAME
                    && event.header.tag != EVENT_V2_BUFFER),
            "no late frame is published after Skip"
        );
        assert!(
            drain_present_client_events(&mut client, order, pmajor).is_empty(),
            "no duplicate Complete or Idle receipt is emitted"
        );
    }
    set_test_source_pbo_fence_export_fail(false);
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn cancelled_base_fallback_keeps_reservation_until_worker_settles() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let max_bytes = 200_000u32;
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        200,
        200,
        max_bytes,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    let pix_red = client.base | 4;
    for (pix, color) in [
        (pix_green, 0x0000_ff00u32),
        (pix_blue, 0x0000_00ffu32),
        (pix_red, 0x00ff_0000u32),
    ] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    let pre_filler = test_software_budget(instance).0;
    let target_remaining = 1200usize;
    let filler_width = 64u16;
    let available = (max_bytes as usize)
        .saturating_sub(pre_filler)
        .saturating_sub(target_remaining);
    let filler_height = (available / (usize::from(filler_width) * 4)).max(1) as u16;
    let filler = client.base | 40;
    client.create_pixmap(
        instance,
        24,
        filler,
        ROOT_WINDOW,
        filler_width,
        filler_height,
    );
    pump(instance);
    let baseline = test_software_budget(instance).0;
    let remaining = max_bytes as usize - baseline;
    assert!(
        (1024..2048).contains(&remaining),
        "fixture must fit one fallback reservation but not two: {remaining}"
    );
    let submissions_before = test_readback_submissions(instance);

    set_test_fail_base_import(true);
    set_test_block_source_readback(true);
    set_test_hold_blocked_worker(true);
    let seq = client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_blue, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_readback_submissions(instance) >= submissions_before + 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the fallback source readback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);
    assert_eq!(
        test_software_budget(instance).0,
        baseline + 1024,
        "the pending fallback holds its full reservation"
    );

    // Cross the fallback deadline while its worker is still blocked: the
    // Present fails, but the retired worker must keep the reservation charged.
    set_test_monotonic_clock_ns(instance, 31_000_000_000);
    pump(instance);
    let error = wait_for_packet(instance, &mut client);
    assert_eq!(error[0], 0, "crossed deadline fails the Present");
    assert_eq!(error[1], 8, "a crossed fallback deadline is BadMatch");
    assert_eq!(order.u16([error[2], error[3]]), seq);
    assert_eq!(
        test_software_budget(instance).0,
        baseline + 1024,
        "a cancelled fallback keeps its reservation while its worker is retired"
    );

    // The next request cannot reuse that reservation before the worker's
    // real completion proof arrives.
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_red, 3, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    pump(instance);
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before + 2,
        "no readback starts while the cancelled worker's reservation is still held"
    );
    assert_eq!(
        test_pending_readbacks(instance),
        0,
        "the waiting request holds no unbilled readback state"
    );
    assert_eq!(
        test_software_budget(instance).0,
        baseline + 1024,
        "the second request waits instead of reusing the retired worker's bytes"
    );
    assert!(
        client.try_read_packet(40).is_none(),
        "the second request waits without a receipt"
    );
    assert!(drain_events_raw(instance).is_empty());

    // Opening the worker gate settles the retired worker; only then does the
    // reservation refund once and let the waiting fallback commit.
    set_test_block_source_readback(false);
    set_test_hold_blocked_worker(false);
    let (frame, pixels, _) = wait_for_frame_event(instance);
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    assert_eq!(
        pixel(&pixels, 4, 0),
        0x00ff_0000,
        "the waiting source commits"
    );
    assert_eq!(pixel(&pixels, 0, 0), 0x0000_ff00, "the base survives");
    settle_event(instance, &frame);
    assert_eq!(
        test_software_budget(instance).0,
        baseline,
        "the settled cancellation refunds exactly once"
    );
    for _ in 0..4 {
        pump(instance);
    }
    assert_eq!(
        test_software_budget(instance).0,
        baseline,
        "no double refund after the settled fallback"
    );
    set_test_fail_base_import(false);
    client.free_pixmap(instance, filler);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    client.free_pixmap(instance, pix_red);
    teardown(instance);
}

#[test]
fn refund_waits_for_every_holder_sharing_one_reservation() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    for (pix, color) in [(pix_green, 0x0000_ff00u32), (pix_blue, 0x0000_00ffu32)] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    pump(instance);
    let baseline = test_software_budget(instance).0;

    set_test_fail_base_import(true);
    set_test_block_source_readback(true);
    set_test_hold_blocked_worker(true);
    let submissions_before = test_readback_submissions(instance);
    let seq = client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_blue, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_readback_submissions(instance) >= submissions_before + 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the fallback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);
    let reserved = test_software_budget(instance).0 - baseline;
    assert!(reserved > 0, "the pending fallback reserved software bytes");

    // Crossing the deadline retires the unproven worker; it still holds the
    // reservation until its completion arrives.
    set_test_monotonic_clock_ns(instance, 31_000_000_000);
    pump(instance);
    let error = wait_for_packet(instance, &mut client);
    assert_eq!(error[0], 0, "crossed deadline fails the Present");
    assert_eq!(error[1], 8, "a crossed fallback deadline is BadMatch");
    assert_eq!(order.u16([error[2], error[3]]), seq);
    assert_eq!(
        test_software_budget(instance).0,
        baseline + reserved,
        "the cancelled fallback keeps B+R while its retired worker holds"
    );
    assert_eq!(
        test_readback_holds(instance).3,
        1,
        "the retired worker is the first holder of the reservation"
    );
    let pending = test_pending_software_refunds(instance);
    assert_eq!(pending.len(), 1, "one pending refund is queued");
    assert_eq!(
        pending[0].1, reserved,
        "the pending refund is this reservation"
    );
    let reservation = pending[0].0;
    assert_ne!(reservation, 0);

    // Simulate a second holder sharing the same reservation id. Settling the
    // first holder must leave the refund pending (B+R) until the last clears.
    set_test_reservation_extra_hold(reservation);
    set_test_block_source_readback(false);
    set_test_hold_blocked_worker(false);
    for _ in 0..3 {
        pump(instance);
    }
    assert_eq!(
        test_readback_holds(instance).3,
        0,
        "the original retired worker has settled"
    );
    assert_eq!(
        test_software_budget(instance).0,
        baseline + reserved,
        "settling one holder still leaves B+R for the same reservation id"
    );
    assert_eq!(
        test_pending_software_refunds(instance),
        vec![(reservation, reserved)]
    );
    for _ in 0..2 {
        pump(instance);
        assert_eq!(test_software_budget(instance).0, baseline + reserved);
    }

    set_test_reservation_extra_hold(0);
    pump(instance);
    assert_eq!(
        test_software_budget(instance).0,
        baseline,
        "clearing the last holder refunds the reservation exactly once"
    );
    assert!(test_pending_software_refunds(instance).is_empty());
    for _ in 0..3 {
        pump(instance);
        assert_eq!(test_software_budget(instance).0, baseline);
    }
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn capacity_waiting_base_fallback_drops_ready_acquire_and_wakes_on_pixmap_release() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let max_bytes = 200_000u32;
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        200,
        200,
        max_bytes,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    for (pix, color) in [(pix_green, 0x0000_ff00u32), (pix_blue, 0x0000_00ffu32)] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);

    // Prime the authoritative base with a blocked acquire fence, then let the
    // fence become readable so acquire_ready() is true while capacity is not.
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    release_test_snapshot_acquires();
    drain_until_quiet(instance);

    let pre_filler = test_software_budget(instance).0;
    let available = (max_bytes as usize)
        .saturating_sub(pre_filler)
        .saturating_sub(500);
    let filler_height = (available / (64 * 4)).max(1) as u16;
    let filler = client.base | 40;
    client.create_pixmap(instance, 24, filler, ROOT_WINDOW, 64, filler_height);
    pump(instance);
    drain_until_quiet(instance);
    let remaining = max_bytes as usize - test_software_budget(instance).0;
    assert!(
        remaining < 1024,
        "the fixture must leave less than the 1024-byte fallback reservation: {remaining}"
    );
    let submissions_before = test_readback_submissions(instance);

    set_test_fail_base_import(true);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_blue, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    pump_due(instance);
    drain_until_quiet(instance);
    assert_eq!(test_readback_submissions(instance), submissions_before);
    assert_eq!(test_pending_readbacks(instance), 0);
    assert!(
        test_poll_fence_fds(instance).is_empty(),
        "a ready acquire fence must not stay polled while capacity is the only wait: {:?}",
        test_poll_fence_fds(instance)
    );
    let delay = test_poll_timer_delay_ns(instance);
    assert!(
        delay.is_some_and(|nanos| nanos > 0),
        "the capacity wait is deadline-bounded: {delay:?}"
    );

    assert!(
        !test_poll_armed(instance),
        "the poll set is idle before the pixmap release"
    );
    client.send_raw(&wire_request(order, 54, 0, &order.put_u32(filler)));
    assert_eq!(xsv_dispatch(instance, 4096), 0, "dispatch free_pixmap");
    assert!(
        test_poll_armed(instance),
        "freeing a pixmap arms the capacity-waiting base fallback"
    );
    let (frame, pixels, _) = wait_for_frame_event(instance);
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    assert_eq!(pixel(&pixels, 7, 0), 0x0000_00ff);
    assert_eq!(pixel(&pixels, 0, 0), 0x0000_ff00);
    settle_event(instance, &frame);
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn present_next_delay_keeps_earliest_deadline_in_either_request_order() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let max_bytes = 200_000u32;
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        200,
        200,
        max_bytes,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win_a = client.base | 1;
    let win_b = client.base | 2;
    client.create_window(instance, win_a, ROOT_WINDOW, 0, 0, 8, 8);
    client.create_window(instance, win_b, ROOT_WINDOW, 20, 0, 8, 8);
    client.map_window(instance, win_a);
    client.map_window(instance, win_b);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 10;
    let pix_blue = client.base | 11;
    let pix_red = client.base | 12;
    for (pix, color) in [
        (pix_green, 0x0000_ff00u32),
        (pix_blue, 0x0000_00ffu32),
        (pix_red, 0x00ff_0000u32),
    ] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win_a,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win_a, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    let pre_filler = test_software_budget(instance).0;
    let available = (max_bytes as usize)
        .saturating_sub(pre_filler)
        .saturating_sub(400);
    let filler_height = (available / (64 * 4)).max(1) as u16;
    let filler = client.base | 40;
    client.create_pixmap(instance, 24, filler, ROOT_WINDOW, 64, filler_height);
    pump(instance);
    assert!(max_bytes as usize - test_software_budget(instance).0 < 1024);

    // Reverse request order: queue the far-future due tick first, then create
    // a fallback whose remaining deadline is 10 ms.
    let far_future = 86_400u64;
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win_b, pix_red, 99, 0, 0, 0, 0, 0, 0, 0, far_future,
        ),
    );
    pump(instance);
    set_test_fail_base_import(true);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win_a, pix_blue, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    pump_due(instance);
    set_test_monotonic_clock_ns(instance, 30_990_000_000);
    pump(instance);
    let delay = test_poll_timer_delay_ns(instance);
    assert!(
        delay.is_some_and(|nanos| nanos > 0 && nanos <= 100_000_000),
        "a later due tick must not replace the fallback's earlier 10ms deadline: {delay:?}"
    );
    // Positive order: enqueue another far-future Present after the fallback.
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win_b, pix_red, 100, 0, 0, 0, 0, 0, 0, 0, far_future,
        ),
    );
    pump(instance);
    let delay = test_poll_timer_delay_ns(instance);
    assert!(
        delay.is_some_and(|nanos| nanos > 0 && nanos <= 100_000_000),
        "the earliest deadline stays armed after another far-future tick: {delay:?}"
    );

    // Free capacity: the fallback still commits before its deadline.
    client.free_pixmap(instance, filler);
    let (frame, _, _) = wait_for_frame_event(instance);
    settle_event(instance, &frame);
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    client.free_pixmap(instance, pix_red);
    teardown(instance);
}

#[test]
fn returning_delivered_frame_lease_wakes_capacity_waiting_base_fallback() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let max_bytes = 200_000u32;
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        200,
        200,
        max_bytes,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    for (pix, color) in [(pix_green, 0x0000_ff00u32), (pix_blue, 0x0000_00ffu32)] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);

    let gc = client.base | 30;
    client.create_gc_fg(instance, gc, win, 0x0000_ffff);
    client.fill_rect(instance, win, gc, 0, 0, 1, 1);
    let (frame_event, _, _) = wait_for_frame_event(instance);
    let frame_token = unsafe { frame_event.payload.frame.token };

    let pre_filler = test_software_budget(instance).0;
    let available = (max_bytes as usize)
        .saturating_sub(pre_filler)
        .saturating_sub(500);
    let filler_height = (available / (64 * 4)).max(1) as u16;
    let filler = client.base | 40;
    client.create_pixmap(instance, 24, filler, ROOT_WINDOW, 64, filler_height);
    pump(instance);
    assert!(max_bytes as usize - test_software_budget(instance).0 < 1024);

    set_test_fail_base_import(true);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_blue, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    pump_due(instance);
    assert_eq!(test_pending_readbacks(instance), 0);
    assert!(!test_poll_armed(instance));
    assert_eq!(
        xsv_buffer_done_v2(instance, frame_token, BUFFER_PRESENTED, -1),
        V2_OK
    );
    assert!(
        test_poll_armed(instance),
        "returning a delivered FRAME lease arms a capacity-waiting base fallback"
    );

    client.free_pixmap(instance, filler);
    let (frame, _, _) = wait_for_frame_event(instance);
    settle_event(instance, &frame);
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn base_reader_shares_completion_proof_when_dup_fails() {
    let mut fixture = mock_present_fixture();
    set_test_monotonic_clock_ns(fixture.instance, 1_000_000_000);
    set_test_no_compose_shadow(true);
    let primed = prime_settled_gpu_base(&mut fixture);

    set_test_base_reader_dup_fail(true);
    set_test_block_snapshot_acquire(true);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_blue,
            2,
            0,
            fixture.reg_right,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (second, _) = wait_for_buffer_event(fixture.instance);
    settle_event(fixture.instance, &second);
    pump(fixture.instance);
    assert!(
        test_allocations(fixture.instance)
            .iter()
            .any(|(key, _)| *key == primed.base_key),
        "duplicate failure must not discard the fence shared with the snapshot"
    );
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + 2 * primed.snapshot_bytes,
        "both the old base reader and the new snapshot stay charged while pending"
    );
    pump(fixture.instance);
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + 2 * primed.snapshot_bytes,
        "an unsettled reader is not charged down by another dispatch"
    );

    release_test_snapshot_acquires();
    pump(fixture.instance);
    let allocations = test_allocations(fixture.instance);
    assert!(
        allocations.iter().all(|(key, _)| *key != primed.base_key),
        "the proven reader releases the old base exactly once"
    );
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + primed.snapshot_bytes,
        "the shared fence releases the old base while the new base stays authoritative"
    );
    pump(fixture.instance);
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + primed.snapshot_bytes,
        "a later dispatch does not deduct the settled reader again"
    );
    teardown(fixture.instance);
}

#[test]
fn partial_submit_keeps_base_reader_charged_until_its_fence_signals() {
    let mut fixture = mock_present_fixture();
    set_test_monotonic_clock_ns(fixture.instance, 1_000_000_000);
    set_test_no_compose_shadow(true);
    let primed = prime_settled_gpu_base(&mut fixture);

    set_test_partial_compose_fail(true);
    set_test_block_snapshot_acquire(true);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_blue,
            2,
            0,
            fixture.reg_right,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let frame = wait_for_single_fallback_frame(fixture.instance);
    settle_event(fixture.instance, &frame);
    let second_key = test_allocations(fixture.instance)
        .into_iter()
        .map(|(key, _)| key)
        .find(|key| !primed.source_keys.contains(key) && *key != primed.base_key)
        .expect("partially submitted snapshot allocation");
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + 2 * primed.snapshot_bytes,
        "a partial submit keeps both its target and the old base reader charged"
    );

    fixture.client.unmap_window(fixture.instance, fixture.win);
    pump(fixture.instance);
    assert!(
        test_allocations(fixture.instance)
            .iter()
            .any(|(key, _)| *key == primed.base_key),
        "the old base is still held by its registered reader after the candidate is gone"
    );
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + 2 * primed.snapshot_bytes,
        "unmapping the candidate does not settle an unproven reader"
    );

    release_test_snapshot_acquires();
    pump(fixture.instance);
    let allocations = test_allocations(fixture.instance);
    assert!(
        allocations
            .iter()
            .all(|(key, _)| *key != primed.base_key && *key != second_key),
        "the proven submission releases the old base and target once"
    );
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes,
        "both proven allocations are no longer charged"
    );
    pump(fixture.instance);
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes,
        "another dispatch leaves the settled charge unchanged"
    );
    teardown(fixture.instance);
}

#[test]
fn fence_export_failure_isolates_the_old_base_reader() {
    let mut fixture = mock_present_fixture();
    set_test_monotonic_clock_ns(fixture.instance, 1_000_000_000);
    set_test_no_compose_shadow(true);
    let primed = prime_settled_gpu_base(&mut fixture);

    set_test_fence_export_fail(true);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_blue,
            2,
            0,
            fixture.reg_right,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let frame = wait_for_single_fallback_frame(fixture.instance);
    settle_event(fixture.instance, &frame);
    let second_key = test_allocations(fixture.instance)
        .into_iter()
        .map(|(key, _)| key)
        .find(|key| !primed.source_keys.contains(key) && *key != primed.base_key)
        .expect("unproven target allocation");
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + 2 * primed.snapshot_bytes,
        "an unexportable fence keeps the target and old base charged"
    );

    set_test_fence_export_fail(false);
    set_test_block_snapshot_acquire(true);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_red,
            3,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (third, _) = wait_for_buffer_event(fixture.instance);
    settle_event(fixture.instance, &third);
    release_test_snapshot_acquires();
    pump(fixture.instance);
    let allocations = test_allocations(fixture.instance);
    assert!(
        allocations.iter().any(|(key, _)| *key == primed.base_key),
        "the old base stays isolated because its submitter exported no fence"
    );
    assert!(
        allocations.iter().any(|(key, _)| *key == second_key),
        "the unproven target allocation stays isolated too"
    );
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + 3 * primed.snapshot_bytes,
        "a later proven present cannot release the unproven reader"
    );
    assert_eq!(xsv_stop(fixture.instance), 0);
    assert_eq!(
        xsv_destroy(fixture.instance),
        4,
        "an unproven old-base reader keeps destroy busy"
    );
}

#[test]
fn real_sync_file_query_failure_is_not_generic_poll_readiness() {
    let mut fixture = mock_present_fixture();
    set_test_monotonic_clock_ns(fixture.instance, 1_000_000_000);
    set_test_no_compose_shadow(true);
    let primed = prime_settled_gpu_base(&mut fixture);

    set_test_block_snapshot_acquire(true);
    set_test_sync_file_query_fail(true);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_blue,
            2,
            0,
            fixture.reg_right,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (second, _) = wait_for_buffer_event(fixture.instance);
    settle_event(fixture.instance, &second);
    release_test_snapshot_acquires();
    pump(fixture.instance);
    assert!(
        test_allocations(fixture.instance)
            .iter()
            .any(|(key, _)| *key == primed.base_key),
        "a failed status query must not fall back to a ready pipe poll"
    );
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + 2 * primed.snapshot_bytes,
        "unknown fence state keeps both allocations charged"
    );
    pump(fixture.instance);
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + 2 * primed.snapshot_bytes,
        "repeated dispatch cannot settle an unknown real fence"
    );

    set_test_sync_file_query_fail(false);
    pump(fixture.instance);
    let allocations = test_allocations(fixture.instance);
    assert!(
        allocations.iter().all(|(key, _)| *key != primed.base_key),
        "a later real proof releases the base reader exactly once"
    );
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + primed.snapshot_bytes,
        "the queried fence releases the old base while the new base stays authoritative"
    );
    pump(fixture.instance);
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        primed.source_bytes + primed.snapshot_bytes,
        "subsequent dispatch does not charge down the same inode twice"
    );
    teardown(fixture.instance);
}

fn run_real_device_sync_file_query_failure(render_file: File, node: &str) {
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let import_exported = |client: &mut Client, src: u32, gc: u32, dma: u32, color: u32| {
        client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
        client.create_gc_fg(instance, gc, src, color);
        client.fill_rect(instance, src, gc, 0, 0, 8, 8);
        let (_, export_reply, export_fds) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, src),
        );
        assert_eq!(export_fds.len(), 1);
        let modifier = order.u64(export_reply[16..24].try_into().unwrap());
        let stride = order.u32(export_reply[32..36].try_into().unwrap());
        let offset = order.u32(export_reply[36..40].try_into().unwrap());
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma,
                win,
                1,
                8,
                8,
                [stride, 0, 0, 0],
                [offset, 0, 0, 0],
                24,
                32,
                modifier,
            ),
            &[export_fds[0]],
        );
        close_raw_fds(&export_fds);
    };
    let src_green = client.base | 10;
    let gc_green = client.base | 11;
    let dma_green = client.base | 12;
    import_exported(&mut client, src_green, gc_green, dma_green, 0x0000_ff00);
    let src_blue = client.base | 13;
    let gc_blue = client.base | 14;
    let dma_blue = client.base | 15;
    import_exported(&mut client, src_blue, gc_blue, dma_blue, 0x0000_00ff);
    pump(instance);
    drain_and_settle(instance);

    let source_allocations = test_allocations(instance);
    let source_keys: Vec<(u64, u64)> = source_allocations.iter().map(|(key, _)| *key).collect();

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    pump(instance);
    let first_allocations = test_allocations(instance);
    let scratch_keys: Vec<(u64, u64)> = test_scratch_usage(instance)
        .iter()
        .map(|(key, _)| *key)
        .collect();
    let (old_base_key, old_base_len) = first_allocations
        .iter()
        .find(|(key, _)| !source_keys.contains(key) && !scratch_keys.contains(key))
        .copied()
        .expect("first authoritative base target allocation");
    assert_eq!(
        test_gpu_metrics(instance).0,
        first_allocations.iter().map(|(_, len)| *len).sum::<u64>(),
        "the first authoritative base accounting matches its live allocations"
    );

    set_test_sync_file_query_fail(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_blue, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (second, _) = wait_for_buffer_event(instance);
    settle_event(instance, &second);
    pump(instance);

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        assert!(
            test_allocations(instance)
                .iter()
                .any(|(key, len)| *key == old_base_key && *len == old_base_len),
            "the old base inode stays charged while the real status query fails"
        );
        let ready = test_base_reader_fences(instance).into_iter().any(|fd| {
            let mut pfd = PollFd {
                fd,
                events: POLLIN,
                revents: 0,
            };
            let polled = unsafe { poll(&mut pfd, 1, 0) };
            let mut info = SyncFileInfo {
                name: [0; 32],
                status: 0,
                flags: 0,
                num_fences: 0,
                pad: 0,
                sync_fence_info: 0,
            };
            let queried = unsafe { ioctl(fd, SYNC_IOC_FILE_INFO, &mut info) };
            polled > 0 && pfd.revents & POLLIN != 0 && queried == 0 && info.status > 0
        });
        if ready {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a poll-ready real sync_file base reader"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    let fail_allocations = test_allocations(instance);
    let fail_metrics = test_gpu_metrics(instance);
    assert!(
        fail_allocations
            .iter()
            .any(|(key, len)| *key == old_base_key && *len == old_base_len),
        "the old base inode stays charged while the real status query fails"
    );
    assert_eq!(
        fail_metrics.0,
        fail_allocations.iter().map(|(_, len)| *len).sum::<u64>(),
        "live GPU accounting still matches the charged allocations"
    );
    pump(instance);
    pump(instance);
    assert_eq!(
        test_allocations(instance),
        fail_allocations,
        "repeated dispatch cannot release an unproven real base reader"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        fail_metrics.0,
        "repeated dispatch leaves the old base bytes charged"
    );

    set_test_sync_file_query_fail(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_allocations(instance)
            .iter()
            .all(|(key, _)| *key != old_base_key)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the recovered real status query"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let after_allocations = test_allocations(instance);
    let after_metrics = test_gpu_metrics(instance);
    assert!(
        after_allocations
            .iter()
            .all(|(key, _)| *key != old_base_key),
        "a successful real status query releases the old base reader"
    );
    let freed: u64 = fail_allocations
        .iter()
        .filter(|(key, _)| after_allocations.iter().all(|(other, _)| other != key))
        .map(|(_, len)| *len)
        .sum();
    assert_eq!(
        freed, old_base_len,
        "only the old base inode's exact bytes are released"
    );
    assert_eq!(
        fail_metrics.0 - after_metrics.0,
        old_base_len,
        "the recovered real query decrements the old base bytes exactly once"
    );
    assert_eq!(
        after_metrics.0,
        after_allocations.iter().map(|(_, len)| *len).sum::<u64>(),
        "GPU accounting matches the remaining live allocations"
    );
    pump(instance);
    pump(instance);
    assert_eq!(
        test_allocations(instance),
        after_allocations,
        "subsequent dispatch does not charge down the old base again"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        after_metrics.0,
        "subsequent dispatch leaves the recovered GPU accounting unchanged"
    );
    eprintln!(
        "[REAL_DEVICE_PASS] node={node} real sync_file query failure keeps base reader charged until real proof"
    );
    client.free_pixmap(instance, dma_green);
    client.free_pixmap(instance, dma_blue);
    client.free_pixmap(instance, src_green);
    client.free_pixmap(instance, src_blue);
    teardown(instance);
}

#[test]
fn real_device_sync_file_query_failure_releases_base_reader_once() {
    let nodes = open_real_render_nodes();
    if nodes.is_empty() {
        eprintln!("[SKIP_NO_RENDER_NODE] sync_file query failure");
        return;
    }
    let _guard = HookGuard;
    for (render_file, _rdev, driver, path) in nodes {
        eprintln!("[REAL_DEVICE_RUN] node={path} driver={driver} case=sync_file_query_failure");
        run_real_device_sync_file_query_failure(render_file, &path);
    }
}

fn run_real_device_skip_unproven_source_pbo(render_file: File, node: &str, verify_proof: bool) {
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_CORE_MODERN
        | PROFILE_PRESENT_SOFTWARE
        | PROFILE_DRI3_DMABUF
        | PROFILE_RANDR_LOGICAL
        | PROFILE_PRESENT_TIMELINE;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let import_exported = |client: &mut Client, src: u32, gc: u32, dma: u32, color: u32| {
        client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
        client.create_gc_fg(instance, gc, src, color);
        client.fill_rect(instance, src, gc, 0, 0, 8, 8);
        let (_, export_reply, export_fds) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, src),
        );
        assert_eq!(export_fds.len(), 1);
        let modifier = order.u64(export_reply[16..24].try_into().unwrap());
        let stride = order.u32(export_reply[32..36].try_into().unwrap());
        let offset = order.u32(export_reply[36..40].try_into().unwrap());
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma,
                win,
                1,
                8,
                8,
                [stride, 0, 0, 0],
                [offset, 0, 0, 0],
                24,
                32,
                modifier,
            ),
            &[export_fds[0]],
        );
        close_raw_fds(&export_fds);
    };
    let src_green = client.base | 10;
    let gc_green = client.base | 11;
    let dma_green = client.base | 12;
    import_exported(&mut client, src_green, gc_green, dma_green, 0x0000_ff00);
    let src_blue = client.base | 13;
    let gc_blue = client.base | 14;
    let dma_blue = client.base | 15;
    import_exported(&mut client, src_blue, gc_blue, dma_blue, 0x0000_00ff);
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    let rel_r = create_real_syncobj_fd(render_file.as_raw_fd());
    let rel_obj = client.base | 61;
    client.send_with_fds(
        instance,
        &dri3_import_syncobj_request(order, dmajor, rel_obj, win),
        &[rel_r.as_raw_fd()],
    );
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    pump(instance);
    let first_events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        first_events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 1)),
        "the first Present completes before the fallback"
    );
    let signals_before = test_syncobj_signal_calls();
    assert_eq!(
        test_syncobj_point(instance, rel_obj),
        Some(0),
        "the release object starts at the old point"
    );

    set_test_fail_base_import(true);
    set_test_block_pbo_readback(true);
    let submissions_before = test_readback_submissions(instance);
    let seq = client.send(
        instance,
        &present_pixmap_synced_request(order, pmajor, win, dma_blue, 2, 0, rel_obj, 0, 7, 0, 0),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_readback_submissions(instance) >= submissions_before + 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the authoritative base readback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    set_test_block_pbo_readback(false);
    set_test_readback_limit(Some(0));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_source_readbacks_queued(instance) == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the queued source readback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before + 1,
        "the source readback is queued but not yet submitted"
    );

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
    assert_eq!(
        xsv_submit_topology_v2(instance, 1, &topology),
        V2_OK,
        "deactivate all logical outputs while the source readback is queued"
    );
    set_test_source_pbo_fence_export_fail(true);
    set_test_readback_limit(None);
    pump(instance);
    let first_batch = drain_events_raw(instance);
    assert!(
        first_batch
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "the Skip topology dispatch publishes no FRAME/BUFFER"
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut badmatches = 0usize;
    loop {
        pump(instance);
        let (errors, events) = drain_present_packets(&mut client, order, pmajor);
        for (code, err_seq) in errors {
            assert_eq!(err_seq, seq);
            assert_eq!(code, 8, "the unproven source PBO fails BadMatch");
            badmatches += 1;
        }
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, PresentEvent::Complete(_) | PresentEvent::Idle(_))),
            "an unproven Skip source PBO emits no Complete or IdleNotify"
        );
        if badmatches > 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the unproven Skip BadMatch"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..4 {
        pump(instance);
        let (errors, events) = drain_present_packets(&mut client, order, pmajor);
        for (code, err_seq) in errors {
            assert_eq!(err_seq, seq);
            assert_eq!(code, 8);
            badmatches += 1;
        }
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, PresentEvent::Complete(_) | PresentEvent::Idle(_))),
            "no release receipt is emitted while the source PBO is unproven"
        );
        assert!(
            drain_events_raw(instance)
                .iter()
                .all(|event| event.header.tag != EVENT_V2_FRAME
                    && event.header.tag != EVENT_V2_BUFFER),
            "no FRAME/BUFFER appears while the source PBO is unproven"
        );
    }
    assert_eq!(
        badmatches, 1,
        "the failed request gets one BadMatch for its sequence"
    );
    assert_eq!(
        test_syncobj_point(instance, rel_obj),
        Some(0),
        "the timeline release point stays old while the source PBO is unproven"
    );
    assert_eq!(
        test_syncobj_signal_calls(),
        signals_before,
        "no release signal is issued while the source PBO is unproven"
    );
    let held_before = test_gpu_metrics(instance).0;
    assert!(
        held_before > 0,
        "the unproven Skip source PBO keeps resources charged"
    );
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        held_before,
        "repeated dispatch leaves the unproven source PBO charged"
    );

    if !verify_proof {
        client.free_pixmap(instance, dma_green);
        client.free_pixmap(instance, dma_blue);
        client.free_pixmap(instance, src_green);
        client.free_pixmap(instance, src_blue);
        pump(instance);
        assert_eq!(xsv_stop(instance), 0);
        assert_eq!(
            xsv_destroy(instance),
            4,
            "an unproven Skip source PBO keeps destroy busy"
        );
        set_test_unproven_readback_proof(true);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let code = xsv_destroy(instance);
            if code == 0 {
                break;
            }
            assert_eq!(
                code, 4,
                "destroy is busy only until the device proof arrives"
            );
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the destroyed reader to settle"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        set_test_unproven_readback_proof(false);
        set_test_source_pbo_fence_export_fail(false);
        set_test_fail_base_import(false);
        set_test_readback_limit(None);
        set_test_block_pbo_readback(false);
        eprintln!(
            "[REAL_DEVICE_PASS] node={node} unproven Skip source PBO stays isolated and busy"
        );
        return;
    }

    set_test_unproven_readback_proof(true);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_syncobj_point(instance, rel_obj) == Some(7) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the settled release point"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        test_syncobj_point(instance, rel_obj),
        Some(7),
        "the timeline release point signals after the real proof"
    );
    assert_eq!(
        test_syncobj_signal_calls(),
        signals_before + 1,
        "the Skip release point is signalled exactly once after proof"
    );
    set_test_unproven_readback_proof(false);
    set_test_source_pbo_fence_export_fail(false);
    set_test_fail_base_import(false);
    set_test_readback_limit(None);
    set_test_block_pbo_readback(false);
    for _ in 0..4 {
        pump(instance);
        assert_eq!(
            test_syncobj_signal_calls(),
            signals_before + 1,
            "later dispatch does not signal the release point again"
        );
        assert_eq!(
            test_syncobj_point(instance, rel_obj),
            Some(7),
            "the release point does not move again"
        );
        let (errors, events) = drain_present_packets(&mut client, order, pmajor);
        assert!(errors.is_empty(), "no duplicate BadMatch after proof");
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, PresentEvent::Complete(_) | PresentEvent::Idle(_))),
            "the failed Skip request emits no Complete or IdleNotify"
        );
        assert!(
            drain_events_raw(instance)
                .iter()
                .all(|event| event.header.tag != EVENT_V2_FRAME
                    && event.header.tag != EVENT_V2_BUFFER),
            "no late FRAME/BUFFER appears after proof"
        );
    }
    client.free_pixmap(instance, dma_green);
    client.free_pixmap(instance, dma_blue);
    client.free_pixmap(instance, src_green);
    client.free_pixmap(instance, src_blue);
    pump(instance);
    assert_eq!(
        xsv_stop(instance),
        0,
        "a proven Skip source PBO releases its internal reader"
    );
    assert_eq!(
        xsv_destroy(instance),
        0,
        "the proven Skip source PBO leaves no outstanding lease"
    );
    eprintln!(
        "[REAL_DEVICE_PASS] node={node} unproven Skip source PBO signals release exactly once"
    );
}

#[test]
fn real_device_skip_unproven_source_pbo_holds_source_until_proof() {
    let nodes = open_real_render_nodes();
    if nodes.is_empty() {
        eprintln!("[SKIP_NO_RENDER_NODE] Skip unproven source PBO");
        return;
    }
    let _guard = HookGuard;
    for (render_file, _rdev, driver, path) in nodes {
        eprintln!("[REAL_DEVICE_RUN] node={path} driver={driver} case=skip_unproven_source_pbo");
        let second = render_file.try_clone().expect("clone render node fd");
        run_real_device_skip_unproven_source_pbo(render_file, &path, true);
        run_real_device_skip_unproven_source_pbo(second, &path, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn import_exported_source(
    instance: *mut XsvInstance,
    client: &mut Client,
    order: ByteOrder,
    dmajor: u8,
    win: u32,
    src: u32,
    gc: u32,
    dma: u32,
    color: u32,
) -> ((u64, u64), u64) {
    client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
    client.create_gc_fg(instance, gc, src, color);
    client.fill_rect(instance, src, gc, 0, 0, 8, 8);
    let (_, export_reply, export_fds) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, src),
    );
    assert_eq!(export_fds.len(), 1);
    let modifier = order.u64(export_reply[16..24].try_into().unwrap());
    let stride = order.u32(export_reply[32..36].try_into().unwrap());
    let offset = order.u32(export_reply[36..40].try_into().unwrap());
    let exported = unsafe { File::from_raw_fd(export_fds[0]) };
    let metadata = exported.metadata().expect("stat exported source");
    let len = fd_length(exported.as_raw_fd());
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            dma,
            win,
            1,
            8,
            8,
            [stride, 0, 0, 0],
            [offset, 0, 0, 0],
            24,
            32,
            modifier,
        ),
        &[exported.as_raw_fd()],
    );
    drop(exported);
    ((metadata.dev(), metadata.ino()), len)
}

fn run_real_device_skip_unproven_plain_pixmap(render_file: File, node: &str, verify_proof: bool) {
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_CORE_MODERN
        | PROFILE_PRESENT_SOFTWARE
        | PROFILE_DRI3_DMABUF
        | PROFILE_RANDR_LOGICAL;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 4));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let src_green = client.base | 10;
    let gc_green = client.base | 11;
    let dma_green = client.base | 12;
    import_exported_source(
        instance,
        &mut client,
        order,
        dmajor,
        win,
        src_green,
        gc_green,
        dma_green,
        0x0000_ff00,
    );
    let src_blue = client.base | 13;
    let gc_blue = client.base | 14;
    let dma_blue = client.base | 15;
    let (source_key, source_len) = import_exported_source(
        instance,
        &mut client,
        order,
        dmajor,
        win,
        src_blue,
        gc_blue,
        dma_blue,
        0x0000_00ff,
    );
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    client.free_pixmap(instance, src_green);
    client.free_pixmap(instance, src_blue);
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    pump(instance);
    let first_events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        first_events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(c) if c.serial == 1)),
        "the first Present completes before the fallback"
    );
    let baseline = test_software_budget(instance).0;

    set_test_fail_base_import(true);
    set_test_block_pbo_readback(true);
    let submissions_before = test_readback_submissions(instance);
    let seq = client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, dma_blue, 2, 0, reg_right, 0, 0, 0, idle_fence, 0, 0,
        ),
    );
    pump_until(instance, || {
        test_readback_submissions(instance) == submissions_before + 1
    });
    set_test_block_pbo_readback(false);
    set_test_readback_limit(Some(0));
    pump_until(instance, || test_source_readbacks_queued(instance) == 1);
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before + 1,
        "the source readback is queued but not yet submitted"
    );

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
    assert_eq!(
        xsv_submit_topology_v2(instance, 1, &topology),
        V2_OK,
        "deactivate all logical outputs while the source readback is queued"
    );
    set_test_source_pbo_fence_export_fail(true);
    set_test_readback_limit(None);
    pump(instance);
    let first_batch = drain_events_raw(instance);
    assert!(
        first_batch
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "the Skip topology dispatch publishes no FRAME/BUFFER"
    );

    let mut badmatches = 0usize;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        let (errors, events) = drain_present_packets(&mut client, order, pmajor);
        for (code, err_seq) in errors {
            assert_eq!(err_seq, seq, "the BadMatch belongs to the failed request");
            assert_eq!(code, 8, "the unproven Skip source PBO fails BadMatch");
            badmatches += 1;
        }
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, PresentEvent::Complete(_) | PresentEvent::Idle(_))),
            "an unproven Skip source PBO emits no Complete or IdleNotify"
        );
        assert!(
            drain_events_raw(instance)
                .iter()
                .all(|event| event.header.tag != EVENT_V2_FRAME
                    && event.header.tag != EVENT_V2_BUFFER),
            "the first topology dispatch emits no FRAME/BUFFER"
        );
        if badmatches > 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the unproven Skip BadMatch"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..4 {
        pump(instance);
        let (errors, events) = drain_present_packets(&mut client, order, pmajor);
        for (code, err_seq) in errors {
            assert_eq!(err_seq, seq);
            assert_eq!(code, 8);
            badmatches += 1;
        }
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, PresentEvent::Complete(_) | PresentEvent::Idle(_))),
            "the failed Skip request emits no Complete or IdleNotify"
        );
        assert!(
            drain_events_raw(instance)
                .iter()
                .all(|event| event.header.tag != EVENT_V2_FRAME
                    && event.header.tag != EVENT_V2_BUFFER),
            "no FRAME/BUFFER appears while the unproven reader is pending"
        );
    }
    assert_eq!(
        badmatches, 1,
        "the failed request gets one BadMatch for its sequence"
    );
    assert_eq!(
        shared_fence_word(&idle_shared),
        0,
        "ordinary Pixmap after BadMatch never triggers the idle fence"
    );
    assert_eq!(
        test_readback_holds(instance).0,
        1,
        "the unproven Skip source job stays alive until proof"
    );
    let budget_held = test_software_budget(instance).0;
    let reserved = budget_held.saturating_sub(baseline);
    assert!(reserved > 0, "the fallback holds its software reservation");
    let pending = test_pending_software_refunds(instance);
    assert_eq!(
        pending.len(),
        1,
        "the reservation refund waits for the source reader"
    );
    assert_eq!(pending[0].1, reserved);
    assert_ne!(pending[0].0, 0);
    let held_alloc = test_gpu_metrics(instance).0;
    assert!(held_alloc > 0, "the unproven source stays billed");
    pump(instance);
    assert_eq!(test_software_budget(instance).0, budget_held);
    assert_eq!(test_gpu_metrics(instance).0, held_alloc);

    client.free_pixmap(instance, dma_green);
    client.free_pixmap(instance, dma_blue);
    pump(instance);
    let before = test_allocations(instance);
    let used_before_settle = test_gpu_metrics(instance).0;
    assert!(
        before
            .iter()
            .any(|(key, len)| *key == source_key && *len == source_len),
        "the freed source inode and real length stay billed while proof is pending"
    );
    assert_eq!(
        used_before_settle,
        before.iter().map(|(_, len)| *len).sum::<u64>(),
        "GPU accounting matches the live allocations"
    );
    for _ in 0..2 {
        pump(instance);
        assert_eq!(test_software_budget(instance).0, budget_held);
        assert_eq!(test_allocations(instance), before);
    }

    if !verify_proof {
        assert_eq!(xsv_stop(instance), 0);
        assert_eq!(
            xsv_destroy(instance),
            4,
            "an unproven Skip source PBO keeps destroy BUSY"
        );
        set_test_unproven_readback_proof(true);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let code = xsv_destroy(instance);
            if code == 0 {
                break;
            }
            assert_eq!(
                code, 4,
                "destroy is busy only until the device proof arrives"
            );
            assert!(Instant::now() < deadline, "timed out waiting for proof");
            std::thread::sleep(Duration::from_millis(5));
        }
        set_test_unproven_readback_proof(false);
        set_test_source_pbo_fence_export_fail(false);
        set_test_fail_base_import(false);
        set_test_readback_limit(None);
        set_test_block_pbo_readback(false);
        eprintln!(
            "[REAL_DEVICE_PASS] node={node} unproven Skip plain Pixmap stays isolated and busy"
        );
        return;
    }

    set_test_unproven_readback_proof(true);
    pump_until(instance, || {
        test_software_budget(instance).0 == baseline
            && !test_allocations(instance)
                .iter()
                .any(|(key, _)| *key == source_key)
    });
    assert_eq!(
        test_software_budget(instance).0,
        baseline,
        "the settled unproven reader refunds B+R to B exactly once"
    );
    assert!(test_pending_software_refunds(instance).is_empty());
    assert_eq!(test_readback_holds(instance).0, 0);
    let after = test_allocations(instance);
    let expected: Vec<_> = before
        .iter()
        .filter(|(key, _)| *key != source_key)
        .cloned()
        .collect();
    assert_eq!(
        after, expected,
        "settling the last hold removes exactly the freed source allocation"
    );
    assert_eq!(
        used_before_settle - test_gpu_metrics(instance).0,
        source_len,
        "GPU accounting drops only the source's real length"
    );
    for _ in 0..4 {
        pump(instance);
        let (errors, events) = drain_present_packets(&mut client, order, pmajor);
        assert!(errors.is_empty(), "no duplicate BadMatch after proof");
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, PresentEvent::Complete(_) | PresentEvent::Idle(_))),
            "the failed ordinary Pixmap emits no IdleNotify after proof"
        );
        assert!(
            drain_events_raw(instance)
                .iter()
                .all(|event| event.header.tag != EVENT_V2_FRAME
                    && event.header.tag != EVENT_V2_BUFFER),
            "no late FRAME/BUFFER appears after proof"
        );
        assert_eq!(
            shared_fence_word(&idle_shared),
            0,
            "the idle fence never triggers for the failed ordinary Pixmap"
        );
        assert_eq!(test_software_budget(instance).0, baseline);
        assert_eq!(test_allocations(instance), after);
    }
    set_test_unproven_readback_proof(false);
    set_test_source_pbo_fence_export_fail(false);
    set_test_fail_base_import(false);
    set_test_readback_limit(None);
    set_test_block_pbo_readback(false);
    assert_eq!(xsv_stop(instance), 0);
    assert_eq!(xsv_destroy(instance), 0);
    eprintln!(
        "[REAL_DEVICE_PASS] node={node} unproven Skip plain Pixmap stays silent and releases once"
    );
}

#[test]
fn real_device_skip_unproven_plain_pixmap_stays_silent_until_proof() {
    let nodes = open_real_render_nodes();
    if nodes.is_empty() {
        eprintln!("[SKIP_NO_RENDER_NODE] Skip unproven plain Pixmap");
        return;
    }
    let _guard = HookGuard;
    for (render_file, _rdev, driver, path) in nodes {
        eprintln!("[REAL_DEVICE_RUN] node={path} driver={driver} case=skip_unproven_plain_pixmap");
        let second = render_file.try_clone().expect("clone render node fd");
        run_real_device_skip_unproven_plain_pixmap(render_file, &path, true);
        run_real_device_skip_unproven_plain_pixmap(second, &path, false);
    }
}

fn run_real_device_skip_cancels_queued_source_readback(render_file: File, node: &str) {
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_CORE_MODERN
        | PROFILE_PRESENT_SOFTWARE
        | PROFILE_DRI3_DMABUF
        | PROFILE_RANDR_LOGICAL;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let src_green = client.base | 10;
    let gc_green = client.base | 11;
    let dma_green = client.base | 12;
    import_exported_source(
        instance,
        &mut client,
        order,
        dmajor,
        win,
        src_green,
        gc_green,
        dma_green,
        0x0000_ff00,
    );
    let src_blue = client.base | 13;
    let gc_blue = client.base | 14;
    let dma_blue = client.base | 15;
    import_exported_source(
        instance,
        &mut client,
        order,
        dmajor,
        win,
        src_blue,
        gc_blue,
        dma_blue,
        0x0000_00ff,
    );
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    client.free_pixmap(instance, src_green);
    client.free_pixmap(instance, src_blue);
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    pump(instance);
    let first_events = drain_present_client_events(&mut client, order, pmajor);
    assert!(first_events
        .iter()
        .any(|event| matches!(event, PresentEvent::Complete(c) if c.serial == 1)));
    let baseline = test_software_budget(instance).0;

    set_test_fail_base_import(true);
    set_test_block_pbo_readback(true);
    let submissions_before = test_readback_submissions(instance);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, dma_blue, 2, 0, reg_right, 0, 0, 0, idle_fence, 0, 0,
        ),
    );
    pump_until(instance, || {
        test_readback_submissions(instance) == submissions_before + 1
    });
    set_test_block_pbo_readback(false);
    set_test_readback_limit(Some(0));
    pump_until(instance, || test_source_readbacks_queued(instance) == 1);
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before + 1,
        "the source PBO readback is queued but not submitted"
    );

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
    assert_eq!(
        xsv_submit_topology_v2(instance, 1, &topology),
        V2_OK,
        "deactivate all logical outputs while the source PBO readback is queued"
    );
    // The readback slot stays closed through the first topology dispatch and
    // its first event batch: the queued job must be removed, not awaited.
    pump(instance);
    let first_batch = drain_events_raw(instance);
    assert!(
        first_batch
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "the Skip topology dispatch publishes no FRAME/BUFFER"
    );
    assert_eq!(
        test_source_readbacks_queued(instance),
        0,
        "the queued source PBO job is removed before Skip settles"
    );
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, PresentEvent::Complete(c) if c.serial == 2))
            .count(),
        1,
        "normal Skip completes once"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 2))
            .count(),
        1,
        "normal Skip emits Idle once"
    );
    assert_eq!(
        shared_fence_word(&idle_shared),
        1,
        "normal Skip triggers the idle fence once"
    );
    assert_eq!(
        test_software_budget(instance).0,
        baseline,
        "the cancelled queued source readback releases the reservation"
    );

    // With fence export failure armed and the slot reopened, the removed job
    // must not submit late or emit any extra frame or receipt.
    set_test_source_pbo_fence_export_fail(true);
    set_test_readback_limit(None);
    for _ in 0..4 {
        pump(instance);
        assert_eq!(
            test_readback_submissions(instance),
            submissions_before + 1,
            "no late source memory readback is submitted"
        );
        assert_eq!(test_source_readbacks_queued(instance), 0);
        assert!(
            drain_events_raw(instance)
                .iter()
                .all(|event| event.header.tag != EVENT_V2_FRAME
                    && event.header.tag != EVENT_V2_BUFFER),
            "no late frame is published after Skip"
        );
        let (errors, events) = drain_present_packets(&mut client, order, pmajor);
        assert!(errors.is_empty());
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, PresentEvent::Complete(_) | PresentEvent::Idle(_))),
            "no duplicate Complete or Idle receipt is emitted"
        );
        assert_eq!(shared_fence_word(&idle_shared), 1);
        assert_eq!(test_software_budget(instance).0, baseline);
    }
    set_test_source_pbo_fence_export_fail(false);
    set_test_fail_base_import(false);
    set_test_readback_limit(None);
    set_test_block_pbo_readback(false);
    client.free_pixmap(instance, dma_green);
    client.free_pixmap(instance, dma_blue);
    pump(instance);
    assert_eq!(xsv_stop(instance), 0);
    assert_eq!(xsv_destroy(instance), 0);
    eprintln!(
        "[REAL_DEVICE_PASS] node={node} Skip cancels the queued source PBO before normal settlement"
    );
}

#[test]
fn real_device_skip_cancels_queued_source_readback() {
    let nodes = open_real_render_nodes();
    if nodes.is_empty() {
        eprintln!("[SKIP_NO_RENDER_NODE] Skip queued source readback");
        return;
    }
    let _guard = HookGuard;
    for (render_file, _rdev, driver, path) in nodes {
        eprintln!("[REAL_DEVICE_RUN] node={path} driver={driver} case=skip_queued_source_readback");
        run_real_device_skip_cancels_queued_source_readback(render_file, &path);
    }
}

fn run_real_device_cancelled_pbo_keeps_reservation(render_file: File, node: &str) {
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let src_green = client.base | 10;
    let gc_green = client.base | 11;
    let dma_green = client.base | 12;
    import_exported_source(
        instance,
        &mut client,
        order,
        dmajor,
        win,
        src_green,
        gc_green,
        dma_green,
        0x0000_ff00,
    );
    let src_blue = client.base | 13;
    let gc_blue = client.base | 14;
    let dma_blue = client.base | 15;
    let (source_key, source_len) = import_exported_source(
        instance,
        &mut client,
        order,
        dmajor,
        win,
        src_blue,
        gc_blue,
        dma_blue,
        0x0000_00ff,
    );
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    client.free_pixmap(instance, src_green);
    client.free_pixmap(instance, src_blue);
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);
    pump(instance);
    let first_events = drain_present_client_events(&mut client, order, pmajor);
    assert!(first_events
        .iter()
        .any(|event| matches!(event, PresentEvent::Complete(c) if c.serial == 1)));
    let baseline = test_software_budget(instance).0;

    set_test_fail_base_import(true);
    set_test_block_pbo_readback(true);
    let submissions_before = test_readback_submissions(instance);
    let seq = client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_blue, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump_until(instance, || {
        test_readback_submissions(instance) == submissions_before + 1
    });
    set_test_block_pbo_readback(false);
    set_test_readback_limit(Some(0));
    pump_until(instance, || test_source_readbacks_queued(instance) == 1);
    assert_eq!(test_readback_submissions(instance), submissions_before + 1);
    set_test_block_pbo_readback(true);
    set_test_readback_limit(None);
    pump_until(instance, || {
        test_readback_submissions(instance) == submissions_before + 2
    });
    assert_eq!(
        test_source_readbacks_queued(instance),
        0,
        "the source PBO is submitted and awaiting its native fence"
    );

    // Cross the fallback deadline while the fenced PBO is not settled: the
    // fallback cancels the PBO into the cancelled queue with its reservation.
    set_test_monotonic_clock_ns(instance, 32_000_000_000);
    pump(instance);
    let error = wait_for_packet(instance, &mut client);
    assert_eq!(error[0], 0, "the cancelled fallback fails the Present");
    assert_eq!(error[1], 8, "the cancelled fallback reports BadMatch");
    assert_eq!(order.u16([error[2], error[3]]), seq);
    let (errors, events) = drain_present_packets(&mut client, order, pmajor);
    assert!(errors.is_empty());
    assert!(events
        .iter()
        .all(|event| !matches!(event, PresentEvent::Complete(_) | PresentEvent::Idle(_))));
    assert_eq!(
        test_readback_holds(instance),
        (0, 1, 0, 0),
        "the fenced PBO lands in the cancelled queue awaiting its native fence"
    );
    let budget_held = test_software_budget(instance).0;
    let reserved = budget_held.saturating_sub(baseline);
    assert!(reserved > 0, "the cancelled fallback holds B+R");
    let pending = test_pending_software_refunds(instance);
    assert_eq!(pending.len(), 1, "one software refund waits for the PBO");
    assert_eq!(pending[0].1, reserved);
    let held_alloc = test_gpu_metrics(instance).0;
    assert!(held_alloc > 0, "the cancelled PBO keeps its source billed");
    pump(instance);
    assert_eq!(test_software_budget(instance).0, budget_held);
    assert_eq!(test_readback_holds(instance).1, 1);

    client.free_pixmap(instance, dma_green);
    client.free_pixmap(instance, dma_blue);
    pump(instance);
    let before = test_allocations(instance);
    let used_before_settle = test_gpu_metrics(instance).0;
    assert!(
        before
            .iter()
            .any(|(key, len)| *key == source_key && *len == source_len),
        "the cancelled PBO keeps the freed source inode and real length billed"
    );
    assert_eq!(
        used_before_settle,
        before.iter().map(|(_, len)| *len).sum::<u64>(),
        "GPU accounting matches the live allocations"
    );
    assert_eq!(test_software_budget(instance).0, budget_held);
    for _ in 0..2 {
        pump(instance);
        assert_eq!(test_software_budget(instance).0, budget_held);
        assert_eq!(test_allocations(instance), before);
    }

    set_test_block_pbo_readback(false);
    pump_until(instance, || {
        test_software_budget(instance).0 == baseline
            && !test_allocations(instance)
                .iter()
                .any(|(key, _)| *key == source_key)
    });
    assert_eq!(
        test_software_budget(instance).0,
        baseline,
        "the settled PBO refunds B+R to B exactly once"
    );
    assert_eq!(test_readback_holds(instance).1, 0);
    assert!(test_pending_software_refunds(instance).is_empty());
    let after = test_allocations(instance);
    let expected: Vec<_> = before
        .iter()
        .filter(|(key, _)| *key != source_key)
        .cloned()
        .collect();
    assert_eq!(
        after, expected,
        "reaping the cancelled PBO removes exactly the source allocation"
    );
    assert_eq!(
        used_before_settle - test_gpu_metrics(instance).0,
        source_len,
        "GPU accounting drops only the source's real length"
    );
    for _ in 0..3 {
        pump(instance);
        assert_eq!(test_software_budget(instance).0, baseline);
        assert_eq!(test_allocations(instance), after);
    }
    set_test_fail_base_import(false);
    set_test_block_pbo_readback(false);
    assert_eq!(xsv_stop(instance), 0);
    assert_eq!(xsv_destroy(instance), 0);
    eprintln!(
        "[REAL_DEVICE_PASS] node={node} cancelled fenced PBO keeps B+R and the source inode until its native fence"
    );
}

#[test]
fn real_device_cancelled_pbo_keeps_reservation_and_source_inode() {
    let nodes = open_real_render_nodes();
    if nodes.is_empty() {
        eprintln!("[SKIP_NO_RENDER_NODE] cancelled PBO reservation");
        return;
    }
    let _guard = HookGuard;
    for (render_file, _rdev, driver, path) in nodes {
        eprintln!("[REAL_DEVICE_RUN] node={path} driver={driver} case=cancelled_pbo_reservation");
        run_real_device_cancelled_pbo_keeps_reservation(render_file, &path);
    }
}

#[test]
fn base_reader_holds_previous_gpu_backing_until_submission_completes() {
    let mut fixture = mock_present_fixture();
    set_test_monotonic_clock_ns(fixture.instance, 1_000_000_000);
    set_test_no_compose_shadow(true);
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    let source_allocations = test_allocations(fixture.instance);
    let source_keys: Vec<(u64, u64)> = source_allocations.iter().map(|(key, _)| *key).collect();
    let source_bytes: u64 = source_allocations.iter().map(|(_, len)| *len).sum();

    set_test_block_snapshot_acquire(true);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_green,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (first, _) = wait_for_buffer_event(fixture.instance);
    let first_desc = unsafe { first.payload.buffer };
    let first_pixels = read_fd_bytes(
        first.header.fds[first_desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    assert_eq!(pixel(&first_pixels, 0, 0), 0x0000_ff00);
    settle_event(fixture.instance, &first);
    release_test_snapshot_acquires();
    pump(fixture.instance);
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        source_bytes
            + test_allocations(fixture.instance)
                .iter()
                .find(|(key, _)| !source_keys.contains(key))
                .expect("first snapshot allocation")
                .1,
        "the delivered snapshot is the only extra allocation before the next submission"
    );
    let base_key = test_allocations(fixture.instance)
        .iter()
        .find(|(key, _)| !source_keys.contains(key))
        .expect("first snapshot allocation")
        .0;
    let snapshot_bytes = test_allocations(fixture.instance)
        .iter()
        .find(|(key, _)| *key == base_key)
        .expect("first snapshot length")
        .1;

    set_test_block_snapshot_acquire(true);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_blue,
            2,
            0,
            fixture.reg_right,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (second, _) = wait_for_buffer_event(fixture.instance);
    let second_desc = unsafe { second.payload.buffer };
    let second_pixels = read_fd_bytes(
        second.header.fds[second_desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    assert_eq!(
        pixel(&second_pixels, 0, 0),
        0x0000_ff00,
        "the un-updated half keeps the previous backing content"
    );
    assert_eq!(
        pixel(&second_pixels, 4, 0),
        0x0000_00ff,
        "the source update is applied over the retained base"
    );
    assert_eq!(
        pixel(&second_pixels, 7, 7),
        0x0000_ff00,
        "the previous base survives outside the destination"
    );
    settle_event(fixture.instance, &second);
    assert_eq!(
        test_gpu_metrics(fixture.instance).0,
        source_bytes + 2 * snapshot_bytes,
        "the base reader and the new snapshot are both charged until the fence settles"
    );
    assert!(
        test_allocations(fixture.instance)
            .iter()
            .any(|(key, _)| *key == base_key),
        "the previous backing allocation stays live while its reader is unsettled"
    );
    assert_eq!(xsv_stop(fixture.instance), 0);
    assert_eq!(
        xsv_destroy(fixture.instance),
        4,
        "an unsettled base reader keeps destroy busy"
    );
    release_test_snapshot_acquires();
    assert_eq!(
        xsv_destroy(fixture.instance),
        0,
        "reaping releases the base reader exactly once after the fence settles"
    );
}

#[test]
fn base_import_failure_runs_out_of_software_budget_without_side_effects() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    // Root (160000) and the 320x320 window backing (409600) fit 620000, but
    // base + source + staged frame (819456) can never fit the software limit.
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        200,
        200,
        620_000,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 320, 320);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    for (pix, color) in [(pix_green, 0x0000_ff00u32), (pix_blue, 0x0000_00ffu32)] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    let budget_before = test_software_budget(instance);
    let metrics_before = test_gpu_metrics(instance);
    let submissions_before = test_readback_submissions(instance);

    set_test_fail_base_import(true);
    let seq = client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_blue, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    pump(instance);
    pump_due(instance);
    let packet = client.read_packet();
    assert_eq!(packet[0], 0, "an impossible reservation fails the Present");
    assert_eq!(
        packet[1], 11,
        "software reservation above max_bytes is BadAlloc"
    );
    assert_eq!(order.u16([packet[2], packet[3]]), seq);
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before,
        "no base or source readback starts for an impossible reservation"
    );
    assert_eq!(
        test_gpu_metrics(instance),
        metrics_before,
        "the failed reservation leaves GPU allocations and counters unchanged"
    );
    assert_eq!(
        test_software_budget(instance),
        budget_before,
        "the failed reservation keeps the old candidate and software budget unchanged"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "the failed reservation emits no new frame or host receipt"
    );
    let first_token = unsafe { first.payload.buffer.token };
    assert_eq!(
        xsv_buffer_done_v2(instance, first_token, BUFFER_PRESENTED, -1),
        V2_OK,
        "the old lease survives the failed reservation"
    );
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn base_import_fallback_waits_for_software_capacity_before_readback() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let max_bytes = 200_000u32;
    let instance = create_gpu_instance_with_limits(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        200,
        200,
        max_bytes,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    for (pix, color) in [(pix_green, 0x0000_ff00u32), (pix_blue, 0x0000_00ffu32)] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);
    drain_and_settle(instance);

    let in_use = test_software_budget(instance).0;
    let target_headroom = 256usize;
    let available = (max_bytes as usize)
        .saturating_sub(in_use)
        .saturating_sub(target_headroom);
    let filler_width = 64u16;
    let filler_height = (available / (usize::from(filler_width) * 4)).max(1) as u16;
    let filler = client.base | 40;
    client.create_pixmap(
        instance,
        24,
        filler,
        ROOT_WINDOW,
        filler_width,
        filler_height,
    );
    pump(instance);
    let remaining = (max_bytes as usize).saturating_sub(test_software_budget(instance).0);
    assert!(
        remaining < 3 * 256,
        "the fixture must leave less than the 1024-byte fallback reservation: {remaining}"
    );

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    let budget_before = test_software_budget(instance);
    let metrics_before = test_gpu_metrics(instance);
    let submissions_before = test_readback_submissions(instance);

    set_test_fail_base_import(true);
    let _seq = client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_blue, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    pump_due(instance);
    assert!(
        client.try_read_packet(40).is_none(),
        "a temporary shortage waits without a receipt"
    );
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before,
        "no readback starts while the software reservation cannot be met"
    );
    assert_eq!(
        test_gpu_metrics(instance),
        metrics_before,
        "the waiting fallback holds no unbilled GPU or readback state"
    );
    assert_eq!(
        test_software_budget(instance),
        budget_before,
        "the waiting fallback holds no unbilled software storage"
    );
    assert!(drain_events_raw(instance).is_empty());

    client.free_pixmap(instance, filler);
    pump(instance);
    let frame = wait_for_single_fallback_frame(instance);
    let frame_desc = unsafe { frame.payload.frame };
    let frame_pixels = unsafe {
        std::slice::from_raw_parts(frame_desc.pixels, frame_desc.byte_len as usize).to_vec()
    };
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    assert_eq!(pixel(&frame_pixels, 0, 0), 0x0000_ff00);
    assert_eq!(pixel(&frame_pixels, 4, 0), 0x0000_00ff);
    settle_event(instance, &frame);
    assert_eq!(
        test_readback_submissions(instance),
        submissions_before + 2,
        "one base snapshot and one source readback are submitted after release"
    );
    pump(instance);
    assert!(
        drain_events_raw(instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME),
        "the fallback commits one FRAME after capacity becomes available"
    );
    settle_event(instance, &first);
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn pending_base_fallback_waits_by_readiness_and_deadline() {
    let mut fixture = mock_present_fixture();
    set_test_monotonic_clock_ns(fixture.instance, 1_000_000_000);
    set_test_no_compose_shadow(true);
    let _primed = prime_settled_gpu_base(&mut fixture);

    set_test_fail_base_import(true);
    set_test_block_source_readback(true);
    let submissions_before = test_readback_submissions(fixture.instance);
    let seq = fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_blue,
            2,
            0,
            fixture.reg_right,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(fixture.instance);
        if test_readback_submissions(fixture.instance) >= submissions_before + 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the source readback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(fixture.instance);
    let delay = test_poll_timer_delay_ns(fixture.instance);
    assert!(
        delay.is_some_and(|nanos| nanos > 0),
        "a pending source readback must not arm a zero-delay wake: {delay:?}"
    );
    assert!(
        drain_events_raw(fixture.instance).is_empty(),
        "no fallback frame publishes before the source readback is ready"
    );

    let mut other = Client::connect(fixture.instance, fixture.order);
    assert_eq!(
        other.get_geometry(fixture.instance, ROOT_WINDOW),
        (320, 240),
        "another connection still round-trips while the fallback waits"
    );
    let delay = test_poll_timer_delay_ns(fixture.instance);
    assert!(delay.is_some_and(|nanos| nanos > 0));

    set_test_monotonic_clock_ns(fixture.instance, 31_000_000_000);
    let deadline = Instant::now() + Duration::from_secs(2);
    let error = loop {
        pump(fixture.instance);
        if let Some(packet) = fixture.client.try_read_packet(20) {
            if packet[0] == 0 {
                break packet;
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for BadMatch");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(error[1], 8, "a crossed fallback deadline is BadMatch");
    assert_eq!(fixture.order.u16([error[2], error[3]]), seq);

    set_test_block_source_readback(false);
    pump_until(fixture.instance, || {
        test_pending_readbacks(fixture.instance) == 0
    });
    for _ in 0..8 {
        pump(fixture.instance);
    }
    assert!(
        drain_events_raw(fixture.instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME),
        "a fallback that crossed its deadline publishes no late frame"
    );
    set_test_fail_base_import(false);
    assert_eq!(xsv_stop(fixture.instance), 0);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let code = xsv_destroy(fixture.instance);
        if code == 0 {
            break;
        }
        assert_eq!(
            code, 4,
            "destroy is busy only until the cancelled worker exits"
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the cancelled worker"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn skip_base_fallback_defers_idle_and_release_until_source_reader_settles() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let profiles = PROFILE_CORE_MODERN
        | PROFILE_PRESENT_SOFTWARE
        | PROFILE_DRI3_DMABUF
        | PROFILE_RANDR_LOGICAL;
    let instance = create_gpu_instance(
        profiles,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix_green = client.base | 2;
    let pix_blue = client.base | 3;
    for (pix, color) in [(pix_green, 0x0000_ff00u32), (pix_blue, 0x0000_00ffu32)] {
        let fd = memfd_with_pixels(&vec![color; 64]);
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd.as_raw_fd()],
        );
    }
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);

    set_test_fail_base_import(true);
    set_test_block_source_readback(true);
    let submissions_before = test_readback_submissions(instance);
    let _seq = client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, pix_blue, 2, 0, reg_right, 0, 0, 0, idle_fence, 0, 0,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_readback_submissions(instance) >= submissions_before + 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the source readback"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);

    // Deactivate every logical output while the source readback is still
    // submitted; the Skip path must hold the source identity until proof.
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
    assert_eq!(
        xsv_submit_topology_v2(instance, 1, &topology),
        V2_OK,
        "deactivate all logical outputs"
    );
    pump(instance);
    let first_batch = drain_events_raw(instance);
    assert!(
        first_batch
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "the first topology dispatch publishes no FRAME/BUFFER while Skip holds the source reader"
    );
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 2)),
        "Skip still completes the Present"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 2)),
        "Idle must wait for the submitted source reader"
    );
    assert_eq!(
        shared_fence_word(&idle_shared),
        0,
        "the idle fence does not trigger while the source reader is pending"
    );
    pump(instance);
    assert!(
        drain_events_raw(instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "Skip publishes no frame"
    );

    set_test_block_source_readback(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut idle_count = 0usize;
    loop {
        pump(instance);
        while let Some(packet) = client.try_read_packet(10) {
            assert_eq!(packet[0], 35, "expected a Present event, got {}", packet[0]);
            match decode_present_event(order, pmajor, &packet).expect("present event") {
                PresentEvent::Idle(idle) if idle.serial == 2 => idle_count += 1,
                _ => {}
            }
        }
        if shared_fence_word(&idle_shared) == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the settled source reader"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);
    while let Some(packet) = client.try_read_packet(10) {
        assert_eq!(packet[0], 35, "expected a Present event, got {}", packet[0]);
        if let PresentEvent::Idle(idle) =
            decode_present_event(order, pmajor, &packet).expect("present event")
        {
            if idle.serial == 2 {
                idle_count += 1;
            }
        }
    }
    assert_eq!(
        idle_count, 1,
        "Idle settles exactly once after the real proof"
    );
    assert!(
        drain_events_raw(instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "no late frame is emitted after Skip"
    );
    set_test_fail_base_import(false);
    client.free_pixmap(instance, pix_green);
    client.free_pixmap(instance, pix_blue);
    teardown(instance);
}

#[test]
fn base_import_failure_recovers_with_bounded_cpu_frame_fallback() {
    let mut fixture = mock_present_fixture();
    set_test_monotonic_clock_ns(fixture.instance, 1_000_000_000);
    set_test_no_compose_shadow(true);
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };

    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_green,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (first, _) = wait_for_buffer_event(fixture.instance);
    settle_event(fixture.instance, &first);

    let gc_blue = fixture.client.base | 30;
    fixture
        .client
        .create_gc_fg(fixture.instance, gc_blue, fixture.win, 0x0000_00ff);
    fixture
        .client
        .fill_rect(fixture.instance, fixture.win, gc_blue, 0, 0, 2, 2);
    let (software_frame, software_pixels, _) = wait_for_frame_event(fixture.instance);
    assert_eq!(pixel(&software_pixels, 0, 0), 0x0000_00ff);
    assert_eq!(pixel(&software_pixels, 7, 7), 0x0000_ff00);
    settle_event(fixture.instance, &software_frame);

    set_test_fail_base_import(true);
    let readbacks_before = test_gpu_metrics(fixture.instance).4;
    let submissions_before = test_readback_submissions(fixture.instance);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_blue,
            2,
            0,
            fixture.reg_right,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let frame = wait_for_single_fallback_frame(fixture.instance);
    let frame_desc = unsafe { frame.payload.frame };
    let frame_pixels = unsafe {
        std::slice::from_raw_parts(frame_desc.pixels, frame_desc.byte_len as usize).to_vec()
    };
    assert_eq!(
        pixel(&frame_pixels, 0, 0),
        0x0000_00ff,
        "pending software damage overlays the authoritative base"
    );
    assert_eq!(
        pixel(&frame_pixels, 4, 0),
        0x0000_00ff,
        "the current source pixels are applied"
    );
    assert_eq!(
        pixel(&frame_pixels, 7, 7),
        0x0000_ff00,
        "the authoritative base content is not replaced by stale CPU scratch"
    );
    assert_eq!(frame_desc.damage_count, 1);
    let frame_damage =
        unsafe { std::slice::from_raw_parts(frame_desc.damage, frame_desc.damage_count as usize) };
    assert_eq!(
        (
            frame_damage[0].x,
            frame_damage[0].y,
            frame_damage[0].width,
            frame_damage[0].height
        ),
        (4, 0, 4, 4),
        "one FRAME carries the update damage"
    );
    settle_event(fixture.instance, &frame);
    assert_eq!(
        test_gpu_metrics(fixture.instance).4,
        readbacks_before + 1,
        "one bounded source readback backs the fallback FRAME"
    );
    assert_eq!(
        test_readback_submissions(fixture.instance),
        submissions_before + 2,
        "one base snapshot readback and one source readback are submitted"
    );
    assert!(drain_events_raw(fixture.instance).is_empty());

    set_test_fail_base_import(false);
    let submissions_before = test_readback_submissions(fixture.instance);
    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_red,
            3,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    pump_due(fixture.instance);
    let gc_yellow = fixture.client.base | 31;
    fixture
        .client
        .create_gc_fg(fixture.instance, gc_yellow, fixture.win, 0x0000_ffff);
    fixture
        .client
        .fill_rect(fixture.instance, fixture.win, gc_yellow, 6, 6, 1, 1);
    let (reframed, reframed_pixels, _) = wait_for_frame_event(fixture.instance);
    assert_eq!(pixel(&reframed_pixels, 6, 6), 0x0000_ffff);
    assert_eq!(
        pixel(&reframed_pixels, 7, 7),
        0x00ff_0000,
        "a changed base_buffer_id forces an authoritative readback instead of reusing the stale cache"
    );
    assert!(
        test_readback_submissions(fixture.instance) > submissions_before,
        "the changed base started a fresh authoritative readback"
    );
    settle_event(fixture.instance, &reframed);

    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_green,
            4,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    pump_due(fixture.instance);
    set_test_fail_base_import(true);
    set_test_block_snapshot_readback(true);
    let present5 = fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_blue,
            5,
            0,
            fixture.reg_right,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    pump_due(fixture.instance);
    assert!(test_pending_readbacks(fixture.instance) >= 1);
    set_test_monotonic_clock_ns(fixture.instance, 40_000_000_000);
    pump(fixture.instance);
    let error = wait_for_packet(fixture.instance, &mut fixture.client);
    assert_eq!(error[0], 0, "expected a deferred BadMatch error packet");
    assert_eq!(error[1], 8);
    assert_eq!(
        fixture.order.u16([error[2], error[3]]),
        present5,
        "the failed fallback answers its own Present"
    );
    release_test_snapshot_readbacks();
    pump_until(fixture.instance, || {
        test_pending_readbacks(fixture.instance) == 0
    });
    set_test_fail_base_import(false);
    let events = drain_events_raw(fixture.instance);
    assert!(
        events
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME),
        "a timed-out fallback publishes no FRAME"
    );
    let candidate = events
        .iter()
        .find(|event| event.header.tag == EVENT_V2_BUFFER)
        .expect("the previous queued candidate survives");
    let candidate_desc = unsafe { candidate.payload.buffer };
    assert_eq!(candidate_desc.present_serial, 4);
    assert_eq!(candidate_desc.damage_count, 1);
    let candidate_damage = unsafe {
        std::slice::from_raw_parts(candidate_desc.damage, candidate_desc.damage_count as usize)
    };
    assert_eq!(
        (
            candidate_damage[0].x,
            candidate_damage[0].y,
            candidate_damage[0].width,
            candidate_damage[0].height
        ),
        (0, 0, 8, 8),
        "the previous candidate keeps its original damage"
    );
    settle_event(fixture.instance, candidate);

    fixture.client.send(
        fixture.instance,
        &present_pixmap_request(
            fixture.order,
            fixture.pmajor,
            fixture.win,
            fixture.pix_blue,
            6,
            0,
            fixture.reg_right,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (recovered, _) = wait_for_buffer_event(fixture.instance);
    let recovered_desc = unsafe { recovered.payload.buffer };
    assert_eq!(recovered_desc.present_serial, 6);
    let recovered_pixels = read_fd_bytes(
        recovered.header.fds[recovered_desc.plane_fd_index[0] as usize],
        8 * 8 * 4,
    );
    assert_eq!(pixel(&recovered_pixels, 0, 0), 0x0000_ff00);
    assert_eq!(pixel(&recovered_pixels, 4, 0), 0x0000_00ff);
    settle_event(fixture.instance, &recovered);
    assert_eq!(xsv_stop(fixture.instance), 0);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let code = xsv_destroy(fixture.instance);
        if code == 0 {
            break;
        }
        assert_eq!(
            code, 4,
            "destroy is busy only until the cancelled readback settles"
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the cancelled readback to settle"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn run_real_device_base_import_failure(render_file: File, node: &str) {
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    let import_exported = |client: &mut Client, src: u32, gc: u32, dma: u32, color: u32| {
        client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
        client.create_gc_fg(instance, gc, src, color);
        client.fill_rect(instance, src, gc, 0, 0, 8, 8);
        let (_, export_reply, export_fds) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, src),
        );
        assert_eq!(export_fds.len(), 1);
        let modifier = order.u64(export_reply[16..24].try_into().unwrap());
        let stride = order.u32(export_reply[32..36].try_into().unwrap());
        let offset = order.u32(export_reply[36..40].try_into().unwrap());
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma,
                win,
                1,
                8,
                8,
                [stride, 0, 0, 0],
                [offset, 0, 0, 0],
                24,
                32,
                modifier,
            ),
            &[export_fds[0]],
        );
        close_raw_fds(&export_fds);
    };
    let src_green = client.base | 10;
    let gc_green = client.base | 11;
    let dma_green = client.base | 12;
    import_exported(&mut client, src_green, gc_green, dma_green, 0x0000_ff00);
    let src_blue = client.base | 13;
    let gc_blue = client.base | 14;
    let dma_blue = client.base | 15;
    import_exported(&mut client, src_blue, gc_blue, dma_blue, 0x0000_00ff);
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    pump(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);

    set_test_fail_base_import(true);
    let readbacks_before = test_gpu_metrics(instance).4;
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, dma_blue, 2, 0, reg_right, 0, 0, 0, 0, 0, 0,
        ),
    );
    let frame = wait_for_single_fallback_frame(instance);
    let frame_desc = unsafe { frame.payload.frame };
    let frame_pixels = unsafe {
        std::slice::from_raw_parts(frame_desc.pixels, frame_desc.byte_len as usize).to_vec()
    };
    assert_eq!(
        pixel(&frame_pixels, 0, 0),
        0x0000_ff00,
        "the real authoritative base survives outside the update"
    );
    assert_eq!(
        pixel(&frame_pixels, 4, 0),
        0x0000_00ff,
        "the real source pixels are applied to the fallback FRAME"
    );
    assert_eq!(pixel(&frame_pixels, 7, 7), 0x0000_ff00);
    settle_event(instance, &frame);
    assert_eq!(
        test_gpu_metrics(instance).4,
        readbacks_before + 1,
        "the real fallback performs one bounded CPU readback"
    );
    set_test_fail_base_import(false);
    eprintln!("[REAL_DEVICE_PASS] node={node} base import failure preserves authoritative content");
    client.free_pixmap(instance, dma_green);
    client.free_pixmap(instance, dma_blue);
    client.free_pixmap(instance, src_green);
    client.free_pixmap(instance, src_blue);
    teardown(instance);
}

#[test]
fn real_device_base_import_failure_preserves_authoritative_content() {
    let nodes = open_real_render_nodes();
    if nodes.is_empty() {
        eprintln!("[SKIP_NO_RENDER_NODE] base import failure fallback");
        return;
    }
    let _guard = HookGuard;
    for (render_file, _rdev, driver, path) in nodes {
        eprintln!("[REAL_DEVICE_RUN] node={path} driver={driver} case=base_import_failure");
        run_real_device_base_import_failure(render_file, &path);
    }
}

fn run_real_device_skip_holds_source_pbo(render_file: File, node: &str) {
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_CORE_MODERN
        | PROFILE_PRESENT_SOFTWARE
        | PROFILE_DRI3_DMABUF
        | PROFILE_RANDR_LOGICAL;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let import_exported = |client: &mut Client, src: u32, gc: u32, dma: u32, color: u32| {
        client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
        client.create_gc_fg(instance, gc, src, color);
        client.fill_rect(instance, src, gc, 0, 0, 8, 8);
        let (_, export_reply, export_fds) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, src),
        );
        assert_eq!(export_fds.len(), 1);
        let modifier = order.u64(export_reply[16..24].try_into().unwrap());
        let stride = order.u32(export_reply[32..36].try_into().unwrap());
        let offset = order.u32(export_reply[36..40].try_into().unwrap());
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma,
                win,
                1,
                8,
                8,
                [stride, 0, 0, 0],
                [offset, 0, 0, 0],
                24,
                32,
                modifier,
            ),
            &[export_fds[0]],
        );
        close_raw_fds(&export_fds);
    };
    let src_green = client.base | 10;
    let gc_green = client.base | 11;
    let dma_green = client.base | 12;
    import_exported(&mut client, src_green, gc_green, dma_green, 0x0000_ff00);
    let src_blue = client.base | 13;
    let gc_blue = client.base | 14;
    let dma_blue = client.base | 15;
    import_exported(&mut client, src_blue, gc_blue, dma_blue, 0x0000_00ff);
    let reg_right = client.base | 20;
    client.create_region(instance, xfixes_major, reg_right, &[(4, 0, 4, 4)]);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    pump(instance);
    drain_and_settle(instance);

    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_green, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (first, _) = wait_for_buffer_event(instance);
    settle_event(instance, &first);

    set_test_fail_base_import(true);
    set_test_block_source_readback(true);
    let submissions_before = test_readback_submissions(instance);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, dma_blue, 2, 0, reg_right, 0, 0, 0, idle_fence, 0, 0,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        pump(instance);
        if test_readback_submissions(instance) >= submissions_before + 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the source PBO"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);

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
    assert_eq!(
        xsv_submit_topology_v2(instance, 1, &topology),
        V2_OK,
        "deactivate all logical outputs"
    );
    pump(instance);
    let first_batch = drain_events_raw(instance);
    assert!(
        first_batch
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "the first topology dispatch publishes no FRAME/BUFFER while Skip holds the source reader"
    );
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 2)),
        "Skip completes the Present"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 2)),
        "Idle waits for the submitted source PBO fence"
    );
    assert_eq!(shared_fence_word(&idle_shared), 0);
    assert!(
        drain_events_raw(instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "Skip publishes no frame"
    );

    set_test_block_source_readback(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut idle_count = 0usize;
    loop {
        pump(instance);
        while let Some(packet) = client.try_read_packet(10) {
            assert_eq!(packet[0], 35, "expected a Present event, got {}", packet[0]);
            match decode_present_event(order, pmajor, &packet).expect("present event") {
                PresentEvent::Idle(idle) if idle.serial == 2 => idle_count += 1,
                _ => {}
            }
        }
        if shared_fence_word(&idle_shared) == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the settled source PBO"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(instance);
    while let Some(packet) = client.try_read_packet(10) {
        assert_eq!(packet[0], 35, "expected a Present event, got {}", packet[0]);
        if let PresentEvent::Idle(idle) =
            decode_present_event(order, pmajor, &packet).expect("present event")
        {
            if idle.serial == 2 {
                idle_count += 1;
            }
        }
    }
    assert_eq!(
        idle_count, 1,
        "Idle settles once after the source PBO proof"
    );
    assert!(
        drain_events_raw(instance)
            .iter()
            .all(|event| event.header.tag != EVENT_V2_FRAME && event.header.tag != EVENT_V2_BUFFER),
        "no late frame is emitted after Skip"
    );
    set_test_fail_base_import(false);
    eprintln!("[REAL_DEVICE_PASS] node={node} skip holds source PBO reader until proof");
    client.free_pixmap(instance, dma_green);
    client.free_pixmap(instance, dma_blue);
    client.free_pixmap(instance, src_green);
    client.free_pixmap(instance, src_blue);
    teardown(instance);
}

#[test]
fn real_device_skip_holds_source_pbo_until_proof() {
    let nodes = open_real_render_nodes();
    if nodes.is_empty() {
        eprintln!("[SKIP_NO_RENDER_NODE] skip source reader");
        return;
    }
    let _guard = HookGuard;
    for (render_file, _rdev, driver, path) in nodes {
        eprintln!("[REAL_DEVICE_RUN] node={path} driver={driver} case=skip_source_pbo");
        run_real_device_skip_holds_source_pbo(render_file, &path);
    }
}

#[test]
fn real_device_pbo_readback_shares_bounded_slots_and_enforces_deadline() {
    let Some((render_file, _rdev)) = open_real_render_node() else {
        return;
    };
    let _guard = HookGuard;
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let mut other = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win1 = client.base | 1;
    let win2 = client.base | 2;
    client.create_window(instance, win1, ROOT_WINDOW, 0, 0, 8, 8);
    client.create_window(instance, win2, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win1);
    client.map_window(instance, win2);
    pump(instance);
    drain_and_settle(instance);

    let import_exported =
        |client: &mut Client, src: u32, gc: u32, dma: u32, win: u32, color: u32| {
            client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
            client.create_gc_fg(instance, gc, src, color);
            client.fill_rect(instance, src, gc, 0, 0, 8, 8);
            let (_, export_reply, export_fds) = client.reply_with_fds(
                instance,
                &dri3_buffers_from_pixmap_request(order, dmajor, src),
            );
            assert_eq!(export_fds.len(), 1);
            let modifier = order.u64(export_reply[16..24].try_into().unwrap());
            let stride = order.u32(export_reply[32..36].try_into().unwrap());
            let offset = order.u32(export_reply[36..40].try_into().unwrap());
            client.send_with_fds(
                instance,
                &dri3_pixmap_from_buffers_request(
                    order,
                    dmajor,
                    dma,
                    win,
                    1,
                    8,
                    8,
                    [stride, 0, 0, 0],
                    [offset, 0, 0, 0],
                    24,
                    32,
                    modifier,
                ),
                &[export_fds[0]],
            );
            close_raw_fds(&export_fds);
        };
    let src1_id = client.base | 10;
    let gc1_id = client.base | 11;
    let dma1_id = client.base | 12;
    import_exported(&mut client, src1_id, gc1_id, dma1_id, win1, 0x0011_2233);
    let src2_id = client.base | 13;
    let gc2_id = client.base | 14;
    let dma2_id = client.base | 15;
    import_exported(&mut client, src2_id, gc2_id, dma2_id, win2, 0x0044_5566);

    client.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            win1,
            client.base | 12,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (buf1, _) = wait_for_buffer_event(instance);
    let token1 = unsafe { buf1.payload.buffer.token };
    client.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            win2,
            client.base | 15,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (buf2, _) = wait_for_buffer_event(instance);
    let token2 = unsafe { buf2.payload.buffer.token };

    // 1. Unified readback slot bound = 1 covers real PBO readbacks: token 2
    // queues behind token 1, AGAIN retries do not re-submit, and other
    // connections keep round-tripping.
    set_test_readback_limit(Some(1));
    set_test_block_pbo_readback(true);
    let mut seq = 0u64;
    assert_eq!(xsv_buffer_fallback_v2(instance, token1, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(
        test_active_readbacks(instance),
        1,
        "first PBO holds the sole slot"
    );
    assert_eq!(test_pending_readbacks(instance), 1);
    assert_eq!(
        test_readback_submissions(instance),
        1,
        "exactly one submission"
    );

    assert_eq!(xsv_buffer_fallback_v2(instance, token2, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(
        test_active_readbacks(instance),
        1,
        "second PBO cannot exceed the slot limit"
    );
    assert_eq!(
        test_pending_readbacks(instance),
        2,
        "second PBO waits in the unified queue"
    );
    assert_eq!(
        test_readback_submissions(instance),
        1,
        "queued PBO is not submitted yet"
    );

    for _ in 0..3 {
        assert_eq!(xsv_buffer_fallback_v2(instance, token1, &mut seq), V2_AGAIN);
        assert_eq!(xsv_buffer_fallback_v2(instance, token2, &mut seq), V2_AGAIN);
        pump(instance);
        assert_eq!(other.get_geometry(instance, ROOT_WINDOW), (320, 240));
    }
    assert_eq!(
        test_readback_submissions(instance),
        1,
        "AGAIN retries never re-submit PBO readbacks"
    );

    set_test_block_pbo_readback(false);
    pump_until(instance, || test_pending_readbacks(instance) == 0);
    assert_eq!(
        test_readback_submissions(instance),
        2,
        "each token triggers exactly one PBO submission"
    );
    assert_eq!(xsv_buffer_fallback_v2(instance, token1, &mut seq), V2_OK);
    let (frame1, pixels1, _) = wait_for_frame_event(instance);
    assert_eq!(
        u32::from_le_bytes([pixels1[0], pixels1[1], pixels1[2], pixels1[3]]) & 0x00ff_ffff,
        0x0011_2233
    );
    settle_event(instance, &frame1);
    assert_eq!(xsv_buffer_fallback_v2(instance, token2, &mut seq), V2_OK);
    let (frame2, pixels2, _) = wait_for_frame_event(instance);
    assert_eq!(
        u32::from_le_bytes([pixels2[0], pixels2[1], pixels2[2], pixels2[3]]) & 0x00ff_ffff,
        0x0044_5566
    );
    settle_event(instance, &frame2);
    settle_event(instance, &buf1);
    settle_event(instance, &buf2);

    // 2. Post-deadline PBO completion that is already ready on the first
    // dispatch after the 30-second deadline still returns INVALID with zero
    // FRAME.
    set_test_monotonic_clock_ns(instance, 40_000_000_000);
    client.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            win1,
            client.base | 12,
            2,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (buf3, _) = wait_for_buffer_event(instance);
    let token3 = unsafe { buf3.payload.buffer.token };
    set_test_block_pbo_readback(true);
    assert_eq!(xsv_buffer_fallback_v2(instance, token3, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(test_readback_submissions(instance), 3);
    assert_eq!(test_pending_readbacks(instance), 1);
    // Advance past the 30s deadline, then unblock the PBO fence BEFORE the
    // first post-deadline dispatch so sync_file_ready() is already true.
    set_test_monotonic_clock_ns(instance, 71_000_000_000);
    set_test_block_pbo_readback(false);
    pump(instance);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token3, &mut seq),
        V2_INVALID,
        "post-deadline ready PBO must still expire as INVALID"
    );
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token3, &mut seq),
        V2_INVALID,
        "INVALID terminal stays cached"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "expired PBO emits zero FRAME even when fence is ready"
    );
    settle_event(instance, &buf3);
    eprintln!(
        "[REAL_DEVICE_PASS] real_device_pbo_readback_shares_bounded_slots_and_enforces_deadline submissions={} active={} pending={}",
        test_readback_submissions(instance),
        test_active_readbacks(instance),
        test_pending_readbacks(instance),
    );
    for pix in [
        client.base | 10,
        client.base | 12,
        client.base | 13,
        client.base | 15,
    ] {
        client.free_pixmap(instance, pix);
    }
    teardown(instance);
}

#[test]
fn readback_deadline_distinguishes_timely_late_poll_from_post_deadline_completion() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix = client.base | 2;
    let fd = memfd_with_pixels(&vec![0x0012_3456u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd.as_raw_fd()],
    );

    // 1. Completed BEFORE the 30s deadline, first polled AFTER the deadline ->
    // V2_OK and exactly one FRAME.
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buf1, _) = wait_for_buffer_event(instance);
    let token1 = unsafe { buf1.payload.buffer.token };
    let mut seq = 0u64;
    set_test_block_snapshot_readback(true);
    assert_eq!(xsv_buffer_fallback_v2(instance, token1, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(test_readback_submissions(instance), 1);
    // Worker completes at t=20s (before t=31s deadline), without polling yet.
    release_test_snapshot_readbacks();
    set_test_monotonic_clock_ns(instance, 20_000_000_000);
    // Wait for the worker thread to finish recording its completion timestamp
    // while the clock is still at 20s.
    let wait_deadline = Instant::now() + Duration::from_secs(2);
    while test_active_readbacks(instance) != 0 {
        assert!(
            Instant::now() < wait_deadline,
            "worker did not finish in time"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    // Now poll after the 30s deadline (t=35s).
    set_test_monotonic_clock_ns(instance, 35_000_000_000);
    pump(instance);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token1, &mut seq),
        V2_OK,
        "readback completed before deadline must succeed even when polled late"
    );
    let (frame1, pixels1, _) = wait_for_frame_event(instance);
    assert_eq!(frame1.header.frame_sequence, seq);
    assert_eq!(
        u32::from_le_bytes([pixels1[0], pixels1[1], pixels1[2], pixels1[3]]) & 0x00ff_ffff,
        0x0012_3456
    );
    settle_event(instance, &frame1);
    settle_event(instance, &buf1);

    // 2. Completed AFTER the 30s deadline, and already ready when the first
    // post-deadline dispatch runs -> persistent INVALID and zero FRAME.
    set_test_monotonic_clock_ns(instance, 40_000_000_000);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buf2, _) = wait_for_buffer_event(instance);
    let token2 = unsafe { buf2.payload.buffer.token };
    set_test_block_snapshot_readback(true);
    assert_eq!(xsv_buffer_fallback_v2(instance, token2, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(test_readback_submissions(instance), 2);
    // Advance past the t=70s deadline BEFORE releasing the worker so the
    // completion timestamp is 75s (>= deadline) and ready before first poll.
    release_test_snapshot_readbacks();
    set_test_monotonic_clock_ns(instance, 75_000_000_000);
    let wait_deadline = Instant::now() + Duration::from_secs(2);
    while test_active_readbacks(instance) != 0 {
        assert!(
            Instant::now() < wait_deadline,
            "worker did not finish in time"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    pump(instance);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token2, &mut seq),
        V2_INVALID,
        "post-deadline completion must return INVALID even when already ready"
    );
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token2, &mut seq),
        V2_INVALID
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "post-deadline completion emits zero FRAME"
    );
    settle_event(instance, &buf2);
    teardown(instance);
}

#[test]
fn real_device_cpu_only_fallback_reads_linear_source_and_rejects_sync_or_layout_failure() {
    let Some((render_file, _rdev)) = open_real_render_node() else {
        return;
    };
    let _guard = HookGuard;
    let formats = [
        format_entry(
            FORMAT_XRGB8888,
            1,
            MODIFIER_LINEAR,
            SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
        ),
        format_entry(
            FORMAT_XRGB8888,
            1,
            MODIFIER_INVALID,
            SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
        ),
    ];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let export_linear = |client: &mut Client, src: u32, gc: u32, dma: u32, color: u32| {
        client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
        client.create_gc_fg(instance, gc, src, color);
        client.fill_rect(instance, src, gc, 0, 0, 8, 8);
        let (_, export_reply, export_fds) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, src),
        );
        assert_eq!(export_fds.len(), 1);
        let modifier = order.u64(export_reply[16..24].try_into().unwrap());
        assert_eq!(modifier, MODIFIER_LINEAR);
        let stride = order.u32(export_reply[32..36].try_into().unwrap());
        let offset = order.u32(export_reply[36..40].try_into().unwrap());
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma,
                win,
                1,
                8,
                8,
                [stride, 0, 0, 0],
                [offset, 0, 0, 0],
                24,
                32,
                modifier,
            ),
            &[export_fds[0]],
        );
        close_raw_fds(&export_fds);
    };

    // 1. Both direct EGL and GBM imports fail -> real linear source goes to
    // the bounded CPU-only worker once and delivers a correct FRAME.
    let lin_src1 = client.base | 10;
    let lin_gc1 = client.base | 11;
    let lin_dma1 = client.base | 12;
    export_linear(&mut client, lin_src1, lin_gc1, lin_dma1, 0x00ab_cdef);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 20, win, 6),
    );
    set_test_fail_gpu_imports(true, true);
    client.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            win,
            client.base | 12,
            1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (frame, pixels, _) = wait_for_frame_event(instance);
    assert_eq!(
        u32::from_le_bytes([pixels[0], pixels[1], pixels[2], pixels[3]]) & 0x00ff_ffff,
        0x00ab_cdef,
        "CPU-only fallback delivers the real linear source pixels"
    );
    settle_event(instance, &frame);
    assert_eq!(test_gpu_metrics(instance).4, 1, "exactly one CPU readback");
    let ops = test_gpu_ops(instance);
    assert!(ops.contains(&GpuOp::DirectImport));
    assert!(ops.contains(&GpuOp::GbmImport));
    assert!(ops.contains(&GpuOp::CpuReadback));
    let present_events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        present_events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(c) if c.serial == 1)),
        "successful CPU-only fallback emits Complete"
    );

    // 2. Injecting DMA-BUF sync failure returns BadMatch, preserves old pixels,
    // and emits no FRAME or Complete.
    set_test_fail_gpu_imports(false, false);
    let lin_src2 = client.base | 13;
    let lin_gc2 = client.base | 14;
    let lin_dma2 = client.base | 15;
    export_linear(&mut client, lin_src2, lin_gc2, lin_dma2, 0x0055_6677);
    set_test_fail_gpu_imports(true, true);
    set_test_readback_sync_fail(true);
    client.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            win,
            client.base | 15,
            2,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let err = wait_for_packet(instance, &mut client);
    set_test_readback_sync_fail(false);
    assert_eq!(err[0], 0, "sync failure returns an X error");
    assert_eq!(err[1], 8, "sync failure is BadMatch");
    assert!(
        drain_events_raw(instance).is_empty(),
        "no FRAME on sync failure"
    );
    let after_sync_fail = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        !after_sync_fail
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(c) if c.serial == 2)),
        "no Complete on sync failure"
    );
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0x00ab_cdef,
        "previous pixels are preserved on sync failure"
    );

    // 3. Implicit/non-linear layout (MODIFIER_INVALID) with both GPU imports
    // failed returns BadMatch without attempting a CPU readback.
    let implicit_fd = memfd_with_pixels(&vec![0x0077_8899u32; 64]);
    let implicit_pix = client.base | 16;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            implicit_pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_INVALID,
        ),
        &[implicit_fd.as_raw_fd()],
    );
    let readbacks_before = test_gpu_metrics(instance).4;
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, implicit_pix, 3, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let err = wait_for_packet(instance, &mut client);
    set_test_fail_gpu_imports(false, false);
    assert_eq!(err[0], 0);
    assert_eq!(err[1], 8, "implicit layout is BadMatch");
    assert_eq!(
        test_gpu_metrics(instance).4,
        readbacks_before,
        "unsafe layout never starts a CPU readback"
    );
    assert_eq!(
        client.get_image_pixels(instance, win, 0, 0, 1, 1)[0] & 0x00ff_ffff,
        0x00ab_cdef,
        "previous pixels are preserved on layout rejection"
    );
    eprintln!(
        "[REAL_DEVICE_PASS] real_device_cpu_only_fallback_reads_linear_source_and_rejects_sync_or_layout_failure readbacks={}",
        test_gpu_metrics(instance).4
    );
    for pix in [
        client.base | 10,
        client.base | 12,
        client.base | 13,
        client.base | 15,
        implicit_pix,
    ] {
        client.free_pixmap(instance, pix);
    }
    teardown(instance);
}

#[test]
fn real_device_bounds_cover_render_node_allocations_within_reported_domain() {
    let nodes = open_real_render_nodes();
    if nodes.is_empty() {
        return;
    }
    let _guard = HookGuard;
    let order = ByteOrder::Little;
    let profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let side = 100u16;
    let tight = u64::from(side) * u64::from(side) * 4;
    for (index, (render_file, rdev, driver, _path)) in nodes.into_iter().enumerate() {
        let generation = 20 + index as u64;
        let instance = create_gpu_instance(
            profiles,
            &formats,
            render_file.as_raw_fd(),
            generation,
            64 * 1024 * 1024,
            64,
        );
        let report = test_gpu_bound_report(instance).expect("frozen bound report");
        assert!(
            report.contains(&format!("driver={driver}")),
            "bound report names the actual backend: {report}"
        );
        assert!(report.contains("basis="), "bound basis recorded: {report}");
        assert!(
            report.contains("domain=1..=65535x1..=65535"),
            "bound domain covers the full surface range: {report}"
        );
        assert!(
            report.contains(&format!("device_id=0x{rdev:x}")),
            "bound report pins the authorized device: {report}"
        );
        assert!(
            report.contains(&format!("generation={generation}")),
            "bound report pins the authorization generation: {report}"
        );
        let bound_100 = test_snapshot_bound_bytes(instance, 100, 100)
            .expect("verified bound for a non-sample surface");
        let bound_small = test_snapshot_bound_bytes(instance, 2, 2)
            .expect("verified bound for the smallest surface");
        assert!(
            bound_100 >= tight && bound_100 > bound_small,
            "bound covers the full domain, not only a small sample"
        );

        let mut client = Client::connect(instance, order);
        let (present, dmajor, _, _) = client.query_extension(instance, b"DRI3");
        assert_eq!(present, 1);
        let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
        client.reply(instance, &version_u32_request(order, dmajor, 1, 4));
        client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
        let (_, open_reply, opened_fds) =
            client.reply_with_fds(instance, &dri3_open_request(order, dmajor, ROOT_WINDOW, 0));
        assert_eq!(open_reply[1], 1);
        assert_eq!(opened_fds.len(), 1);
        let opened = unsafe { File::from_raw_fd(opened_fds[0]) };
        assert_eq!(opened.metadata().expect("stat opened").rdev(), rdev);
        drop(opened);

        let win = client.base | 1;
        client.create_window(instance, win, ROOT_WINDOW, 0, 0, side, side);
        client.map_window(instance, win);
        pump(instance);
        drain_and_settle(instance);
        let (_, smajor, _, _) = client.query_extension(instance, b"SYNC");
        assert!(smajor >= 1, "SYNC extension discovered on the real device");
        let (_, sync_version) =
            client.reply(instance, &sync_initialize_request(order, smajor, 3, 1));
        assert_eq!((sync_version[8], sync_version[9]), (3, 1));
        let (_, caps) = client.reply(
            instance,
            &present_query_capabilities_request(order, pmajor, win),
        );
        assert_eq!(
            order.u32([caps[8], caps[9], caps[10], caps[11]]),
            2,
            "live window advertises the Fence capability"
        );
        let software_pix = client.base | 2;
        let gc = client.base | 3;
        client.create_pixmap(instance, 24, software_pix, ROOT_WINDOW, side, side);
        client.create_gc_fg(instance, gc, software_pix, 0x0012_3456);
        client.fill_rect(instance, software_pix, gc, 0, 0, side, side);
        let (_, export_reply, export_fds) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, software_pix),
        );
        assert_eq!(export_fds.len(), 1);
        let modifier = order.u64(export_reply[16..24].try_into().unwrap());
        let stride = order.u32(export_reply[32..36].try_into().unwrap());
        let offset = order.u32(export_reply[36..40].try_into().unwrap());
        assert_eq!(modifier, MODIFIER_LINEAR);
        let exported = unsafe { File::from_raw_fd(export_fds[0]) };
        let export_len = fd_length(exported.as_raw_fd());
        assert!(
            export_len > 0 && export_len <= bound_100,
            "exported kernel length {export_len} must stay within verified bound {bound_100}"
        );

        let dma_pix = client.base | 4;
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma_pix,
                win,
                1,
                side,
                side,
                [stride, 0, 0, 0],
                [offset, 0, 0, 0],
                24,
                32,
                modifier,
            ),
            &[exported.as_raw_fd()],
        );
        client.send(
            instance,
            &present_pixmap_request(order, pmajor, win, dma_pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
        );
        let (buffer, _) = wait_for_buffer_event(instance);
        let desc = unsafe { buffer.payload.buffer };
        assert_eq!(desc.render_device_id, rdev);
        assert_eq!(desc.device_generation, generation);
        let snapshot_len = fd_length(buffer.header.fds[desc.plane_fd_index[0] as usize]);
        assert!(
            snapshot_len > 0 && snapshot_len <= bound_100,
            "snapshot kernel length {snapshot_len} must stay within verified bound {bound_100}"
        );
        eprintln!(
            "[REAL_DEVICE_PASS] node_driver={driver} rdev=0x{rdev:x} generation={generation} bound_100={bound_100} bound_2x2={bound_small} export_len={export_len} snapshot_len={snapshot_len} report={report}"
        );
        settle_event(instance, &buffer);
        client.free_pixmap(instance, dma_pix);
        client.free_pixmap(instance, software_pix);
        teardown(instance);
        drop(exported);
    }
}

#[test]
fn real_device_preallocation_budget_rejects_oversized_before_allocating() {
    let Some((render_file, _rdev)) = open_real_render_node() else {
        return;
    };
    let _guard = HookGuard;
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let order = ByteOrder::Little;
    let tight: u64 = 8 * 8 * 4;

    // Probe actual kernel BO length for an 8x8 linear surface on this device.
    let mut probe_cfg = base_config(COOKIE);
    probe_cfg.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    probe_cfg.formats = formats.as_ptr();
    probe_cfg.format_count = formats.len() as u32;
    probe_cfg.max_bytes = 64 * 1024 * 1024;
    probe_cfg.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu_probe = gpu_config(render_file.as_raw_fd(), 1);
    let mut probe = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&probe_cfg, &gpu_probe, &mut probe), V2_OK);
    let mut pc = Client::connect(probe, order);
    let (_, pdmajor, _, _) = pc.query_extension(probe, b"DRI3");
    pc.reply(probe, &version_u32_request(order, pdmajor, 1, 2));
    let psrc = pc.base | 1;
    pc.create_pixmap(probe, 24, psrc, ROOT_WINDOW, 8, 8);
    let (_, export_reply, export_fds) = pc.reply_with_fds(
        probe,
        &dri3_buffers_from_pixmap_request(order, pdmajor, psrc),
    );
    assert_eq!(export_fds.len(), 1);
    let mut exported = unsafe { File::from_raw_fd(export_fds[0]) };
    let actual_bo_len = exported.seek(SeekFrom::End(0)).expect("seek bo len");
    let modifier = order.u64(export_reply[16..24].try_into().unwrap());
    let stride = order.u32(export_reply[32..36].try_into().unwrap());
    let offset = order.u32(export_reply[36..40].try_into().unwrap());
    assert!(
        actual_bo_len > tight,
        "real device 8x8 BO ({actual_bo_len}) exceeds tight bytes ({tight})"
    );
    pc.free_pixmap(probe, psrc);
    teardown(probe);

    // 1. Export with max_buffer_bytes strictly between tight and the padded
    // bound fails with BadAlloc and invokes zero device allocations.
    let mut tight_cfg = base_config(COOKIE);
    tight_cfg.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    tight_cfg.formats = formats.as_ptr();
    tight_cfg.format_count = formats.len() as u32;
    tight_cfg.max_bytes = 64 * 1024 * 1024;
    tight_cfg.max_buffer_bytes = tight + 128;
    let gpu_tight = gpu_config(render_file.as_raw_fd(), 2);
    let mut tight_inst = std::ptr::null_mut();
    assert_eq!(
        xsv_create_gpu_v2(&tight_cfg, &gpu_tight, &mut tight_inst),
        V2_OK
    );
    let mut tc = Client::connect(tight_inst, order);
    let (_, tdmajor, _, _) = tc.query_extension(tight_inst, b"DRI3");
    tc.reply(tight_inst, &version_u32_request(order, tdmajor, 1, 2));
    let tsrc = tc.base | 1;
    tc.create_pixmap(tight_inst, 24, tsrc, ROOT_WINDOW, 8, 8);
    let err = tc.expect_error(
        tight_inst,
        &dri3_buffers_from_pixmap_request(order, tdmajor, tsrc),
    );
    assert_eq!(err.code, 11, "oversized export fails with BadAlloc");
    assert_eq!(
        test_allocation_attempts(tight_inst),
        0,
        "pre-allocation budget check prevents calling the device allocator"
    );
    assert_eq!(test_gpu_metrics(tight_inst).0, 0);
    tc.free_pixmap(tight_inst, tsrc);
    teardown(tight_inst);

    // 2. Present with budget = S + tight + 128 (enough for imported source S
    // plus tight snapshot, but below real padded target+scratch) rejects with
    // BadAlloc before allocating, with zero writes/frames/Complete.
    let mut pres_cfg = base_config(COOKIE);
    pres_cfg.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    pres_cfg.formats = formats.as_ptr();
    pres_cfg.format_count = formats.len() as u32;
    pres_cfg.max_bytes = 64 * 1024 * 1024;
    pres_cfg.max_buffer_bytes = actual_bo_len + tight + 128;
    let gpu_pres = gpu_config(render_file.as_raw_fd(), 3);
    let mut pres_inst = std::ptr::null_mut();
    assert_eq!(
        xsv_create_gpu_v2(&pres_cfg, &gpu_pres, &mut pres_inst),
        V2_OK
    );
    let mut c = Client::connect(pres_inst, order);
    let (_, dm, _, _) = c.query_extension(pres_inst, b"DRI3");
    let (_, pm, _, _) = c.query_extension(pres_inst, b"Present");
    c.reply(pres_inst, &version_u32_request(order, dm, 1, 2));
    c.reply(pres_inst, &version_u32_request(order, pm, 1, 2));
    let win = c.base | 1;
    c.create_window(pres_inst, win, ROOT_WINDOW, 0, 0, 8, 8);
    c.map_window(pres_inst, win);
    pump(pres_inst);
    drain_and_settle(pres_inst);
    c.send(
        pres_inst,
        &present_select_input_request(order, pm, c.base | 20, win, 6),
    );
    let dma1 = c.base | 2;
    c.send_with_fds(
        pres_inst,
        &dri3_pixmap_from_buffers_request(
            order,
            dm,
            dma1,
            win,
            1,
            8,
            8,
            [stride, 0, 0, 0],
            [offset, 0, 0, 0],
            24,
            32,
            modifier,
        ),
        &[exported.as_raw_fd()],
    );
    // Alias the same DMA-BUF fd into a second pixmap -> dedup by (st_dev, st_ino).
    let dma_alias = c.base | 3;
    c.send_with_fds(
        pres_inst,
        &dri3_pixmap_from_buffers_request(
            order,
            dm,
            dma_alias,
            win,
            1,
            8,
            8,
            [stride, 0, 0, 0],
            [offset, 0, 0, 0],
            24,
            32,
            modifier,
        ),
        &[exported.as_raw_fd()],
    );
    pump(pres_inst);
    assert_eq!(
        test_gpu_metrics(pres_inst).0,
        actual_bo_len,
        "aliased DMA-BUF fd is billed only once"
    );
    c.send(
        pres_inst,
        &present_pixmap_request(order, pm, win, dma1, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let err = wait_for_packet(pres_inst, &mut c);
    assert_eq!(err[0], 0);
    assert_eq!(err[1], 11, "oversized Present fails with BadAlloc");
    assert_eq!(
        test_allocation_attempts(pres_inst),
        0,
        "Present BadAlloc never invokes the device allocator"
    );
    assert!(
        drain_events_raw(pres_inst).is_empty(),
        "rejected Present emits no BUFFER or FRAME"
    );
    assert!(
        drain_present_client_events(&mut c, order, pm).is_empty(),
        "rejected Present emits no Complete"
    );
    c.free_pixmap(pres_inst, dma_alias);
    c.free_pixmap(pres_inst, dma1);
    teardown(pres_inst);

    // 3. Exact S/F/T concurrency bound: with S = actual_bo_len, F = actual_bo_len,
    // T = actual_bo_len (each real-device Present needs target F + scratch T),
    // budget = S + 2*(F + T) = 5*F admits two held snapshots and rejects the
    // 3rd with BadAlloc without invoking the allocator.
    let mut cap_cfg = base_config(COOKIE);
    cap_cfg.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    cap_cfg.formats = formats.as_ptr();
    cap_cfg.format_count = formats.len() as u32;
    cap_cfg.max_bytes = 64 * 1024 * 1024;
    cap_cfg.max_buffer_bytes = actual_bo_len * 5;
    let gpu_cap = gpu_config(render_file.as_raw_fd(), 4);
    let mut cap_inst = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&cap_cfg, &gpu_cap, &mut cap_inst), V2_OK);
    let mut cc = Client::connect(cap_inst, order);
    let (_, cdm, _, _) = cc.query_extension(cap_inst, b"DRI3");
    let (_, cpm, _, _) = cc.query_extension(cap_inst, b"Present");
    cc.reply(cap_inst, &version_u32_request(order, cdm, 1, 2));
    cc.reply(cap_inst, &version_u32_request(order, cpm, 1, 2));
    let cwin = cc.base | 1;
    cc.create_window(cap_inst, cwin, ROOT_WINDOW, 0, 0, 8, 8);
    cc.map_window(cap_inst, cwin);
    pump(cap_inst);
    drain_and_settle(cap_inst);
    let cdma = cc.base | 2;
    cc.send_with_fds(
        cap_inst,
        &dri3_pixmap_from_buffers_request(
            order,
            cdm,
            cdma,
            cwin,
            1,
            8,
            8,
            [stride, 0, 0, 0],
            [offset, 0, 0, 0],
            24,
            32,
            modifier,
        ),
        &[exported.as_raw_fd()],
    );
    // 1st Present (needs target + scratch = 2*F, plus S = 3*F <= 4*F) succeeds.
    cc.send(
        cap_inst,
        &present_pixmap_request(order, cpm, cwin, cdma, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (cbuf1, _) = wait_for_buffer_event(cap_inst);
    // 2nd Present (reuses base snapshot -> no scratch, needs F; S + F + F = 3*F,
    // with held cbuf1 scratch still attached -> 4*F <= 4*F) succeeds.
    cc.send(
        cap_inst,
        &present_pixmap_request(order, cpm, cwin, cdma, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (cbuf2, _) = wait_for_buffer_event(cap_inst);
    let attempts_before = test_allocation_attempts(cap_inst);
    // 3rd Present exceeds 4*F -> BadAlloc before allocator is called.
    cc.send(
        cap_inst,
        &present_pixmap_request(order, cpm, cwin, cdma, 3, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let err = wait_for_packet(cap_inst, &mut cc);
    assert_eq!(err[0], 0);
    assert_eq!(err[1], 11, "third held snapshot exceeds exact S/F/T budget");
    assert_eq!(
        test_allocation_attempts(cap_inst),
        attempts_before,
        "third rejected Present makes zero extra allocation attempts"
    );
    eprintln!(
        "[REAL_DEVICE_PASS] real_device_preallocation_budget_rejects_oversized_before_allocating actual_bo_len={actual_bo_len} used={} attempts={attempts_before}",
        test_gpu_metrics(cap_inst).0,
    );
    settle_event(cap_inst, &cbuf1);
    settle_event(cap_inst, &cbuf2);
    cc.free_pixmap(cap_inst, cdma);
    teardown(cap_inst);
    drop(exported);
}

#[test]
fn real_device_cancelled_pbo_and_worker_hold_read_allocation_until_settle() {
    // Part A: Real-device PBO readback holds the read allocation across
    // window retire, token return, and stop/destroy until the PBO fence settles.
    if let Some((render_file, _rdev)) = open_real_render_node() {
        let _guard = HookGuard;
        let formats = [format_entry(
            FORMAT_XRGB8888,
            1,
            MODIFIER_LINEAR,
            SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
        )];
        let mut config = base_config(COOKIE);
        config.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
        config.formats = formats.as_ptr();
        config.format_count = formats.len() as u32;
        config.max_bytes = 64 * 1024 * 1024;
        config.max_buffer_bytes = 64 * 1024 * 1024;
        let gpu = gpu_config(render_file.as_raw_fd(), 1);
        let mut instance = std::ptr::null_mut();
        assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
        let order = ByteOrder::Little;
        let mut client = Client::connect(instance, order);
        let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
        let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
        client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
        client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
        let win = client.base | 1;
        client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
        client.map_window(instance, win);
        pump(instance);
        drain_and_settle(instance);
        let src = client.base | 3;
        let gc = client.base | 4;
        client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
        client.create_gc_fg(instance, gc, src, 0x0012_3456);
        client.fill_rect(instance, src, gc, 0, 0, 8, 8);
        let (_, export_reply, export_fds) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, src),
        );
        let modifier = order.u64(export_reply[16..24].try_into().unwrap());
        let stride = order.u32(export_reply[32..36].try_into().unwrap());
        let offset = order.u32(export_reply[36..40].try_into().unwrap());
        let dma = client.base | 5;
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma,
                win,
                1,
                8,
                8,
                [stride, 0, 0, 0],
                [offset, 0, 0, 0],
                24,
                32,
                modifier,
            ),
            &[export_fds[0]],
        );
        close_raw_fds(&export_fds);
        client.send(
            instance,
            &present_pixmap_request(order, pmajor, win, dma, 1, 0, 0, 0, 0, 0, 0, 0, 0),
        );
        let (buf, _) = wait_for_buffer_event(instance);
        let token = unsafe { buf.payload.buffer.token };
        // Drop source pixmap references so only the snapshot & readback hold memory.
        client.free_pixmap(instance, dma);
        client.free_pixmap(instance, src);
        pump(instance);

        set_test_block_pbo_readback(true);
        let mut seq = 0u64;
        assert_eq!(xsv_buffer_fallback_v2(instance, token, &mut seq), V2_AGAIN);
        pump(instance);
        assert_eq!(test_pending_readbacks(instance), 1);
        assert_eq!(test_active_readbacks(instance), 1);

        // Retire window and return token while PBO readback is still held.
        client.unmap_window(instance, win);
        client.destroy_window(instance, win);
        pump(instance);
        let retired_events = drain_events_raw(instance);
        assert!(
            !retired_events
                .iter()
                .any(|event| event.header.tag == EVENT_V2_FRAME),
            "retiring a window emits no FRAME for a cancelled readback"
        );
        for event in &retired_events {
            settle_event(instance, event);
        }
        let fd_count = buf.header.fd_count as usize;
        close_raw_fds(&buf.header.fds[..fd_count]);
        let done_code = xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1);
        assert!(
            done_code == V2_OK || done_code == V2_STALE,
            "done {done_code}"
        );
        pump(instance);
        let billed_while_held = test_gpu_metrics(instance).0;
        assert!(
            billed_while_held > 0,
            "cancelled PBO readback must keep the read allocation billed"
        );
        // Unblock while live: bill drops once to 0, repeated dispatch causes
        // no double decrement or late FRAME.
        set_test_block_pbo_readback(false);
        pump(instance);
        assert_eq!(test_gpu_metrics(instance).0, 0, "bill drops once on settle");
        for _ in 0..3 {
            pump(instance);
            assert_eq!(test_gpu_metrics(instance).0, 0);
            assert!(drain_events_raw(instance).is_empty());
        }
        // Also verify stop + destroy returns BUSY while a cancelled PBO is held,
        // then returns OK once the PBO settles.
        let win2 = client.base | 20;
        client.create_window(instance, win2, ROOT_WINDOW, 0, 0, 8, 8);
        client.map_window(instance, win2);
        pump(instance);
        drain_and_settle(instance);
        let src2 = client.base | 21;
        let gc2 = client.base | 22;
        client.create_pixmap(instance, 24, src2, ROOT_WINDOW, 8, 8);
        client.create_gc_fg(instance, gc2, src2, 0x0065_4321);
        client.fill_rect(instance, src2, gc2, 0, 0, 8, 8);
        let (_, er2, fds2) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, src2),
        );
        let mod2 = order.u64(er2[16..24].try_into().unwrap());
        let str2 = order.u32(er2[32..36].try_into().unwrap());
        let off2 = order.u32(er2[36..40].try_into().unwrap());
        let dma2 = client.base | 23;
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma2,
                win2,
                1,
                8,
                8,
                [str2, 0, 0, 0],
                [off2, 0, 0, 0],
                24,
                32,
                mod2,
            ),
            &[fds2[0]],
        );
        close_raw_fds(&fds2);
        client.send(
            instance,
            &present_pixmap_request(order, pmajor, win2, dma2, 1, 0, 0, 0, 0, 0, 0, 0, 0),
        );
        let (buf2, _) = wait_for_buffer_event(instance);
        let token2 = unsafe { buf2.payload.buffer.token };
        client.free_pixmap(instance, dma2);
        client.free_pixmap(instance, src2);
        set_test_block_pbo_readback(true);
        assert_eq!(xsv_buffer_fallback_v2(instance, token2, &mut seq), V2_AGAIN);
        pump(instance);
        let fd_count2 = buf2.header.fd_count as usize;
        close_raw_fds(&buf2.header.fds[..fd_count2]);
        let done_code2 = xsv_buffer_done_v2(instance, token2, BUFFER_PRESENTED, -1);
        assert!(done_code2 == V2_OK || done_code2 == V2_STALE);
        assert_eq!(xsv_stop(instance), 0);
        assert_eq!(
            xsv_destroy(instance),
            4,
            "cancelled PBO readback keeps destroy BUSY until its fence settles"
        );
        set_test_block_pbo_readback(false);
        eprintln!(
            "[REAL_DEVICE_PASS] real_device_cancelled_pbo_and_worker_hold_read_allocation_until_settle billed_while_held={billed_while_held} after_settle=0"
        );
        assert_eq!(xsv_destroy(instance), 0);
    }

    // Part B: Bounded CPU worker holds the read allocation across window
    // retire, token return, and stop/destroy until the worker finishes.
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        2,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix = client.base | 2;
    let fd = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd.as_raw_fd()],
    );
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buf, _) = wait_for_buffer_event(instance);
    let token = unsafe { buf.payload.buffer.token };
    client.free_pixmap(instance, pix);
    pump(instance);

    set_test_block_snapshot_readback(true);
    set_test_hold_blocked_worker(true);
    let mut seq = 0u64;
    assert_eq!(xsv_buffer_fallback_v2(instance, token, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(test_active_readbacks(instance), 1);

    client.unmap_window(instance, win);
    client.destroy_window(instance, win);
    pump(instance);
    let retired_events = drain_events_raw(instance);
    assert!(
        !retired_events
            .iter()
            .any(|event| event.header.tag == EVENT_V2_FRAME),
        "retiring a window emits no FRAME for a cancelled worker"
    );
    for event in &retired_events {
        settle_event(instance, event);
    }
    let fd_count = buf.header.fd_count as usize;
    close_raw_fds(&buf.header.fds[..fd_count]);
    let done_code = xsv_buffer_done_v2(instance, token, BUFFER_PRESENTED, -1);
    assert!(
        done_code == V2_OK || done_code == V2_STALE,
        "done {done_code}"
    );
    pump(instance);
    assert!(
        test_gpu_metrics(instance).0 > 0,
        "cancelled CPU worker must keep the read allocation billed until it exits"
    );
    set_test_hold_blocked_worker(false);
    release_test_snapshot_readbacks();
    pump_until(instance, || test_gpu_metrics(instance).0 == 0);
    for _ in 0..3 {
        pump(instance);
        assert_eq!(test_gpu_metrics(instance).0, 0);
        assert!(drain_events_raw(instance).is_empty());
    }
    assert_eq!(xsv_stop(instance), 0);
    assert_eq!(xsv_destroy(instance), 0);
}

#[test]
fn real_device_unproven_pbo_readback_holds_source_until_device_proof() {
    let Some((render_file, _rdev)) = open_real_render_node() else {
        return;
    };
    let _guard = HookGuard;
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let order = ByteOrder::Little;

    // 1. No-visible-write Present on an unmapped window: PBO glReadPixels is
    // submitted, fence export fails -> SubmittedUnproven holds source Idle,
    // bill and destroy across error, timeout and window destroy until device
    // completion proof arrives once.
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win_hidden = client.base | 1;
    client.create_window(instance, win_hidden, ROOT_WINDOW, 0, 0, 8, 8);
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win_hidden, 6),
    );
    let src = client.base | 3;
    let gc = client.base | 4;
    client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
    client.create_gc_fg(instance, gc, src, 0x0012_3456);
    client.fill_rect(instance, src, gc, 0, 0, 8, 8);
    let (_, export_reply, export_fds) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, src),
    );
    let modifier = order.u64(export_reply[16..24].try_into().unwrap());
    let stride = order.u32(export_reply[32..36].try_into().unwrap());
    let offset = order.u32(export_reply[36..40].try_into().unwrap());
    let dma = client.base | 5;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            dma,
            win_hidden,
            1,
            8,
            8,
            [stride, 0, 0, 0],
            [offset, 0, 0, 0],
            24,
            32,
            modifier,
        ),
        &[export_fds[0]],
    );
    close_raw_fds(&export_fds);
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win_hidden, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    client.free_pixmap(instance, src);
    pump(instance);

    set_test_fence_export_fail(true);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win_hidden, dma, 1, 0, 0, 0, 0, 0, idle_fence, 0, 0,
        ),
    );
    let err = wait_for_packet(instance, &mut client);
    set_test_fence_export_fail(false);
    assert_eq!(err[0], 0);
    assert_eq!(err[1], 8, "unproven PBO readback reports BadMatch");
    client.free_pixmap(instance, dma);
    pump(instance);
    assert_eq!(
        shared_fence_word(&idle_shared),
        0,
        "unproven PBO readback must not trigger source Idle fence"
    );
    assert!(
        drain_present_client_events(&mut client, order, pmajor).is_empty(),
        "unproven PBO readback emits neither Complete nor Idle"
    );
    let held_bytes = test_gpu_metrics(instance).0;
    assert!(held_bytes > 0, "unproven PBO readback keeps source billed");
    // Advancing past the 30s deadline cannot settle an unproven GPU reader.
    set_test_monotonic_clock_ns(instance, 40_000_000_000);
    pump(instance);
    assert_eq!(shared_fence_word(&idle_shared), 0);
    assert_eq!(test_gpu_metrics(instance).0, held_bytes);

    // Supplying the controllable device completion proof settles the reader
    // exactly once: Idle fires once and the source bill drops to 0.
    set_test_unproven_readback_proof(true);
    pump_until(instance, || shared_fence_word(&idle_shared) == 1);
    pump_until(instance, || test_gpu_metrics(instance).0 == 0);
    let settled_events = drain_present_client_events(&mut client, order, pmajor);
    let idle_count = settled_events
        .iter()
        .filter(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 1))
        .count();
    assert_eq!(idle_count, 1, "Idle fires exactly once on device proof");
    for _ in 0..3 {
        pump(instance);
        assert!(
            drain_present_client_events(&mut client, order, pmajor).is_empty(),
            "no duplicate Idle after settlement"
        );
    }
    set_test_unproven_readback_proof(false);
    teardown(instance);

    // 2. Partial compose + unproven PBO fallback on a mapped window: stop and
    // destroy stay BUSY until device completion proof arrives.
    let gpu2 = gpu_config(render_file.as_raw_fd(), 2);
    let mut inst2 = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu2, &mut inst2), V2_OK);
    let mut c2 = Client::connect(inst2, order);
    let (_, dm2, _, _) = c2.query_extension(inst2, b"DRI3");
    let (_, pm2, _, _) = c2.query_extension(inst2, b"Present");
    c2.reply(inst2, &version_u32_request(order, dm2, 1, 2));
    c2.reply(inst2, &version_u32_request(order, pm2, 1, 2));
    let win = c2.base | 1;
    c2.create_window(inst2, win, ROOT_WINDOW, 0, 0, 8, 8);
    c2.map_window(inst2, win);
    pump(inst2);
    drain_and_settle(inst2);
    let src2 = c2.base | 3;
    c2.create_pixmap(inst2, 24, src2, ROOT_WINDOW, 8, 8);
    let (_, er2, fds2) =
        c2.reply_with_fds(inst2, &dri3_buffers_from_pixmap_request(order, dm2, src2));
    let mod2 = order.u64(er2[16..24].try_into().unwrap());
    let str2 = order.u32(er2[32..36].try_into().unwrap());
    let off2 = order.u32(er2[36..40].try_into().unwrap());
    let dma2 = c2.base | 5;
    c2.send_with_fds(
        inst2,
        &dri3_pixmap_from_buffers_request(
            order,
            dm2,
            dma2,
            win,
            1,
            8,
            8,
            [str2, 0, 0, 0],
            [off2, 0, 0, 0],
            24,
            32,
            mod2,
        ),
        &[fds2[0]],
    );
    close_raw_fds(&fds2);
    c2.free_pixmap(inst2, src2);
    pump(inst2);
    set_test_partial_compose_fail(true);
    set_test_fence_export_fail(true);
    c2.send(
        inst2,
        &present_pixmap_request(order, pm2, win, dma2, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let err2 = wait_for_packet(inst2, &mut c2);
    set_test_partial_compose_fail(false);
    set_test_fence_export_fail(false);
    assert_eq!(err2[0], 0);
    assert_eq!(err2[1], 8, "unproven fallback readback reports BadMatch");
    c2.free_pixmap(inst2, dma2);
    pump(inst2);
    assert!(test_gpu_metrics(inst2).0 > 0);
    assert_eq!(xsv_stop(inst2), 0);
    assert_eq!(
        xsv_destroy(inst2),
        4,
        "unproven fallback reader keeps destroy BUSY"
    );
    eprintln!(
        "[REAL_DEVICE_PASS] real_device_unproven_pbo_readback_holds_source_until_device_proof held_bytes={held_bytes} idle_count={idle_count}"
    );

    // 3. PixmapSynced Present on an unmapped window (no visible write) with an
    // unproven PBO readback and a failing release syncobj signal: device proof
    // must not release the source or emit Complete until the release point
    // actually signals; then settlement happens exactly once.
    let timeline_formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE,
    )];
    let mut tl_cfg = base_config(COOKIE);
    tl_cfg.enabled_profiles =
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF | PROFILE_PRESENT_TIMELINE;
    tl_cfg.formats = timeline_formats.as_ptr();
    tl_cfg.format_count = timeline_formats.len() as u32;
    tl_cfg.max_bytes = 64 * 1024 * 1024;
    tl_cfg.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu3 = gpu_config(render_file.as_raw_fd(), 3);
    let mut inst3 = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&tl_cfg, &gpu3, &mut inst3), V2_OK);
    let mut c3 = Client::connect(inst3, order);
    let (_, dm3, _, _) = c3.query_extension(inst3, b"DRI3");
    let (_, pm3, _, _) = c3.query_extension(inst3, b"Present");
    c3.reply(inst3, &version_u32_request(order, dm3, 1, 4));
    c3.reply(inst3, &version_u32_request(order, pm3, 1, 4));
    let win3 = c3.base | 1;
    c3.create_window(inst3, win3, ROOT_WINDOW, 0, 0, 8, 8);
    c3.send(
        inst3,
        &present_select_input_request(order, pm3, c3.base | 30, win3, 2),
    );
    let src3 = c3.base | 3;
    c3.create_pixmap(inst3, 24, src3, ROOT_WINDOW, 8, 8);
    let gc3 = c3.base | 4;
    c3.create_gc_fg(inst3, gc3, src3, 0x00dd_eeff);
    c3.fill_rect(inst3, src3, gc3, 0, 0, 8, 8);
    let (_, er3, fds3) =
        c3.reply_with_fds(inst3, &dri3_buffers_from_pixmap_request(order, dm3, src3));
    let mod3 = order.u64(er3[16..24].try_into().unwrap());
    let str3 = order.u32(er3[32..36].try_into().unwrap());
    let off3 = order.u32(er3[36..40].try_into().unwrap());
    let dma3 = c3.base | 5;
    c3.send_with_fds(
        inst3,
        &dri3_pixmap_from_buffers_request(
            order,
            dm3,
            dma3,
            win3,
            1,
            8,
            8,
            [str3, 0, 0, 0],
            [off3, 0, 0, 0],
            24,
            32,
            mod3,
        ),
        &[fds3[0]],
    );
    close_raw_fds(&fds3);
    let rel_r = create_real_syncobj_fd(render_file.as_raw_fd());
    let rel_obj = c3.base | 61;
    c3.send_with_fds(
        inst3,
        &dri3_import_syncobj_request(order, dm3, rel_obj, win3),
        &[rel_r.as_raw_fd()],
    );
    c3.free_pixmap(inst3, src3);
    pump(inst3);

    let signals3_before = test_syncobj_signal_calls();
    set_test_fence_export_fail(true);
    set_test_syncobj_errors(false, true);
    c3.send(
        inst3,
        &present_pixmap_synced_request(order, pm3, win3, dma3, 1, 0, rel_obj, 0, 7, 0, 0),
    );
    let err3 = wait_for_packet(inst3, &mut c3);
    set_test_fence_export_fail(false);
    assert_eq!(err3[0], 0);
    assert_eq!(err3[1], 8, "unproven PixmapSynced readback is BadMatch");
    c3.free_pixmap(inst3, dma3);
    pump(inst3);
    let held_bytes3 = test_gpu_metrics(inst3).0;
    assert!(held_bytes3 > 0, "unproven PixmapSynced source stays billed");

    // Device proof alone must not release the source while the release signal
    // fails; the errored Present emits no Complete.
    set_test_unproven_readback_proof(true);
    pump(inst3);
    assert_eq!(test_syncobj_point(inst3, rel_obj), Some(0));
    assert!(
        !drain_present_client_events(&mut c3, order, pm3)
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(c) if c.serial == 1)),
        "failed release signal holds Complete after device proof"
    );
    assert_eq!(
        test_gpu_metrics(inst3).0,
        held_bytes3,
        "source stays billed while the release signal is unproven"
    );
    assert_eq!(
        test_syncobj_signal_calls(),
        signals3_before,
        "a failing release signal is not counted as a delivered point"
    );
    // A later healthy signal settles the release point and source exactly once,
    // while the failed readback keeps its BadMatch without a Complete receipt.
    set_test_syncobj_errors(false, false);
    pump_until(inst3, || test_syncobj_point(inst3, rel_obj) == Some(7));
    pump_until(inst3, || test_gpu_metrics(inst3).0 == 0);
    assert_eq!(
        test_syncobj_signal_calls(),
        signals3_before + 1,
        "a healthy release path signals the timeline point exactly once"
    );
    let settled3 = drain_present_client_events(&mut c3, order, pm3);
    assert_eq!(
        settled3
            .iter()
            .filter(|event| matches!(event, PresentEvent::Complete(c) if c.serial == 1))
            .count(),
        0,
        "failed readback emits no Complete even after the release point signals"
    );
    for _ in 0..3 {
        pump(inst3);
        assert_eq!(test_gpu_metrics(inst3).0, 0);
        assert!(drain_present_client_events(&mut c3, order, pm3).is_empty());
    }
    assert_eq!(
        test_syncobj_signal_calls(),
        signals3_before + 1,
        "later dispatch does not signal the same release point again"
    );
    set_test_unproven_readback_proof(false);
    teardown(inst3);
}

#[test]
fn real_device_frame_base_failure_and_timeout_preserve_authoritative_content() {
    let Some((render_file, _rdev)) = open_real_render_node() else {
        return;
    };
    let _guard = HookGuard;
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    let import_exported = |client: &mut Client, src: u32, gc: u32, dma: u32, color: u32| {
        client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
        client.create_gc_fg(instance, gc, src, color);
        client.fill_rect(instance, src, gc, 0, 0, 8, 8);
        let (_, export_reply, export_fds) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, src),
        );
        let modifier = order.u64(export_reply[16..24].try_into().unwrap());
        let stride = order.u32(export_reply[32..36].try_into().unwrap());
        let offset = order.u32(export_reply[36..40].try_into().unwrap());
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma,
                win,
                1,
                8,
                8,
                [stride, 0, 0, 0],
                [offset, 0, 0, 0],
                24,
                32,
                modifier,
            ),
            &[export_fds[0]],
        );
        close_raw_fds(&export_fds);
    };
    let hg_src1 = client.base | 10;
    let hg_gc1 = client.base | 11;
    let hg_dma1 = client.base | 12;
    import_exported(&mut client, hg_src1, hg_gc1, hg_dma1, 0x0000_ff00);
    let hg_src2 = client.base | 13;
    let hg_gc2 = client.base | 14;
    let hg_dma2 = client.base | 15;
    import_exported(&mut client, hg_src2, hg_gc2, hg_dma2, 0x00ff_0000);
    let reg_a = client.base | 20;
    let reg_c = client.base | 21;
    client.create_region(instance, xfixes_major, reg_a, &[(0, 0, 2, 2)]);
    client.create_region(instance, xfixes_major, reg_c, &[(2, 0, 2, 2)]);
    let gc_b = client.base | 30;
    client.create_gc_fg(instance, gc_b, win, 0x0000_00ff);

    // 1. Real GPU local update A (green at 0,0,2,2).
    client.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            win,
            client.base | 12,
            1,
            0,
            reg_a,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (buf_a, _) = wait_for_buffer_event(instance);
    settle_event(instance, &buf_a);

    // 2. Disjoint software update B (blue at 4,0,2,2) whose base PBO readback
    // times out at 30s: must emit zero bad FRAME from stale CPU backing and
    // preserve both authoritative A and pending B damage.
    set_test_block_pbo_readback(true);
    client.fill_rect(instance, win, gc_b, 4, 0, 2, 2);
    pump(instance);
    assert_eq!(test_pending_readbacks(instance), 1);
    set_test_monotonic_clock_ns(instance, 32_000_000_000);
    pump(instance);
    assert!(
        drain_events_raw(instance).is_empty(),
        "timed-out base readback must not emit a stale-CPU FRAME"
    );
    set_test_block_pbo_readback(false);
    pump(instance);
    assert!(
        drain_events_raw(instance).is_empty(),
        "no late bad FRAME after base readback timeout"
    );

    // 3. Recovery via next GPU update C (red at 2,0,2,2): BUFFER C composes
    // on top of preserved A and pending software damage B, and a subsequent
    // software draw D (cyan at 6,6,1,1) proves A, B, C, D and untouched pixels
    // all survived in one full surface.
    client.send(
        instance,
        &present_pixmap_request(
            order,
            pmajor,
            win,
            client.base | 15,
            2,
            0,
            reg_c,
            0,
            0,
            0,
            0,
            0,
            0,
        ),
    );
    let (buf_c, _) = wait_for_buffer_event(instance);
    settle_event(instance, &buf_c);
    let gc_d = client.base | 31;
    client.create_gc_fg(instance, gc_d, win, 0x0000_ffff);
    client.fill_rect(instance, win, gc_d, 6, 6, 1, 1);
    let (frame_d, pixels_d, _) = wait_for_frame_event(instance);
    assert_eq!(pixel(&pixels_d, 0, 0), 0x0000_ff00, "GPU A preserved");
    assert_eq!(
        pixel(&pixels_d, 4, 0),
        0x0000_00ff,
        "pending software B preserved across timeout"
    );
    assert_eq!(
        pixel(&pixels_d, 2, 0),
        0x00ff_0000,
        "recovery GPU C applied"
    );
    assert_eq!(
        pixel(&pixels_d, 6, 6),
        0x0000_ffff,
        "subsequent software D applied"
    );
    assert_eq!(pixel(&pixels_d, 7, 7), 0, "untouched region stays zero");
    settle_event(instance, &frame_d);
    eprintln!(
        "[REAL_DEVICE_PASS] real_device_frame_base_failure_and_timeout_preserve_authoritative_content A={:#08x} B={:#08x} C={:#08x} D={:#08x}",
        pixel(&pixels_d, 0, 0),
        pixel(&pixels_d, 4, 0),
        pixel(&pixels_d, 2, 0),
        pixel(&pixels_d, 6, 6),
    );
    for pix in [
        client.base | 10,
        client.base | 12,
        client.base | 13,
        client.base | 15,
    ] {
        client.free_pixmap(instance, pix);
    }
    teardown(instance);

    // 4. Base readback failure (without mock shadow) preserves authoritative A
    // and pending B damage with zero bad FRAME, and recovers on GPU update C.
    let (mock_file, _mrdev, _mguard) = open_mock_render_node();
    set_test_no_compose_shadow(true);
    let mock_inst = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        mock_file.as_raw_fd(),
        2,
        16 * 1024 * 1024,
        64,
    );
    let mut mc = Client::connect(mock_inst, order);
    let (_, mdm, _, _) = mc.query_extension(mock_inst, b"DRI3");
    let (_, mpm, _, _) = mc.query_extension(mock_inst, b"Present");
    let (_, mxf, _, _) = mc.query_extension(mock_inst, b"XFIXES");
    mc.reply(mock_inst, &version_u32_request(order, mdm, 1, 2));
    mc.reply(mock_inst, &version_u32_request(order, mpm, 1, 2));
    mc.reply(mock_inst, &version_u32_request(order, mxf, 2, 0));
    let mwin = mc.base | 1;
    mc.create_window(mock_inst, mwin, ROOT_WINDOW, 0, 0, 8, 8);
    mc.map_window(mock_inst, mwin);
    pump(mock_inst);
    drain_and_settle(mock_inst);
    let mpix_a = mc.base | 2;
    let mpix_c = mc.base | 3;
    let mfd_a = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    let mfd_c = memfd_with_pixels(&vec![0x00ff_0000u32; 64]);
    for (pix, fd) in [(mpix_a, mfd_a.as_raw_fd()), (mpix_c, mfd_c.as_raw_fd())] {
        mc.send_with_fds(
            mock_inst,
            &dri3_pixmap_from_buffers_request(
                order,
                mdm,
                pix,
                mwin,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd],
        );
    }
    let mreg_a = mc.base | 20;
    let mreg_c = mc.base | 21;
    mc.create_region(mock_inst, mxf, mreg_a, &[(0, 0, 2, 2)]);
    mc.create_region(mock_inst, mxf, mreg_c, &[(2, 0, 2, 2)]);
    let mgc_b = mc.base | 30;
    mc.create_gc_fg(mock_inst, mgc_b, mwin, 0x0000_00ff);

    mc.send(
        mock_inst,
        &present_pixmap_request(order, mpm, mwin, mpix_a, 1, 0, mreg_a, 0, 0, 0, 0, 0, 0),
    );
    let (mbuf_a, _) = wait_for_buffer_event(mock_inst);
    settle_event(mock_inst, &mbuf_a);

    set_test_readback_sync_fail(true);
    mc.fill_rect(mock_inst, mwin, mgc_b, 4, 0, 2, 2);
    pump_until(mock_inst, || test_pending_readbacks(mock_inst) == 0);
    set_test_readback_sync_fail(false);
    assert!(
        drain_events_raw(mock_inst).is_empty(),
        "failed base readback must not emit a stale-CPU FRAME"
    );

    mc.send(
        mock_inst,
        &present_pixmap_request(order, mpm, mwin, mpix_c, 2, 0, mreg_c, 0, 0, 0, 0, 0, 0),
    );
    let (mbuf_c, _) = wait_for_buffer_event(mock_inst);
    let mbytes = read_fd_bytes(mbuf_c.header.fds[0], 8 * 8 * 4);
    assert_eq!(pixel(&mbytes, 0, 0), 0x0000_ff00, "BUFFER C keeps GPU A");
    assert_eq!(
        pixel(&mbytes, 4, 0),
        0x0000_00ff,
        "BUFFER C keeps software B after base failure"
    );
    assert_eq!(pixel(&mbytes, 2, 0), 0x00ff_0000, "BUFFER C applies GPU C");
    assert_eq!(pixel(&mbytes, 7, 7), 0);
    settle_event(mock_inst, &mbuf_c);
    teardown(mock_inst);
}

#[test]
fn bounded_readback_limit_queues_cancels_and_releases_slots() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let mut other = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win1 = client.base | 1;
    let win2 = client.base | 2;
    client.create_window(instance, win1, ROOT_WINDOW, 0, 0, 8, 8);
    client.create_window(instance, win2, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win1);
    client.map_window(instance, win2);
    pump(instance);
    drain_and_settle(instance);
    let pix1 = client.base | 10;
    let pix2 = client.base | 11;
    let fd1 = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    let fd2 = memfd_with_pixels(&vec![0x0022_3344u32; 64]);
    for (pix, win, fd) in [(pix1, win1, fd1.as_raw_fd()), (pix2, win2, fd2.as_raw_fd())] {
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                pix,
                win,
                1,
                8,
                8,
                [32, 0, 0, 0],
                [0; 4],
                24,
                32,
                MODIFIER_LINEAR,
            ),
            &[fd],
        );
    }
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win1, pix1, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buf1, _) = wait_for_buffer_event(instance);
    let token1 = unsafe { buf1.payload.buffer.token };
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win2, pix2, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buf2, _) = wait_for_buffer_event(instance);
    let token2 = unsafe { buf2.payload.buffer.token };

    // One worker slot: the second fallback queues instead of spawning a
    // second reader, and the owner thread keeps serving other connections
    // while both are held (C-X03-FALLBACK, R1 item 1).
    set_test_readback_limit(Some(1));
    set_test_block_snapshot_readback(true);
    let mut seq = 0u64;
    assert_eq!(xsv_buffer_fallback_v2(instance, token1, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(test_active_readbacks(instance), 1, "first worker is active");
    assert_eq!(test_pending_readbacks(instance), 1);
    assert_eq!(xsv_buffer_fallback_v2(instance, token2, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(
        test_active_readbacks(instance),
        1,
        "the readback worker bound is enforced"
    );
    assert_eq!(
        test_pending_readbacks(instance),
        2,
        "the second readback waits in the bounded queue"
    );
    for _ in 0..4 {
        pump(instance);
        assert_eq!(
            other.get_geometry(instance, ROOT_WINDOW),
            (320, 240),
            "dispatch serves other work while readbacks are queued"
        );
    }
    assert!(
        drain_events_raw(instance).is_empty(),
        "queued readbacks emit no FRAME before they run"
    );

    // Returning token 1 cancels its worker and hands the slot to token 2.
    let count = buf1.header.fd_count as usize;
    close_raw_fds(&buf1.header.fds[..count]);
    assert_eq!(
        xsv_buffer_done_v2(instance, token1, BUFFER_PRESENTED, -1),
        V2_OK
    );
    pump_until(instance, || {
        test_pending_readbacks(instance) == 1 && test_active_readbacks(instance) == 1
    });
    assert_eq!(
        test_pending_readbacks(instance),
        1,
        "only the queued second readback remains"
    );
    assert_eq!(
        test_active_readbacks(instance),
        1,
        "the freed slot starts the queued worker"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "the cancelled worker emits no late FRAME"
    );

    release_test_snapshot_readbacks();
    pump_until(instance, || test_pending_readbacks(instance) == 0);
    assert_eq!(test_active_readbacks(instance), 0);
    assert_eq!(xsv_buffer_fallback_v2(instance, token2, &mut seq), V2_OK);
    let (frame, pixels, _) = wait_for_frame_event(instance);
    assert_eq!(frame.header.frame_sequence, seq);
    assert_eq!(
        u32::from_le_bytes([pixels[0], pixels[1], pixels[2], pixels[3]]) & 0x00ff_ffff,
        0x0022_3344
    );
    settle_event(instance, &frame);
    settle_event(instance, &buf2);
    teardown(instance);
}

#[test]
fn real_device_buffer_fallback_polls_pbo_without_blocking_and_times_out() {
    let Some((render_file, _rdev)) = open_real_render_node() else {
        return;
    };
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(
        xsv_create_gpu_v2(&config, &gpu, &mut instance),
        V2_OK,
        "real render node creation"
    );
    set_test_monotonic_clock_ns(instance, 1_000_000_000);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let mut other = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let src_pix = client.base | 3;
    let gc = client.base | 4;
    client.create_pixmap(instance, 24, src_pix, ROOT_WINDOW, 8, 8);
    client.create_gc_fg(instance, gc, src_pix, 0x0012_3456);
    client.fill_rect(instance, src_pix, gc, 0, 0, 8, 8);
    let (_, export_reply, export_fds) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, src_pix),
    );
    assert_eq!(export_fds.len(), 1);
    let modifier = order.u64(export_reply[16..24].try_into().unwrap());
    let stride = order.u32(export_reply[32..36].try_into().unwrap());
    let offset = order.u32(export_reply[36..40].try_into().unwrap());
    let dma_pix = client.base | 5;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            dma_pix,
            win,
            1,
            8,
            8,
            [stride, 0, 0, 0],
            [offset, 0, 0, 0],
            24,
            32,
            modifier,
        ),
        &[export_fds[0]],
    );
    close_raw_fds(&export_fds);

    // 1. The real PBO readback is submitted and polled through its native
    // fence: while held pending, ABI retry stays non-blocking and other
    // connections keep round-tripping (C-X03-FALLBACK, R1 item 1).
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    let token = unsafe { buffer.payload.buffer.token };
    set_test_block_pbo_readback(true);
    let mut seq = 0u64;
    assert_eq!(xsv_buffer_fallback_v2(instance, token, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(
        test_pending_readbacks(instance),
        1,
        "real PBO readback is pending"
    );
    assert_eq!(
        test_active_readbacks(instance),
        1,
        "the unified in-flight slot is held by the pending PBO readback"
    );
    for _ in 0..4 {
        pump(instance);
        assert_eq!(
            other.get_geometry(instance, ROOT_WINDOW),
            (320, 240),
            "dispatch serves other connections while the PBO is pending"
        );
    }
    assert_eq!(
        test_gpu_metrics(instance).4,
        0,
        "no readback completes while its fence is held"
    );
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token, &mut seq),
        V2_AGAIN,
        "the ABI retry only reads the cached job state"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "a pending PBO readback emits no FRAME"
    );
    set_test_block_pbo_readback(false);
    pump_until(instance, || test_pending_readbacks(instance) == 0);
    assert_eq!(xsv_buffer_fallback_v2(instance, token, &mut seq), V2_OK);
    let (frame, pixels, _) = wait_for_frame_event(instance);
    assert_eq!(frame.header.frame_sequence, seq);
    assert_eq!(
        u32::from_le_bytes([pixels[0], pixels[1], pixels[2], pixels[3]]) & 0x00ff_ffff,
        0x0012_3456,
        "PBO completion returns the real source pixels"
    );
    assert_eq!(test_gpu_metrics(instance).4, 1);
    settle_event(instance, &frame);
    settle_event(instance, &buffer);

    // 2. The 30-second deadline retires a pending PBO readback with INVALID
    // and no late FRAME (C-X03-FALLBACK, R1 item 1).
    set_test_monotonic_clock_ns(instance, 40_000_000_000);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer2, _) = wait_for_buffer_event(instance);
    let token2 = unsafe { buffer2.payload.buffer.token };
    set_test_block_pbo_readback(true);
    assert_eq!(xsv_buffer_fallback_v2(instance, token2, &mut seq), V2_AGAIN);
    pump(instance);
    assert_eq!(test_pending_readbacks(instance), 1);
    set_test_monotonic_clock_ns(instance, 71_000_000_000);
    pump(instance);
    assert_eq!(
        xsv_buffer_fallback_v2(instance, token2, &mut seq),
        V2_INVALID,
        "the 30-second terminal retires the PBO readback"
    );
    assert_eq!(test_pending_readbacks(instance), 0);
    set_test_block_pbo_readback(false);
    pump(instance);
    assert!(
        drain_events_raw(instance).is_empty(),
        "a timed-out PBO readback emits no late FRAME"
    );
    settle_event(instance, &buffer2);
    client.free_pixmap(instance, dma_pix);
    client.free_pixmap(instance, src_pix);
    teardown(instance);
}

#[test]
fn partial_compose_failure_with_controllable_fence_holds_source_until_signal() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        4 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let source_bytes: u64 = 8 * 8 * 4;
    let snapshot_bytes: u64 = 8 * 8 * 4;
    let pix = client.base | 2;
    let pixels = memfd_with_pixels(&vec![0x0011_2233u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[pixels.as_raw_fd()],
    );
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );

    // A partial submit with a real, controllable completion fence: the CPU
    // fallback delivers pixels and Complete, but the source reader and its
    // storage stay held until the fence actually signals (R1 items 3 and 4).
    set_test_partial_compose_fail(true);
    set_test_block_snapshot_acquire(true);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, idle_fence, 0, 0),
    );
    let (frame, frame_pixels, _) = wait_for_frame_event(instance);
    assert_eq!(
        u32::from_le_bytes([
            frame_pixels[0],
            frame_pixels[1],
            frame_pixels[2],
            frame_pixels[3]
        ]) & 0x00ff_ffff,
        0x0011_2233,
        "the CPU fallback delivers the source pixels"
    );
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "the partially submitted snapshot stays billed with its source"
    );
    assert_eq!(
        shared_fence_word(&idle_shared),
        0,
        "the idle fence does not trigger before the write fence signals"
    );
    assert!(
        drain_events_raw(instance).is_empty(),
        "an unproven snapshot is never published as BUFFER"
    );
    let mut saw_complete = false;
    for _ in 0..4 {
        if let Some(packet) = client.try_read_packet(30) {
            if packet[0] == 35 {
                if let PresentEvent::Complete(complete) =
                    decode_present_event(order, pmajor, &packet).expect("present event")
                {
                    if complete.serial == 1 {
                        saw_complete = true;
                    }
                }
            }
        }
    }
    assert!(
        saw_complete,
        "the CPU fallback result is separate from the unproven GPU reader"
    );
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PresentEvent::Idle(_))),
        "IdleNotify waits for the unproven write fence"
    );
    settle_event(instance, &frame);
    client.free_pixmap(instance, pix);
    pump(instance);
    assert_eq!(
        test_gpu_metrics(instance).0,
        source_bytes + snapshot_bytes,
        "freeing the source cannot settle a partially submitted reader"
    );

    release_test_snapshot_acquires();
    pump_until(instance, || test_gpu_metrics(instance).0 == 0);
    assert_eq!(
        shared_fence_word(&idle_shared),
        1,
        "the idle fence triggers once the write fence signals"
    );
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 1)),
        "IdleNotify follows the settled write fence"
    );
    teardown(instance);
}

#[test]
fn real_device_export_bills_target_and_scratch_and_retains_unproven_fence() {
    let Some((render_file, _rdev)) = open_real_render_node() else {
        return;
    };
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let src1 = client.base | 3;
    let gc1 = client.base | 4;
    client.create_pixmap(instance, 24, src1, ROOT_WINDOW, 8, 8);
    client.create_gc_fg(instance, gc1, src1, 0x0011_2233);
    client.fill_rect(instance, src1, gc1, 0, 0, 8, 8);
    let (_, _reply, export_fds) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, src1),
    );
    assert_eq!(export_fds.len(), 1);
    let mut exported = unsafe { File::from_raw_fd(export_fds[0]) };
    let metadata = exported.metadata().expect("stat exported buffer");
    let kernel_len = exported
        .seek(SeekFrom::End(0))
        .expect("seek exported buffer length");
    let used = test_gpu_metrics(instance).0;
    let live = test_allocations(instance);
    let scratch = test_scratch_usage(instance);
    assert_eq!(
        live.iter().map(|(_, len)| *len).sum::<u64>(),
        used,
        "billed bytes equal the live allocation lengths"
    );
    assert!(
        live.iter()
            .any(|(key, len)| { *key == (metadata.dev(), metadata.ino()) && *len == kernel_len }),
        "the exported BO itself is the billed target allocation"
    );
    assert_eq!(
        scratch.len(),
        1,
        "one scratch object participates in export"
    );
    let (scratch_key, scratch_len) = scratch[0];
    assert!(
        live.iter()
            .any(|(key, len)| *key == scratch_key && *len == scratch_len),
        "the export scratch is a live billed allocation"
    );
    assert!(
        live.len() >= 2,
        "target and scratch are both billed: {live:?}"
    );
    assert_eq!(test_gpu_metrics(instance).1, 0);

    // An unproven export fence keeps the target and scratch billed and makes
    // destroy report BUSY until the write is actually settled (R1 items 2/3).
    let src2 = client.base | 5;
    let gc2 = client.base | 6;
    client.create_pixmap(instance, 24, src2, ROOT_WINDOW, 8, 8);
    client.create_gc_fg(instance, gc2, src2, 0x0022_3344);
    client.fill_rect(instance, src2, gc2, 0, 0, 8, 8);
    let live_before = test_allocations(instance);
    let scratch_before = test_scratch_usage(instance);
    set_test_fence_export_fail(true);
    let error = client.expect_error(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, src2),
    );
    set_test_fence_export_fail(false);
    assert_eq!(error.code, 8, "unproven export reports BadMatch");
    let live_after = test_allocations(instance);
    let used_after = test_gpu_metrics(instance).0;
    assert!(used_after > used, "the unproven export stays billed");
    assert_eq!(test_gpu_metrics(instance).1, 0);
    assert_eq!(
        live_after.len(),
        live_before.len() + 2,
        "the unproven target and scratch remain live"
    );
    assert_eq!(
        live_after.iter().map(|(_, len)| *len).sum::<u64>(),
        used_after,
        "the retained bill matches the live allocations"
    );
    let scratch_after = test_scratch_usage(instance);
    assert_eq!(scratch_after.len(), scratch_before.len() + 1);
    let (last_key, last_len) = *scratch_after.last().expect("scratch recorded");
    assert!(
        live_after
            .iter()
            .any(|(key, len)| *key == last_key && *len == last_len),
        "the unproven export's scratch is still live"
    );
    assert_eq!(xsv_stop(instance), 0);
    assert_eq!(
        xsv_destroy(instance),
        4,
        "unproven export storage keeps destroy busy"
    );
    drop(exported);
}

#[test]
fn real_device_mixed_gpu_and_software_updates_preserve_content() {
    let Some((render_file, _rdev)) = open_real_render_node() else {
        return;
    };
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    let (_, xfixes_major, _, _) = client.query_extension(instance, b"XFIXES");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, xfixes_major, 2, 0));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);

    let pixel = |bytes: &[u8], x: usize, y: usize| {
        let index = (y * 8 + x) * 4;
        u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) & 0x00ff_ffff
    };
    let import_exported = |client: &mut Client, src: u32, gc: u32, dma: u32, color: u32| {
        client.create_pixmap(instance, 24, src, ROOT_WINDOW, 8, 8);
        client.create_gc_fg(instance, gc, src, color);
        client.fill_rect(instance, src, gc, 0, 0, 8, 8);
        let (_, export_reply, export_fds) = client.reply_with_fds(
            instance,
            &dri3_buffers_from_pixmap_request(order, dmajor, src),
        );
        assert_eq!(export_fds.len(), 1);
        let modifier = order.u64(export_reply[16..24].try_into().unwrap());
        let stride = order.u32(export_reply[32..36].try_into().unwrap());
        let offset = order.u32(export_reply[36..40].try_into().unwrap());
        client.send_with_fds(
            instance,
            &dri3_pixmap_from_buffers_request(
                order,
                dmajor,
                dma,
                win,
                1,
                8,
                8,
                [stride, 0, 0, 0],
                [offset, 0, 0, 0],
                24,
                32,
                modifier,
            ),
            &[export_fds[0]],
        );
        close_raw_fds(&export_fds);
    };
    let src_green = client.base | 10;
    let gc_green = client.base | 11;
    let dma_green = client.base | 12;
    import_exported(&mut client, src_green, gc_green, dma_green, 0x0000_ff00);
    let src_red = client.base | 13;
    let gc_red = client.base | 14;
    let dma_red = client.base | 15;
    import_exported(&mut client, src_red, gc_red, dma_red, 0x00ff_0000);
    let reg_left = client.base | 20;
    let reg_mid = client.base | 21;
    client.create_region(instance, xfixes_major, reg_left, &[(0, 0, 2, 2)]);
    client.create_region(instance, xfixes_major, reg_mid, &[(2, 0, 2, 2)]);
    let gc_blue = client.base | 30;
    client.create_gc_fg(instance, gc_blue, win, 0x0000_00ff);

    // 1. Real GPU local update (0,0,2,2) -> BUFFER (green).
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, dma_green, 1, 0, reg_left, 0, 0, 0, 0, 0, 0,
        ),
    );
    let (buf1, _) = wait_for_buffer_event(instance);
    let buf1_desc = unsafe { buf1.payload.buffer };
    assert_eq!(buf1_desc.present_serial, 1);
    assert_eq!((buf1_desc.width, buf1_desc.height), (8, 8));
    settle_event(instance, &buf1);

    // 2. Disjoint software draw (4,0,2,2) -> FRAME must build on the real GPU
    // snapshot via PBO readback, not on stale CPU backing (R1 item 5).
    client.fill_rect(instance, win, gc_blue, 4, 0, 2, 2);
    let (frame, frame_pixels, _) = wait_for_frame_event(instance);
    assert_eq!(
        pixel(&frame_pixels, 0, 0),
        0x0000_ff00,
        "software FRAME preserves the real GPU update"
    );
    assert_eq!(
        pixel(&frame_pixels, 4, 0),
        0x0000_00ff,
        "software FRAME applies the disjoint software update"
    );
    assert_eq!(pixel(&frame_pixels, 7, 7), 0);
    settle_event(instance, &frame);

    // 3. Disjoint real GPU local update (2,0,2,2) -> BUFFER must keep the
    // earlier GPU green, the software blue and the new GPU red (R1 item 5).
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_red, 2, 0, reg_mid, 0, 0, 0, 0, 0, 0),
    );
    let (buf2, _) = wait_for_buffer_event(instance);
    let buf2_desc = unsafe { buf2.payload.buffer };
    assert_eq!(buf2_desc.present_serial, 2);
    settle_event(instance, &buf2);
    // Read the final GPU snapshot back through the PBO-backed software FRAME
    // path: an extra software update exercises the real snapshot readback and
    // proves all prior GPU and software updates survived in one full surface.
    let gc_cyan = client.base | 31;
    client.create_gc_fg(instance, gc_cyan, win, 0x0000_ffff);
    client.fill_rect(instance, win, gc_cyan, 6, 6, 1, 1);
    let (merged, merged_pixels, _) = wait_for_frame_event(instance);
    assert_eq!(
        pixel(&merged_pixels, 0, 0),
        0x0000_ff00,
        "the final FRAME preserves the earlier GPU update"
    );
    assert_eq!(
        pixel(&merged_pixels, 4, 0),
        0x0000_00ff,
        "the final FRAME preserves the intervening software update"
    );
    assert_eq!(
        pixel(&merged_pixels, 2, 0),
        0x00ff_0000,
        "the final FRAME preserves the later GPU update"
    );
    assert_eq!(
        pixel(&merged_pixels, 6, 6),
        0x0000_ffff,
        "the final FRAME applies the last software update"
    );
    assert_eq!(pixel(&merged_pixels, 7, 7), 0);
    settle_event(instance, &merged);
    let ops = test_gpu_ops(instance);
    assert!(
        ops.contains(&GpuOp::Compose),
        "the mixed update ran on the real GPU compose path: {ops:?}"
    );
    assert!(
        !ops.contains(&GpuOp::CpuReadback),
        "real mixed updates use GPU compose and PBO readback, not CPU fallback: {ops:?}"
    );
    for pix in [src_green, dma_green, src_red, dma_red] {
        client.free_pixmap(instance, pix);
    }
    teardown(instance);
}

#[test]
fn frame_base_readback_is_discarded_across_resize_generation() {
    let (render_file, _rdev, _guard) = open_mock_render_node();
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let instance = create_gpu_instance(
        PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF,
        &formats,
        render_file.as_raw_fd(),
        1,
        16 * 1024 * 1024,
        64,
    );
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let pix = client.base | 2;
    let fd = memfd_with_pixels(&vec![0x0000_ff00u32; 64]);
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            pix,
            win,
            1,
            8,
            8,
            [32, 0, 0, 0],
            [0; 4],
            24,
            32,
            MODIFIER_LINEAR,
        ),
        &[fd.as_raw_fd()],
    );
    let gc_blue = client.base | 3;
    client.create_gc_fg(instance, gc_blue, win, 0x0000_00ff);

    // A GPU snapshot is the authoritative base for the next software FRAME.
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, pix, 1, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    settle_event(instance, &buffer);

    // Hold the base readback, then resize the Surface: the old-generation
    // readback must be cancelled and never overwrite the new-size FRAME
    // (R1 item 5).
    set_test_block_snapshot_readback(true);
    client.fill_rect(instance, win, gc_blue, 4, 0, 2, 2);
    pump(instance);
    assert_eq!(
        test_pending_readbacks(instance),
        1,
        "the software FRAME started a bounded base readback"
    );
    assert_eq!(test_active_readbacks(instance), 1);
    assert!(
        drain_events_raw(instance).is_empty(),
        "a held base readback emits no FRAME"
    );
    client.configure_window(instance, win, 4, 4);
    pump_until(instance, || {
        test_pending_readbacks(instance) == 0 && test_active_readbacks(instance) == 0
    });
    let (frame, pixels, _) = wait_for_frame_event(instance);
    let frame_desc = unsafe { frame.payload.frame };
    assert_eq!(
        frame_desc.width, 4,
        "the new generation FRAME uses the resized width"
    );
    assert_eq!(frame_desc.height, 4);
    assert_eq!(pixels.len(), 4 * 4 * 4);
    assert!(
        pixels.iter().all(|byte| *byte == 0),
        "the resized FRAME is rebuilt from the new generation, not old GPU content"
    );
    settle_event(instance, &frame);
    release_test_snapshot_readbacks();
    pump(instance);
    assert!(
        drain_events_raw(instance).is_empty(),
        "a late old-generation readback produces no FRAME"
    );
    teardown(instance);
}

#[test]
fn real_device_partial_compose_failure_falls_back_and_recovers() {
    let Some((render_file, _rdev)) = open_real_render_node() else {
        return;
    };
    let formats = [format_entry(
        FORMAT_XRGB8888,
        1,
        MODIFIER_LINEAR,
        SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE,
    )];
    let mut config = base_config(COOKIE);
    config.enabled_profiles = PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF;
    config.formats = formats.as_ptr();
    config.format_count = formats.len() as u32;
    config.max_bytes = 64 * 1024 * 1024;
    config.max_buffer_bytes = 64 * 1024 * 1024;
    let gpu = gpu_config(render_file.as_raw_fd(), 1);
    let mut instance = std::ptr::null_mut();
    assert_eq!(xsv_create_gpu_v2(&config, &gpu, &mut instance), V2_OK);
    let order = ByteOrder::Little;
    let mut client = Client::connect(instance, order);
    let (_, dmajor, _, _) = client.query_extension(instance, b"DRI3");
    let (_, pmajor, _, _) = client.query_extension(instance, b"Present");
    client.reply(instance, &version_u32_request(order, dmajor, 1, 2));
    client.reply(instance, &version_u32_request(order, pmajor, 1, 2));
    let win = client.base | 1;
    client.create_window(instance, win, ROOT_WINDOW, 0, 0, 8, 8);
    client.map_window(instance, win);
    pump(instance);
    drain_and_settle(instance);
    let src_pix = client.base | 3;
    let gc = client.base | 4;
    client.create_pixmap(instance, 24, src_pix, ROOT_WINDOW, 8, 8);
    client.create_gc_fg(instance, gc, src_pix, 0x0012_3456);
    client.fill_rect(instance, src_pix, gc, 0, 0, 8, 8);
    let (_, export_reply, export_fds) = client.reply_with_fds(
        instance,
        &dri3_buffers_from_pixmap_request(order, dmajor, src_pix),
    );
    let modifier = order.u64(export_reply[16..24].try_into().unwrap());
    let stride = order.u32(export_reply[32..36].try_into().unwrap());
    let offset = order.u32(export_reply[36..40].try_into().unwrap());
    let dma_pix = client.base | 5;
    client.send_with_fds(
        instance,
        &dri3_pixmap_from_buffers_request(
            order,
            dmajor,
            dma_pix,
            win,
            1,
            8,
            8,
            [stride, 0, 0, 0],
            [offset, 0, 0, 0],
            24,
            32,
            modifier,
        ),
        &[export_fds[0]],
    );
    close_raw_fds(&export_fds);
    pump(instance);
    pump(instance);
    let base_used = test_gpu_metrics(instance).0;
    let idle_shared = shared_x_fence(false);
    let idle_fence = client.base | 40;
    client.send_with_fds(
        instance,
        &dri3_fence_from_fd_request(order, dmajor, win, idle_fence, false),
        &[idle_shared.as_raw_fd()],
    );
    client.send(
        instance,
        &present_select_input_request(order, pmajor, client.base | 30, win, 6),
    );

    // A real partial submit has no published BUFFER; the CPU fallback
    // delivers the source pixels, and the unproven snapshot's bill returns
    // only after its completion fence settles (R1 items 3 and 4).
    set_test_partial_compose_fail(true);
    client.send(
        instance,
        &present_pixmap_request(
            order, pmajor, win, dma_pix, 1, 0, 0, 0, 0, 0, idle_fence, 0, 0,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    let frame = loop {
        pump(instance);
        let events = drain_events_raw(instance);
        let mut found = None;
        for event in events {
            match event.header.tag {
                EVENT_V2_FRAME => found = Some(event),
                EVENT_V2_BUFFER => {
                    panic!("a partially submitted compose must not publish BUFFER")
                }
                _ => {}
            }
        }
        if let Some(event) = found {
            break event;
        }
        assert!(Instant::now() < deadline, "timed out waiting for FRAME");
        std::thread::sleep(Duration::from_millis(5));
    };
    let pixels = unsafe {
        std::slice::from_raw_parts(
            frame.payload.frame.pixels,
            frame.payload.frame.byte_len as usize,
        )
        .to_vec()
    };
    assert_eq!(
        u32::from_le_bytes([pixels[0], pixels[1], pixels[2], pixels[3]]) & 0x00ff_ffff,
        0x0012_3456,
        "the real CPU fallback readback delivers the source pixels"
    );
    settle_event(instance, &frame);
    pump_until(instance, || test_pending_readbacks(instance) == 0);
    pump_until(instance, || shared_fence_word(&idle_shared) == 1);
    let events = drain_present_client_events(&mut client, order, pmajor);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PresentEvent::Complete(complete) if complete.serial == 1)),
        "the fallback result delivers Complete"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PresentEvent::Idle(idle) if idle.serial == 1)),
        "Idle follows the settled real write fence"
    );
    pump_until(instance, || test_gpu_metrics(instance).0 == base_used);

    // A normal Present after the failure still composes and delivers BUFFER.
    set_test_partial_compose_fail(false);
    client.send(
        instance,
        &present_pixmap_request(order, pmajor, win, dma_pix, 2, 0, 0, 0, 0, 0, 0, 0, 0),
    );
    let (buffer, _) = wait_for_buffer_event(instance);
    assert_eq!(unsafe { buffer.payload.buffer.present_serial }, 2);
    settle_event(instance, &buffer);
    client.free_pixmap(instance, dma_pix);
    client.free_pixmap(instance, src_pix);
    teardown(instance);
}
