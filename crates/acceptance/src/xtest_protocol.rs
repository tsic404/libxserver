//! XTEST 2.1 input tooling (C-181-C-186, AC-189-AC-192).
//!
//! Every request is assembled from the locked `xtest.xml` layout with fixed
//! offsets; replies, events and errors are decoded independently of the
//! library's codecs.

use xserver_core::profile::{select_with_linked, ProfileError};
use xserver_core::{
    ExtensionDescriptor, ExtensionKind, ExtensionRegistry, Server, ServerConfig, ServerError,
    ENABLED_XI2, ENABLED_XKB, ENABLED_XTEST,
};

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{self, Client, ErrorPacket, COOKIE};
use crate::wirebytes::{Order, Raw};
use crate::{xi2_wire as xi2, xkb_wire as xkb};

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

const ERROR_REQUEST: u8 = 1;
const ERROR_VALUE: u8 = 2;
const ERROR_WINDOW: u8 = 3;
const ERROR_ACCESS: u8 = 10;
const ERROR_ALLOC: u8 = 11;
const ERROR_LENGTH: u8 = 16;

const KEY_PRESS_MASK: u32 = 1 << 0;
const KEY_RELEASE_MASK: u32 = 1 << 1;
const BUTTON_PRESS_MASK: u32 = 1 << 2;
const BUTTON_RELEASE_MASK: u32 = 1 << 3;
const POINTER_MOTION_MASK: u32 = 1 << 6;

const KEY_PRESS: u8 = 2;
const KEY_RELEASE: u8 = 3;
const BUTTON_PRESS: u8 = 4;
const BUTTON_RELEASE: u8 = 5;
const MOTION_NOTIFY: u8 = 6;

const XTEST_XKB: u32 = ENABLED_XTEST | ENABLED_XKB;

fn profile_server(enabled: u32) -> Server {
    session::server_with_extensions(enabled)
}

/// Seat transitions and ordinary input commit only through `dispatch`
/// (C-14); `run_until_idle` processes requests alone.
fn drive(server: &mut Server) {
    for _ in 0..16 {
        server.dispatch(4096);
    }
}

/// Send a request, commit any pending seat work first, then collect its reply
/// or error while preserving earlier events.
fn exchange_with_drive(client: &mut Client, server: &mut Server, request: &[u8]) -> Vec<u8> {
    client.send(request);
    drive(server);
    loop {
        let packet = client.packet();
        if packet[0] == 1 || packet[0] == 0 {
            return packet;
        }
        client.buffer_event(packet);
    }
}

fn activate(server: &mut Server, x: i32, y: i32) {
    assert_eq!(
        server.inject_input(6, x, y, 0, 0, 1),
        xserver_core::Status::Ok,
        "seat activation"
    );
    drive(server);
}

fn deactivate(server: &mut Server) {
    assert_eq!(
        server.inject_input(7, 0, 0, 0, 0, 1),
        xserver_core::Status::Ok,
        "seat deactivation"
    );
}

fn host_motion(server: &mut Server, x: i32, y: i32) {
    assert_eq!(
        server.inject_input(1, x, y, 0, 0, 9),
        xserver_core::Status::Ok,
        "host motion"
    );
    drive(server);
}

fn host_key_press(server: &mut Server, keycode: u8) {
    assert_eq!(
        server.inject_input(4, 0, 0, u32::from(keycode), 0, 9),
        xserver_core::Status::Ok,
        "host key press"
    );
    drive(server);
}

// ------------------------------------------------------------------ fixtures

pub fn get_version(order: Order, major: u8, offer_major: u8, offer_minor: u16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(0)
        .u16(order, 2)
        .u8(offer_major)
        .pad(1)
        .u16(order, offer_minor)
        .done()
}

/// A 2.1 `FakeInput`: one core event description in 36 bytes.
pub fn fake_input(
    order: Order,
    major: u8,
    kind: u8,
    detail: u8,
    time: u32,
    root: u32,
    root_x: i16,
    root_y: i16,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(2)
        .u16(order, 9)
        .u8(kind)
        .u8(detail)
        .pad(2)
        .u32(order, time)
        .u32(order, root)
        .pad(8)
        .i16(order, root_x)
        .i16(order, root_y)
        .pad(7)
        .u8(0)
        .done()
}

/// A complete `FakeInput` frame declaring a different unit count.
fn fake_input_of(order: Order, major: u8, units: u16) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(2)
        .u16(order, units)
        .pad(units as usize * 4 - 4)
        .done()
}

pub fn query_pointer(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(38)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

fn query_pointer_position(order: Order, reply: &[u8]) -> (i16, i16) {
    (order.i16(&reply[16..18]), order.i16(&reply[18..20]))
}

pub fn query_keymap(order: Order) -> Vec<u8> {
    Raw::new().u8(44).u8(0).u16(order, 1).done()
}

fn key_pressed(packet: &[u8], keycode: u8) -> bool {
    let index = keycode as usize;
    packet[8 + index / 8] & (1 << (index % 8)) != 0
}

fn set_input_focus(order: Order, focus: u32) -> Vec<u8> {
    Raw::new()
        .u8(42)
        .u8(0)
        .u16(order, 3)
        .u32(order, focus)
        .u32(order, 0)
        .done()
}

fn grab_keyboard(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(31)
        .u8(0)
        .u16(order, 4)
        .u32(order, window)
        .u32(order, 0)
        .u8(1)
        .u8(1)
        .pad(2)
        .done()
}

fn ungrab_keyboard(order: Order) -> Vec<u8> {
    Raw::new().u8(32).u8(0).u16(order, 2).u32(order, 0).done()
}

fn list_extensions(order: Order) -> Vec<u8> {
    Raw::new().u8(99).u8(0).u16(order, 1).done()
}

fn listed_names(order: Order, reply: &[u8]) -> Vec<Vec<u8>> {
    let count = reply[1] as usize;
    let mut offset = 32;
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let len = reply[offset] as usize;
        names.push(reply[offset + 1..offset + 1 + len].to_vec());
        offset += 1 + len;
    }
    let _ = order;
    names
}

