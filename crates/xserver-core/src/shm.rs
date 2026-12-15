//! MIT-SHM 1.2 SysV subset (C-128-C-137).
//!
//! The admitted requests are `QueryVersion`, `Attach`, `Detach`, `PutImage`,
//! `GetImage` and `CreatePixmap`; `AttachFd`, `CreateSegment` and unknown
//! minors answer `BadRequest` without adopting a descriptor.  Segment bytes
//! are mapped once per attachment and stay mapped while a shared pixmap still
//! names them, so a detached or disconnected client cannot revoke pixels the
//! server already admitted.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::fd::AsRawFd;
use std::rc::Rc;

use xserver_wire::generated::core::{
    ERROR_ACCESS, ERROR_ALLOC, ERROR_DRAWABLE, ERROR_GCONTEXT, ERROR_IDCHOICE,
    ERROR_IMPLEMENTATION, ERROR_MATCH, ERROR_REQUEST, ERROR_VALUE,
};
use xserver_wire::generated::extension::{
    decode_attach_request, decode_create_pixmap_request, decode_detach_request,
    decode_get_image_request, decode_put_image_request, decode_shm_query_version_request,
    encode_get_image_reply, encode_shm_query_version_reply, GetImageReply, ShmQueryVersionReply,
};
use xserver_wire::shm_fd::{
    decode_attach_fd_request, decode_create_segment_request, encode_create_segment_reply,
};
use xserver_wire::ByteOrder;

use crate::draw::{depth_mask, PixelStore};
use crate::server::{owns_xid, ClientId, ImageReadError, Pixmap, Server};

/// `ZPixmap` is the only shared image format (C-129, C-134).
pub(crate) const ZPIXMAP: u8 = 2;

/// `Completion` carries the `PutImage` minor (C-133).
const COMPLETION_MINOR: u8 = 3;

/// One mapped segment.  `shmdt` runs when the last attachment ID and shared
/// pixmap reference are gone (C-131, C-135); an FD-backed segment (X04) is
/// unmapped instead and owns no kernel object of its own.
pub(crate) enum SegmentBacking {
    SysV(*mut u8),
    Mapped(*mut u8),
}

pub(crate) struct Segment {
    backing: SegmentBacking,
    len: usize,
}

impl Segment {
    fn new(addr: *mut u8, len: usize) -> Self {
        Self {
            backing: SegmentBacking::SysV(addr),
            len,
        }
    }

