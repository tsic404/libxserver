//! Local-session harness for core-session acceptance. Request and reply bytes are built
//! and inspected here with independent field offsets, never with libxserver
//! codecs.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::thread::sleep;
use std::time::{Duration, Instant};

use xserver_core::{xc_misc_extension, ExtensionRegistry, Server, ServerConfig};

use crate::wirebytes::{Order, Raw};

pub const COOKIE: &[u8] = b"acceptance-cookie";

pub fn default_server() -> Server {
    Server::new(ServerConfig::new(COOKIE)).expect("default profile starts")
}

pub fn test_server() -> Server {
    Server::new(ServerConfig::new(COOKIE).with_test_extension()).expect("test profile starts")
}

/// An `xc-misc` profile with the default allocation and output bound.
pub fn xc_misc_server() -> Server {
    xc_misc_server_with(0x0003_FFFF, 256 * 1024)
}

/// An `xc-misc` profile with an explicit allocation mask and output bound.
pub fn xc_misc_server_with(xid_mask: u32, max_output_bytes: usize) -> Server {
    xc_misc_server_with_limits(xid_mask, max_output_bytes, 64 * 1024 * 1024)
}

/// An `xc-misc` profile with explicit allocation, output, and pixel bounds.
pub fn xc_misc_server_with_limits(
    xid_mask: u32,
    max_output_bytes: usize,
    max_pixmap_bytes: usize,
) -> Server {
    let mut registry = ExtensionRegistry::new();
    registry
        .register(xc_misc_extension())
        .expect("XC-MISC descriptor is complete");
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.xid_mask = xid_mask;
    config.limits.max_output_bytes = max_output_bytes;
    config.limits.max_pixmap_bytes = max_pixmap_bytes;
    Server::new(config).expect("xc-misc profile starts")
}

/// Discover `XC-MISC` and return its dynamically allocated major opcode.
pub fn xc_misc_major(client: &mut Client, server: &mut Server, order: Order) -> Result<u8, String> {
    let reply = client.roundtrip(server, &query_extension_request(order, b"XC-MISC"));
    if reply[0] != 1 || reply[8] != 1 {
        return Err(format!("{order:?} XC-MISC was not present"));
    }
    let major = reply[9];
    if !(128..=255).contains(&major) {
        return Err(format!("{order:?} XC-MISC major {major} outside 128-255"));
    }
    if reply[10] != 0 || reply[11] != 0 {
        return Err(format!("{order:?} XC-MISC reported event/error bases"));
    }
    Ok(major)
}

/// `QueryExtension` for an exact name (C-10).
pub fn query_extension_request(order: Order, name: &[u8]) -> Vec<u8> {
    let padded = (4 - name.len() % 4) % 4;
    let units = (8 + name.len() + padded) / 4;
    Raw::new()
        .u8(98)
        .u8(0)
        .u16(order, units as u16)
        .u16(order, name.len() as u16)
        .u16(order, 0)
        .raw(name)
        .pad(padded)
        .done()
}

/// `ListExtensions` with its fixed one-unit frame.
pub fn list_extensions_request(order: Order) -> Vec<u8> {
    Raw::new().u8(99).u8(0).u16(order, 1).done()
}

pub fn pump(server: &mut Server) {
    server.run_until_idle();
}

/// Drive the embedded product loop the way a host calls `xsv_dispatch`:
/// budgeted `Server::dispatch` passes without `run_until_idle`'s reap pass.
pub fn pump_dispatch(server: &mut Server) {
    for _ in 0..64 {
        let _ = server.dispatch(4096);
    }
}

pub fn setup_request(order: Order, cookie: &[u8]) -> Vec<u8> {
    let name = b"MIT-MAGIC-COOKIE-1";
    let order_byte = match order {
        Order::Le => b'l',
        Order::Be => b'B',
    };
    Raw::new()
        .u8(order_byte)
        .u8(0)
        .u16(order, 11)
        .u16(order, 0)
        .u16(order, name.len() as u16)
        .u16(order, cookie.len() as u16)
        .u16(order, 0)
        .raw(name)
        .pad((4 - name.len() % 4) % 4)
        .raw(cookie)
        .pad((4 - cookie.len() % 4) % 4)
        .done()
}