fn xkb_use_extension(order: Order, major: u8) -> Vec<u8> {
    xkb::use_extension(order, major, 1, 0)
}

/// The one `LatchLockState` form C-186 accepts, with each operand overridable.
struct LatchLock {
    device: u16,
    affect_mod_locks: u8,
    mod_locks: u8,
    lock_group: u8,
    group_lock: u8,
    affect_mod_latches: u8,
    latch_group: u8,
    group_latch: u16,
}

impl Default for LatchLock {
    fn default() -> Self {
        Self {
            device: xkb::CORE_KEYBOARD,
            affect_mod_locks: 0,
            mod_locks: 0,
            lock_group: 1,
            group_lock: 0,
            affect_mod_latches: 0,
            latch_group: 0,
            group_latch: 0,
        }
    }
}

fn latch_lock_state(order: Order, major: u8, request: &LatchLock) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(5)
        .u16(order, 4)
        .u16(order, request.device)
        .u8(request.affect_mod_locks)
        .u8(request.mod_locks) // disabled change, ignored
        .u8(request.lock_group)
        .u8(request.group_lock)
        .u8(request.affect_mod_latches)
        .pad(2) // pad plus the disabled modLatches byte
        .u8(request.latch_group)
        .u16(order, request.group_latch) // disabled change, ignored
        .done()
}

fn xkb_state(client: &mut Client, server: &mut Server, order: Order, major: u8) -> xkb::StateReply {
    let reply = client.roundtrip(server, &xkb::get_state(order, major, xkb::CORE_KEYBOARD));
    xkb::get_state_result(order, &reply)
}

fn xkb_identity(client: &mut Client, server: &mut Server, order: Order) -> Result<u8, String> {
    xkb::identity(client, server, order).map(|(major, _, _)| major)
}

fn xtest_identity(client: &mut Client, server: &mut Server, order: Order) -> Option<(u8, u8, u8)> {
    session::extension_identity(client, server, order, b"XTEST")
}

/// One connection plus the request sequence its next request will carry.
struct Wire {
    client: Client,
    next_sequence: u16,
}

impl Wire {
    fn connect(server: &mut Server, order: Order) -> Result<Self, String> {
        let client = Client::open(server, order, COOKIE)?;
        Ok(Self {
            client,
            next_sequence: 1,
        })
    }

    fn exchange(&mut self, server: &mut Server, request: &[u8]) -> Vec<u8> {
        let expected = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        let packet = self.client.roundtrip_reply(server, request);
        let sequence = self.client.order.u16(&packet[2..4]);
        assert_eq!(sequence, expected, "envelope sequence");
        packet
    }

    fn expect_error(
        &mut self,
        server: &mut Server,
        request: &[u8],
        code: u8,
        bad_value: Option<u32>,
        context: &str,
    ) -> Result<ErrorPacket, String> {
        let packet = self.exchange(server, request);
        let error = session::parse_error(self.client.order, &packet);
        ensure!(
            error.code == code,
            "{context}: error code {}, expected {code}",
            error.code
        );
        if let Some(expected) = bad_value {
            ensure!(
                error.bad_value == expected,
                "{context}: error value {:#x}, expected {expected:#x}",
                error.bad_value
            );
        }
        Ok(error)
    }
}

// --------------------------------------------------------------------- cases

/// TC-297 / AC-189: the v2 mask selects XTEST alone or with `xkb`, discovery
/// names and bases follow bytewise order, and every offer answers 2.1.
pub fn profile__advertises_xtest_only_when_selected() -> Result<(), String> {
    // A v1 record with trailing bits is covered by the ABI create test; here
    // the host selection itself decides (C-32, C-181).
    ensure!(
        matches!(
            select_with_linked(ENABLED_XTEST, 0),
            Err(ProfileError::Unavailable("XTEST"))
        ),
        "a build without the XTEST handlers was accepted"
    );
    ensure!(
        select_with_linked(0, ENABLED_XTEST)
            .map(|items| items.is_empty())
            .unwrap_or(false),
        "the empty selection advertised XTEST"
    );

    let cases: [(u32, &[&[u8]]); 4] = [
        (0, &[]),
        (ENABLED_XKB, &[b"XKEYBOARD"]),
        (ENABLED_XTEST, &[b"XTEST"]),
        (XTEST_XKB, &[b"XKEYBOARD", b"XTEST"]),
    ];
    for (enabled, expected) in cases {
        for order in ORDERS {
            let name = format!("mask {enabled:#x} {order:?}");
            let mut server = profile_server(enabled);
            let mut client = Client::connect(&mut server, order);
            let reply = client.roundtrip(&mut server, &list_extensions(order));
            ensure!(reply[0] == 1, "{name}: ListExtensions did not reply");
            let names = listed_names(order, &reply);
            ensure!(
                names == expected,
                "{name}: ListExtensions {names:?}, expected {expected:?}"
            );

            let identity = xtest_identity(&mut client, &mut server, order);
            if enabled & ENABLED_XTEST == 0 {
                ensure!(identity.is_none(), "{name}: XTEST was advertised");
                continue;
            }
            let (major, first_event, first_error) =
                identity.ok_or_else(|| format!("{name}: XTEST was not advertised"))?;
            // Names allocate major opcodes in bytewise order from 128 (C-9).
            let index = expected
                .iter()
                .position(|candidate| *candidate == b"XTEST")
                .expect("XTEST is in the expected names");
            ensure!(
                major == 128 + index as u8,
                "{name}: XTEST major {major}, expected {}",
                128 + index as u8
            );
            ensure!(
                first_event == 0 && first_error == 0,
                "{name}: XTEST reported bases {first_event}/{first_error}"
            );

            // No version exchange is required; 1.0 and 2.2 both answer 2.1.
            for (offer_major, offer_minor) in [(1u8, 0u16), (2, 2)] {
                let reply = client.roundtrip(
                    &mut server,
                    &get_version(order, major, offer_major, offer_minor),
                );
                ensure!(
                    reply[0] == 1 && reply.len() == 32,
                    "{name}: GetVersion({offer_major}.{offer_minor}) reply shape"
                );
                ensure!(
                    reply[1] == 2 && order.u16(&reply[8..10]) == 1,
                    "{name}: GetVersion({offer_major}.{offer_minor}) reported {}.{}",
                    reply[1],
                    order.u16(&reply[8..10])
                );
                ensure!(
                    order.u32(&reply[4..8]) == 0,
                    "{name}: GetVersion reply carries extra length"
                );
            }
        }
    }
    Ok(())
}

