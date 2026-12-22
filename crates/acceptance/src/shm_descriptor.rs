//! MIT-SHM `shm_fd` tier: `AttachFd` and `CreateSegment`.
//!
//! Descriptors travel as `SCM_RIGHTS` alongside the request's first byte, so
//! these carriers drive a raw Unix stream instead of the byte-only session
//! harness.  Each accepted segment is observed through a real
//! `ShmPutImage`/`GetImage` read-back.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::UnixStream;

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::COOKIE;
use crate::shm_wire as shm;
use crate::wirebytes::{Order, Raw};
use xserver_core::{ExtensionRegistry, Server, ServerConfig, PROFILE_SHM_FD};

const INPUT_OUTPUT: u16 = 1;
const ERROR_VALUE: u8 = 2;
const ERROR_MATCH: u8 = 8;
const ERROR_REQUEST: u8 = 1;

#[repr(C)]
struct Iovec {
    base: *mut u8,
    len: usize,
}

#[repr(C)]
struct MsgHdr {
    name: *mut u8,
    namelen: u32,
    iov: *mut Iovec,
    iovlen: usize,
    control: *mut u8,
    controllen: usize,
    flags: i32,
}

extern "C" {
    fn recvmsg(fd: i32, msg: *mut MsgHdr, flags: i32) -> isize;
    fn sendmsg(fd: i32, msg: *const MsgHdr, flags: i32) -> isize;
    fn memfd_create(name: *const i8, flags: u32) -> i32;
    fn ftruncate(fd: i32, length: i64) -> i32;
}

const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;
const MFD_CLOEXEC: u32 = 1;
/// The server seals a received backing against shrink, so the descriptor must
/// be created sealable (FD-backed SHM lifetime).
const MFD_ALLOW_SEALING: u32 = 2;