pub struct Client {
    stream: UnixStream,
    pub order: Order,
    pub setup: Vec<u8>,
    pub setup_status: u8,
    pub base: u32,
    pub mask: u32,
    pub root: u32,
    pub width: u16,
    pub height: u16,
    pub max_request_units: u16,
    pub image_byte_order: u8,
    pub bitmap_bit_order: u8,
    /// Screen's default colormap and the advertised black/white pixels (C-52).
    pub default_colormap: u32,
    pub white_pixel: u32,
    pub black_pixel: u32,
    /// Bytes already read from the stream while checking for pending data.
    pending: Vec<u8>,
    /// Events read while waiting for a reply; delivered before new bytes.
    buffered_events: Vec<Vec<u8>>,
    /// Requests sent after setup; the next one carries this sequence (C-6).
    pub requests: u32,
}

impl Client {
    pub fn connect(server: &mut Server, order: Order) -> Self {
        Self::open(server, order, COOKIE).expect("setup succeeds")
    }

    pub fn open(server: &mut Server, order: Order, cookie: &[u8]) -> Result<Self, String> {
        Self::open_driven(server, order, cookie, pump)
    }

    pub fn open_driven(
        server: &mut Server,
        order: Order,
        cookie: &[u8],
        drive: fn(&mut Server),
    ) -> Result<Self, String> {
        let (server_end, mut client_end) = UnixStream::pair().map_err(|error| error.to_string())?;
        client_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        server
            .adopt(server_end)
            .map_err(|error| format!("adopt: {error}"))?;
        client_end
            .write_all(&setup_request(order, cookie))
            .map_err(|error| format!("write setup: {error}"))?;
        drive(server);
        let mut head = [0u8; 8];
        read_exact(&mut client_end, &mut head).map_err(|error| format!("setup header: {error}"))?;
        let units = order.u16(&head[6..8]);
        let mut setup = head.to_vec();
        let mut rest = vec![0u8; units as usize * 4];
        read_exact(&mut client_end, &mut rest).map_err(|error| format!("setup body: {error}"))?;
        setup.extend_from_slice(&rest);
        let mut client = Self {
            stream: client_end,
            order,
            setup,
            setup_status: head[0],
            base: 0,
            mask: 0,
            root: 0,
            width: 0,
            height: 0,
            max_request_units: 0,
            image_byte_order: 0,
            bitmap_bit_order: 0,
            default_colormap: 0,
            white_pixel: 0,
            black_pixel: 0,
            pending: Vec::new(),
            buffered_events: Vec::new(),
            requests: 0,
        };
        if head[0] == 1 {
            client
                .parse_setup_success()
                .map_err(|error| error.to_string())?;
        }
        Ok(client)
    }

    fn parse_setup_success(&mut self) -> Result<(), String> {
        let bytes = &self.setup;
        let order = self.order;
        if bytes.len() < 40 {
            return Err("short setup success".into());
        }
        if order.u16(&bytes[2..4]) != 11 || order.u16(&bytes[4..6]) != 0 {
            return Err("setup protocol version is not 11.0".into());
        }
        self.base = order.u32(&bytes[12..16]);
        self.mask = order.u32(&bytes[16..20]);
        self.max_request_units = order.u16(&bytes[26..28]);
        self.image_byte_order = bytes[30];
        self.bitmap_bit_order = bytes[31];
        let vendor_len = order.u16(&bytes[24..26]) as usize;
        let formats_len = bytes[29] as usize;
        let vendor_start = 40;
        let formats_start = vendor_start + align4(vendor_len);
        let screens_start = formats_start + formats_len * 8;
        if bytes.len() < screens_start + 40 {
            return Err("short setup screen".into());
        }
        self.root = order.u32(&bytes[screens_start..screens_start + 4]);
        self.width = order.u16(&bytes[screens_start + 20..screens_start + 22]);
        self.height = order.u16(&bytes[screens_start + 22..screens_start + 24]);
        self.default_colormap = order.u32(&bytes[screens_start + 4..screens_start + 8]);
        self.white_pixel = order.u32(&bytes[screens_start + 8..screens_start + 12]);
        self.black_pixel = order.u32(&bytes[screens_start + 12..screens_start + 16]);
        Ok(())
    }

    pub fn xid(&self, index: u32) -> u32 {
        self.base | index
    }

    pub fn send(&mut self, bytes: &[u8]) {
        self.requests = self.requests.wrapping_add(1);
        self.stream.write_all(bytes).expect("write request");
    }

    /// The sequence number the request just sent carries (C-6).
    pub fn sequence(&self) -> u16 {
        (self.requests & 0xFFFF) as u16
    }