/// TC-298 / AC-189: an incomplete handler set has no instance, undeclared
/// minors answer BadRequest and wrong sizes answer BadLength.
pub fn incomplete_or_undeclared_requests__answer_bad_request_and_bad_length() -> Result<(), String>
{
    // A metadata-only XTEST descriptor cannot be served (C-9, C-33, C-181).
    let mut registry = ExtensionRegistry::new();
    registry
        .register(ExtensionDescriptor::new(
            "XTEST",
            &[0, 2],
            ExtensionKind::MetadataOnly,
        ))
        .expect("descriptor registration");
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    ensure!(
        matches!(
            Server::new(config),
            Err(ServerError::Registry(
                xserver_core::RegistryError::IncompleteImplementation { .. }
            ))
        ),
        "an incomplete XTEST handler set created an instance"
    );

    for order in ORDERS {
        let mut server = profile_server(ENABLED_XTEST);
        let mut wire = Wire::connect(&mut server, order)?;
        let identity = wire.exchange(
            &mut server,
            &session::query_extension_request(order, b"XTEST"),
        );
        ensure!(
            identity[0] == 1 && identity[8] == 1,
            "{order:?}: XTEST missing"
        );
        let major = identity[9];
        ensure!(
            identity[10] == 0 && identity[11] == 0,
            "{order:?}: XTEST reported event/error bases"
        );
        let root = wire.client.root;

        // `CompareCursor`, `GrabControl` and an unassigned minor stay out
        // (C-182).
        for minor in [1u8, 3, 9] {
            let request = Raw::new().u8(major).u8(minor).u16(order, 1).done();
            let error = wire.expect_error(
                &mut server,
                &request,
                ERROR_REQUEST,
                None,
                &format!("{order:?} minor {minor}"),
            )?;
            ensure!(
                error.major == major && error.minor == u16::from(minor),
                "{order:?} minor {minor} reported as {}/{}",
                error.major,
                error.minor
            );
        }

        // A short GetVersion and both a short and a two-event FakeInput are
        // BadLength (C-182).
        let short_version = Raw::new().u8(major).u8(0).u16(order, 1).done();
        wire.expect_error(
            &mut server,
            &short_version,
            ERROR_LENGTH,
            None,
            &format!("{order:?} short GetVersion"),
        )?;
        for units in [8u16, 17] {
            wire.expect_error(
                &mut server,
                &fake_input_of(order, major, units),
                ERROR_LENGTH,
                None,
                &format!("{order:?} FakeInput of {units} units"),
            )?;
        }

        // Nothing was injected and the stream still answers (C-182).
        let pointer = wire.exchange(&mut server, &query_pointer(order, root));
        ensure!(
            query_pointer_position(order, &pointer) == (0, 0),
            "{order:?}: rejected input moved the pointer"
        );
        let keys = wire.exchange(&mut server, &query_keymap(order));
        ensure!(
            keys[8..40].iter().all(|byte| *byte == 0),
            "{order:?}: rejected input pressed a key"
        );
        let version = wire.exchange(&mut server, &get_version(order, major, 2, 1));
        ensure!(
            version[0] == 1 && version[1] == 2 && order.u16(&version[8..10]) == 1,
            "{order:?}: GetVersion after the rejections"
        );
        ensure!(
            !wire.client.has_pending(),
            "{order:?}: rejected requests emitted an event"
        );
    }
    Ok(())
}