    /// One received descriptor mapped at offset zero (X04).  The descriptor
    /// itself was closed after `mmap`; the mapping outlives it.
    fn mapped(addr: *mut u8, len: usize) -> Self {
        Self {
            backing: SegmentBacking::Mapped(addr),
            len,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn byte(&self, offset: usize) -> u8 {
        debug_assert!(offset < self.len);
        // SAFETY: `offset` was checked against the mapped length.
        unsafe {
            match self.backing {
                SegmentBacking::SysV(addr) | SegmentBacking::Mapped(addr) => *addr.add(offset),
            }
        }
    }

    pub(crate) fn write_byte(&self, offset: usize, value: u8) {
        debug_assert!(offset < self.len);
        // SAFETY: `offset` was checked against the mapped length.
        unsafe {
            match self.backing {
                SegmentBacking::SysV(addr) | SegmentBacking::Mapped(addr) => {
                    *addr.add(offset) = value;
                }
            }
        }
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        // SAFETY: the address came from `shmat` or `mmap` and is released once.
        unsafe {
            match self.backing {
                SegmentBacking::SysV(addr) => {
                    shmdt(addr.cast());
                }
                SegmentBacking::Mapped(addr) => {
                    munmap(addr.cast(), self.len);
                }
            }
        }
    }
}

/// A live attachment ID.  Dropping it releases only this reference; pixels a
/// shared pixmap already claims keep the mapping (C-131).
#[derive(Clone)]
pub(crate) struct ShmAttachment {
    pub(crate) segment: Rc<Segment>,
    pub(crate) read_only: bool,
    /// Segment bytes charged to the instance pixel budget.
    pub(crate) bytes: usize,
    /// The segment was bound from a descriptor (X04) and counts against the
    /// instance's FD quota.
    pub(crate) fd_backed: bool,
}

/// Per-connection SHM state: only the attaching connection may name a SEG ID.
#[derive(Clone, Default)]
pub(crate) struct ShmClientState {
    pub(crate) attachments: BTreeMap<u32, ShmAttachment>,
}

/// Pixmap bytes that live in a SysV segment (C-135).  Rows use the C-126
/// packed layout: one byte per pixel at depths 4 and 8, four at 24 and 32,
/// zero-padded to a whole 32-bit unit.
#[derive(Clone)]
pub(crate) struct SharedPixels {
    pub(crate) segment: Rc<Segment>,
    offset: usize,
    stride: usize,
    bytes_per_pixel: usize,
    width: u16,
    height: u16,
    depth: u8,
}

impl SharedPixels {
    pub(crate) fn new(
        segment: Rc<Segment>,
        offset: usize,
        width: u16,
        height: u16,
        depth: u8,
    ) -> Self {
        let (stride, bytes_per_pixel) = packed_layout(width, depth);
        Self {
            segment,
            offset,
            stride,
            bytes_per_pixel,
            width,
            height,
            depth,
        }
    }

    /// Bytes one shared pixmap claims from its offset (C-136).
    pub(crate) fn footprint(width: u16, height: u16, depth: u8) -> usize {
        let (stride, _) = packed_layout(width, depth);
        stride * height as usize
    }

    fn offset_of(&self, index: usize) -> usize {
        let x = index % self.width as usize;
        let y = index / self.width as usize;
        self.offset + y * self.stride + x * self.bytes_per_pixel
    }

    pub(crate) fn pixel(&self, index: usize) -> u32 {
        if index >= self.width as usize * self.height as usize {
            return 0;
        }
        let offset = self.offset_of(index);
        if self.bytes_per_pixel == 1 {
            u32::from(self.segment.byte(offset))
        } else {
            u32::from_le_bytes([
                self.segment.byte(offset),
                self.segment.byte(offset + 1),
                self.segment.byte(offset + 2),
                self.segment.byte(offset + 3),
            ])
        }
    }

    pub(crate) fn set_pixel(&self, index: usize, value: u32) {
        if index >= self.width as usize * self.height as usize {
            return;
        }
        let value = value & depth_mask(self.depth);
        let offset = self.offset_of(index);
        if self.bytes_per_pixel == 1 {
            self.segment.write_byte(offset, value as u8);
        } else {
            for (index, part) in value.to_le_bytes().into_iter().enumerate() {
                self.segment.write_byte(offset + index, part);
            }
        }
    }
}

impl PixelStore for SharedPixels {
    fn pixel(&self, index: usize) -> u32 {
        Self::pixel(self, index)
    }

    fn set_pixel(&mut self, index: usize, value: u32) {
        Self::set_pixel(self, index, value);
    }
}

/// Bytes per packed row and per pixel for one advertised depth (C-126).
pub(crate) fn packed_layout(width: u16, depth: u8) -> (usize, usize) {
    let bytes_per_pixel = if depth <= 8 { 1 } else { 4 };
    let row_bytes = width as usize * bytes_per_pixel;
    (row_bytes.div_ceil(4) * 4, bytes_per_pixel)
}

// ------------------------------------------------------------- SysV calls

#[repr(C)]
struct Ucred {
    pid: i32,
    uid: u32,
    gid: u32,
}

/// Opaque `struct shmid_ds` storage.  The Linux ABI fixes the owner fields at
/// offsets 4..20 and `shm_segsz` at 48.
#[repr(C, align(8))]
struct ShmidDs {
    bytes: [u8; 128],
}

impl ShmidDs {
    fn new() -> Self {
        Self { bytes: [0; 128] }
    }

    fn u32(&self, offset: usize) -> u32 {
        u32::from_ne_bytes(self.bytes[offset..offset + 4].try_into().expect("field"))
    }

    fn u16(&self, offset: usize) -> u16 {
        u16::from_ne_bytes(self.bytes[offset..offset + 2].try_into().expect("field"))
    }

    fn u64(&self, offset: usize) -> u64 {
        u64::from_ne_bytes(self.bytes[offset..offset + 8].try_into().expect("field"))
    }
}

const IPC_STAT: i32 = 2;
const SOL_SOCKET: i32 = 1;
const SO_PEERCRED: i32 = 17;
const SHM_RDONLY: i32 = 0o10000;

extern "C" {
    fn shmat(shmid: i32, addr: *const c_void, flags: i32) -> *mut c_void;
    fn shmdt(addr: *const c_void) -> i32;
    fn shmctl(shmid: i32, cmd: i32, buf: *mut ShmidDs) -> i32;
    fn geteuid() -> u32;
    fn getegid() -> u32;
    fn getsockopt(fd: i32, level: i32, name: i32, value: *mut c_void, length: *mut u32) -> i32;
    fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, length: usize) -> i32;
    fn memfd_create(name: *const i8, flags: u32) -> i32;
    fn ftruncate(fd: i32, length: i64) -> i32;
    fn fstat(fd: i32, buf: *mut c_void) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
}

const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_SHARED: i32 = 2;
const MFD_CLOEXEC: u32 = 1;
const MFD_ALLOW_SEALING: u32 = 2;
const F_GETFL: i32 = 3;
const F_ADD_SEALS: i32 = 1033;
const F_GET_SEALS: i32 = 1034;
const F_SEAL_SHRINK: i32 = 0x0002;
const O_ACCMODE: i32 = 3;
const O_RDONLY: i32 = 0;
/// `struct stat` on Linux x86-64 is 144 bytes with `st_size` at offset 48.
const STAT_BYTES: usize = 144;
const STAT_SIZE_OFFSET: usize = 48;

/// `st_size` of a received descriptor, or `None` for a zero-length file
/// (X04 rejects a zero-size backing with `BadValue`).
fn fd_size(fd: i32) -> Option<usize> {
    let mut stat = [0u8; STAT_BYTES];
    // SAFETY: `stat` is writable for the kernel's `struct stat` layout.
    if unsafe { fstat(fd, stat.as_mut_ptr().cast()) } < 0 {
        return None;
    }
    let size = i64::from_ne_bytes(
        stat[STAT_SIZE_OFFSET..STAT_SIZE_OFFSET + 8]
            .try_into()
            .expect("st_size field"),
    );
    usize::try_from(size).ok().filter(|size| *size > 0)
}

/// Bind the backing against shrinking for the mapping's lifetime.  A mapping
/// of a file that may be truncated later faults with `SIGBUS` on the removed
/// range, so a received or generated segment is only admitted once
/// `F_SEAL_SHRINK` holds; the seal is added when the memfd still allows it
/// (X04 MIT-SHM backing lifetime).
fn seal_against_shrink(fd: i32) -> bool {
    // SAFETY: `fcntl` with one integer argument.
    let seals = unsafe { fcntl(fd, F_GET_SEALS) };
    if seals >= 0 && seals & F_SEAL_SHRINK != 0 {
        return true;
    }
    // SAFETY: same call shape; the seal is additive.
    (unsafe { fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK) }) >= 0
}