    pub fn send_and_pump(&mut self, server: &mut Server, bytes: &[u8]) {
        self.send(bytes);
        pump(server);
    }

    pub fn roundtrip(&mut self, server: &mut Server, bytes: &[u8]) -> Vec<u8> {
        self.send_and_pump(server, bytes);
        self.packet()
    }

    /// Send a request and return its reply or error, keeping any event that
    /// arrives first for the caller.
    pub fn roundtrip_reply(&mut self, server: &mut Server, bytes: &[u8]) -> Vec<u8> {
        self.send_and_pump(server, bytes);
        loop {
            let packet = self.packet();
            if packet[0] == 1 || packet[0] == 0 {
                return packet;
            }
            self.buffer_event(packet);
        }
    }

    /// The next event: buffered first, then the socket.
    pub fn next_event(&mut self) -> Vec<u8> {
        if !self.buffered_events.is_empty() {
            return self.buffered_events.remove(0);
        }
        self.packet()
    }

    pub fn packet(&mut self) -> Vec<u8> {
        let mut head = [0u8; 8];
        self.read_exact_bytes(&mut head)
            .expect("read packet header");
        let kind = head[0];
        let mut packet = head.to_vec();
        let rest = if kind == 1 {
            24 + self.order.u32(&head[4..8]) as usize * 4
        } else if kind == 35 {
            24 + self.order.u32(&head[4..8]) as usize * 4
        } else {
            24
        };
        let mut body = vec![0u8; rest];
        self.read_exact_bytes(&mut body).expect("read packet body");
        packet.extend_from_slice(&body);
        packet
    }

    pub fn event(&mut self) -> Vec<u8> {
        if !self.buffered_events.is_empty() {
            return self.buffered_events.remove(0);
        }
        let mut bytes = vec![0u8; 32];
        self.read_exact_bytes(&mut bytes).expect("read event");
        bytes
    }

    /// Read one Generic Event: 32 bytes plus the declared trailing units.
    pub fn generic_event(&mut self) -> Vec<u8> {
        if !self.buffered_events.is_empty() {
            let mut bytes = self.buffered_events.remove(0);
            let units = self.order.u32(&bytes[4..8]) as usize;
            let total = 32 + units * 4;
            if bytes.len() < total {
                let mut rest = vec![0u8; total - bytes.len()];
                self.read_exact_bytes(&mut rest).expect("read event body");
                bytes.extend_from_slice(&rest);
            }
            return bytes;
        }
        let mut bytes = vec![0u8; 32];
        self.read_exact_bytes(&mut bytes).expect("read event");
        let units = self.order.u32(&bytes[4..8]) as usize;
        let total = 32 + units * 4;
        if total > 32 {
            let mut rest = vec![0u8; total - 32];
            self.read_exact_bytes(&mut rest).expect("read event body");
            bytes.extend_from_slice(&rest);
        }
        bytes
    }

    /// Preserve one ordinary event read while synchronizing on a reply.
    pub fn buffer_event(&mut self, bytes: Vec<u8>) {
        self.buffered_events.push(bytes);
    }

    fn read_exact_bytes(&mut self, out: &mut [u8]) -> std::io::Result<()> {
        let mut filled = 0;
        if !self.pending.is_empty() {
            let take = out.len().min(self.pending.len());
            out[..take].copy_from_slice(&self.pending[..take]);
            self.pending.drain(..take);
            filled = take;
        }
        read_exact(&mut self.stream, &mut out[filled..])
    }