/// TC-299 / AC-190: absolute and relative motion clamp to the screen, use the
/// seated pointer and leave host motion working.
pub fn immediate_input__follows_the_nested_seat_pointer() -> Result<(), String> {
    for order in ORDERS {
        let mut server = profile_server(ENABLED_XTEST);
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xtest_identity(&mut client, &mut server, order)
            .ok_or_else(|| format!("{order:?}: XTEST missing"))?;
        let root = client.root;
        let width = client.width;
        let height = client.height;

        // The root watches motion so the delivered coordinates are observable.
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(
                order,
                root,
                &WindowAttributes {
                    event_mask: Some(POINTER_MOTION_MASK),
                    ..WindowAttributes::default()
                },
            ),
        );
        activate(&mut server, 10, 20);

        // A pointer read reports the seated position.
        let pointer = client.roundtrip_reply(&mut server, &query_pointer(order, root));
        ensure!(
            query_pointer_position(order, &pointer) == (10, 20),
            "{order:?}: activation did not seat the pointer"
        );

        // No version exchange happened before the first injected motion.
        client.send_and_pump(
            &mut server,
            &fake_input(order, major, MOTION_NOTIFY, 0, 0, root, 30, 40),
        );
        let motion = client.event();
        ensure!(
            motion[0] == 6,
            "{order:?}: absolute motion did not reach the root selection"
        );
        ensure!(
            order.i16(&motion[20..22]) == 30 && order.i16(&motion[22..24]) == 40,
            "{order:?}: absolute motion coordinates"
        );
        let pointer = client.roundtrip_reply(&mut server, &query_pointer(order, root));
        ensure!(
            query_pointer_position(order, &pointer) == (30, 40),
            "{order:?}: absolute motion did not commit"
        );

        // `None` is a valid root for motion, and an absolute position past the
        // screen clamps to the screen edge (C-183).
        client.send_and_pump(
            &mut server,
            &fake_input(order, major, MOTION_NOTIFY, 0, 0, 0, 30_000, -30_000),
        );
        let event = client.event();
        ensure!(
            order.i16(&event[20..22]) == i16::try_from(width - 1).unwrap()
                && order.i16(&event[22..24]) == 0,
            "{order:?}: clamped absolute motion coordinates"
        );
        let pointer = client.roundtrip_reply(&mut server, &query_pointer(order, root));
        ensure!(
            query_pointer_position(order, &pointer) == (i16::try_from(width - 1).unwrap(), 0),
            "{order:?}: absolute motion did not clamp to {width}x{height}"
        );

        // Detail 1 is a signed offset from the current position.
        client.send_and_pump(
            &mut server,
            &fake_input(order, major, MOTION_NOTIFY, 1, 0, 0, -10, -20),
        );
        let event = client.event();
        ensure!(
            order.i16(&event[20..22]) == i16::try_from(width - 11).unwrap()
                && order.i16(&event[22..24]) == 0,
            "{order:?}: relative motion coordinates"
        );
        let pointer = client.roundtrip_reply(&mut server, &query_pointer(order, root));
        ensure!(
            query_pointer_position(order, &pointer) == (i16::try_from(width - 11).unwrap(), 0),
            "{order:?}: relative motion did not commit"
        );

        // A larger negative offset clamps at the origin.
        client.send_and_pump(
            &mut server,
            &fake_input(order, major, MOTION_NOTIFY, 1, 0, 0, -1000, -1000),
        );
        let _ = client.event();
        let pointer = client.roundtrip_reply(&mut server, &query_pointer(order, root));
        ensure!(
            query_pointer_position(order, &pointer) == (0, 0),
            "{order:?}: relative motion did not clamp at the origin"
        );

        // Host input still drives the same seat (C-185).
        host_motion(&mut server, 200, 100);
        let pointer = client.roundtrip_reply(&mut server, &query_pointer(order, root));
        ensure!(
            query_pointer_position(order, &pointer) == (200, 100),
            "{order:?}: host motion stopped updating the pointer"
        );
    }
    Ok(())
}