/// Whether the descriptor was opened for writing, so the server may map it
/// writable (X04).
fn fd_writable(fd: i32) -> bool {
    // SAFETY: `fcntl` with no pointer argument.
    let flags = unsafe { fcntl(fd, F_GETFL) };
    flags >= 0 && flags & O_ACCMODE != O_RDONLY
}

/// Map one descriptor read-only or read-write and close the descriptor: the
/// mapping stays valid after the close (X04).
fn map_fd(fd: i32, len: usize, read_only: bool) -> Option<Segment> {
    let prot = if read_only {
        PROT_READ
    } else {
        PROT_READ | PROT_WRITE
    };
    // SAFETY: `fd` is live for this call; the mapping is owned by the Segment.
    let addr = unsafe { mmap(std::ptr::null_mut(), len, prot, MAP_SHARED, fd, 0) };
    // SAFETY: the descriptor was received for this request and is closed once.
    unsafe { close(fd) };
    if addr.is_null() || addr as isize == -1 {
        return None;
    }
    Some(Segment::mapped(addr.cast(), len))
}

/// The server's effective UID, also reported by `QueryVersion` (C-129).
pub(crate) fn effective_uid() -> u32 {
    // SAFETY: no arguments and no borrowed memory.
    unsafe { geteuid() }
}

pub(crate) fn effective_gid() -> u32 {
    // SAFETY: no arguments and no borrowed memory.
    unsafe { getegid() }
}

impl Server {
    fn shm_error_code(&self) -> u8 {
        self.registry
            .find_name(b"MIT-SHM")
            .and_then(|extension| extension.error_base)
            .unwrap_or(128)
    }

    fn shm_event_base(&self) -> u8 {
        self.registry
            .find_name(b"MIT-SHM")
            .and_then(|extension| extension.event_base)
            .unwrap_or(64)
    }

