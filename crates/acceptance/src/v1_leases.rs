//! ABI major 1 live tickets across the version boundary (software-frame retirement).
//!
//! The instance comes from `xsv_create`, whose record is the public
//! `xsv_config` of the C header; this module mirrors that layout instead of
//! borrowing the library's Rust type.  Every event is parsed bytewise from
//! `xsv_next_event`, so the carrier reads exactly what a C host reads.

use std::io::Read;
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use xserver::{
    xsv_adopt_client, xsv_buffer_done_v2, xsv_create, xsv_destroy, xsv_dispatch, xsv_frame_done,
    xsv_next_event, xsv_next_event_v2, xsv_resolve_window_v2, xsv_stop, XsvConfig, XsvEvent,
    XsvInstance,
};

use crate::core_wire;
use crate::session::COOKIE;
use crate::wirebytes::Order;

const OK: u32 = 0;
/// `XSV_INVALID` (v1) and `XSV_V2_INVALID` share the numeric value 3.
const INVALID: u32 = 3;
const V2_INVALID: u32 = 3;
const XSV_PRESENTED: u32 = 1;
/// `XSV_EVENT_FRAME` on the v1 stream.
const EVENT_FRAME: u32 = 4;
const CONFIG_VERSION: u32 = 1;
const CONFIG_VERSION_EXTENSIONS: u32 = 2;
const CONFIG_V1_BYTES: u32 = 64;

/// `xsv_config` as a version-1 caller lays it out (C-26, public header order).
#[repr(C)]
struct LegacyConfig {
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

struct V1Host {
    instance: *mut XsvInstance,
    stream: UnixStream,
    base: u32,
    root: u32,
}

impl V1Host {
    /// An ABI major 1 instance from one legacy record version.
    fn create(version: u32, size: u32) -> V1Host {
        let config = LegacyConfig {
            size,
            abi_version: version,
            root_width: 64,
            root_height: 64,
            max_clients: 4,
            max_request_units: 4096,
            max_pixmap_bytes: 16 << 20,
            max_surfaces: 64,
            frame_credit: 2,
            max_leases: 64,
            max_queued_input: 8,
            max_output_bytes: 256 * 1024,
            cookie: COOKIE.as_ptr(),
            cookie_len: COOKIE.len() as u32,
            reserved: 0,
            enabled_extensions: 0,
        };
        let mut out: *mut XsvInstance = std::ptr::null_mut();
        // SAFETY: `LegacyConfig` is the header's `xsv_config` layout, and the
        // library only reads the prefix its `size` declares.
        let code =
            unsafe { xsv_create(&config as *const LegacyConfig as *const XsvConfig, &mut out) };
        assert_eq!(code, OK, "xsv_create accepts the legacy record");
        let (server_end, client_end) = UnixStream::pair().expect("socketpair");
        client_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        // SAFETY: the descriptor validates the library's adoption contract.
        let adopted = unsafe { xsv_adopt_client(out, server_end.into_raw_fd()) };
        assert_eq!(adopted, OK, "the application endpoint is adopted");
        let mut host = V1Host {
            instance: out,
            stream: client_end,
            base: 0,
            root: 0,
        };
        host.open();
        host
    }

    fn pump(&mut self) {
        for _ in 0..8 {
            assert_eq!(xsv_dispatch(self.instance, 4096), OK, "dispatch");
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        use std::io::Write;
        self.stream.write_all(bytes).expect("write request");
    }

    fn request(&mut self, bytes: &[u8]) {
        self.send(bytes);
        self.pump();
    }

    fn open(&mut self) {
        let setup = crate::session::setup_request(Order::Le, COOKIE);
        self.send(&setup);
        self.pump();
        let reply = self.read_setup();
        assert_eq!(reply[0], 1, "the v1 setup succeeds");
        let order = Order::Le;
        let vendor_len = order.u16(&reply[24..26]) as usize;
        let formats_len = reply[29] as usize;
        let screens = 40 + vendor_len.div_ceil(4) * 4 + formats_len * 8;
        self.base = order.u32(&reply[12..16]);
        self.root = order.u32(&reply[screens..screens + 4]);
    }

    fn read_setup(&mut self) -> Vec<u8> {
        let mut head = [0u8; 8];
        self.stream.read_exact(&mut head).expect("setup header");
        let units = u16::from_le_bytes([head[6], head[7]]) as usize;
        let mut packet = head.to_vec();
        let mut rest = vec![0u8; units * 4];
        self.stream.read_exact(&mut rest).expect("setup body");
        packet.extend_from_slice(&rest);
        packet
    }

    /// One v1 record, built and read bytewise: `size`/`abi_version` prefix,
    /// then the header and payload the library writes.
    fn next(&mut self, capacity: usize) -> (u32, Vec<u8>) {
        let mut storage = vec![0u64; capacity / 8 + 2];
        let bytes = storage.as_mut_ptr().cast::<u8>();
        // SAFETY: the buffer is at least eight bytes long.
        unsafe {
            (bytes as *mut u32).write_unaligned(capacity as u32);
            (bytes.add(4) as *mut u32).write_unaligned(1u32);
        }
        let code = xsv_next_event(self.instance, storage.as_mut_ptr().cast::<XsvEvent>());
        // SAFETY: the record storage is live and `capacity` bytes long.
        let raw = unsafe { std::slice::from_raw_parts(bytes, capacity) }.to_vec();
        (code, raw)
    }
}

fn u32_at(record: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        record[offset..offset + 4]
            .try_into()
            .expect("four-byte field"),
    )
}

fn u64_at(record: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        record[offset..offset + 8]
            .try_into()
            .expect("eight-byte field"),
    )
}