/// TC-300 / AC-190: XTEST keys and buttons reach the focused seat with the
/// SendEvent bit clear, repeated presses and unmatched releases are no-ops,
/// and a second client can release what the sender held.
pub fn immediate_input__routes_keys_buttons_and_shared_state() -> Result<(), String> {
    for order in ORDERS {
        let mut server = profile_server(XTEST_XKB);
        let mut first = Client::connect(&mut server, order);
        let (major, _, _) = xtest_identity(&mut first, &mut server, order)
            .ok_or_else(|| format!("{order:?}: XTEST missing"))?;
        let xkb_major = xkb_identity(&mut first, &mut server, order)?;
        let _ = first.roundtrip(&mut server, &xkb_use_extension(order, xkb_major));
        let root = first.root;

        let window = first.xid(0x200);
        first.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                100,
                100,
                0,
                core_wire::INPUT_OUTPUT,
                &WindowAttributes {
                    event_mask: Some(
                        KEY_PRESS_MASK | KEY_RELEASE_MASK | BUTTON_PRESS_MASK | BUTTON_RELEASE_MASK,
                    ),
                    ..WindowAttributes::default()
                },
            ),
        );
        first.send_and_pump(&mut server, &core_wire::map_window(order, window));
        activate(&mut server, 20, 20);
        first.send_and_pump(&mut server, &set_input_focus(order, window));
        // C-185: the toolkit grab routes XTEST input; it is not a private
        // delivery path.  Focus another window and require the grab window
        // to receive the press.
        first.send_and_pump(&mut server, &grab_keyboard(order, window));
        let other = first.xid(0x201);
        first.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                other,
                root,
                0,
                60,
                50,
                50,
                0,
                core_wire::INPUT_OUTPUT,
                &WindowAttributes {
                    event_mask: Some(KEY_PRESS_MASK | KEY_RELEASE_MASK),
                    ..WindowAttributes::default()
                },
            ),
        );
        first.send_and_pump(&mut server, &core_wire::map_window(order, other));
        first.send_and_pump(&mut server, &set_input_focus(order, other));
        first.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_PRESS, 8, 0, 0, 0, 0),
        );
        let event = first.event();
        // Core KeyPress: time@4, root@8, event@12.
        ensure!(
            event[0] == KEY_PRESS && event[1] == 8 && order.u32(&event[12..16]) == window,
            "{order:?}: the grab window missed the XTEST press (type {} detail {})",
            event[0],
            event[1]
        );
        first.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_RELEASE, 8, 0, 0, 0, 0),
        );
        let event = first.event();
        ensure!(
            event[0] == KEY_RELEASE && event[1] == 8 && order.u32(&event[12..16]) == window,
            "{order:?}: the grab window missed the XTEST release"
        );
        first.send_and_pump(&mut server, &set_input_focus(order, window));
        first.send_and_pump(&mut server, &ungrab_keyboard(order));

        // Key presses and releases name the keycode and clear SendEvent.
        for (press, keycode, kind) in [
            (true, 8u8, KEY_PRESS),
            (false, 8, KEY_RELEASE),
            (true, 255, KEY_PRESS),
            (false, 255, KEY_RELEASE),
        ] {
            let request = fake_input(order, major, kind, keycode, 0, 0, 0, 0);
            first.send_and_pump(&mut server, &request);
            let event = first.event();
            ensure!(
                event[0] == kind && event[1] == keycode,
                "{order:?}: key {keycode} event type {} detail {} seq {} major {} minor {}",
                event[0],
                event[1],
                order.u16(&event[2..4]),
                event[10],
                order.u16(&event[8..10])
            );
            let _ = press;
        }

        // A modifier moves the shared XKB state and back again.
        first.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_PRESS, 50, 0, 0, 0, 0),
        );
        let _ = first.event();
        let state = xkb_state(&mut first, &mut server, order, xkb_major);
        ensure!(
            state.mods == xkb::SHIFT,
            "{order:?}: Shift press state {:#x}",
            state.mods
        );
        first.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_RELEASE, 50, 0, 0, 0, 0),
        );
        let _ = first.event();
        let state = xkb_state(&mut first, &mut server, order, xkb_major);
        ensure!(
            state.mods == 0,
            "{order:?}: Shift release state {:#x}",
            state.mods
        );

        // Button 5 inside the focused window.
        for kind in [BUTTON_PRESS, BUTTON_RELEASE] {
            first.send_and_pump(&mut server, &fake_input(order, major, kind, 5, 0, 0, 0, 0));
            let event = first.event();
            ensure!(
                event[0] == kind && event[1] == 5,
                "{order:?}: button 5 event type {} detail {}",
                event[0],
                event[1]
            );
        }

        // A duplicate press and an unmatched release emit nothing (C-185).
        first.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_PRESS, 8, 0, 0, 0, 0),
        );
        let _ = first.event();
        first.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_PRESS, 8, 0, 0, 0, 0),
        );
        ensure!(
            !first.has_pending(),
            "{order:?}: a duplicate press emitted an event"
        );
        first.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_RELEASE, 8, 0, 0, 0, 0),
        );
        let _ = first.event();
        first.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_RELEASE, 8, 0, 0, 0, 0),
        );
        ensure!(
            !first.has_pending(),
            "{order:?}: an unmatched release emitted an event"
        );

        // A second connection releases a control the first one held, even
        // after the first connection closes (C-185).
        let mut second = Client::connect(&mut server, order);
        let second_window = second.xid(0x300);
        second.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                second_window,
                root,
                0,
                0,
                100,
                100,
                0,
                core_wire::INPUT_OUTPUT,
                &WindowAttributes {
                    event_mask: Some(KEY_PRESS_MASK | KEY_RELEASE_MASK),
                    ..WindowAttributes::default()
                },
            ),
        );
        second.send_and_pump(&mut server, &core_wire::map_window(order, second_window));
        second.send_and_pump(&mut server, &set_input_focus(order, second_window));
        first.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_PRESS, 50, 0, 0, 0, 0),
        );
        let event = second.event();
        ensure!(
            event[0] == KEY_PRESS && event[1] == 50,
            "{order:?}: the focused second client missed the press"
        );
        drop(first);
        drive(&mut server);
        second.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_RELEASE, 50, 0, 0, 0, 0),
        );
        let event = second.event();
        ensure!(
            event[0] == KEY_RELEASE && event[1] == 50,
            "{order:?}: the second client could not release the held key"
        );
    }

    // XI2 subscriptions receive the same XTEST key commit (C-185).
    let mut server = profile_server(XTEST_XKB | ENABLED_XI2);
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = xtest_identity(&mut client, &mut server, Order::Le)
        .ok_or("XTEST missing on the XI2 profile")?;
    let (xi_major, _, _) =
        session::extension_identity(&mut client, &mut server, Order::Le, b"XInputExtension")
            .ok_or("XInputExtension missing on the XI2 profile")?;
    let root = client.root;
    let window = client.xid(0x400);
    client.send_and_pump(
        &mut server,
        &core_wire::create_window(
            Order::Le,
            window,
            root,
            0,
            0,
            100,
            100,
            0,
            core_wire::INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
    client.send_and_pump(&mut server, &core_wire::map_window(Order::Le, window));
    client.send_and_pump(
        &mut server,
        &xi2::select_events(
            Order::Le,
            xi_major,
            window,
            &[xi2::Mask::of(xi2::ALL_DEVICES, &[xi2::EVTYPE_KEY_PRESS])],
        ),
    );
    activate(&mut server, 20, 20);
    client.send_and_pump(&mut server, &set_input_focus(Order::Le, window));
    client.send_and_pump(
        &mut server,
        &fake_input(Order::Le, major, KEY_PRESS, 8, 0, 0, 0, 0),
    );
    let record = client.generic_event();
    ensure!(
        record[0] == 35,
        "XI2 record type {}, expected 35",
        record[0]
    );
    ensure!(
        Order::Le.u16(&record[8..10]) == xi2::EVTYPE_KEY_PRESS,
        "XI2 evtype {}, expected KeyPress",
        Order::Le.u16(&record[8..10])
    );
    ensure!(
        Order::Le.u16(&record[10..12]) == 3 && Order::Le.u32(&record[16..20]) == 8,
        "XI2 XTEST key record device {} detail {}",
        Order::Le.u16(&record[10..12]),
        Order::Le.u32(&record[16..20])
    );
    Ok(())
}

/// TC-301 / AC-191: every immediate operand is validated before any state
/// change, and an admission refusal answers BadAlloc.
pub fn immediate_input__validates_operands_without_side_effects() -> Result<(), String> {
    for order in ORDERS {
        let mut server = profile_server(ENABLED_XTEST);
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xtest_identity(&mut client, &mut server, order)
            .ok_or_else(|| format!("{order:?}: XTEST missing"))?;
        let root = client.root;
        let child = client.xid(0x500);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                child,
                root,
                0,
                0,
                10,
                10,
                0,
                core_wire::INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        activate(&mut server, 30, 30);
        let pointer = client.roundtrip_reply(&mut server, &query_pointer(order, root));
        ensure!(
            query_pointer_position(order, &pointer) == (30, 30),
            "{order:?}: seated pointer before validation"
        );

        let cases: [(u8, u8, u32, u32, u32, u8); 8] = [
            // type, detail, time, root, expected bad value, expected code
            (0, 0, 0, 0, 0, ERROR_VALUE),
            (7, 0, 0, 0, 7, ERROR_VALUE),
            (KEY_PRESS, 7, 0, 0, 7, ERROR_VALUE),
            (KEY_PRESS, 0, 0, 0, 0, ERROR_VALUE),
            (BUTTON_PRESS, 0, 0, 0, 0, ERROR_VALUE),
            (BUTTON_PRESS, 6, 0, 0, 6, ERROR_VALUE),
            (MOTION_NOTIFY, 2, 0, 0, 2, ERROR_VALUE),
            (MOTION_NOTIFY, 0, 5, 0, 5, ERROR_VALUE),
        ];
        for (kind, detail, time, _, bad_value, code) in cases {
            let request = fake_input(order, major, kind, detail, time, 0, 0, 0);
            let packet = client.roundtrip_reply(&mut server, &request);
            let error = session::parse_error(order, &packet);
            ensure!(
                error.code == code && error.bad_value == bad_value,
                "{order:?}: type {kind} detail {detail} time {time} error {} value {}",
                error.code,
                error.bad_value
            );
            ensure!(
                !client.has_pending(),
                "{order:?}: invalid operands emitted an event"
            );
        }

        // Motion roots: a non-window is BadWindow, a live non-root is
        // BadValue (C-183).
        let missing = 0x00FF_FF00;
        let packet = client.roundtrip_reply(
            &mut server,
            &fake_input(order, major, MOTION_NOTIFY, 0, 0, missing, 1, 1),
        );
        let error = session::parse_error(order, &packet);
        ensure!(
            error.code == ERROR_WINDOW && error.bad_value == missing,
            "{order:?}: non-window root error {} value {:#x}",
            error.code,
            error.bad_value
        );
        let packet = client.roundtrip_reply(
            &mut server,
            &fake_input(order, major, MOTION_NOTIFY, 0, 0, child, 1, 1),
        );
        let error = session::parse_error(order, &packet);
        ensure!(
            error.code == ERROR_VALUE && error.bad_value == child,
            "{order:?}: live child root error {} value {:#x}",
            error.code,
            error.bad_value
        );

        // The rejected requests changed neither pointer nor pressed state.
        let pointer = client.roundtrip_reply(&mut server, &query_pointer(order, root));
        ensure!(
            query_pointer_position(order, &pointer) == (30, 30),
            "{order:?}: rejected input moved the pointer"
        );
        let keys = client.roundtrip(&mut server, &query_keymap(order));
        ensure!(
            keys[8..40].iter().all(|byte| *byte == 0),
            "{order:?}: rejected input pressed a key"
        );

        // A host that admits no queued input forces the pre-commit refusal
        // (C-12, C-25): the seat keeps its committed state.
        let mut registry = ExtensionRegistry::new();
        for descriptor in
            xserver_core::profile::select(ENABLED_XTEST).map_err(|error| format!("{error:?}"))?
        {
            registry
                .register(descriptor)
                .map_err(|error| format!("register: {error}"))?;
        }
        let mut config = ServerConfig::new(COOKIE);
        config.registry = registry;
        config.limits.max_queued_input = 0;
        let mut refused = Server::new(config).map_err(|error| format!("start: {error}"))?;
        let mut refused_client = Client::connect(&mut refused, order);
        let (refused_major, _, _) = xtest_identity(&mut refused_client, &mut refused, order)
            .ok_or_else(|| format!("{order:?}: XTEST missing on the refusal instance"))?;
        activate(&mut refused, 30, 30);
        let packet = refused_client.roundtrip_reply(
            &mut refused,
            &fake_input(order, refused_major, MOTION_NOTIFY, 0, 0, 0, 1, 1),
        );
        let error = session::parse_error(order, &packet);
        ensure!(
            error.code == ERROR_ALLOC && error.major == refused_major,
            "{order:?}: full admission error {} major {}",
            error.code,
            error.major
        );
        let pointer =
            refused_client.roundtrip(&mut refused, &query_pointer(order, refused_client.root));
        ensure!(
            query_pointer_position(order, &pointer) == (30, 30),
            "{order:?}: refused input changed the seat"
        );
        ensure!(
            !refused_client.has_pending(),
            "{order:?}: refused input emitted an event"
        );
    }
    Ok(())
}

/// TC-302 / AC-191: only an authenticated active seat accepts injection, and
/// cancellation releases held controls without replay.
pub fn seat_authority__gates_injection_and_cancellation() -> Result<(), String> {
    for order in ORDERS {
        let mut server = profile_server(XTEST_XKB);
        // Authentication stays enabled on the opted-in display (C-4, C-184).
        let mut unauthenticated = Client::open(&mut server, order, b"wrong-cookie")
            .map_err(|error| format!("{order:?}: open: {error}"))?;
        ensure!(
            unauthenticated.setup_status == 0,
            "{order:?}: an unauthenticated setup succeeded"
        );
        drop(unauthenticated);

        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xtest_identity(&mut client, &mut server, order)
            .ok_or_else(|| format!("{order:?}: XTEST missing"))?;
        let xkb_major = xkb_identity(&mut client, &mut server, order)?;
        let _ = client.roundtrip(&mut server, &xkb_use_extension(order, xkb_major));
        let root = client.root;
        let window = client.xid(0x600);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                100,
                100,
                0,
                core_wire::INPUT_OUTPUT,
                &WindowAttributes {
                    event_mask: Some(
                        KEY_PRESS_MASK | KEY_RELEASE_MASK | BUTTON_PRESS_MASK | BUTTON_RELEASE_MASK,
                    ),
                    ..WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));

        // Inactive seat: every well-framed FakeInput is BadAccess (C-184).
        let packet = client.roundtrip_reply(
            &mut server,
            &fake_input(order, major, KEY_PRESS, 8, 0, 0, 0, 0),
        );
        let error = session::parse_error(order, &packet);
        ensure!(
            error.code == ERROR_ACCESS,
            "{order:?}: inactive seat error {}",
            error.code
        );
        let keys = client.roundtrip(&mut server, &query_keymap(order));
        ensure!(
            keys[8..40].iter().all(|byte| *byte == 0),
            "{order:?}: rejected inactive input pressed a key"
        );

        // Hold a key and a button, then cancel the seat: the releases commit
        // before the cancellation leaves no pressed state (C-22, C-185).
        activate(&mut server, 20, 20);
        client.send_and_pump(&mut server, &set_input_focus(order, window));
        client.send_and_pump(
            &mut server,
            &fake_input(order, major, KEY_PRESS, 8, 0, 0, 0, 0),
        );
        let _ = client.event();
        client.send_and_pump(
            &mut server,
            &fake_input(order, major, BUTTON_PRESS, 1, 0, 0, 0, 0),
        );
        let _ = client.event();
        deactivate(&mut server);
        // The request is processed after the cancellation commits (C-21).
        let packet = exchange_with_drive(
            &mut client,
            &mut server,
            &fake_input(order, major, KEY_PRESS, 8, 0, 0, 0, 0),
        );
        let error = session::parse_error(order, &packet);
        ensure!(
            error.code == ERROR_ACCESS,
            "{order:?}: cancelling seat error {}",
            error.code
        );
        let mut releases: Vec<(u8, u8)> = Vec::new();
        while client.has_pending() {
            let event = client.event();
            if event[0] == KEY_RELEASE || event[0] == BUTTON_RELEASE {
                releases.push((event[0], event[1]));
            }
        }
        ensure!(
            releases == [(BUTTON_RELEASE, 1), (KEY_RELEASE, 8)],
            "{order:?}: cancellation releases {releases:?} (buttons then keys, C-22)"
        );
        let keys = client.roundtrip(&mut server, &query_keymap(order));
        ensure!(
            keys[8..40].iter().all(|byte| *byte == 0),
            "{order:?}: cancellation left a key pressed"
        );
        // No replay: the queue is drained and nothing else arrives.
        drive(&mut server);
        ensure!(
            !client.has_pending(),
            "{order:?}: cancellation replayed input"
        );

        // A fresh activation drops the old grab; host input works again
        // without it (C-23).
        activate(&mut server, 40, 40);
        let grab_window = client.xid(0x601);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                grab_window,
                root,
                0,
                0,
                50,
                50,
                0,
                core_wire::INPUT_OUTPUT,
                &WindowAttributes {
                    event_mask: Some(KEY_PRESS_MASK | KEY_RELEASE_MASK),
                    ..WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, grab_window));
        client.send_and_pump(&mut server, &grab_keyboard(order, grab_window));
        let focus_window = client.xid(0x602);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                focus_window,
                root,
                0,
                0,
                50,
                50,
                0,
                core_wire::INPUT_OUTPUT,
                &WindowAttributes {
                    event_mask: Some(KEY_PRESS_MASK | KEY_RELEASE_MASK),
                    ..WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, focus_window));
        deactivate(&mut server);
        drive(&mut server);
        activate(&mut server, 40, 40);
        client.send_and_pump(&mut server, &set_input_focus(order, focus_window));
        host_key_press(&mut server, 8);
        let event = client.event();
        ensure!(
            event[0] == KEY_PRESS && event[1] == 8 && order.u32(&event[12..16]) == focus_window,
            "{order:?}: host input after reactivation went to window {:#x}",
            order.u32(&event[12..16])
        );
        ensure!(
            !client.has_pending(),
            "{order:?}: the retired grab delivered a duplicate"
        );
    }
    Ok(())
}