    /// Read any bytes already waiting on the socket into `pending`.
    fn fill_pending(&mut self) {
        self.stream.set_nonblocking(true).expect("set nonblocking");
        let mut buffer = [0u8; 4096];
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => self.pending.extend_from_slice(&buffer[..count]),
                Err(error)
                    if error.kind() == ErrorKind::WouldBlock
                        || error.kind() == ErrorKind::TimedOut =>
                {
                    break
                }
                Err(_) => break,
            }
        }
        self.stream
            .set_nonblocking(false)
            .expect("restore blocking");
    }

    /// Read one event while pumping. A disconnect-driven notification can
    /// arrive after the current dispatch pass, so the caller cannot assume a
    /// single `run_until_idle` delivered it.
    pub fn wait_event(&mut self, server: &mut Server) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut bytes = vec![0u8; 32];
        let mut filled = 0;
        loop {
            server.run_until_idle();
            self.stream
                .set_read_timeout(Some(Duration::from_millis(10)))
                .expect("set event timeout");
            while filled < bytes.len() {
                match self.stream.read(&mut bytes[filled..]) {
                    Ok(0) => panic!("connection closed while waiting for an event"),
                    Ok(count) => filled += count,
                    Err(error)
                        if error.kind() == ErrorKind::WouldBlock
                            || error.kind() == ErrorKind::TimedOut =>
                    {
                        break;
                    }
                    Err(error) => panic!("read event: {error}"),
                }
            }
            if filled == bytes.len() {
                self.stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .expect("restore event timeout");
                return bytes;
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for an event");
            }
            sleep(Duration::from_millis(2));
        }
    }

    pub fn eof(&mut self) -> bool {
        if !self.pending.is_empty() {
            return false;
        }
        let mut byte = [0u8; 1];
        matches!(self.stream.read(&mut byte), Ok(0))
    }
}

impl Order {
    pub fn u16(self, bytes: &[u8]) -> u16 {
        let pair = [bytes[0], bytes[1]];
        match self {
            Order::Le => u16::from_le_bytes(pair),
            Order::Be => u16::from_be_bytes(pair),
        }
    }

    pub fn u32(self, bytes: &[u8]) -> u32 {
        let four = [bytes[0], bytes[1], bytes[2], bytes[3]];
        match self {
            Order::Le => u32::from_le_bytes(four),
            Order::Be => u32::from_be_bytes(four),
        }
    }
}

fn read_exact(stream: &mut UnixStream, bytes: &mut [u8]) -> std::io::Result<()> {
    let mut filled = 0;
    while filled < bytes.len() {
        match stream.read(&mut bytes[filled..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "connection closed",
                ))
            }
            Ok(count) => filled += count,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn align4(value: usize) -> usize {
    value.div_ceil(4) * 4
}

/// Error payload decoded from a 32-byte error envelope.
#[derive(Debug)]
pub struct ErrorPacket {
    pub code: u8,
    pub sequence: u16,
    pub bad_value: u32,
    pub major: u8,
    pub minor: u16,
}

pub fn parse_error(order: Order, bytes: &[u8]) -> ErrorPacket {
    assert_eq!(bytes.len(), 32, "error envelope is 32 bytes");
    assert_eq!(bytes[0], 0, "error type");
    ErrorPacket {
        code: bytes[1],
        sequence: order.u16(&bytes[2..4]),
        bad_value: order.u32(&bytes[4..8]),
        minor: order.u16(&bytes[8..10]),
        major: bytes[10],
    }
}

/// A profile registry built from the host's selection bits, before service.
pub fn server_with_extensions(enabled: u32) -> Server {
    server_with_extensions_embedded(enabled, false)
}

/// The same selected profile behind the embedded host drive loop.
pub fn server_with_extensions_embedded(enabled: u32, embedded: bool) -> Server {
    let descriptors =
        xserver_core::profile::select(enabled).expect("linked selection is available");
    let mut registry = ExtensionRegistry::new();
    for descriptor in descriptors {
        registry
            .register(descriptor)
            .expect("selected descriptor is complete");
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.embedded = embedded;
    Server::new(config).expect("selected profile starts")
}

/// Send one request that must fail and decode its 32-byte error envelope.
pub fn expect_error(client: &mut Client, server: &mut Server, request: &[u8]) -> ErrorPacket {
    client.send_and_pump(server, request);
    let packet = client.packet();
    let error = parse_error(client.order, &packet);
    // The rejection must name the request that caused it (C-6).
    assert_eq!(
        error.sequence,
        client.sequence(),
        "error sequence does not match the rejected request"
    );
    error
}

/// Discover one extension name and return `(major, first_event, first_error)`.
pub fn extension_identity(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    name: &[u8],
) -> Option<(u8, u8, u8)> {
    let reply = client.roundtrip(server, &query_extension_request(order, name));
    if reply[0] != 1 || reply[8] != 1 {
        return None;
    }
    Some((reply[9], reply[10], reply[11]))
}

impl Client {
    /// Whether the connection already holds unread bytes (an event or error).
    pub fn has_pending(&mut self) -> bool {
        if !self.buffered_events.is_empty() {
            return true;
        }
        if self.pending.is_empty() {
            self.fill_pending();
        }
        !self.pending.is_empty()
    }
}