    fn bad_seg(&mut self, id: ClientId, sequence: u16, bad: u32, opcode: u8, minor: u16) {
        let code = self.shm_error_code();
        self.send_error(id, code, sequence, bad, opcode, minor);
    }

    /// OS-verified peer UID of one adopted stream (C-130).
    fn peer_uid(&self, id: ClientId) -> Option<u32> {
        let client = self.clients.get(&id)?;
        let mut cred = Ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut length = std::mem::size_of::<Ucred>() as u32;
        // SAFETY: the socket is live for the client's lifetime and the buffer
        // matches the kernel's `struct ucred`.
        let rc = unsafe {
            getsockopt(
                client.stream.as_raw_fd(),
                SOL_SOCKET,
                SO_PEERCRED,
                (&mut cred as *mut Ucred).cast(),
                &mut length,
            )
        };
        (rc == 0 && length as usize >= std::mem::size_of::<Ucred>()).then_some(cred.uid)
    }

    pub(crate) fn handle_shm(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        // The FD minors exist only on a `shm_fd` instance; the SysV set
        // keeps answering `BadRequest` for them (C-129, X04).
        let fd_tier = self.profiles & crate::profile::PROFILE_SHM_FD != 0;
        if (!fd_tier && (minor == 6 || minor == 7)) {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
            return;
        }
        match minor {
            0 => self.shm_query_version(id, order, sequence, opcode, minor, frame),
            1 => self.shm_attach(id, order, sequence, opcode, minor, frame),
            2 => self.shm_detach(id, order, sequence, opcode, minor, frame),
            3 => self.shm_put_image(id, order, sequence, opcode, minor, frame),
            4 => self.shm_get_image(id, order, sequence, opcode, minor, frame),
            5 => self.shm_create_pixmap(id, order, sequence, opcode, minor, frame),
            // X04 adds the two FD minors; unknown minors stay `BadRequest`.
            6 => self.shm_attach_fd(id, order, sequence, opcode, minor, frame),
            7 => self.shm_create_segment(id, order, sequence, opcode, minor, frame),
            _ => self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor),
        }
    }

    fn shm_query_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        if let Err(error) = decode_shm_query_version_request(order, frame) {
            self.send_wire_error(id, order, sequence, opcode, minor, error);
            return;
        }
        let reply = ShmQueryVersionReply {
            shared_pixmaps: 1,
            major_version: 1,
            minor_version: 2,
            uid: effective_uid() as u16,
            gid: effective_gid() as u16,
            pixmap_format: ZPIXMAP,
        };
        match encode_shm_query_version_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn shm_attach(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_attach_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.read_only > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.read_only as u32,
                opcode,
                minor,
            );
            return;
        }
        let eligible = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.shmseg) && !self.resource_used(request.shmseg))
            .unwrap_or(false);
        if !eligible {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.shmseg, opcode, minor);
            return;
        }
        let read_only = request.read_only == 1;
        let Some(segment) = self.map_authorized_segment(id, request.shmid, read_only) else {
            self.send_error(id, ERROR_ACCESS, sequence, request.shmid, opcode, minor);
            return;
        };
        let bytes = segment.len();
        let budget_left = self
            .host
            .limits
            .max_pixmap_bytes
            .saturating_sub(self.retained_bytes_used);
        if bytes > budget_left {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        self.retained_bytes_used += bytes;
        if let Some(client) = self.clients.get_mut(&id) {
            client.shm.attachments.insert(
                request.shmseg,
                ShmAttachment {
                    segment,
                    read_only,
                    bytes,
                    fd_backed: false,
                },
            );
        }
        self.consume_grant(id, request.shmseg);
    }

    /// `AttachFd` (X04): the descriptor arrived as `SCM_RIGHTS` with this
    /// request's first byte.  A failed validation closes it and binds no
    /// `ShmSeg`.
    fn shm_attach_fd(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_attach_fd_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.close_request_fd();
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let Some(fd) = self.take_request_fd() else {
            self.send_error(id, ERROR_VALUE, sequence, 0, opcode, minor);
            return;
        };
        // The SysV tier's authority rule applies unchanged to a descriptor.
        if self.peer_uid(id) != Some(effective_uid()) {
            // SAFETY: the received descriptor is ours to close.
            unsafe { close(fd) };
            self.send_error(id, ERROR_ACCESS, sequence, request.shmseg, opcode, minor);
            return;
        }
        let eligible = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.shmseg) && !self.resource_used(request.shmseg))
            .unwrap_or(false);
        if !eligible {
            // SAFETY: same as above.
            unsafe { close(fd) };
            self.send_error(id, ERROR_IDCHOICE, sequence, request.shmseg, opcode, minor);
            return;
        }
        if !request.read_only && !fd_writable(fd) {
            // SAFETY: same as above.
            unsafe { close(fd) };
            self.send_error(id, ERROR_VALUE, sequence, request.shmseg, opcode, minor);
            return;
        }
        // Seal before sizing: only a backing that cannot shrink has a length the
        // mapping may trust, so the size is read after the seal and that same
        // length is what admission and `mmap` use (X04).
        if !seal_against_shrink(fd) {
            // A backing that can still shrink would fault the mapping the
            // server keeps past this request (X04).
            // SAFETY: the received descriptor is closed once on rejection.
            unsafe { close(fd) };
            self.send_error(id, ERROR_VALUE, sequence, request.shmseg, opcode, minor);
            return;
        }
        let Some(len) = fd_size(fd) else {
            // SAFETY: same as above.
            unsafe { close(fd) };
            self.send_error(id, ERROR_VALUE, sequence, request.shmseg, opcode, minor);
            return;
        };
        if self.fd_attachment_room(len).is_err() {
            // SAFETY: same as above.
            unsafe { close(fd) };
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        let Some(segment) = map_fd(fd, len, request.read_only) else {
            self.send_error(id, ERROR_VALUE, sequence, request.shmseg, opcode, minor);
            return;
        };
        self.retained_bytes_used += len;
        self.fd_attachments += 1;
        if let Some(client) = self.clients.get_mut(&id) {
            client.shm.attachments.insert(
                request.shmseg,
                ShmAttachment {
                    segment: Rc::new(segment),
                    read_only: request.read_only,
                    bytes: len,
                    fd_backed: true,
                },
            );
        }
        self.consume_grant(id, request.shmseg);
    }

    /// `CreateSegment` (X04): the server allocates a `memfd` of `size`, maps
    /// it and returns the descriptor with the reply.
    fn shm_create_segment(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_create_segment_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let eligible = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.shmseg) && !self.resource_used(request.shmseg))
            .unwrap_or(false);
        if !eligible {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.shmseg, opcode, minor);
            return;
        }
        if request.size == 0 || self.fd_attachment_room(request.size as usize).is_err() {
            self.send_error(id, ERROR_VALUE, sequence, request.size, opcode, minor);
            return;
        }
        // SAFETY: a plain `memfd` syscall with a static name and no borrowed
        // memory after the call.
        let fd =
            unsafe { memfd_create(c"libxserver-shm".as_ptr(), MFD_CLOEXEC | MFD_ALLOW_SEALING) };
        if fd < 0 {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        // SAFETY: `fd` is a descriptor created just above; `ftruncate` sets
        // the backing length the client will map.
        if unsafe { ftruncate(fd, request.size as i64) } < 0 {
            // SAFETY: same descriptor, released once.
            unsafe { close(fd) };
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        if !seal_against_shrink(fd) {
            // The descriptor is handed to the client, so the mapping must
            // survive a later truncate attempt (X04).
            // SAFETY: the descriptor is released once on this failure path.
            unsafe { close(fd) };
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        let Some(len) = fd_size(fd) else {
            // SAFETY: the descriptor is released once on this failure path.
            unsafe { close(fd) };
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        };
        let prot = if request.read_only {
            PROT_READ
        } else {
            PROT_READ | PROT_WRITE
        };
        // SAFETY: `fd` is live and the mapping is owned by the Segment.
        let addr = unsafe { mmap(std::ptr::null_mut(), len, prot, MAP_SHARED, fd, 0) };
        if addr.is_null() || addr as isize == -1 {
            // SAFETY: the descriptor is released once on the failure path.
            unsafe { close(fd) };
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        self.retained_bytes_used += len;
        self.fd_attachments += 1;
        if let Some(client) = self.clients.get_mut(&id) {
            client.shm.attachments.insert(
                request.shmseg,
                ShmAttachment {
                    segment: Rc::new(Segment::mapped(addr.cast(), len)),
                    read_only: request.read_only,
                    bytes: len,
                    fd_backed: true,
                },
            );
        }
        self.consume_grant(id, request.shmseg);
        let reply = encode_create_segment_reply(order, sequence);
        self.queue_reply_with_fd(id, reply, fd);
    }

    /// The instance's descriptor-backed segment quota and byte budget (X04).
    fn fd_attachment_room(&self, len: usize) -> Result<(), ()> {
        if self.fd_attachments >= self.host.limits.max_fds {
            return Err(());
        }
        let budget_left = self
            .host
            .limits
            .max_pixmap_bytes
            .saturating_sub(self.retained_bytes_used);
        if len > budget_left {
            return Err(());
        }
        Ok(())
    }

    /// Map one SysV segment only for a same-UID Unix peer with an owned
    /// creator, no group/other access, and the permission the request needs
    /// (C-130).
    fn map_authorized_segment(
        &self,
        id: ClientId,
        shmid: u32,
        read_only: bool,
    ) -> Option<Rc<Segment>> {
        let peer_uid = self.peer_uid(id)?;
        let uid = effective_uid();
        if peer_uid != uid {
            return None;
        }
        let mut info = ShmidDs::new();
        // SAFETY: `info` is writable for the kernel's `shmid_ds` layout.
        if unsafe { shmctl(shmid as i32, IPC_STAT, &mut info) } < 0 {
            return None;
        }
        // Linux `ipc_perm` stores the 32-bit owner and creator IDs here.
        if info.u32(4) != uid || info.u32(12) != uid {
            return None;
        }
        let mode = info.u16(20);
        if mode & 0o077 != 0 || mode & 0o400 == 0 || (!read_only && mode & 0o200 == 0) {
            return None;
        }
        let len = usize::try_from(info.u64(48)).ok()?;
        let flags = if read_only { SHM_RDONLY } else { 0 };
        // SAFETY: the kernel maps an existing segment; the returned pointer is
        // owned by this attachment and detached in `Drop`.
        let addr = unsafe { shmat(shmid as i32, std::ptr::null(), flags) };
        if addr.is_null() || addr as isize == -1 {
            return None;
        }
        Some(Rc::new(Segment::new(addr.cast(), len)))
    }

    pub(crate) fn release_shm_attachments(&mut self, id: ClientId) {
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        let mut fd_backed = 0usize;
        for attachment in std::mem::take(&mut client.shm.attachments).into_values() {
            // A shared pixmap keeps its own mapping reference (C-131).
            self.retained_bytes_used = self.retained_bytes_used.saturating_sub(attachment.bytes);
            if attachment.fd_backed {
                fd_backed += 1;
            }
        }
        self.fd_attachments = self.fd_attachments.saturating_sub(fd_backed);
    }

    fn shm_detach(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_detach_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let removed = self
            .clients
            .get_mut(&id)
            .and_then(|client| client.shm.attachments.remove(&request.shmseg));
        let Some(attachment) = removed else {
            self.bad_seg(id, sequence, request.shmseg, opcode, minor);
            return;
        };
        self.retained_bytes_used = self.retained_bytes_used.saturating_sub(attachment.bytes);
        // The SysV segment itself is never removed here (C-131).
    }

    /// The attachment named by one request, or `None` once `BadSeg` is sent.
    fn shm_attachment(
        &mut self,
        id: ClientId,
        sequence: u16,
        shmseg: u32,
        opcode: u8,
        minor: u16,
    ) -> Option<ShmAttachment> {
        let attachment = self
            .clients
            .get(&id)
            .and_then(|client| client.shm.attachments.get(&shmseg))
            .cloned();
        if attachment.is_none() {
            self.bad_seg(id, sequence, shmseg, opcode, minor);
        }
        attachment
    }

    fn shm_put_image(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_put_image_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.send_event > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.send_event as u32,
                opcode,
                minor,
            );
            return;
        }
        // C-127 gives an `InputOnly` destination `BadMatch` on both upload
        // paths; a missing or wrong-type drawable is `BadDrawable`.
        let drawable_depth = if let Some(window) = self.windows.get(&request.drawable) {
            if window.input_only {
                self.send_error(id, ERROR_MATCH, sequence, request.drawable, opcode, minor);
                return;
            }
            window.depth
        } else if let Some(pixmap) = self.pixmaps.get(&request.drawable) {
            pixmap.depth
        } else {
            self.send_error(
                id,
                ERROR_DRAWABLE,
                sequence,
                request.drawable,
                opcode,
                minor,
            );
            return;
        };
        let Some(resource) = self.gcs.get(&request.gc) else {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, opcode, minor);
            return;
        };
        let gc = resource.gc;
        let gc_clip = resource.region_clip.clone();
        if drawable_depth != request.depth || resource.depth != drawable_depth {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, opcode, minor);
            return;
        }
        // Undefined formats are `BadValue`; defined but unshared formats and
        // advertised depths outside the shared set are `BadImplementation`
        // (C-136).
        if request.format > 2 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.format as u32,
                opcode,
                minor,
            );
            return;
        }
        if request.format != ZPIXMAP || !matches!(request.depth, 4 | 8 | 24 | 32) {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.format as u32,
                opcode,
                minor,
            );
            return;
        }
        let Some(attachment) = self.shm_attachment(id, sequence, request.shmseg, opcode, minor)
        else {
            return;
        };
        let (stride, bytes_per_pixel) = packed_layout(request.total_width, request.depth);
        let Some(footprint) = stride.checked_mul(request.total_height as usize) else {
            self.send_error(id, ERROR_ACCESS, sequence, request.shmseg, opcode, minor);
            return;
        };
        let Some(source_base) = aligned_segment_offset(request.offset, &attachment) else {
            self.send_error(id, ERROR_VALUE, sequence, request.offset, opcode, minor);
            return;
        };
        if !fits_segment(source_base, footprint, &attachment) {
            self.send_error(id, ERROR_ACCESS, sequence, request.offset, opcode, minor);
            return;
        }
        if u32::from(request.src_x) + u32::from(request.src_width) > u32::from(request.total_width)
            || u32::from(request.src_y) + u32::from(request.src_height)
                > u32::from(request.total_height)
        {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.src_x as u32,
                opcode,
                minor,
            );
            return;
        }
        let segment = Rc::clone(&attachment.segment);
        let source = move |x: usize, y: usize| -> u32 {
            let offset = source_base + y * stride + x * bytes_per_pixel;
            if bytes_per_pixel == 1 {
                u32::from(segment.byte(offset))
            } else {
                u32::from_le_bytes([
                    segment.byte(offset),
                    segment.byte(offset + 1),
                    segment.byte(offset + 2),
                    segment.byte(offset + 3),
                ])
            }
        };
        if !self.draw_image_rect(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            i32::from(request.dst_x),
            i32::from(request.dst_y),
            request.src_width,
            request.src_height,
            request.depth,
            request.src_x as usize,
            request.src_y as usize,
            &source,
        ) {
            // A C-214 budget refusal belongs to this extension, and an error
            // is not a completed upload, so no `Completion` follows (C-133).
            self.send_error(id, ERROR_ALLOC, sequence, request.drawable, opcode, minor);
            return;
        }
        if request.send_event == 1 {
            self.shm_completion(
                id,
                order,
                sequence,
                opcode,
                request.drawable,
                request.shmseg,
                request.offset,
            );
        }
    }

    fn shm_get_image(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_image_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        // `XYPixmap` is a defined format outside this subset
        // (`BadImplementation`); `XYBitmap` and undefined formats are
        // `BadValue` (C-136).
        if request.format > 2 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.format as u32,
                opcode,
                minor,
            );
            return;
        }
        if request.format == 1 {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.format as u32,
                opcode,
                minor,
            );
            return;
        }
        if request.format != ZPIXMAP {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.format as u32,
                opcode,
                minor,
            );
            return;
        }
        let (depth, visual, bytes) = match self.read_packed_image(
            request.drawable,
            request.x,
            request.y,
            request.width,
            request.height,
            request.plane_mask,
        ) {
            Ok(result) => result,
            Err(error) => {
                let code = match error {
                    ImageReadError::Drawable => ERROR_DRAWABLE,
                    ImageReadError::Match => ERROR_MATCH,
                    ImageReadError::Implementation => ERROR_IMPLEMENTATION,
                };
                let bad = match error {
                    ImageReadError::Drawable | ImageReadError::Match => request.drawable,
                    ImageReadError::Implementation => request.format as u32,
                };
                self.send_error(id, code, sequence, bad, opcode, minor);
                return;
            }
        };
        let Some(attachment) = self.shm_attachment(id, sequence, request.shmseg, opcode, minor)
        else {
            return;
        };
        if attachment.read_only {
            self.send_error(id, ERROR_ACCESS, sequence, request.shmseg, opcode, minor);
            return;
        }
        let Some(base) = aligned_segment_offset(request.offset, &attachment) else {
            self.send_error(id, ERROR_VALUE, sequence, request.offset, opcode, minor);
            return;
        };
        if !fits_segment(base, bytes.len(), &attachment) {
            self.send_error(id, ERROR_ACCESS, sequence, request.offset, opcode, minor);
            return;
        }
        // Validate the CARD32 reply size before touching segment bytes so a
        // rejection changes nothing (C-12, C-25, C-136).
        let (stride, _) = packed_layout(request.width, depth);
        let size = match u32::try_from(stride * request.height as usize) {
            Ok(size) => size,
            Err(_) => {
                self.send_error(id, ERROR_ACCESS, sequence, request.shmseg, opcode, minor);
                return;
            }
        };
        for (index, byte) in bytes.iter().enumerate() {
            attachment.segment.write_byte(base + index, *byte);
        }
        let reply = GetImageReply {
            depth,
            visual,
            size,
        };
        match encode_get_image_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn shm_create_pixmap(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_create_pixmap_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let eligible = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.pid) && !self.resource_used(request.pid))
            .unwrap_or(false);
        if !eligible {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.pid, opcode, minor);
            return;
        }
        if !self.windows.contains_key(&request.drawable)
            && !self.pixmaps.contains_key(&request.drawable)
        {
            self.send_error(
                id,
                ERROR_DRAWABLE,
                sequence,
                request.drawable,
                opcode,
                minor,
            );
            return;
        }
        if request.width == 0 || request.height == 0 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.width as u32,
                opcode,
                minor,
            );
            return;
        }
        if !matches!(request.depth, 4 | 8 | 24 | 32) {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.depth as u32,
                opcode,
                minor,
            );
            return;
        }
        let Some(attachment) = self.shm_attachment(id, sequence, request.shmseg, opcode, minor)
        else {
            return;
        };
        if attachment.read_only {
            self.send_error(id, ERROR_ACCESS, sequence, request.shmseg, opcode, minor);
            return;
        }
        let footprint = SharedPixels::footprint(request.width, request.height, request.depth);
        let Some(base) = aligned_segment_offset(request.offset, &attachment) else {
            self.send_error(id, ERROR_VALUE, sequence, request.offset, opcode, minor);
            return;
        };
        if !fits_segment(base, footprint, &attachment) {
            self.send_error(id, ERROR_ACCESS, sequence, request.offset, opcode, minor);
            return;
        }
        let budget_left = self
            .host
            .limits
            .max_pixmap_bytes
            .saturating_sub(self.retained_bytes_used);
        if footprint > budget_left {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        self.retained_bytes_used += footprint;
        let identity = self.next_pixmap_identity;
        self.next_pixmap_identity += 1;
        self.pixmaps.insert(
            request.pid,
            Pixmap {
                identity,
                owner: id,
                width: request.width,
                height: request.height,
                depth: request.depth,
                pixels: Rc::new(std::cell::RefCell::new(Vec::new())),
                bitmap: None,
                bytes: footprint,
                shared: Some(SharedPixels::new(
                    attachment.segment,
                    base,
                    request.width,
                    request.height,
                    request.depth,
                )),
            },
        );
        self.consume_grant(id, request.pid);
    }

    #[allow(clippy::too_many_arguments)]
    fn shm_completion(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        drawable: u32,
        shmseg: u32,
        offset: u32,
    ) {
        let event_base = self.shm_event_base();
        let mut bytes = [0u8; 32];
        bytes[0] = event_base;
        bytes[2..4].copy_from_slice(&order.put_u16(sequence));
        bytes[4..8].copy_from_slice(&order.put_u32(drawable));
        bytes[8..10].copy_from_slice(&order.put_u16(COMPLETION_MINOR as u16));
        bytes[10] = opcode;
        bytes[12..16].copy_from_slice(&order.put_u32(shmseg));
        bytes[16..20].copy_from_slice(&order.put_u32(offset));
        self.queue(id, bytes.to_vec());
    }
}

/// A source offset must be 32-bit aligned and inside the mapping (C-136).
fn aligned_segment_offset(offset: u32, attachment: &ShmAttachment) -> Option<usize> {
    if !offset.is_multiple_of(4) {
        return None;
    }
    let offset = offset as usize;
    (offset <= attachment.segment.len()).then_some(offset)
}

/// The requested span must fit the remaining mapping without wrapping
/// (C-136).
fn fits_segment(base: usize, length: usize, attachment: &ShmAttachment) -> bool {
    base.checked_add(length)
        .map(|end| end <= attachment.segment.len())
        .unwrap_or(false)
}