/// TC-303 / AC-192: the combined profile accepts exactly the fixed-group
/// lock, and `xkb` alone never exposes it.
pub fn group_lock__is_a_void_no_op_only_in_the_combined_profile() -> Result<(), String> {
    // The combined selection declares minor 5; `xkb` alone does not (C-186).
    let plain = select_with_linked(ENABLED_XKB, u32::MAX)
        .map_err(|error| format!("xkb selection: {error:?}"))?;
    ensure!(
        !plain
            .iter()
            .any(|descriptor| descriptor.name == "XKEYBOARD"
                && descriptor.request_minors.contains(&5)),
        "the xkb-only selection declared LatchLockState"
    );
    let combined = select_with_linked(XTEST_XKB, u32::MAX)
        .map_err(|error| format!("combined selection: {error:?}"))?;
    ensure!(
        combined
            .iter()
            .any(|descriptor| descriptor.name == "XKEYBOARD"
                && descriptor.request_minors.contains(&5)),
        "the combined selection did not declare LatchLockState"
    );

    // A registry that pairs XTEST with the plain XKB descriptor cannot serve
    // the combined selection (C-33, C-85).
    let mut registry = ExtensionRegistry::new();
    registry
        .register(xserver_core::xtest_extension())
        .expect("XTEST descriptor");
    registry
        .register(xserver_core::xkb_extension())
        .expect("XKB descriptor");
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    ensure!(
        matches!(
            Server::new(config),
            Err(ServerError::Registry(
                xserver_core::RegistryError::IncompleteImplementation { .. }
            ))
        ),
        "a combined selection without LatchLockState created an instance"
    );

    for order in ORDERS {
        // `xkb` alone rejects the minor as undeclared.
        let mut xkb_only = profile_server(ENABLED_XKB);
        let mut client = Client::connect(&mut xkb_only, order);
        let (xkb_major, _, _) = xkb::identity(&mut client, &mut xkb_only, order)?;
        let _ = client.roundtrip(&mut xkb_only, &xkb_use_extension(order, xkb_major));
        let packet = client.roundtrip_reply(
            &mut xkb_only,
            &latch_lock_state(order, xkb_major, &LatchLock::default()),
        );
        let error = session::parse_error(order, &packet);
        ensure!(
            error.code == ERROR_REQUEST && error.major == xkb_major && error.minor == 5,
            "{order:?}: xkb-only LatchLockState error {} {}/{}",
            error.code,
            error.major,
            error.minor
        );

        // Combined before negotiation is BadAccess (C-87).
        let mut server = profile_server(XTEST_XKB);
        let mut client = Client::connect(&mut server, order);
        let (xkb_major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        let packet = client.roundtrip_reply(
            &mut server,
            &latch_lock_state(order, xkb_major, &LatchLock::default()),
        );
        let error = session::parse_error(order, &packet);
        ensure!(
            error.code == ERROR_ACCESS && error.major == xkb_major && error.minor == 5,
            "{order:?}: pre-negotiation lock error {}",
            error.code
        );

        // After negotiation the C-186 form is accepted as a no-op.
        let _ = client.roundtrip(&mut server, &xkb_use_extension(order, xkb_major));
        let before = xkb_state(&mut client, &mut server, order, xkb_major);
        client.send_and_pump(
            &mut server,
            &latch_lock_state(order, xkb_major, &LatchLock::default()),
        );
        ensure!(
            !client.has_pending(),
            "{order:?}: accepted lock produced a reply or notification"
        );
        let after = xkb_state(&mut client, &mut server, order, xkb_major);
        ensure!(
            after == before,
            "{order:?}: the void lock changed the keyboard state"
        );
        ensure!(
            !client.has_pending(),
            "{order:?}: the void lock emitted a notification"
        );

        // Operands of disabled changes stay ignored (C-186).
        for request in [
            LatchLock {
                mod_locks: 0x5A,
                ..LatchLock::default()
            },
            LatchLock {
                group_latch: 0x1234,
                ..LatchLock::default()
            },
        ] {
            client.send_and_pump(&mut server, &latch_lock_state(order, xkb_major, &request));
            ensure!(
                !client.has_pending(),
                "{order:?}: an ignored disabled operand was rejected"
            );
            ensure!(
                xkb_state(&mut client, &mut server, order, xkb_major) == before,
                "{order:?}: an ignored disabled operand changed the state"
            );
        }

        // Every other operand form on the valid device is BadValue.
        let variants = [
            LatchLock {
                group_lock: 1,
                ..LatchLock::default()
            },
            LatchLock {
                affect_mod_locks: 1,
                ..LatchLock::default()
            },
            LatchLock {
                affect_mod_latches: 1,
                ..LatchLock::default()
            },
            LatchLock {
                latch_group: 1,
                ..LatchLock::default()
            },
            LatchLock {
                lock_group: 0,
                ..LatchLock::default()
            },
        ];
        for request in variants {
            let packet =
                client.roundtrip_reply(&mut server, &latch_lock_state(order, xkb_major, &request));
            let error = session::parse_error(order, &packet);
            ensure!(
                error.code == ERROR_VALUE && error.major == xkb_major && error.minor == 5,
                "{order:?}: accepted alternate lock operands (error {})",
                error.code
            );
        }
        let unchanged = xkb_state(&mut client, &mut server, order, xkb_major);
        ensure!(
            unchanged == before,
            "{order:?}: a rejected lock changed the keyboard state"
        );
        ensure!(
            !client.has_pending(),
            "{order:?}: a rejected lock emitted a notification"
        );
    }
    Ok(())
}