/// Both legacy `xsv_config` record versions yield a real v1 `FRAME` ticket:
/// the v2 entries reject it without consuming the queue or the lease, and the
/// v1 return still settles the same ticket.
pub fn legacy_v1_ticket__v2_entries_reject_and_the_v1_return_still_settles() -> Result<(), String> {
    for (version, size) in [
        (CONFIG_VERSION, CONFIG_V1_BYTES),
        (CONFIG_VERSION_EXTENSIONS, CONFIG_V1_BYTES + 4),
    ] {
        let mut host = V1Host::create(version, size);
        let window = host.base | 2;
        let child = host.base | 3;
        host.request(&core_wire::create_window(
            Order::Le,
            window,
            host.root,
            0,
            0,
            24,
            24,
            0,
            1,
            &core_wire::WindowAttributes::default(),
        ));
        host.request(&core_wire::create_window(
            Order::Le,
            child,
            window,
            0,
            0,
            8,
            8,
            0,
            1,
            &core_wire::WindowAttributes::default(),
        ));
        host.request(&core_wire::map_window(Order::Le, window));
        host.pump();

        // Drain to the first FRAME: the v1 stream carries UPSERT then FRAME.
        let mut ticket = None;
        loop {
            let (code, record) = host.next(256);
            if code != OK {
                break;
            }
            if u32_at(&record, 8) == EVENT_FRAME {
                ticket = Some((u64_at(&record, 24), u32_at(&record, 40)));
                if u32_at(&record, 56) != 1 {
                    return Err(format!(
                        "record version {version}: a v1 FRAME is BGRX8888 (1), got {}",
                        u32_at(&record, 56)
                    ));
                }
                let width = u32_at(&record, 44);
                let height = u32_at(&record, 48);
                let stride = u32_at(&record, 52);
                if (width, height, stride) != (24, 24, 96) {
                    return Err(format!(
                        "record version {version}: the v1 snapshot is {width}x{height}/{stride}"
                    ));
                }
                break;
            }
        }
        let (token, length) = ticket
            .ok_or_else(|| format!("record version {version}: the v1 stream delivered no FRAME"))?;
        if length != 24 * 24 * 4 {
            return Err(format!(
                "record version {version}: the v1 record declares {length} bytes"
            ));
        }

        // One more mapped window leaves a queued notification across the cross
        // calls, so the queue itself is checked, not only the ticket.
        let second = host.base | 4;
        host.request(&core_wire::create_window(
            Order::Le,
            second,
            host.root,
            0,
            0,
            8,
            8,
            0,
            1,
            &core_wire::WindowAttributes::default(),
        ));
        host.request(&core_wire::map_window(Order::Le, second));
        host.pump();

        // v2 entries on a v1 instance: every one is rejected.
        let mut v2_record = vec![0u64; 16];
        let v2_bytes = v2_record.as_mut_ptr().cast::<u8>();
        // SAFETY: the buffer is at least eight bytes long.
        unsafe {
            (v2_bytes as *mut u32).write_unaligned(96);
            (v2_bytes.add(4) as *mut u32).write_unaligned(2);
        }
        let read = xsv_next_event_v2(
            host.instance,
            v2_record.as_mut_ptr().cast::<xserver::XsvEventV2>(),
        );
        if read != V2_INVALID {
            return Err(format!(
                "record version {version}: a v2 read on a v1 instance returned {read}"
            ));
        }
        let settled = xsv_buffer_done_v2(host.instance, token, 1, -1);
        if settled != V2_INVALID {
            return Err(format!(
                "record version {version}: a v2 settle on a v1 instance returned {settled}"
            ));
        }
        let mut result = vec![0u64; 8];
        let result_bytes = result.as_mut_ptr().cast::<u8>();
        // SAFETY: the buffer is at least eight bytes long.
        unsafe {
            (result_bytes as *mut u32).write_unaligned(64);
            (result_bytes.add(4) as *mut u32).write_unaligned(2);
        }
        let resolved = xsv_resolve_window_v2(
            host.instance,
            result.as_mut_ptr().cast::<xserver::XsvWindowResultV2>(),
        );
        if resolved != V2_INVALID {
            return Err(format!(
                "record version {version}: a v2 resolve on a v1 instance returned {resolved}"
            ));
        }

        // The queue survived: the v1 stream still delivers the second window.
        let mut saw = false;
        loop {
            let (code, record) = host.next(256);
            if code != OK {
                break;
            }
            if u32_at(&record, 8) == EVENT_FRAME {
                let queued = u64_at(&record, 24);
                if xsv_frame_done(host.instance, queued, XSV_PRESENTED) != OK {
                    return Err(format!(
                        "record version {version}: a v1 ticket did not settle"
                    ));
                }
            }
            saw = true;
        }
        if !saw {
            return Err(format!(
                "record version {version}: the cross calls consumed the queue"
            ));
        }
        // The rejected v2 settle consumed nothing: the same v1 ticket settles.
        if xsv_frame_done(host.instance, token, XSV_PRESENTED) != OK {
            return Err(format!(
                "record version {version}: the cross calls consumed the v1 ticket"
            ));
        }
        if xsv_frame_done(host.instance, token, XSV_PRESENTED) != 6 {
            return Err(format!(
                "record version {version}: a settled v1 ticket is not NOT_FOUND"
            ));
        }
        assert_eq!(xsv_stop(host.instance), OK, "stop");
        assert_eq!(xsv_destroy(host.instance), OK, "destroy");
        let _ = INVALID;
    }
    Ok(())
}
