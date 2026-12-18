//! Independent MIT-SHM 1.2 wire fixtures, SysV helpers and reply parsers
//! (C-128-C-137).
//!
//! Requests and replies are assembled and decoded from fixed byte offsets; the
//! tests never call the library's own codecs.

use std::ffi::c_void;

use xserver_core::{ExtensionRegistry, Limits, Server, ServerConfig, ENABLED_SHM};

use crate::session::{server_with_extensions, Client, COOKIE};
use crate::wirebytes::{Order, Raw};

pub const QUERY_VERSION: u8 = 0;
pub const ATTACH: u8 = 1;
pub const DETACH: u8 = 2;
pub const PUT_IMAGE: u8 = 3;
pub const GET_IMAGE: u8 = 4;
pub const CREATE_PIXMAP: u8 = 5;
pub const ATTACH_FD: u8 = 6;
pub const CREATE_SEGMENT: u8 = 7;

pub fn server() -> Server {
    server_with_extensions(ENABLED_SHM)
}

/// One SHM profile with an explicit pixel budget.
pub fn server_with_pixel_budget(max_pixmap_bytes: usize) -> Server {
    let descriptors = xserver_core::profile::select(ENABLED_SHM).expect("shm selection is linked");
    let mut registry = ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).expect("complete descriptor");
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.limits = Limits {
        max_pixmap_bytes,
        ..Limits::default()
    };
    Server::new(config).expect("shm profile starts")
}

/// Bytes the core root pixels charge against the same budget.
pub fn root_bytes(width: u32, height: u32) -> usize {
    width as usize * height as usize * 4
}

/// Query the extension name and return `(major, first_event, first_error)`.
pub fn identity(client: &mut Client, server: &mut Server, order: Order) -> (u8, u8, u8) {
    crate::session::extension_identity(client, server, order, b"MIT-SHM")
        .expect("MIT-SHM was not advertised")
}

pub fn request(order: Order, major: u8, minor: u8, units: u16, body: Raw) -> Vec<u8> {
    let body = body.done();
    Raw::new()
        .u8(major)
        .u8(minor)
        .u16(order, units)
        .raw(&body)
        .done()
}

pub fn query_version(order: Order, major: u8) -> Vec<u8> {
    request(order, major, QUERY_VERSION, 1, Raw::new())
}

pub fn attach(order: Order, major: u8, shmseg: u32, shmid: u32, read_only: u8) -> Vec<u8> {
    request(
        order,
        major,
        ATTACH,
        4,
        Raw::new()
            .u32(order, shmseg)
            .u32(order, shmid)
            .u8(read_only)
            .pad(3),
    )
}

/// `AttachFd` (minor 6): `shmseg`, `read_only` and padding.  The descriptor
/// travels beside the request's first byte, so it is never in these bytes.
pub fn attach_fd(order: Order, major: u8, shmseg: u32, read_only: u8) -> Vec<u8> {
    request(
        order,
        major,
        ATTACH_FD,
        3,
        Raw::new().u32(order, shmseg).u8(read_only).pad(3),
    )
}

pub fn detach(order: Order, major: u8, shmseg: u32) -> Vec<u8> {
    request(order, major, DETACH, 2, Raw::new().u32(order, shmseg))
}

