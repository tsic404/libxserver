//! Desktop bridge library wire surface (C-X07-ADMIT, C-X07-XWIRE).
//!
//! The desktop bridge itself (offers, transfer IDs, deadlines and results)
//! belongs to the Seatloom domain host (`tsic404/seatloom`); this module
//! drives only the library boundary of an ABI major 2 instance enabled with
//! `core_modern | present_software` (bits 0 and 3, mask `0x9`).  Requests,
//! replies and events are assembled and decoded from fixed X11 offsets, never
//! with the server's own codecs.

use std::io::{Read, Write};
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use xserver::{
    xsv_adopt_client_v2, xsv_create_v2, xsv_destroy, xsv_dispatch, xsv_stop, XsvCreateConfigV2,
    XsvInstance,
};
use xserver_core::{PROFILE_CORE_MODERN, PROFILE_PRESENT_SOFTWARE};

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::present;
use crate::session::{self, ErrorPacket, COOKIE};
use crate::wirebytes::{Order, Raw};
use crate::xfixes_damage_wire as xfixes;

const BRIDGE_PROFILES: u64 = PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE;
const ROLE_APPLICATION: u32 = 1;
const V2_OK: u32 = 0;
const BIG_REQUESTS_MAX_UNITS: u32 = 1_048_576;
const CONVERT_SELECTION: u8 = 24;
const CHANGE_PROPERTY: u8 = 18;

fn config(profiles: u64, root: u16, max_bytes: u32, max_output_bytes: u32) -> XsvCreateConfigV2 {
    let mut config: XsvCreateConfigV2 = unsafe { std::mem::zeroed() };
    config.size = std::mem::size_of::<XsvCreateConfigV2>() as u32;
    config.abi_version = 2;
    config.root_width = u32::from(root);
    config.root_height = u32::from(root);
    config.max_clients = 16;
    config.max_windows = 128;
    config.max_pixmaps = 64;
    config.max_bytes = max_bytes;
    config.max_pending_events = 64;
    config.max_fds = 64;
    config.max_xwm_resources = 64;
    config.max_output_bytes = max_output_bytes;
    config.cookie_len = COOKIE.len() as u32;
    config.enabled_profiles = profiles;
    config.max_buffer_bytes = 1 << 20;
    config.cookie = COOKIE.as_ptr();
    config
}

struct World {
    instance: *mut XsvInstance,
}

impl World {
    fn create(
        profiles: u64,
        root: u16,
        max_bytes: u32,
        max_output_bytes: u32,
    ) -> Result<World, u32> {
        let config = config(profiles, root, max_bytes, max_output_bytes);
        let mut out: *mut XsvInstance = std::ptr::null_mut();
        let code = xsv_create_v2(&config, &mut out);
        if code == V2_OK {
            assert!(!out.is_null(), "successful create returned no instance");
            Ok(World { instance: out })
        } else {
            assert!(out.is_null(), "failed create returned an instance");
            Err(code)
        }
    }

    fn open(profiles: u64) -> World {
        World::create(profiles, 96, 1 << 20, 1 << 20).expect("bridge profile starts")
    }

    fn pump(&self) {
        for _ in 0..64 {
            assert_eq!(xsv_dispatch(self.instance, 4096), V2_OK, "dispatch");
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let stop = xsv_stop(self.instance);
        let destroy = xsv_destroy(self.instance);
        if !std::thread::panicking() {
            assert_eq!(stop, V2_OK, "stop");
            assert_eq!(destroy, V2_OK, "destroy");
        }
    }
}

struct App {
    stream: UnixStream,
    order: Order,
    base: u32,
    root: u32,
    requests: u32,
    buffered: Vec<Vec<u8>>,
}

impl App {
    fn adopt(world: &World, order: Order) -> App {
        let (server_end, mut client_end) = UnixStream::pair().expect("socketpair");
        client_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        assert_eq!(
            xsv_adopt_client_v2(world.instance, server_end.into_raw_fd(), ROLE_APPLICATION),
            V2_OK,
            "adopt application connection"
        );
        client_end
            .write_all(&session::setup_request(order, COOKIE))
            .expect("write setup");
        world.pump();
        let mut head = [0u8; 8];
        client_end.read_exact(&mut head).expect("setup header");
        assert_eq!(head[0], 1, "setup status {}", head[0]);
        let units = order.u16(&head[6..8]) as usize;
        let mut setup = head.to_vec();
        let mut rest = vec![0u8; units * 4];
        client_end.read_exact(&mut rest).expect("setup body");
        setup.extend_from_slice(&rest);
        let base = order.u32(&setup[12..16]);
        let vendor_len = order.u16(&setup[24..26]) as usize;
        let format_count = setup[29] as usize;
        let screens = 40 + vendor_len.div_ceil(4) * 4 + format_count * 8;
        let root = order.u32(&setup[screens..screens + 4]);
        App {
            stream: client_end,
            order,
            base,
            root,
            requests: 0,
            buffered: Vec::new(),
        }
    }

    fn xid(&self, index: u32) -> u32 {
        self.base | index
    }

    fn last_sequence(&self) -> u16 {
        (self.requests & 0xFFFF) as u16
    }

    fn send(&mut self, bytes: &[u8]) {
        self.requests = self.requests.wrapping_add(1);
        self.stream.write_all(bytes).expect("write request");
    }

    fn send_and_pump(&mut self, world: &World, bytes: &[u8]) {
        self.send(bytes);
        world.pump();
    }

    fn next_packet(&mut self) -> Result<Vec<u8>, String> {
        let mut head = [0u8; 8];
        self.stream
            .read_exact(&mut head)
            .map_err(|error| format!("read packet header: {error}"))?;
        let kind = head[0] & 0x7F;
        let body = if kind == 1 || head[0] == 35 {
            24 + self.order.u32(&head[4..8]) as usize * 4
        } else {
            24
        };
        let mut packet = head.to_vec();
        if body > 0 {
            let mut rest = vec![0u8; body];
            self.stream
                .read_exact(&mut rest)
                .map_err(|error| format!("read packet body: {error}"))?;
            packet.extend_from_slice(&rest);
        }
        Ok(packet)
    }

    fn roundtrip(&mut self, world: &World, request: &[u8]) -> Result<Vec<u8>, String> {
        self.send_and_pump(world, request);
        loop {
            let packet = self.next_packet()?;
            match packet[0] {
                1 => return Ok(packet),
                0 => {
                    let error = session::parse_error(self.order, &packet);
                    return Err(format!(
                        "unexpected X error {} major {} minor {} bad {:#x}",
                        error.code, error.major, error.minor, error.bad_value
                    ));
                }
                _ => self.buffered.push(packet),
            }
        }
    }