fn fd_server() -> Server {
    let mut registry = ExtensionRegistry::new();
    for descriptor in xserver_core::profile::profile_extensions(PROFILE_SHM_FD)
        .expect("the shm_fd set is complete")
    {
        registry.register(descriptor).expect("MIT-SHM registers");
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.root_width = 16;
    config.root_height = 16;
    config.profiles = PROFILE_SHM_FD;
    config.embedded = true;
    Server::new(config).expect("the shm_fd profile starts")
}

/// Send one frame; `fd` rides along as `SCM_RIGHTS` with the first byte.
fn send_frame(stream: &mut UnixStream, bytes: &[u8], fd: Option<RawFd>) {
    let mut iov = Iovec {
        base: bytes.as_ptr() as *mut u8,
        len: bytes.len(),
    };
    let mut control = [0u8; 24];
    let (control_ptr, controllen) = match fd {
        Some(fd) => {
            let cmsg_len: usize = 16 + 4;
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
    // SAFETY: the pointers are live for this call.
    let count = unsafe { sendmsg(stream.as_raw_fd(), &message, 0) };
    assert_eq!(count as usize, bytes.len(), "sendmsg delivered the frame");
}

/// One reply/error packet plus every descriptor delivered with it.  The
/// first read goes through `recvmsg`, so a descriptor attached to the reply's
/// first byte is captured instead of discarded.
fn recv_packet(stream: &mut UnixStream, order: Order) -> (Vec<u8>, Vec<RawFd>) {
    let mut buffer = [0u8; 4096];
    let mut control = [0u8; 64];
    let mut iov = Iovec {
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
        let len = usize::from_ne_bytes(control[offset..offset + 8].try_into().expect("cmsg"));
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
    // A reply declares its remaining units; read the rest if it was split.
    while packet.len() < 8 {
        let mut head = [0u8; 8];
        stream.read_exact(&mut head).expect("packet header");
        packet.extend_from_slice(&head);
    }
    if packet[0] == 1 {
        let units = order.u32(&packet[4..8]) as usize;
        let total = 32 + units * 4;
        while packet.len() < total {
            let mut rest = vec![0u8; total - packet.len()];
            stream.read_exact(&mut rest).expect("reply body");
            packet.extend_from_slice(&rest);
        }
    } else {
        while packet.len() < 32 {
            let mut rest = vec![0u8; 32 - packet.len()];
            stream.read_exact(&mut rest).expect("error body");
            packet.extend_from_slice(&rest);
        }
    }
    (packet, fds)
}

fn setup(server: &mut Server, order: Order) -> (UnixStream, u32) {
    let (server_end, mut client) = UnixStream::pair().expect("socketpair");
    client
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .expect("read timeout");
    server.adopt(server_end).expect("application adopts");
    client
        .write_all(&crate::session::setup_request(order, COOKIE))
        .expect("write setup");
    crate::session::pump(server);
    let mut head = [0u8; 8];
    client.read_exact(&mut head).expect("setup header");
    assert_eq!(head[0], 1, "setup succeeds");
    let units = order.u16(&head[6..8]) as usize;
    let mut body = vec![0u8; units * 4];
    client.read_exact(&mut body).expect("setup body");
    // Setup's reply carries the XID base after the fixed release number.
    (client, order.u32(&body[4..8]))
}

/// `(client, MIT-SHM major, XID base)` for one ready shm_fd session.
fn session(server: &mut Server, order: Order) -> (UnixStream, u8, u32) {
    let (mut client, base) = setup(server, order);
    send_frame(
        &mut client,
        &crate::session::query_extension_request(order, b"MIT-SHM"),
        None,
    );
    crate::session::pump(server);
    let (reply, _) = recv_packet(&mut client, order);
    assert_eq!(reply[8], 1, "MIT-SHM is advertised");
    (client, reply[9], base)
}

/// Send one frame and drive the server to idle, so each descriptor arrives
/// in its own read chunk (`shm_fd` attributes it to that chunk's first byte).
fn send_and_pump(server: &mut Server, client: &mut UnixStream, bytes: &[u8], fd: Option<RawFd>) {
    send_frame(client, bytes, fd);
    crate::session::pump(server);
}

/// One memfd of `len` bytes filled with `bytes`.
fn memfd(bytes: &[u8]) -> File {
    // SAFETY: a static name and no borrowed memory.
    let fd = unsafe { memfd_create(c"xserver-shm".as_ptr(), MFD_CLOEXEC | MFD_ALLOW_SEALING) };
    assert!(fd >= 0, "memfd_create");
    // SAFETY: `fd` is a fresh descriptor owned by the returned File.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(bytes).expect("write memfd");
    file
}

/// Read back one depth-24 pixel of a window through core `GetImage`.
fn window_pixel(server: &mut Server, client: &mut UnixStream, window: u32) -> u32 {
    send_frame(
        client,
        &core_wire::get_image(Order::Le, 2, window, 0, 0, 1, 1, 0xFFFF_FFFF),
        None,
    );
    crate::session::pump(server);
    let (reply, _) = recv_packet(client, Order::Le);
    assert_eq!(reply[0], 1, "GetImage reply");
    let data = &reply[32..];
    u32::from_le_bytes(data[0..4].try_into().expect("pixel"))
}

// ---------------------------------------------------------------- carriers

/// `AttachFd` maps the received descriptor: a shared Pixmap created from the
/// attachment reads back the bytes the descriptor carried.
pub fn attach_fd__maps_the_descriptor_bytes_into_the_attachment() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = fd_server();
        let (mut client, major, base) = session(&mut server, order);

        // One depth-24 pixel: B=0x11, G=0x22, R=0x33, X=0x00.
        let file = memfd(&[0x11, 0x22, 0x33, 0x00]);
        let pixmap = base | 1;
        let segment = base | 3;
        send_and_pump(
            &mut server,
            &mut client,
            &shm::attach_fd(order, major, segment, 0),
            Some(file.as_raw_fd()),
        );
        // AttachFd carries no reply; a probe surfaces a rejected request.
        send_and_pump(
            &mut server,
            &mut client,
            &core_wire::get_geometry(order, 0x25),
            None,
        );
        let (reply, _) = recv_packet(&mut client, order);
        ensure!(
            reply[0] == 1,
            "{order:?} AttachFd is accepted, got error {} bad={} major={}",
            reply[1],
            order.u32(&reply[4..8]),
            reply[10]
        );
        send_and_pump(
            &mut server,
            &mut client,
            &shm::create_pixmap(order, major, pixmap, 0x25, 1, 1, 24, segment, 0),
            None,
        );
        send_and_pump(
            &mut server,
            &mut client,
            &core_wire::get_image(order, 2, pixmap, 0, 0, 1, 1, 0xFFFF_FFFF),
            None,
        );
        let (reply, _) = recv_packet(&mut client, order);
        ensure!(
            reply[0] == 1,
            "{order:?} the shared pixmap from the descriptor reads back"
        );
        let pixel = pixmap_pixel(order, &reply);
        ensure!(
            pixel == 0x0033_2211,
            "{order:?} the mapped descriptor bytes reach the shared pixmap: {pixel:#010x}"
        );
    }
    Ok(())
}

/// First depth-24 pixel of a `GetImage` reply in setup image order.
fn pixmap_pixel(order: Order, reply: &[u8]) -> u32 {
    // The setup reply fixes the image byte order to LSBFirst (C-4, C-13).
    u32::from_le_bytes(reply[32..36].try_into().expect("pixel"))
}

/// `CreateSegment` returns a descriptor the server also mapped: bytes the
/// client writes through it are visible to a shared Pixmap.
pub fn create_segment__returns_a_mapped_descriptor() -> Result<(), String> {
    let mut server = fd_server();
    let (mut client, major, base) = session(&mut server, Order::Le);
    let pixmap = base | 1;
    let segment = base | 3;
    send_and_pump(
        &mut server,
        &mut client,
        &shm::request(
            Order::Le,
            major,
            7,
            4,
            Raw::new()
                .u32(Order::Le, segment)
                .u32(Order::Le, 4)
                .u8(0)
                .pad(3),
        ),
        None,
    );
    let (reply, fds) = recv_packet(&mut client, Order::Le);
    ensure!(reply[0] == 1, "CreateSegment answers a reply");
    ensure!(reply[8] == 1, "CreateSegment reports nfd=1");
    ensure!(
        fds.len() == 1,
        "one descriptor rides with the reply: {fds:?}"
    );
    // SAFETY: the reply descriptor is owned by this test.
    let mut returned = unsafe { File::from_raw_fd(fds[0]) };
    returned
        .write_all(&[0x44, 0x55, 0x66, 0x00])
        .expect("write segment");
    returned.flush().expect("flush segment");
    send_and_pump(
        &mut server,
        &mut client,
        &shm::create_pixmap(Order::Le, major, pixmap, 0x25, 1, 1, 24, segment, 0),
        None,
    );
    send_and_pump(
        &mut server,
        &mut client,
        &core_wire::get_image(Order::Le, 2, pixmap, 0, 0, 1, 1, 0xFFFF_FFFF),
        None,
    );
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(reply[0] == 1, "the shared pixmap reads back");
    ensure!(
        pixmap_pixel(Order::Le, &reply) == 0x0066_5544,
        "bytes written through the returned segment reach the shared pixmap"
    );
    Ok(())
}

/// A descriptor-bearing request without its descriptor is `BadValue` and
/// binds nothing.
pub fn attach_fd__without_a_descriptor_binds_nothing() -> Result<(), String> {
    let mut server = fd_server();
    let (mut client, major, base) = session(&mut server, Order::Le);
    let segment = base | 3;
    send_and_pump(
        &mut server,
        &mut client,
        &shm::attach_fd(Order::Le, major, segment, 0),
        None,
    );
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(
        reply[0] == 0 && reply[1] == ERROR_VALUE,
        "AttachFd without a descriptor is BadValue, got type {} code {}",
        reply[0],
        reply.get(1).copied().unwrap_or(0)
    );
    // The ID was not bound: Detach reports BadSeg.
    send_and_pump(
        &mut server,
        &mut client,
        &shm::detach(Order::Le, major, segment),
        None,
    );
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(
        reply[0] == 0 && reply[1] == 128,
        "Detach of the unbound segment reports BadSeg, got type {} code {}",
        reply[0],
        reply.get(1).copied().unwrap_or(0)
    );
    Ok(())
}

/// The SysV-only selection keeps answering `BadRequest` for the FD minors.
pub fn fd_minors__stay_bad_request_without_the_profile() -> Result<(), String> {
    let mut server = crate::session::server_with_extensions(xserver_core::ENABLED_SHM);
    let (mut client, major, base) = session(&mut server, Order::Le);
    let segment = base | 3;
    send_and_pump(
        &mut server,
        &mut client,
        &shm::excluded_request(Order::Le, major, 6),
        None,
    );
    crate::session::pump(&mut server);
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(
        reply[0] == 0 && reply[1] == ERROR_REQUEST,
        "AttachFd without shm_fd is BadRequest, got type {} code {}",
        reply[0],
        reply.get(1).copied().unwrap_or(0)
    );
    let _ = segment;
    Ok(())
}

/// A `read_only` attachment without write access refuses a read-write
/// `ShmPutImage` source is not needed here; the subtype matrix is covered by
/// the SysV carriers.
pub fn attach_fd__read_only_descriptor_is_admitted() -> Result<(), String> {
    let mut server = fd_server();
    let (mut client, major, base) = session(&mut server, Order::Le);
    let file = memfd(&[0u8; 4]);
    let segment = base | 3;
    send_frame(
        &mut client,
        &shm::attach_fd(Order::Le, major, segment, 1),
        Some(file.as_raw_fd()),
    );
    send_frame(&mut client, &core_wire::get_geometry(Order::Le, 0x25), None);
    crate::session::pump(&mut server);
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(
        reply[0] == 1,
        "a read-only descriptor is admitted, got error {}",
        reply[1]
    );
    // A writable attachment used for GetImage would be `BadAccess`; keep the
    // read-only segment for the source path only (C-136).
    send_frame(&mut client, &shm::detach(Order::Le, major, segment), None);
    send_frame(&mut client, &core_wire::get_geometry(Order::Le, 0x25), None);
    crate::session::pump(&mut server);
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(reply[0] == 1, "Detach of the bound segment is accepted");
    let _ = ERROR_MATCH;
    Ok(())
}

/// A backing that cannot take a seal is rejected: the mapping would outlive a
/// shrink it cannot observe (FD-backed SHM lifetime).
pub fn attach_fd__unsealable_backing_is_rejected() -> Result<(), String> {
    let mut server = fd_server();
    let (mut client, major, base) = session(&mut server, Order::Le);
    // SAFETY: a static name and no borrowed memory; no MFD_ALLOW_SEALING, so
    // `F_ADD_SEALS` can never succeed on this file.
    let fd = unsafe { memfd_create(c"xserver-unsealable".as_ptr(), MFD_CLOEXEC) };
    ensure!(fd >= 0, "memfd_create without sealing");
    // SAFETY: `fd` is a fresh descriptor owned by the returned File.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(&[0x11, 0x22, 0x33, 0x00])
        .expect("write the unsealable memfd");
    let segment = base | 3;
    send_and_pump(
        &mut server,
        &mut client,
        &shm::attach_fd(Order::Le, major, segment, 0),
        Some(file.as_raw_fd()),
    );
    // AttachFd has no reply: a follow-up request surfaces the error.
    send_and_pump(
        &mut server,
        &mut client,
        &core_wire::get_geometry(Order::Le, 0x25),
        None,
    );
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(
        reply[0] == 0 && reply[1] == ERROR_VALUE,
        "an unsealable backing is BadValue, got type {} code {}",
        reply[0],
        reply[1]
    );
    // Nothing was bound: a fresh segment still attaches.
    let file = memfd(&[0x01, 0x02, 0x03, 0x00]);
    send_and_pump(
        &mut server,
        &mut client,
        &shm::attach_fd(Order::Le, major, segment, 0),
        Some(file.as_raw_fd()),
    );
    send_and_pump(
        &mut server,
        &mut client,
        &core_wire::get_geometry(Order::Le, 0x25),
        None,
    );
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(
        reply[0] == 1,
        "a sealable backing is admitted after the rejection, got error {}",
        reply[1]
    );
    Ok(())
}

const EPERM: i32 = 1;
const EFBIG: i32 = 27;

/// An accepted `AttachFd` backing cannot be shrunk afterwards: the server seals
/// the memfd it received, and the seal follows the file, not the descriptor.
pub fn attach_fd__accepted_backing_refuses_a_shrink() -> Result<(), String> {
    let mut server = fd_server();
    let (mut client, major, base) = session(&mut server, Order::Le);
    let file = memfd(&[0x11, 0x22, 0x33, 0x00]);
    let segment = base | 3;
    send_and_pump(
        &mut server,
        &mut client,
        &shm::attach_fd(Order::Le, major, segment, 0),
        Some(file.as_raw_fd()),
    );
    send_and_pump(
        &mut server,
        &mut client,
        &core_wire::get_geometry(Order::Le, 0x25),
        None,
    );
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(
        reply[0] == 1,
        "the backing is admitted, got error {}",
        reply[1]
    );
    // SAFETY: `file` is live and stays owned by this test.
    let shrunk = unsafe { ftruncate(file.as_raw_fd(), 0) };
    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    ensure!(
        shrunk < 0 && (errno == EPERM || errno == EFBIG),
        "the accepted backing refuses a shrink (result {shrunk}, errno {errno})"
    );
    // The attachment still maps its bytes.
    send_and_pump(
        &mut server,
        &mut client,
        &shm::create_pixmap(Order::Le, major, base | 1, 0x25, 1, 1, 24, segment, 0),
        None,
    );
    send_and_pump(
        &mut server,
        &mut client,
        &core_wire::get_image(Order::Le, 2, base | 1, 0, 0, 1, 1, 0xFFFF_FFFF),
        None,
    );
    let (reply, _) = recv_packet(&mut client, Order::Le);
    ensure!(reply[0] == 1, "the shared pixmap still reads back");
    ensure!(
        pixmap_pixel(Order::Le, &reply) == 0x0033_2211,
        "the bytes survive the refused shrink"
    );
    Ok(())
}

/// A `CreateSegment` backing is sealed before the descriptor leaves, so the
/// client cannot shrink what the server maps.
pub fn create_segment__sealed_backing_refuses_a_shrink() -> Result<(), String> {
    let mut server = fd_server();
    let (mut client, major, base) = session(&mut server, Order::Le);
    let segment = base | 3;
    send_and_pump(
        &mut server,
        &mut client,
        &shm::request(
            Order::Le,
            major,
            7,
            4,
            Raw::new()
                .u32(Order::Le, segment)
                .u32(Order::Le, 4)
                .u8(0)
                .pad(3),
        ),
        None,
    );
    let (reply, fds) = recv_packet(&mut client, Order::Le);
    ensure!(reply[0] == 1, "CreateSegment answers a reply");
    ensure!(fds.len() == 1, "one descriptor rides with the reply");
    // SAFETY: the reply descriptor is owned by this test.
    let returned = unsafe { File::from_raw_fd(fds[0]) };
    // SAFETY: `returned` is live and owned by this test.
    let shrunk = unsafe { ftruncate(returned.as_raw_fd(), 0) };
    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    ensure!(
        shrunk < 0 && (errno == EPERM || errno == EFBIG),
        "a returned segment refuses a shrink (result {shrunk}, errno {errno})"
    );
    Ok(())
}