#[allow(clippy::too_many_arguments)]
pub fn put_image(
    order: Order,
    major: u8,
    drawable: u32,
    gc: u32,
    total_width: u16,
    total_height: u16,
    src_x: u16,
    src_y: u16,
    src_width: u16,
    src_height: u16,
    dst_x: i16,
    dst_y: i16,
    depth: u8,
    send_event: u8,
    shmseg: u32,
    offset: u32,
) -> Vec<u8> {
    request(
        order,
        major,
        PUT_IMAGE,
        10,
        Raw::new()
            .u32(order, drawable)
            .u32(order, gc)
            .u16(order, total_width)
            .u16(order, total_height)
            .u16(order, src_x)
            .u16(order, src_y)
            .u16(order, src_width)
            .u16(order, src_height)
            .i16(order, dst_x)
            .i16(order, dst_y)
            .u8(depth)
            .u8(2)
            .u8(send_event)
            .pad(1)
            .u32(order, shmseg)
            .u32(order, offset),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn get_image(
    order: Order,
    major: u8,
    drawable: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    plane_mask: u32,
    format: u8,
    shmseg: u32,
    offset: u32,
) -> Vec<u8> {
    request(
        order,
        major,
        GET_IMAGE,
        8,
        Raw::new()
            .u32(order, drawable)
            .i16(order, x)
            .i16(order, y)
            .u16(order, width)
            .u16(order, height)
            .u32(order, plane_mask)
            .u8(format)
            .pad(3)
            .u32(order, shmseg)
            .u32(order, offset),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn create_pixmap(
    order: Order,
    major: u8,
    pid: u32,
    drawable: u32,
    width: u16,
    height: u16,
    depth: u8,
    shmseg: u32,
    offset: u32,
) -> Vec<u8> {
    request(
        order,
        major,
        CREATE_PIXMAP,
        7,
        Raw::new()
            .u32(order, pid)
            .u32(order, drawable)
            .u16(order, width)
            .u16(order, height)
            .u8(depth)
            .pad(3)
            .u32(order, shmseg)
            .u32(order, offset),
    )
}

/// A well-framed request for a minor outside the admitted set.
pub fn excluded_request(order: Order, major: u8, minor: u8) -> Vec<u8> {
    let units = if minor >= ATTACH_FD { 4 } else { 2 };
    request(
        order,
        major,
        minor,
        units,
        Raw::new().pad((units as usize - 1) * 4),
    )
}

/// Decode the 32-byte `QueryVersion` reply.
pub fn parse_query_reply(order: Order, bytes: &[u8]) -> QueryReply {
    assert_eq!(bytes[0], 1, "reply type");
    assert_eq!(bytes.len(), 32, "QueryVersion reply is 32 bytes");
    QueryReply {
        sequence: order.u16(&bytes[2..4]),
        shared_pixmaps: bytes[1],
        major: order.u16(&bytes[8..10]),
        minor: order.u16(&bytes[10..12]),
        uid: order.u16(&bytes[12..14]),
        gid: order.u16(&bytes[14..16]),
        pixmap_format: bytes[16],
        units: order.u32(&bytes[4..8]),
        unused_tail: bytes[17..32].iter().all(|byte| *byte == 0),
    }
}

#[derive(Debug)]
pub struct QueryReply {
    pub sequence: u16,
    pub shared_pixmaps: u8,
    pub major: u16,
    pub minor: u16,
    pub uid: u16,
    pub gid: u16,
    pub pixmap_format: u8,
    pub units: u32,
    pub unused_tail: bool,
}

/// Decode the shared `GetImage` reply header.
pub fn parse_get_image_reply(order: Order, bytes: &[u8]) -> GetImageReply {
    assert_eq!(bytes[0], 1, "reply type");
    GetImageReply {
        sequence: order.u16(&bytes[2..4]),
        depth: bytes[1],
        visual: order.u32(&bytes[8..12]),
        size: order.u32(&bytes[12..16]),
        length_units: order.u32(&bytes[4..8]),
    }
}

#[derive(Debug)]
pub struct GetImageReply {
    pub sequence: u16,
    pub depth: u8,
    pub visual: u32,
    pub size: u32,
    pub length_units: u32,
}

/// Decode the ordinary `Completion` event (C-133).
pub fn parse_completion(order: Order, bytes: &[u8], event_base: u8) -> Completion {
    assert_eq!(bytes.len(), 32, "ordinary event is 32 bytes");
    assert_eq!(bytes[0], event_base, "Completion event type");
    Completion {
        sequence: order.u16(&bytes[2..4]),
        drawable: order.u32(&bytes[4..8]),
        minor_event: order.u16(&bytes[8..10]),
        major_event: bytes[10],
        shmseg: order.u32(&bytes[12..16]),
        offset: order.u32(&bytes[16..20]),
        unused: bytes[11] == 0 && bytes[20..32].iter().all(|byte| *byte == 0),
    }
}

#[derive(Debug)]
pub struct Completion {
    pub sequence: u16,
    pub drawable: u32,
    pub minor_event: u16,
    pub major_event: u8,
    pub shmseg: u32,
    pub offset: u32,
    pub unused: bool,
}

// ------------------------------------------------------- SysV shm helpers

const IPC_PRIVATE: i32 = 0;
const IPC_CREAT: i32 = 0o1000;
const IPC_SET: i32 = 1;
const IPC_STAT: i32 = 2;
const IPC_RMID: i32 = 0;

extern "C" {
    fn shmget(key: i32, size: usize, flags: i32) -> i32;
    fn shmat(shmid: i32, addr: *const c_void, flags: i32) -> *mut c_void;
    fn shmdt(addr: *const c_void) -> i32;
    fn shmctl(shmid: i32, cmd: i32, buf: *mut u8) -> i32;
}

/// One private SysV segment owned by this process.
pub struct Segment {
    shmid: i32,
    size: usize,
}

impl Segment {
    pub fn create(size: usize) -> Self {
        Self::create_with_mode(size, 0o600)
    }

    pub fn create_with_mode(size: usize, mode: i32) -> Self {
        // The coverage gate measures in-process unit tests; a real segment in
        // that run would count integration hits toward production coverage.
        // `scripts/coverage.sh` sets this marker for the instrumented run.
        assert!(
            std::env::var_os("XSV_UNIT_COVERAGE").is_none(),
            "a unit-coverage run must not create a real SysV segment; \
             mark the carrier `integration: real SysV shared memory`"
        );
        // SAFETY: plain syscall with owned, fixed arguments.
        let shmid = unsafe { shmget(IPC_PRIVATE, size, IPC_CREAT | mode) };
        assert!(shmid >= 0, "shmget failed for {size} bytes mode {mode:o}");
        let segment = Self { shmid, size };
        // `shmget` creation masks can inherit a process umask; force the
        // requested permission so the authority tests are deterministic.
        segment.set_mode(mode as u16);
        assert_eq!(segment.mode(), mode as u16, "segment mode was not applied");
        segment
    }

    fn set_mode(&self, mode: u16) {
        let mut info = [0u8; 128];
        // SAFETY: `info` is writable for the kernel's `shmid_ds` layout.
        assert!(unsafe { shmctl(self.shmid, IPC_STAT, info.as_mut_ptr()) } >= 0);
        info[20..22].copy_from_slice(&mode.to_ne_bytes());
        // SAFETY: same record, now carrying the requested mode.
        assert!(unsafe { shmctl(self.shmid, IPC_SET, info.as_mut_ptr()) } >= 0);
    }

    pub fn shmid(&self) -> u32 {
        self.shmid as u32
    }

    pub fn size(&self) -> usize {
        self.size
    }

    fn mapping(&self) -> *mut u8 {
        // SAFETY: the segment exists and is owned by this process.
        let addr = unsafe { shmat(self.shmid, std::ptr::null(), 0) };
        assert!(addr as isize != -1, "shmat failed");
        addr.cast()
    }

    pub fn read(&self, offset: usize, length: usize) -> Vec<u8> {
        assert!(offset + length <= self.size, "read outside the segment");
        let addr = self.mapping();
        // SAFETY: the range lies inside the mapped segment.
        let bytes = unsafe { std::slice::from_raw_parts(addr.add(offset), length) }.to_vec();
        // SAFETY: paired with the mapping above.
        unsafe {
            shmdt(addr.cast());
        }
        bytes
    }

    pub fn write(&self, offset: usize, bytes: &[u8]) {
        assert!(
            offset + bytes.len() <= self.size,
            "write outside the segment"
        );
        let addr = self.mapping();
        // SAFETY: the range lies inside the mapped segment.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr.add(offset), bytes.len()) };
        // SAFETY: paired with the mapping above.
        unsafe {
            shmdt(addr.cast());
        }
    }

    /// Kernel attachment count; the test's own mappings are always detached.
    pub fn nattch(&self) -> u64 {
        let mut info = [0u8; 128];
        // SAFETY: `info` is writable for the kernel's `shmid_ds` layout.
        let rc = unsafe { shmctl(self.shmid, IPC_STAT, info.as_mut_ptr()) };
        assert!(rc >= 0, "IPC_STAT failed");
        u64::from_ne_bytes(info[88..96].try_into().expect("nattch"))
    }

    pub fn mode(&self) -> u16 {
        let mut info = [0u8; 128];
        // SAFETY: `info` is writable for the kernel's `shmid_ds` layout.
        let rc = unsafe { shmctl(self.shmid, IPC_STAT, info.as_mut_ptr()) };
        assert!(rc >= 0, "IPC_STAT failed");
        u16::from_ne_bytes(info[20..22].try_into().expect("mode"))
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        // SAFETY: the segment id is owned by this process.
        unsafe {
            shmctl(self.shmid, IPC_RMID, std::ptr::null_mut());
        }
    }
}

/// Bytes per packed row and per pixel for a C-126 depth.
pub fn packed_layout(width: u16, depth: u8) -> (usize, usize) {
    let bytes_per_pixel = if depth <= 8 { 1 } else { 4 };
    let row = width as usize * bytes_per_pixel;
    (row.div_ceil(4) * 4, bytes_per_pixel)
}

/// Pack one pixel into the C-126 layout using the fixed LSBFirst image order.
pub fn pack_pixel(pixel: u32, bytes_per_pixel: usize) -> Vec<u8> {
    if bytes_per_pixel == 1 {
        vec![pixel as u8]
    } else {
        pixel.to_le_bytes().to_vec()
    }
}

/// Unpack one C-126 pixel from row bytes.
pub fn unpack_pixel(row: &[u8], x: usize, bytes_per_pixel: usize) -> u32 {
    let offset = x * bytes_per_pixel;
    if bytes_per_pixel == 1 {
        u32::from(row[offset])
    } else {
        u32::from_le_bytes([
            row[offset],
            row[offset + 1],
            row[offset + 2],
            row[offset + 3],
        ])
    }
}