    fn send_large_and_pump(&mut self, world: &World, bytes: &[u8]) {
        self.requests = self.requests.wrapping_add(1);
        for chunk in bytes.chunks(16 * 1024) {
            self.stream.write_all(chunk).expect("write large request");
            world.pump();
        }
    }

    fn read_exact_pumping(&mut self, world: &World, buffer: &mut [u8]) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut filled = 0;
        while filled < buffer.len() {
            match self.stream.read(&mut buffer[filled..]) {
                Ok(0) => return Err("unexpected eof".to_string()),
                Ok(count) => filled += count,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        || error.kind() == std::io::ErrorKind::TimedOut =>
                {
                    if Instant::now() >= deadline {
                        return Err("timed out waiting for a large reply".to_string());
                    }
                    world.pump();
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    }

    fn roundtrip_large(&mut self, world: &World, request: &[u8]) -> Result<Vec<u8>, String> {
        self.send_large_and_pump(world, request);
        self.stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .map_err(|error| error.to_string())?;
        let result = (|| {
            let mut head = [0u8; 8];
            self.read_exact_pumping(world, &mut head)?;
            let kind = head[0] & 0x7F;
            ensure!(kind == 1, "expected a reply, got packet type {kind}");
            let units = self.order.u32(&head[4..8]) as usize;
            let mut packet = head.to_vec();
            let mut rest = vec![0u8; 24 + units * 4];
            self.read_exact_pumping(world, &mut rest)?;
            packet.extend_from_slice(&rest);
            Ok(packet)
        })();
        self.stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|error| error.to_string())?;
        result
    }

    fn expect_error(&mut self, world: &World, request: &[u8]) -> Result<ErrorPacket, String> {
        self.send_and_pump(world, request);
        loop {
            let packet = self.next_packet()?;
            match packet[0] {
                0 => return Ok(session::parse_error(self.order, &packet)),
                1 => return Err("an error was expected but a reply arrived".to_string()),
                _ => self.buffered.push(packet),
            }
        }
    }

    fn next_event(&mut self, world: &World) -> Result<Vec<u8>, String> {
        if !self.buffered.is_empty() {
            return Ok(self.buffered.remove(0));
        }
        world.pump();
        let mut bytes = vec![0u8; 32];
        self.stream
            .read_exact(&mut bytes)
            .map_err(|error| format!("read event: {error}"))?;
        Ok(bytes)
    }

    fn expect_no_event(&mut self, world: &World) -> Result<(), String> {
        if let Some(event) = self.buffered.first() {
            return Err(format!("unexpected event {} arrived", event[0]));
        }
        let reply = self.roundtrip(world, &core_wire::get_geometry(self.order, self.root))?;
        ensure!(reply[0] == 1, "GetGeometry did not reply");
        if let Some(event) = self.buffered.first() {
            return Err(format!(
                "unexpected event {} arrived before the sync reply",
                event[0]
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct ExtensionInfo {
    present: bool,
    major: u8,
    event_base: u8,
    error_base: u8,
}

fn query_extension(app: &mut App, world: &World, name: &[u8]) -> Result<ExtensionInfo, String> {
    let order = app.order;
    let reply = app.roundtrip(world, &session::query_extension_request(order, name))?;
    ensure!(
        reply.len() == 32,
        "QueryExtension reply length {}",
        reply.len()
    );
    Ok(ExtensionInfo {
        present: reply[8] != 0,
        major: reply[9],
        event_base: reply[10],
        error_base: reply[11],
    })
}

fn list_extensions(app: &mut App, world: &World) -> Result<Vec<String>, String> {
    let order = app.order;
    let reply = app.roundtrip(world, &session::list_extensions_request(order))?;
    ensure!(reply[0] == 1, "ListExtensions did not reply");
    let count = reply[1] as usize;
    let mut names = Vec::with_capacity(count);
    let mut offset = 32;
    for _ in 0..count {
        ensure!(offset < reply.len(), "ListExtensions reply was truncated");
        let length = reply[offset] as usize;
        ensure!(
            offset + 1 + length <= reply.len(),
            "ListExtensions name was truncated"
        );
        let name = String::from_utf8(reply[offset + 1..offset + 1 + length].to_vec())
            .map_err(|_| "extension name is not UTF-8".to_string())?;
        names.push(name);
        offset += 1 + length;
    }
    Ok(names)
}

fn create_window(app: &mut App, world: &World, window: u32, event_mask: u32) {
    let order = app.order;
    let root = app.root;
    let mut attributes = WindowAttributes::default();
    if event_mask != 0 {
        attributes.event_mask = Some(event_mask);
    }
    app.send_and_pump(
        world,
        &core_wire::create_window(
            order,
            window,
            root,
            0,
            0,
            16,
            16,
            0,
            core_wire::INPUT_OUTPUT,
            &attributes,
        ),
    );
}

fn select_property_change(app: &mut App, world: &World, window: u32) {
    let order = app.order;
    let attributes = WindowAttributes {
        event_mask: Some(core_wire::EVENT_MASK_PROPERTY_CHANGE),
        ..WindowAttributes::default()
    };
    app.send_and_pump(
        world,
        &core_wire::change_window_attributes(order, window, &attributes),
    );
}

fn intern(app: &mut App, world: &World, name: &[u8]) -> Result<u32, String> {
    let order = app.order;
    let reply = app.roundtrip(world, &core_wire::intern_atom(order, false, name))?;
    ensure!(reply[0] == 1, "InternAtom did not reply");
    Ok(core_wire::parse_intern_atom_reply(order, &reply))
}

fn negotiate_xfixes(app: &mut App, world: &World, major: u8) -> Result<(), String> {
    let order = app.order;
    let reply = app.roundtrip(world, &xfixes::query_version(order, major, 0, 2, 0))?;
    ensure!(reply[0] == 1, "XFIXES QueryVersion did not reply");
    let negotiated = xfixes::parse_version32(order, &reply);
    ensure!(
        negotiated == (2, 0),
        "XFIXES negotiated {}.{}",
        negotiated.0,
        negotiated.1
    );
    Ok(())
}

fn enable_big_requests(app: &mut App, world: &World) -> Result<(), String> {
    let info = query_extension(app, world, b"BIG-REQUESTS")?;
    ensure!(
        info.present && info.major >= 128,
        "BIG-REQUESTS is not advertised"
    );
    let major = info.major;
    let order = app.order;
    let request = Raw::new().u8(major).u8(0).u16(order, 1).done();
    let reply = app.roundtrip(world, &request)?;
    ensure!(reply[0] == 1, "BIG-REQUESTS Enable did not reply");
    let maximum = order.u32(&reply[8..12]);
    ensure!(
        maximum == BIG_REQUESTS_MAX_UNITS,
        "BIG-REQUESTS advertised {maximum} units"
    );
    Ok(())
}

fn big_request(order: Order, opcode: u8, data: u8, body: &[u8]) -> Vec<u8> {
    let mut padded = body.to_vec();
    while !padded.len().is_multiple_of(4) {
        padded.push(0);
    }
    let units = 2 + padded.len() / 4;
    let mut bytes = vec![opcode, data];
    bytes.extend_from_slice(&order.put_u16(0));
    bytes.extend_from_slice(&order.put_u32(units as u32));
    bytes.extend_from_slice(&padded);
    bytes
}

fn big_change_property(
    order: Order,
    mode: u8,
    window: u32,
    property: u32,
    type_atom: u32,
    format: u8,
    data: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(24 + data.len());
    body.extend_from_slice(&order.put_u32(window));
    body.extend_from_slice(&order.put_u32(property));
    body.extend_from_slice(&order.put_u32(type_atom));
    body.push(format);
    body.extend_from_slice(&[0, 0, 0]);
    let count = data.len() / (usize::from(format) / 8);
    body.extend_from_slice(&order.put_u32(count as u32));
    body.extend_from_slice(data);
    big_request(order, 18, mode, &body)
}

fn set_owner(app: &mut App, world: &World, window: u32, selection: u32, time: u32) {
    let order = app.order;
    app.send_and_pump(
        world,
        &core_wire::set_selection_owner(order, window, selection, time),
    );
}

fn get_owner(app: &mut App, world: &World, selection: u32) -> Result<u32, String> {
    let order = app.order;
    let reply = app.roundtrip(world, &core_wire::get_selection_owner(order, selection))?;
    ensure!(reply[0] == 1, "GetSelectionOwner did not reply");
    Ok(core_wire::parse_selection_owner(order, &reply))
}

fn next_selection_event(
    app: &mut App,
    world: &World,
    event_base: u8,
) -> Result<xfixes::SelectionEvent, String> {
    let order = app.order;
    let bytes = app.next_event(world)?;
    ensure!(
        bytes[0] == event_base,
        "unexpected event type {} instead of XFIXES base {event_base}",
        bytes[0]
    );
    Ok(xfixes::parse_selection_event(order, &bytes))
}

fn read_property(
    app: &mut App,
    world: &World,
    window: u32,
    property: u32,
) -> Result<core_wire::PropertyReply, String> {
    let order = app.order;
    let reply = app.roundtrip(
        world,
        &core_wire::get_property(order, false, window, property, 0, 0, 65_536),
    )?;
    ensure!(reply[0] == 1, "GetProperty did not reply");
    Ok(core_wire::parse_get_property_reply(order, &reply))
}

fn read_large_property(
    app: &mut App,
    world: &World,
    window: u32,
    property: u32,
    long_length: u32,
) -> Result<core_wire::PropertyReply, String> {
    let order = app.order;
    let reply = app.roundtrip_large(
        world,
        &core_wire::get_property(order, false, window, property, 0, 0, long_length),
    )?;
    ensure!(reply[0] == 1, "large GetProperty did not reply");
    Ok(core_wire::parse_get_property_reply(order, &reply))
}

fn expect_new_value(
    app: &mut App,
    world: &World,
    window: u32,
    property: u32,
) -> Result<(), String> {
    let order = app.order;
    let event = app.next_event(world).map_err(|error| {
        format!("expected PropertyNotify(NewValue) for {property}, got no event: {error}")
    })?;
    let notice = core_wire::parse_property_notify(order, &event);
    ensure!(
        notice.window == window
            && notice.atom == property
            && notice.state == core_wire::PROPERTY_NEW_VALUE
            && notice.time > 0,
        "expected PropertyNotify(NewValue) for {property}, got {notice:?}"
    );
    Ok(())
}

fn expect_deleted(app: &mut App, world: &World, window: u32, property: u32) -> Result<(), String> {
    let order = app.order;
    let event = app.next_event(world).map_err(|error| {
        format!("expected PropertyNotify(Deleted) for {property}, got no event: {error}")
    })?;
    let notice = core_wire::parse_property_notify(order, &event);
    ensure!(
        notice.window == window
            && notice.atom == property
            && notice.state == core_wire::PROPERTY_DELETE
            && notice.time > 0,
        "expected PropertyNotify(Deleted) for {property}, got {notice:?}"
    );
    Ok(())
}

fn expect_empty_property(
    app: &mut App,
    world: &World,
    window: u32,
    property: u32,
    context: &str,
) -> Result<(), String> {
    let value = read_property(app, world, window, property)?;
    ensure!(
        value.type_atom == 0 && value.format == 0 && value.value_len == 0 && value.value.is_empty(),
        "{context}: property stayed present as {value:?}"
    );
    Ok(())
}

/// Desktop bridge library wire: bits 0 and 3 are admitted together, reserved
/// bit 9 is rejected, and `enabled_profiles = 0` stays core-only.
pub fn bridge_profiles__admit_wire_bits_and_keep_core_only() -> Result<(), String> {
    for invalid in [1u64 << 9, (1u64 << 9) | BRIDGE_PROFILES, 1u64 << 31] {
        ensure!(
            World::create(invalid, 96, 1 << 20, 1 << 20).is_err(),
            "reserved profile mask {invalid:#x} was admitted"
        );
    }

    for order in [Order::Le, Order::Be] {
        let world = World::open(0);
        let mut app = App::adopt(&world, order);
        let names = list_extensions(&mut app, &world)?;
        ensure!(
            names.is_empty(),
            "{order:?} core-only instance advertised {names:?}"
        );
        for name in [
            b"BIG-REQUESTS".as_slice(),
            b"DAMAGE",
            b"Generic Event Extension",
            b"Present",
            b"XFIXES",
        ] {
            let info = query_extension(&mut app, &world, name)?;
            ensure!(
                !info.present && info.major == 0 && info.event_base == 0 && info.error_base == 0,
                "{order:?} {} leaked into the core-only profile",
                String::from_utf8_lossy(name)
            );
        }
        let reply = app.roundtrip(&world, &core_wire::get_geometry(order, app.root))?;
        ensure!(reply[0] == 1, "{order:?} core GetGeometry failed");
    }

    for order in [Order::Le, Order::Be] {
        let world = World::open(BRIDGE_PROFILES);
        let mut app = App::adopt(&world, order);
        let names = list_extensions(&mut app, &world)?;
        ensure!(
            names
                == [
                    "BIG-REQUESTS",
                    "DAMAGE",
                    "Generic Event Extension",
                    "Present",
                    "XFIXES"
                ],
            "{order:?} bridge profile advertised {names:?}"
        );
        for absent in [
            b"RENDER".as_slice(),
            b"XInputExtension",
            b"RANDR",
            b"SYNC",
            b"DRI3",
        ] {
            let info = query_extension(&mut app, &world, absent)?;
            ensure!(
                !info.present,
                "{order:?} {} was advertised by the bridge profile",
                String::from_utf8_lossy(absent)
            );
        }

        let xfixes_info = query_extension(&mut app, &world, b"XFIXES")?;
        ensure!(
            xfixes_info.present
                && xfixes_info.major >= 128
                && xfixes_info.event_base >= 64
                && xfixes_info.error_base >= 128,
            "{order:?} XFIXES discovery {xfixes_info:?}"
        );
        negotiate_xfixes(&mut app, &world, xfixes_info.major)?;

        let damage = query_extension(&mut app, &world, b"DAMAGE")?;
        ensure!(
            damage.present && damage.major >= 128,
            "{order:?} DAMAGE missing"
        );
        let reply = app.roundtrip(
            &world,
            &xfixes::damage_query_version(order, damage.major, 1, 1),
        )?;
        ensure!(
            xfixes::parse_version32(order, &reply) == (1, 1),
            "{order:?} DAMAGE did not negotiate 1.1"
        );

        let present = query_extension(&mut app, &world, b"Present")?;
        ensure!(
            present.present && present.major >= 128,
            "{order:?} Present missing"
        );
        let reply = app.roundtrip(
            &world,
            &present::present_query_version(order, present.major, 1, 0),
        )?;
        ensure!(
            order.u32(&reply[8..12]) == 1 && order.u32(&reply[12..16]) == 0,
            "{order:?} Present did not negotiate 1.0"
        );

        let generic = query_extension(&mut app, &world, b"Generic Event Extension")?;
        ensure!(
            generic.present && generic.major >= 128,
            "{order:?} Generic Event Extension missing"
        );
        let reply = app.roundtrip(&world, &present::query_version(order, generic.major, 1, 0))?;
        ensure!(
            order.u16(&reply[8..10]) == 1 && order.u16(&reply[10..12]) == 0,
            "{order:?} Generic Event Extension did not negotiate 1.0"
        );

        enable_big_requests(&mut app, &world)?;
    }
    Ok(())
}

/// Desktop bridge library wire: XFIXES subscriptions report committed ownership
/// changes for the three bridge selections, while stale stamps, rejected
/// declarations and forged synthetic events do not.
pub fn selection_observation__tracks_live_owners_and_rejects_forgeries() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let world = World::open(BRIDGE_PROFILES);
        let mut watcher = App::adopt(&world, order);
        let mut bystander = App::adopt(&world, order);
        let mut forger = App::adopt(&world, order);

        let xfixes_info = query_extension(&mut watcher, &world, b"XFIXES")?;
        ensure!(
            xfixes_info.present && xfixes_info.event_base >= 64,
            "{order:?} XFIXES has no ordinary event base"
        );
        negotiate_xfixes(&mut watcher, &world, xfixes_info.major)?;

        let selections = [
            intern(&mut watcher, &world, b"PRIMARY")?,
            intern(&mut watcher, &world, b"CLIPBOARD")?,
            intern(&mut watcher, &world, b"XdndSelection")?,
        ];
        let watch = watcher.xid(0x0100);
        create_window(&mut watcher, &world, watch, 0);
        for selection in selections {
            watcher.send_and_pump(
                &world,
                &xfixes::select_selection_input(
                    order,
                    xfixes_info.major,
                    watch,
                    selection,
                    xfixes::SELECTION_EVENT_ALL,
                ),
            );
            ensure!(
                get_owner(&mut watcher, &world, selection)? == 0,
                "{order:?} initial snapshot for selection {selection} was owned"
            );
        }
        watcher.expect_no_event(&world)?;

        for (round, selection) in selections.into_iter().enumerate() {
            let mut owner = App::adopt(&world, order);
            let first = owner.xid(0x0200 + round as u32 * 0x10);
            let second = owner.xid(0x0201 + round as u32 * 0x10);
            let third = owner.xid(0x0202 + round as u32 * 0x10);
            create_window(&mut owner, &world, first, 0);
            create_window(&mut owner, &world, second, 0);

            set_owner(&mut owner, &world, first, selection, 2);
            let event = next_selection_event(&mut watcher, &world, xfixes_info.event_base)?;
            ensure!(
                event.subtype == xfixes::SELECTION_SET_OWNER
                    && event.window == watch
                    && event.owner == first
                    && event.selection == selection
                    && event.selection_timestamp == 2
                    && event.timestamp >= 2
                    && event.sequence == watcher.last_sequence(),
                "{order:?} declaration reported {event:?}"
            );
            ensure!(
                get_owner(&mut watcher, &world, selection)? == first,
                "{order:?} declared owner was not readable"
            );

            // Re-declaring the same window with a newer stamp is a new
            // committed generation.
            set_owner(&mut owner, &world, first, selection, 3);
            let event = next_selection_event(&mut watcher, &world, xfixes_info.event_base)?;
            ensure!(
                event.subtype == xfixes::SELECTION_SET_OWNER
                    && event.window == watch
                    && event.owner == first
                    && event.selection == selection
                    && event.selection_timestamp == 3,
                "{order:?} same-window declaration reported {event:?}"
            );

            // Moving to a different owner window.
            set_owner(&mut owner, &world, second, selection, 4);
            let event = next_selection_event(&mut watcher, &world, xfixes_info.event_base)?;
            ensure!(
                event.subtype == xfixes::SELECTION_SET_OWNER
                    && event.window == watch
                    && event.owner == second
                    && event.selection == selection
                    && event.selection_timestamp == 4,
                "{order:?} window switch reported {event:?}"
            );
            ensure!(
                get_owner(&mut watcher, &world, selection)? == second,
                "{order:?} switched owner was not readable"
            );

            // Stale and future stamps change nothing and notify no one.
            set_owner(&mut owner, &world, first, selection, 3);
            watcher.expect_no_event(&world)?;
            set_owner(&mut owner, &world, first, selection, 0xF000_0000);
            watcher.expect_no_event(&world)?;
            ensure!(
                get_owner(&mut watcher, &world, selection)? == second,
                "{order:?} a stale or future stamp replaced the owner"
            );

            // A declaration naming a missing window is rejected.
            let missing = owner.xid(0x0F00);
            let error = owner.expect_error(
                &world,
                &core_wire::set_selection_owner(order, missing, selection, 5),
            )?;
            ensure!(
                error.code == core_wire::ERROR_WINDOW
                    && error.bad_value == missing
                    && error.major == 22
                    && error.minor == 0,
                "{order:?} rejected declaration reported {error:?}"
            );
            watcher.expect_no_event(&world)?;
            ensure!(
                get_owner(&mut watcher, &world, selection)? == second,
                "{order:?} a rejected declaration changed the owner"
            );

            // Destroying the owner window clears ownership with the window
            // destroy subtype.
            owner.send_and_pump(&world, &core_wire::destroy_window(order, second));
            let event = next_selection_event(&mut watcher, &world, xfixes_info.event_base)?;
            ensure!(
                event.subtype == xfixes::SELECTION_WINDOW_DESTROY
                    && event.window == watch
                    && event.owner == 0
                    && event.selection == selection
                    && event.selection_timestamp == 4,
                "{order:?} window destruction reported {event:?}"
            );
            ensure!(
                get_owner(&mut watcher, &world, selection)? == 0,
                "{order:?} destroying the owner window kept ownership"
            );

            create_window(&mut owner, &world, third, 0);
            set_owner(&mut owner, &world, third, selection, 5);
            let event = next_selection_event(&mut watcher, &world, xfixes_info.event_base)?;
            ensure!(
                event.subtype == xfixes::SELECTION_SET_OWNER
                    && event.owner == third
                    && event.selection_timestamp == 5,
                "{order:?} replacement owner reported {event:?}"
            );

            // A client cannot forge an XFIXES event through SendEvent.
            let mut forged_xfixes = [0u8; 32];
            forged_xfixes[0] = xfixes_info.event_base;
            forged_xfixes[1] = xfixes::SELECTION_SET_OWNER;
            forged_xfixes[4..8].copy_from_slice(&order.put_u32(watch));
            forged_xfixes[12..16].copy_from_slice(&order.put_u32(selection));
            let error = forger.expect_error(
                &world,
                &core_wire::send_event(order, 0, watch, 0, &forged_xfixes),
            )?;
            ensure!(
                error.code == core_wire::ERROR_IMPLEMENTATION
                    && error.major == 25
                    && error.bad_value == u32::from(xfixes_info.event_base & 0x7F),
                "{order:?} forged XFIXES event reported {error:?}"
            );
            watcher.expect_no_event(&world)?;
            ensure!(
                get_owner(&mut watcher, &world, selection)? == third,
                "{order:?} a forged XFIXES event changed the owner"
            );

            // A forged synthetic SelectionNotify is routed as an ordinary
            // synthetic event and never becomes a selection notification.
            let forged_time = 9;
            let notify =
                core_wire::selection_notify(order, forged_time, watch, selection, selection, 0);
            forger.send_and_pump(&world, &core_wire::send_event(order, 0, watch, 0, &notify));
            let delivered = watcher.next_event(&world)?;
            let parsed = core_wire::parse_selection_notify(order, &delivered);
            ensure!(
                parsed.synthetic
                    && parsed.time == forged_time
                    && parsed.requestor == watch
                    && parsed.selection == selection
                    && parsed.target == selection
                    && parsed.property == 0,
                "{order:?} forged SelectionNotify arrived as {parsed:?}"
            );
            watcher.expect_no_event(&world)?;
            ensure!(
                get_owner(&mut watcher, &world, selection)? == third,
                "{order:?} a forged SelectionNotify changed the owner"
            );

            // Closing the owner connection clears ownership with the client
            // close subtype, exactly once.
            drop(owner);
            world.pump();
            let event = next_selection_event(&mut watcher, &world, xfixes_info.event_base)?;
            ensure!(
                event.subtype == xfixes::SELECTION_CLIENT_CLOSE
                    && event.window == watch
                    && event.owner == 0
                    && event.selection == selection
                    && event.selection_timestamp == 5,
                "{order:?} owner disconnect reported {event:?}"
            );
            ensure!(
                get_owner(&mut watcher, &world, selection)? == 0,
                "{order:?} disconnecting the owner kept ownership"
            );
            watcher.expect_no_event(&world)?;
            bystander.expect_no_event(&world)?;
        }
    }
    Ok(())
}

/// Desktop bridge library wire: ConvertSelection routes standard requests to a
/// live owner and answers an unowned selection with property `None`; the
/// server never invents a fallback property.
pub fn selection_conversion__routes_owned_and_unowned_requests() -> Result<(), String> {
    const ATOM_TYPE: u32 = 4;

    for (owner_order, requestor_order) in [
        (Order::Le, Order::Le),
        (Order::Be, Order::Be),
        (Order::Le, Order::Be),
        (Order::Be, Order::Le),
    ] {
        let world = World::open(BRIDGE_PROFILES);
        let mut owner = App::adopt(&world, owner_order);
        let mut requestor = App::adopt(&world, requestor_order);

        let owner_window = owner.xid(0x0200);
        let requestor_window = requestor.xid(0x0300);
        create_window(&mut owner, &world, owner_window, 0);
        create_window(&mut requestor, &world, requestor_window, 0);

        let clipboard = intern(&mut owner, &world, b"CLIPBOARD")?;
        let primary = intern(&mut owner, &world, b"PRIMARY")?;
        let targets = intern(&mut owner, &world, b"TARGETS")?;
        let utf8 = intern(&mut owner, &world, b"UTF8_STRING")?;
        let multiple = intern(&mut owner, &world, b"MULTIPLE")?;
        let xsel_data = intern(&mut requestor, &world, b"XSEL_DATA")?;

        set_owner(&mut owner, &world, owner_window, clipboard, 2);

        // Owned selection: the owner gets a non-synthetic SelectionRequest
        // carrying every operand unchanged.
        requestor.send_and_pump(
            &world,
            &core_wire::convert_selection(
                requestor_order,
                requestor_window,
                clipboard,
                targets,
                xsel_data,
                7,
            ),
        );
        let event = owner.next_event(&world)?;
        let request = core_wire::parse_selection_request(owner_order, &event);
        ensure!(
            !request.synthetic
                && request.time == 7
                && request.owner == owner_window
                && request.requestor == requestor_window
                && request.selection == clipboard
                && request.target == targets
                && request.property == xsel_data
                && request.sequence == owner.last_sequence(),
            "{owner_order:?}->{requestor_order:?} SelectionRequest {request:?}"
        );
        requestor.expect_no_event(&world)?;

        // The owner answers through the requestor's property and a synthetic
        // SelectionNotify.
        let mut target_atoms = Vec::new();
        for atom in [targets, utf8] {
            target_atoms.extend_from_slice(&owner_order.put_u32(atom));
        }
        owner.send_and_pump(
            &world,
            &core_wire::change_property(
                owner_order,
                0,
                requestor_window,
                xsel_data,
                ATOM_TYPE,
                32,
                &target_atoms,
            ),
        );
        let notify = core_wire::selection_notify(
            owner_order,
            7,
            requestor_window,
            clipboard,
            targets,
            xsel_data,
        );
        owner.send_and_pump(
            &world,
            &core_wire::send_event(owner_order, 0, requestor_window, 0, &notify),
        );
        let event = requestor.next_event(&world)?;
        let notification = core_wire::parse_selection_notify(requestor_order, &event);
        ensure!(
            notification.synthetic
                && notification.time == 7
                && notification.requestor == requestor_window
                && notification.selection == clipboard
                && notification.target == targets
                && notification.property == xsel_data,
            "{owner_order:?}->{requestor_order:?} SelectionNotify {notification:?}"
        );
        let value = read_property(&mut requestor, &world, requestor_window, xsel_data)?;
        ensure!(
            value.type_atom == ATOM_TYPE
                && value.format == 32
                && value.bytes_after == 0
                && value.value_len == 2
                && value.value.len() == 8,
            "{owner_order:?}->{requestor_order:?} TARGETS property {value:?}"
        );
        let offered: Vec<u32> = value
            .value
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| requestor_order.u32(bytes))
            .collect();
        ensure!(
            offered == [targets, utf8],
            "{owner_order:?}->{requestor_order:?} TARGETS offered {offered:?}"
        );

        // A requestor property of `None` is routed as `None`; the bridge,
        // not the server, decides whether the target atom is the fallback.
        requestor.send_and_pump(
            &world,
            &core_wire::convert_selection(requestor_order, requestor_window, clipboard, utf8, 0, 8),
        );
        let event = owner.next_event(&world)?;
        let request = core_wire::parse_selection_request(owner_order, &event);
        ensure!(
            request.target == utf8 && request.property == 0 && request.time == 8,
            "{owner_order:?}->{requestor_order:?} property=None request {request:?}"
        );

        requestor.send_and_pump(
            &world,
            &core_wire::convert_selection(
                requestor_order,
                requestor_window,
                clipboard,
                multiple,
                0,
                9,
            ),
        );
        let event = owner.next_event(&world)?;
        let request = core_wire::parse_selection_request(owner_order, &event);
        ensure!(
            request.target == multiple && request.property == 0,
            "{owner_order:?}->{requestor_order:?} MULTIPLE property=None request {request:?}"
        );

        // The old-client fallback works when the owner chooses it explicitly.
        owner.send_and_pump(
            &world,
            &core_wire::change_property(
                owner_order,
                0,
                requestor_window,
                utf8,
                utf8,
                8,
                b"fallback",
            ),
        );
        let notify =
            core_wire::selection_notify(owner_order, 8, requestor_window, clipboard, utf8, utf8);
        owner.send_and_pump(
            &world,
            &core_wire::send_event(owner_order, 0, requestor_window, 0, &notify),
        );
        let event = requestor.next_event(&world)?;
        let notification = core_wire::parse_selection_notify(requestor_order, &event);
        ensure!(
            notification.synthetic && notification.target == utf8 && notification.property == utf8,
            "{owner_order:?}->{requestor_order:?} fallback notify {notification:?}"
        );
        let value = read_property(&mut requestor, &world, requestor_window, utf8)?;
        ensure!(
            value.type_atom == utf8 && value.format == 8 && value.value == b"fallback",
            "{owner_order:?}->{requestor_order:?} fallback value {value:?}"
        );

        // Unowned selection: the server sends SelectionNotify(None) without
        // an error and leaves the owner connection alone.
        requestor.send_and_pump(
            &world,
            &core_wire::convert_selection(
                requestor_order,
                requestor_window,
                primary,
                utf8,
                xsel_data,
                10,
            ),
        );
        let event = requestor.next_event(&world)?;
        ensure!(
            event[0] == core_wire::SELECTION_NOTIFY_EVENT,
            "{owner_order:?}->{requestor_order:?} unowned conversion answered with {}",
            event[0]
        );
        let notification = core_wire::parse_selection_notify(requestor_order, &event);
        ensure!(
            !notification.synthetic
                && notification.time == 10
                && notification.requestor == requestor_window
                && notification.selection == primary
                && notification.target == utf8
                && notification.property == 0,
            "{owner_order:?}->{requestor_order:?} unowned notify {notification:?}"
        );
        owner.expect_no_event(&world)?;

        // Invalid operands are rejected without notifying either side.
        let undefined = 0x00FF_FF00u32;
        let error = requestor.expect_error(
            &world,
            &core_wire::convert_selection(
                requestor_order,
                requestor_window,
                undefined,
                utf8,
                xsel_data,
                11,
            ),
        )?;
        ensure!(
            error.code == core_wire::ERROR_ATOM
                && error.bad_value == undefined
                && error.major == CONVERT_SELECTION
                && error.minor == 0,
            "{owner_order:?}->{requestor_order:?} undefined selection {error:?}"
        );
        let missing = requestor.xid(0x0F00);
        let error = requestor.expect_error(
            &world,
            &core_wire::convert_selection(requestor_order, missing, clipboard, utf8, xsel_data, 12),
        )?;
        ensure!(
            error.code == core_wire::ERROR_WINDOW
                && error.bad_value == missing
                && error.major == CONVERT_SELECTION
                && error.minor == 0,
            "{owner_order:?}->{requestor_order:?} missing requestor {error:?}"
        );
        owner.expect_no_event(&world)?;
    }
    Ok(())
}

/// Desktop bridge library wire: format 8 and 32 properties, the INCR marker and
/// Delete handshake, and a quota failure that commits nothing.
pub fn properties__carry_typed_values_incr_markers_and_reject_quota() -> Result<(), String> {
    for (owner_order, requestor_order) in [
        (Order::Le, Order::Le),
        (Order::Be, Order::Be),
        (Order::Le, Order::Be),
        (Order::Be, Order::Le),
    ] {
        let world = World::open(BRIDGE_PROFILES);
        let mut owner = App::adopt(&world, owner_order);
        let mut requestor = App::adopt(&world, requestor_order);
        let window = owner.xid(0x0200);
        create_window(
            &mut owner,
            &world,
            window,
            core_wire::EVENT_MASK_PROPERTY_CHANGE,
        );

        let utf8 = intern(&mut owner, &world, b"UTF8_STRING")?;
        let atom_type = intern(&mut owner, &world, b"ATOM")?;
        let data = intern(&mut owner, &world, b"WIRE_DATA")?;
        let clipboard = intern(&mut owner, &world, b"CLIPBOARD")?;
        let xdnd = intern(&mut owner, &world, b"XdndSelection")?;
        let incr = intern(&mut owner, &world, b"INCR")?;
        let transfer_property = intern(&mut owner, &world, b"WIRE_TRANSFER")?;

        // Format 8: UTF-8 bytes cross a client boundary unchanged.
        let text = "caf\u{e9} \u{4e2d}\u{6587}".as_bytes().to_vec();
        owner.send_and_pump(
            &world,
            &core_wire::change_property(owner_order, 0, window, data, utf8, 8, &text),
        );
        expect_new_value(&mut owner, &world, window, data)?;
        let value = read_property(&mut requestor, &world, window, data)?;
        ensure!(
            value.format == 8
                && value.type_atom == utf8
                && value.bytes_after == 0
                && value.value_len as usize == text.len()
                && value.value == text,
            "{owner_order:?}->{requestor_order:?} format-8 property {value:?}"
        );
        owner.send_and_pump(
            &world,
            &core_wire::delete_property(owner_order, window, data),
        );
        expect_deleted(&mut owner, &world, window, data)?;
        expect_empty_property(&mut requestor, &world, window, data, "deleted format-8")?;

        // Format 32: integer elements are re-ordered for the requestor.
        let atoms = [clipboard, xdnd, utf8];
        let mut encoded = Vec::new();
        for atom in atoms {
            encoded.extend_from_slice(&owner_order.put_u32(atom));
        }
        owner.send_and_pump(
            &world,
            &core_wire::change_property(owner_order, 0, window, data, atom_type, 32, &encoded),
        );
        expect_new_value(&mut owner, &world, window, data)?;
        let value = read_property(&mut requestor, &world, window, data)?;
        ensure!(
            value.format == 32
                && value.type_atom == atom_type
                && value.bytes_after == 0
                && value.value_len == 3,
            "{owner_order:?}->{requestor_order:?} format-32 property {value:?}"
        );
        let decoded: Vec<u32> = value
            .value
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| requestor_order.u32(bytes))
            .collect();
        ensure!(
            decoded == atoms,
            "{owner_order:?}->{requestor_order:?} format-32 elements {decoded:?}"
        );
        owner.send_and_pump(
            &world,
            &core_wire::delete_property(owner_order, window, data),
        );
        expect_deleted(&mut owner, &world, window, data)?;
        expect_empty_property(&mut requestor, &world, window, data, "deleted format-32")?;

        // INCR handshake on the requestor's window and one transfer property:
        // the owner writes, the requestor gets NewValue, reads and deletes,
        // and the owner waits for its own cross-connection Deleted before
        // writing the next chunk or the empty terminator.
        let transfer_window = requestor.xid(0x0300);
        create_window(
            &mut requestor,
            &world,
            transfer_window,
            core_wire::EVENT_MASK_PROPERTY_CHANGE,
        );
        select_property_change(&mut owner, &world, transfer_window);

        enable_big_requests(&mut owner, &world)?;
        let declared = 65_536u32;
        owner.send_and_pump(
            &world,
            &core_wire::change_property(
                owner_order,
                0,
                transfer_window,
                transfer_property,
                incr,
                32,
                &owner_order.put_u32(declared),
            ),
        );
        expect_new_value(&mut owner, &world, transfer_window, transfer_property)?;
        expect_new_value(&mut requestor, &world, transfer_window, transfer_property)?;
        let value = read_property(&mut requestor, &world, transfer_window, transfer_property)?;
        ensure!(
            value.type_atom == incr
                && value.format == 32
                && value.value_len == 1
                && value.value.len() == 4
                && requestor_order.u32(&value.value[0..4]) == declared,
            "{owner_order:?}->{requestor_order:?} INCR marker {value:?}"
        );
        requestor.send_and_pump(
            &world,
            &core_wire::delete_property(requestor_order, transfer_window, transfer_property),
        );
        expect_deleted(&mut owner, &world, transfer_window, transfer_property)?;
        expect_deleted(&mut requestor, &world, transfer_window, transfer_property)?;
        expect_empty_property(
            &mut requestor,
            &world,
            transfer_window,
            transfer_property,
            "deleted INCR marker",
        )?;

        let chunk: Vec<u8> = (0..65_536)
            .map(|index| ((index * 13 + 5) & 0xFF) as u8)
            .collect();
        owner.send_and_pump(
            &world,
            &big_change_property(
                owner_order,
                0,
                transfer_window,
                transfer_property,
                utf8,
                8,
                &chunk,
            ),
        );
        expect_new_value(&mut owner, &world, transfer_window, transfer_property)?;
        expect_new_value(&mut requestor, &world, transfer_window, transfer_property)?;
        let value = read_property(&mut requestor, &world, transfer_window, transfer_property)?;
        ensure!(
            value.type_atom == utf8
                && value.format == 8
                && value.bytes_after == 0
                && value.value_len == 65_536
                && value.value == chunk,
            "{owner_order:?}->{requestor_order:?} INCR chunk {:#x?}",
            value.value_len
        );
        requestor.send_and_pump(
            &world,
            &core_wire::delete_property(requestor_order, transfer_window, transfer_property),
        );
        expect_deleted(&mut owner, &world, transfer_window, transfer_property)?;
        expect_deleted(&mut requestor, &world, transfer_window, transfer_property)?;
        expect_empty_property(
            &mut requestor,
            &world,
            transfer_window,
            transfer_property,
            "deleted INCR chunk",
        )?;

        owner.send_and_pump(
            &world,
            &core_wire::change_property(
                owner_order,
                0,
                transfer_window,
                transfer_property,
                utf8,
                8,
                &[],
            ),
        );
        expect_new_value(&mut owner, &world, transfer_window, transfer_property)?;
        expect_new_value(&mut requestor, &world, transfer_window, transfer_property)?;
        let value = read_property(&mut requestor, &world, transfer_window, transfer_property)?;
        ensure!(
            value.type_atom == utf8
                && value.format == 8
                && value.value_len == 0
                && value.value.is_empty(),
            "{owner_order:?}->{requestor_order:?} empty terminator {value:?}"
        );
        requestor.send_and_pump(
            &world,
            &core_wire::delete_property(requestor_order, transfer_window, transfer_property),
        );
        expect_deleted(&mut owner, &world, transfer_window, transfer_property)?;
        expect_deleted(&mut requestor, &world, transfer_window, transfer_property)?;
        expect_empty_property(
            &mut requestor,
            &world,
            transfer_window,
            transfer_property,
            "deleted empty terminator",
        )?;

        // Ordinary format-8 properties are not rewritten as INCR at the
        // bridge's 256 KiB direct-value boundary when the quota allows them.
        for (long_length, size) in [(65_536u32, 262_144usize), (65_537, 262_145)] {
            let payload: Vec<u8> = (0..size)
                .map(|index| ((index * 29 + 11) & 0xFF) as u8)
                .collect();
            owner.send_large_and_pump(
                &world,
                &big_change_property(owner_order, 0, window, data, utf8, 8, &payload),
            );
            expect_new_value(&mut owner, &world, window, data)?;
            let value = read_large_property(&mut requestor, &world, window, data, long_length)?;
            ensure!(
                value.format == 8
                    && value.type_atom == utf8
                    && value.bytes_after == 0
                    && value.value_len as usize == size
                    && value.value == payload,
                "{owner_order:?}->{requestor_order:?} {size}-byte ordinary property {value:?}"
            );
            owner.send_and_pump(
                &world,
                &core_wire::delete_property(owner_order, window, data),
            );
            expect_deleted(&mut owner, &world, window, data)?;
        }
    }

    // A quota failure is an ordinary X error: the property is not committed,
    // no PropertyNotify is emitted, and an existing value is left intact.
    let world = World::create(BRIDGE_PROFILES, 64, 64 * 1024, 1 << 20).expect("small quota starts");
    let mut app = App::adopt(&world, Order::Le);
    let window = app.xid(0x0200);
    create_window(
        &mut app,
        &world,
        window,
        core_wire::EVENT_MASK_PROPERTY_CHANGE,
    );
    let data = intern(&mut app, &world, b"WIRE_QUOTA")?;
    let utf8 = intern(&mut app, &world, b"UTF8_STRING")?;
    enable_big_requests(&mut app, &world)?;

    let before = b"committed before quota failure";
    app.send_and_pump(
        &world,
        &core_wire::change_property(Order::Le, 0, window, data, utf8, 8, before),
    );
    expect_new_value(&mut app, &world, window, data)?;

    let oversized = vec![b'x'; 60_000];
    let error = app.expect_error(
        &world,
        &big_change_property(Order::Le, 0, window, data, utf8, 8, &oversized),
    )?;
    ensure!(
        error.code == core_wire::ERROR_ALLOC
            && error.bad_value == 0
            && error.major == CHANGE_PROPERTY
            && error.minor == 0,
        "oversized ChangeProperty reported {error:?}"
    );
    app.expect_no_event(&world)?;
    let kept = read_property(&mut app, &world, window, data)?;
    ensure!(
        kept.type_atom == utf8
            && kept.format == 8
            && kept.bytes_after == 0
            && kept.value_len as usize == before.len()
            && kept.value == before,
        "an over-quota write changed the committed property to {kept:?}"
    );

    let small = b"committed after quota failure";
    app.send_and_pump(
        &world,
        &core_wire::change_property(Order::Le, 0, window, data, utf8, 8, small),
    );
    expect_new_value(&mut app, &world, window, data)?;
    let value = read_property(&mut app, &world, window, data)?;
    ensure!(
        value.type_atom == utf8 && value.format == 8 && value.value == small,
        "a smaller write after the quota failure read back as {value:?}"
    );
    Ok(())
}

/// Desktop bridge library wire: 32-bit XDND ClientMessages route verbatim in both
/// byte orders and the server never synthesizes a service receipt.
pub fn client_messages__route_xdnd_payloads_without_receipts() -> Result<(), String> {
    for (sender_order, target_order) in [
        (Order::Le, Order::Le),
        (Order::Be, Order::Be),
        (Order::Le, Order::Be),
        (Order::Be, Order::Le),
    ] {
        let world = World::open(BRIDGE_PROFILES);
        let mut sender = App::adopt(&world, sender_order);
        let mut target = App::adopt(&world, target_order);

        let source_window = sender.xid(0x0200);
        let target_window = target.xid(0x0300);
        create_window(&mut sender, &world, source_window, 0);
        create_window(&mut target, &world, target_window, 0);

        let xdnd_enter = intern(&mut sender, &world, b"XdndEnter")?;
        let xdnd_position = intern(&mut sender, &world, b"XdndPosition")?;
        let xdnd_drop = intern(&mut sender, &world, b"XdndDrop")?;
        let xdnd_status = intern(&mut sender, &world, b"XdndStatus")?;
        let utf8 = intern(&mut sender, &world, b"UTF8_STRING")?;
        let png = intern(&mut sender, &world, b"image/png")?;
        let copy = intern(&mut sender, &world, b"XdndActionCopy")?;

        let payloads = [
            (xdnd_enter, [source_window, 5 | (1 << 24), utf8, png, 0]),
            (
                xdnd_position,
                [source_window, 0, (120 << 16) | 45, 0x0001_2345, copy],
            ),
            (xdnd_drop, [source_window, 0, 0x0001_2346, 0, 0]),
        ];

        for (message_type, data) in payloads {
            let event =
                core_wire::client_message_32(sender_order, target_window, message_type, &data);
            sender.send_and_pump(
                &world,
                &core_wire::send_event(sender_order, 0, target_window, 0, &event),
            );
            let received = target.next_event(&world)?;
            ensure!(
                received[0] & 0x80 != 0,
                "{sender_order:?}->{target_order:?} ClientMessage lost the synthetic bit"
            );
            let parsed = core_wire::parse_client_message(target_order, &received);
            ensure!(
                parsed.synthetic
                    && parsed.format == 32
                    && parsed.window == target_window
                    && parsed.message_type == message_type
                    && parsed.data32 == data
                    && parsed.sequence == target.last_sequence(),
                "{sender_order:?}->{target_order:?} ClientMessage {parsed:?}"
            );
            ensure!(
                received[4..8] == target_order.put_u32(target_window)
                    && received[8..12] == target_order.put_u32(message_type),
                "{sender_order:?}->{target_order:?} ClientMessage header bytes"
            );
            for (index, value) in data.iter().enumerate() {
                let offset = 12 + index * 4;
                ensure!(
                    received[offset..offset + 4] == target_order.put_u32(*value),
                    "{sender_order:?}->{target_order:?} data[{index}] bytes"
                );
            }
            // No service reply is synthesized to either side.
            target.expect_no_event(&world)?;
            sender.expect_no_event(&world)?;
        }

        // A receipt produced by the service itself routes back verbatim.
        let status = [target_window, 1, 0, 0, copy];
        let event = core_wire::client_message_32(target_order, source_window, xdnd_status, &status);
        target.send_and_pump(
            &world,
            &core_wire::send_event(target_order, 0, source_window, 0, &event),
        );
        let received = sender.next_event(&world)?;
        let parsed = core_wire::parse_client_message(sender_order, &received);
        ensure!(
            parsed.synthetic
                && parsed.format == 32
                && parsed.window == source_window
                && parsed.message_type == xdnd_status
                && parsed.data32 == status
                && parsed.sequence == sender.last_sequence(),
            "{target_order:?}->{sender_order:?} XdndStatus {parsed:?}"
        );
    }
    Ok(())
}
