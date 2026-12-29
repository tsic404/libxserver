//! XInput 2.0 single-seat subset (AC-174, C-173–C-178).
//!
//! Every request, reply field and record is assembled and read independently
//! of the server's codecs so a codec defect cannot certify itself.

use xserver_core::profile::{
    select, select_with_linked, ProfileError, ENABLED_PRESENT, ENABLED_XFIXES_DAMAGE, ENABLED_XI2,
    LINKED_GENERIC_EVENT, LINKED_PRESENT, LINKED_XI2,
};
use xserver_core::Server;

use crate::core_wire::{self, WindowAttributes, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{
    extension_identity, list_extensions_request, parse_error, server_with_extensions,
    server_with_extensions_embedded, Client,
};
use crate::wirebytes::Order;
use crate::xi2_wire as xi2;

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

const ERROR_REQUEST: u8 = 1;
const ERROR_VALUE: u8 = 2;
const ERROR_WINDOW: u8 = 3;

fn xi2_server(embedded: bool) -> Server {
    server_with_extensions_embedded(ENABLED_XI2, embedded)
}

/// Discover `XInputExtension` and negotiate 2.0 on one connection.
fn attach(server: &mut Server, order: Order) -> (Client, u8, u8) {
    let mut client = Client::connect(server, order);
    let (major, _, error_base) = extension_identity(&mut client, server, order, b"XInputExtension")
        .expect("XInputExtension is discoverable");
    let reply = client.roundtrip(server, &xi2::query_version(order, major, 2, 4));
    assert_eq!(reply[0], 1, "{order:?} XIQueryVersion did not reply");
    (client, major, error_base)
}

fn drive(server: &mut Server) {
    for _ in 0..8 {
        server.dispatch(4096);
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

/// Core `SetInputFocus` (opcode 42) so the seat has a key target.
fn set_input_focus(client: &mut Client, server: &mut Server, order: Order, window: u32) {
    let request = crate::wirebytes::Raw::new()
        .u8(42)
        .u8(1)
        .u16(order, 3)
        .u32(order, window)
        .u32(order, 0)
        .done();
    client.send_and_pump(server, &request);
    // `SetInputFocus` has no reply; `GetInputFocus` confirms it took effect.
    let query = crate::wirebytes::Raw::new()
        .u8(43)
        .u8(0)
        .u16(order, 1)
        .done();
    let reply = client.roundtrip_reply(server, &query);
    assert_eq!(
        reply[0], 1,
        "{order:?} GetInputFocus gave error code {}",
        reply[1]
    );
    assert_eq!(
        order.u32(&reply[8..12]),
        window,
        "{order:?} SetInputFocus did not take effect"
    );
}

fn motion(server: &mut Server, x: i32, y: i32, time: u64) {
    assert_eq!(
        server.inject_input(1, x, y, 0, 0, time),
        xserver_core::Status::Ok,
        "pointer motion"
    );
    drive(server);
}

fn create_window(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    index: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> u32 {
    let window = client.xid(index);
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(0);
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            window,
            client.root,
            x,
            y,
            width,
            height,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    );
    client.send_and_pump(server, &core_wire::map_window(order, window));
    window
}

// -------------------------------------------------------------------- tests

/// C-174, C-32: the `xi2` bit is independent, and the shared Generic Event
/// Extension is registered exactly once whichever producer selects it.
pub fn profile_bits__select_xi2_alone_and_share_one_generic_event_registration(
) -> Result<(), String> {
    let names = |selected: Vec<xserver_core::ExtensionDescriptor>| {
        let mut names: Vec<String> = selected.into_iter().map(|item| item.name).collect();
        names.sort();
        names
    };
    ensure!(
        names(select(ENABLED_XI2).map_err(|error| format!("{error:?}"))?)
            == ["Generic Event Extension", "XInputExtension"],
        "xi2 alone did not select the XI2 set plus its envelope"
    );
    ensure!(
        names(
            select(ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE | ENABLED_XI2)
                .map_err(|error| format!("{error:?}"))?
        ) == [
            "DAMAGE",
            "Generic Event Extension",
            "Present",
            "XFIXES",
            "XInputExtension"
        ],
        "both producers did not share one Generic Event Extension"
    );
    // Both producers on one connection must still register GE once; a second
    // registration would refuse the descriptor set as a duplicate name.
    let selected = select(ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE | ENABLED_XI2)
        .map_err(|error| format!("{error:?}"))?;
    let generic = selected
        .iter()
        .filter(|item| item.name == "Generic Event Extension")
        .count();
    ensure!(
        generic == 1,
        "Generic Event Extension registered {generic} times"
    );
    ensure!(
        select(0).map(|items| items.is_empty()).unwrap_or(false),
        "the empty selection advertised an extension"
    );
    // A build missing either implementation refuses the selection (C-174).
    ensure!(
        matches!(
            select_with_linked(ENABLED_XI2, LINKED_GENERIC_EVENT),
            Err(ProfileError::Unavailable("XInputExtension"))
        ),
        "a build without the XI2 handlers was accepted"
    );
    ensure!(
        matches!(
            select_with_linked(ENABLED_XI2, LINKED_XI2),
            Err(ProfileError::Unavailable("Generic Event Extension"))
        ),
        "a build without Generic Events was accepted"
    );
    ensure!(
        matches!(
            select_with_linked(
                ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE | ENABLED_XI2,
                LINKED_GENERIC_EVENT | LINKED_PRESENT | LINKED_XI2 | 0x100 | 0x200
            ),
            Ok(_)
        ),
        "a complete build refused the combined selection"
    );
    Ok(())
}

/// C-173, C-174: discovery reports 2.0, no ordinary event range and an error
/// base with room for the five contiguous codes (their identity is asserted in
/// `device_pair__` and the ABI test), and both version queries answer.
pub fn discovery__reports_2_0_and_a_contiguous_error_base_in_both_byte_orders() -> Result<(), String>
{
    for order in ORDERS {
        let mut server = xi2_server(false);
        let mut client = Client::connect(&mut server, order);
        let (major, first_event, error_base) =
            extension_identity(&mut client, &mut server, order, b"XInputExtension")
                .ok_or_else(|| format!("{order:?} XInputExtension missing"))?;
        ensure!(
            (128..=255).contains(&major),
            "{order:?} XI major {major} outside 128-255"
        );
        ensure!(
            first_event == 0,
            "{order:?} XI reported an ordinary event base {first_event}"
        );
        ensure!(
            (128..=251).contains(&error_base),
            "{order:?} XI error base {error_base} outside 128-251"
        );
        // Five offsets from the base must still fit the error code space.
        ensure!(
            u16::from(error_base) + 4 <= u16::from(u8::MAX),
            "{order:?} five error codes from {error_base} do not fit"
        );

        // GetExtensionVersion reports the 2.0 pair and present=true.
        let reply = client.roundtrip(
            &mut server,
            &xi2::get_extension_version(order, major, b"XInputExtension"),
        );
        ensure!(
            reply[0] == 1 && reply.len() == 32,
            "{order:?} GetExtensionVersion reply shape"
        );
        ensure!(
            reply[1] == 1,
            "{order:?} GetExtensionVersion reply type {}",
            reply[1]
        );
        ensure!(
            order.u16(&reply[8..10]) == 2 && order.u16(&reply[10..12]) == 0,
            "{order:?} GetExtensionVersion did not report 2.0"
        );
        ensure!(reply[12] == 1, "{order:?} XI was not present");

        // XIQueryVersion answers 2.0 for an offer of 2.4.
        let reply = client.roundtrip(&mut server, &xi2::query_version(order, major, 2, 4));
        ensure!(
            reply[0] == 1 && order.u16(&reply[8..10]) == 2 && order.u16(&reply[10..12]) == 0,
            "{order:?} XIQueryVersion did not answer 2.0"
        );

        // A major below 2 is BadValue.
        let error = parse_error(
            order,
            &client.roundtrip(&mut server, &xi2::query_version(order, major, 1, 0)),
        );
        ensure!(
            error.code == ERROR_VALUE && error.bad_value == 1,
            "{order:?} XIQueryVersion 1.0 gave {:?}",
            (error.code, error.bad_value)
        );

        // The names are advertised in bytewise order.
        let list = client.roundtrip(&mut server, &list_extensions_request(order));
        let count = list[1] as usize;
        let mut offset = 32;
        let mut listed = Vec::new();
        for _ in 0..count {
            let length = list[offset] as usize;
            listed
                .push(String::from_utf8_lossy(&list[offset + 1..offset + 1 + length]).into_owned());
            offset += 1 + length;
        }
        ensure!(
            listed == ["Generic Event Extension", "XInputExtension"],
            "{order:?} ListExtensions order {listed:?}"
        );
    }
    Ok(())
}

/// C-173: both producers on one connection answer on their own discovered
/// major opcodes, and a missing handler for either gives no instance.
pub fn producers__dispatch_on_their_own_opcodes_on_one_connection() -> Result<(), String> {
    for order in ORDERS {
        let mut server =
            server_with_extensions(ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE | ENABLED_XI2);
        let mut client = Client::connect(&mut server, order);
        let (present, _, present_error) =
            extension_identity(&mut client, &mut server, order, b"Present")
                .ok_or_else(|| format!("{order:?} Present missing"))?;
        let (generic, _, generic_error) =
            extension_identity(&mut client, &mut server, order, b"Generic Event Extension")
                .ok_or_else(|| format!("{order:?} GE missing"))?;
        let (xinput, _, xinput_error) =
            extension_identity(&mut client, &mut server, order, b"XInputExtension")
                .ok_or_else(|| format!("{order:?} XI missing"))?;
        ensure!(
            present_error == 0 && generic_error == 0 && xinput_error != 0,
            "{order:?} error bases {present_error}/{generic_error}/{xinput_error}"
        );
        ensure!(
            present != generic && generic != xinput && present != xinput,
            "{order:?} the three extensions shared an opcode"
        );

        // Present still negotiates and answers on its own major.
        let reply = client.roundtrip(
            &mut server,
            &crate::present::query_version(order, generic, 1, 0),
        );
        ensure!(
            reply[0] == 1 && order.u16(&reply[8..10]) == 1,
            "{order:?} GE version query after XI discovery"
        );
        let reply = client.roundtrip(
            &mut server,
            &crate::present::present_query_version(order, present, 1, 0),
        );
        ensure!(reply[0] == 1, "{order:?} Present version query");
        // ... and XI2 answers on its own major on the same connection.
        let reply = client.roundtrip(&mut server, &xi2::query_version(order, xinput, 2, 0));
        ensure!(
            reply[0] == 1 && order.u16(&reply[8..10]) == 2,
            "{order:?} XIQueryVersion after Present negotiation"
        );

        // An unknown well-framed minor is BadRequest, not a desynchronized
        // stream (C-33).
        let error = parse_error(
            order,
            &client.roundtrip(&mut server, &xi2::unadmitted_minor(order, xinput, 9)),
        );
        ensure!(
            error.code == ERROR_REQUEST && error.minor == 9,
            "{order:?} unadmitted minor gave {:?}",
            (error.code, error.minor)
        );
        let reply = client.roundtrip(&mut server, &xi2::query_version(order, xinput, 2, 0));
        ensure!(
            reply[0] == 1,
            "{order:?} stream desynchronized after BadRequest"
        );
    }
    Ok(())
}

/// C-177: `XIQueryDevice` reports the one logical pair with stable IDs, and
/// `XIGetClientPointer` names the master pointer.
pub fn device_pair__reports_one_logical_pointer_and_keyboard() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(false);
        let (mut client, major, _) = attach(&mut server, order);

        for selector in [xi2::ALL_DEVICES, xi2::ALL_MASTER_DEVICES] {
            let reply = client.roundtrip(&mut server, &xi2::query_device(order, major, selector));
            let parsed = xi2::parse_query_device(order, &reply)?;
            ensure!(
                parsed.num_infos == 2 && parsed.infos.len() == 2,
                "{order:?} selector {selector} reported {} devices",
                parsed.num_infos
            );
            let pointer = &parsed.infos[0];
            let keyboard = &parsed.infos[1];
            ensure!(
                pointer.deviceid == xi2::MASTER_POINTER
                    && pointer.device_use == 1
                    && pointer.attachment == xi2::MASTER_KEYBOARD
                    && pointer.enabled == 1,
                "{order:?} pointer record {pointer:?}"
            );
            ensure!(
                keyboard.deviceid == xi2::MASTER_KEYBOARD
                    && keyboard.device_use == 2
                    && keyboard.attachment == xi2::MASTER_POINTER
                    && keyboard.enabled == 1,
                "{order:?} keyboard record {keyboard:?}"
            );
            // The pointer carries a button class and two relative axes.
            ensure!(
                pointer.classes.len() == 3
                    && pointer.classes[0] == (1, 8)
                    && pointer.classes[1].0 == 2
                    && pointer.classes[2].0 == 2,
                "{order:?} pointer classes {:?}",
                pointer.classes
            );
            // The keyboard carries the C-88 keycode class: 8..=255.
            ensure!(
                keyboard.classes.len() == 1 && keyboard.classes[0].0 == 0,
                "{order:?} keyboard classes {:?}",
                keyboard.classes
            );
            ensure!(
                keyboard.classes[0].1 == 2 + 248,
                "{order:?} keyboard key class length {}",
                keyboard.classes[0].1
            );
        }

        // A concrete selector lists only that device.
        let reply = client.roundtrip(
            &mut server,
            &xi2::query_device(order, major, xi2::MASTER_KEYBOARD),
        );
        let parsed = xi2::parse_query_device(order, &reply)?;
        ensure!(
            parsed.num_infos == 1 && parsed.infos[0].deviceid == xi2::MASTER_KEYBOARD,
            "{order:?} concrete selector reported {} devices",
            parsed.num_infos
        );

        // An invalid device id is BadDevice, offset 0 from first_error.
        let (_, _, error_base) =
            extension_identity(&mut client, &mut server, order, b"XInputExtension").unwrap();
        let error = parse_error(
            order,
            &client.roundtrip(&mut server, &xi2::query_device(order, major, 77)),
        );
        ensure!(
            error.code == error_base && error.bad_value == 77,
            "{order:?} unknown device gave code {} value {}",
            error.code,
            error.bad_value
        );

        // XIGetClientPointer names the master pointer.
        let reply = client.roundtrip(
            &mut server,
            &xi2::get_client_pointer(order, major, client.root),
        );
        ensure!(
            reply[0] == 1 && reply[8] == 1 && order.u16(&reply[10..12]) == xi2::MASTER_POINTER,
            "{order:?} XIGetClientPointer reply"
        );

        // A device property is absent: type None, format zero, empty value.
        let reply = client.roundtrip(&mut server, &xi2::get_property(order, major, 2, 1));
        ensure!(
            reply[0] == 1
                && order.u32(&reply[8..12]) == 0
                && order.u32(&reply[16..20]) == 0
                && reply[20] == 0
                && reply.len() == 32,
            "{order:?} XIGetProperty did not report an absent property"
        );
    }
    Ok(())
}

/// C-177: `XIQueryPointer` reports the committed seat position relative to the
/// requested window.
pub fn query_pointer__reports_the_committed_seat_position() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(true);
        let (mut client, major, _) = attach(&mut server, order);
        let window = create_window(&mut client, &mut server, order, 0x8100, 20, 30, 40, 40);
        activate(&mut server, 45, 55);

        let reply = client.roundtrip(
            &mut server,
            &xi2::query_pointer(order, major, window, xi2::MASTER_POINTER),
        );
        ensure!(reply[0] == 1, "{order:?} XIQueryPointer did not reply");
        ensure!(
            order.u32(&reply[8..12]) == client.root,
            "{order:?} XIQueryPointer root"
        );
        ensure!(
            order.u32(&reply[12..16]) == 0,
            "{order:?} XIQueryPointer reported a child for a leaf window"
        );
        let root_x = order.u32(&reply[16..20]) as i32 >> 16;
        let root_y = order.u32(&reply[20..24]) as i32 >> 16;
        let win_x = order.u32(&reply[24..28]) as i32 >> 16;
        let win_y = order.u32(&reply[28..32]) as i32 >> 16;
        ensure!(
            (root_x, root_y) == (45, 55),
            "{order:?} root position ({root_x}, {root_y})"
        );
        ensure!(
            (win_x, win_y) == (45 - 20, 55 - 30),
            "{order:?} window position ({win_x}, {win_y})"
        );
        ensure!(reply[32] == 1, "{order:?} same_screen was not true");

        let root_reply = client.roundtrip(
            &mut server,
            &xi2::query_pointer(order, major, client.root, xi2::MASTER_POINTER),
        );
        ensure!(
            root_reply[0] == 1
                && order.u32(&root_reply[8..12]) == client.root
                && order.u32(&root_reply[12..16]) == window,
            "{order:?} XIQueryPointer did not report the direct root child"
        );
        motion(&mut server, 5, 5, 1);
        let root_reply = client.roundtrip(
            &mut server,
            &xi2::query_pointer(order, major, client.root, xi2::MASTER_POINTER),
        );
        ensure!(
            root_reply[0] == 1 && order.u32(&root_reply[12..16]) == 0,
            "{order:?} XIQueryPointer reported a child with no hit"
        );

        // A non-window is BadWindow.
        let error = parse_error(
            order,
            &client.roundtrip(
                &mut server,
                &xi2::query_pointer(order, major, 0x00ff_ffff, xi2::MASTER_POINTER),
            ),
        );
        ensure!(
            error.code == ERROR_WINDOW,
            "{order:?} XIQueryPointer on a non-window gave {}",
            error.code
        );
    }
    Ok(())
}

/// C-175: subscriptions replace per `(window, device)`, a zero mask clears
/// them, and a destroyed window retires what it held.
pub fn subscriptions__replace_clear_and_retire_with_the_window() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(true);
        let (mut client, major, error_base) = attach(&mut server, order);
        let window = create_window(&mut client, &mut server, order, 0x8200, 0, 0, 80, 80);

        // Motion on the root for all devices.
        client.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                major,
                client.root,
                &[xi2::Mask::of(xi2::ALL_DEVICES, &[xi2::EVTYPE_MOTION])],
            ),
        );
        activate(&mut server, 10, 10);
        motion(&mut server, 10, 10, 2);
        let event = client.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_MOTION
                && record.deviceid == xi2::MASTER_POINTER
                && record.extension == major,
            "{order:?} motion record {record:?}"
        );
        ensure!(
            record.root_xy() == (10, 10),
            "{order:?} motion root position {:?}",
            record.root_xy()
        );

        // A zero-length mask clears it; a later motion produces nothing.
        client.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                major,
                client.root,
                &[xi2::Mask::clear(xi2::ALL_DEVICES)],
            ),
        );
        assert_eq!(
            server.inject_input(1, 20, 20, 0, 0, 2),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        ensure!(
            !client.has_pending(),
            "{order:?} a cleared subscription still delivered"
        );

        // Replacing the same selector with a narrower mask takes effect.
        client.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                major,
                window,
                &[xi2::Mask::of(
                    xi2::MASTER_POINTER,
                    &[xi2::EVTYPE_BUTTON_PRESS],
                )],
            ),
        );
        assert_eq!(
            server.inject_input(2, 40, 40, 0, 1, 3),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let event = client.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_BUTTON_PRESS
                && record.detail == 1
                && record.event == window,
            "{order:?} button record {record:?}"
        );

        // Destroying the window retires its subscription, and the same XID
        // reused for a new window must not act on the retired mask (C-175,
        // F9).
        client.send_and_pump(&mut server, &core_wire::destroy_window(order, window));
        let reused = create_window(&mut client, &mut server, order, 0x8200, 0, 0, 80, 80);
        ensure!(reused == window, "{order:?} the reused window changed XID");
        // A press the retired mask would have selected, over the reused window.
        assert_eq!(
            server.inject_input(2, 40, 40, 0, 1, 4),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        ensure!(
            !client.has_pending(),
            "{order:?} a reused window ID inherited the retired mask"
        );

        // Hierarchy is only selectable for XIAllDevices.
        let error = parse_error(
            order,
            &client.roundtrip(
                &mut server,
                &xi2::select_events(
                    order,
                    major,
                    client.root,
                    &[xi2::Mask::of(xi2::MASTER_POINTER, &[11])],
                ),
            ),
        );
        ensure!(
            error.code == ERROR_VALUE,
            "{order:?} per-device Hierarchy gave code {}",
            error.code
        );

        // A device selector that names no device is BadDevice.
        let error = parse_error(
            order,
            &client.roundtrip(
                &mut server,
                &xi2::select_events(
                    order,
                    major,
                    client.root,
                    &[xi2::Mask::of(99, &[xi2::EVTYPE_MOTION])],
                ),
            ),
        );
        ensure!(
            error.code == error_base && error.bad_value == 99,
            "{order:?} unknown selector gave {:?}",
            (error.code, error.bad_value)
        );
    }
    Ok(())
}

/// C-176: only matching clients receive XI2 records, and both byte orders
/// carry the same fields.
pub fn delivery__reaches_only_matching_clients_in_both_byte_orders() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(true);
        let (mut selecting, major, _) = attach(&mut server, order);
        let mut quiet = Client::connect(&mut server, order);
        let quiet_xi2 = extension_identity(&mut quiet, &mut server, order, b"XInputExtension")
            .expect("XI discoverable")
            .0;

        let window = create_window(&mut selecting, &mut server, order, 0x8300, 0, 0, 100, 100);
        selecting.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                major,
                selecting.root,
                &[xi2::Mask::of(
                    xi2::ALL_MASTER_DEVICES,
                    &[xi2::EVTYPE_MOTION, xi2::EVTYPE_KEY_PRESS],
                )],
            ),
        );
        // The quiet connection discovers XI2 but selects nothing.
        let _ = quiet.roundtrip(&mut server, &xi2::query_version(order, quiet_xi2, 2, 0));

        // The seat must be active before core `SetInputFocus` is admitted.
        activate(&mut server, 50, 50);
        set_input_focus(&mut selecting, &mut server, order, window);
        motion(&mut server, 50, 50, 2);
        let event = selecting.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_MOTION && record.units == 18,
            "{order:?} motion record units {}",
            record.units
        );
        ensure!(
            record.valuators_len == 1 && record.buttons_len == 1,
            "{order:?} motion tails {} {}",
            record.buttons_len,
            record.valuators_len
        );

        // A key press targets the focused window and reaches only the
        // selecting connection.
        assert_eq!(
            server.inject_input(4, 50, 50, 38, 0, 5),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let event = selecting.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_KEY_PRESS
                && record.detail == 38
                && record.deviceid == xi2::MASTER_KEYBOARD,
            "{order:?} key record {record:?}"
        );
        ensure!(
            !quiet.has_pending(),
            "{order:?} a non-selecting client received an XI2 record"
        );
    }
    Ok(())
}

/// C-176: crossing and focus records use the XI2 shapes, name the master
/// devices and set their own flags.
pub fn crossing_and_focus__use_the_xi2_record_shapes() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(true);
        let (mut client, major, _) = attach(&mut server, order);
        let window = create_window(&mut client, &mut server, order, 0x8400, 10, 10, 60, 60);
        client.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                major,
                window,
                &[
                    xi2::Mask::of(xi2::MASTER_POINTER, &[xi2::EVTYPE_ENTER, xi2::EVTYPE_LEAVE]),
                    xi2::Mask::of(
                        xi2::MASTER_KEYBOARD,
                        &[xi2::EVTYPE_FOCUS_IN, xi2::EVTYPE_FOCUS_OUT],
                    ),
                ],
            ),
        );
        activate(&mut server, 20, 20);
        // Moving the input focus onto the window produces FocusIn for the master
        // keyboard; activation alone only commits the pointer position.
        set_input_focus(&mut client, &mut server, order, window);
        let mut saw_enter = false;
        let mut saw_focus_in = false;
        for _ in 0..6 {
            if !client.has_pending() {
                break;
            }
            let event = client.generic_event();
            let record = xi2::parse_record(order, &event)?;
            if record.evtype == xi2::EVTYPE_ENTER {
                ensure!(
                    record.is_crossing() && record.deviceid == xi2::MASTER_POINTER,
                    "{order:?} enter record {record:?}"
                );
                ensure!(
                    record.event == window,
                    "{order:?} enter named window {}",
                    record.event
                );
                ensure!(
                    record.units == 10 && record.buttons_len == 0,
                    "{order:?} enter units {} buttons {}",
                    record.units,
                    record.buttons_len
                );
                ensure!(
                    record.same_screen() && !record.focus(),
                    "{order:?} enter flags same_screen={} focus={}",
                    record.same_screen(),
                    record.focus()
                );
                saw_enter = true;
            } else if record.evtype == xi2::EVTYPE_FOCUS_IN {
                ensure!(
                    record.is_crossing() && record.deviceid == xi2::MASTER_KEYBOARD,
                    "{order:?} focus-in record {record:?}"
                );
                ensure!(
                    record.event == window,
                    "{order:?} focus-in named window {}",
                    record.event
                );
                ensure!(
                    record.focus() && record.units == 10,
                    "{order:?} focus-in flags focus={} units {}",
                    record.focus(),
                    record.units
                );
                saw_focus_in = true;
            }
        }
        ensure!(saw_enter, "{order:?} no XI2 Enter record was delivered");
        ensure!(
            saw_focus_in,
            "{order:?} no XI2 FocusIn record was delivered"
        );

        // Moving the input focus back to the root produces a FocusOut record on
        // the window that lost it, again naming the master keyboard.
        let root = client.root;
        set_input_focus(&mut client, &mut server, order, root);
        let mut saw_focus_out = false;
        for _ in 0..4 {
            if !client.has_pending() {
                break;
            }
            let event = client.generic_event();
            let record = xi2::parse_record(order, &event)?;
            if record.evtype != xi2::EVTYPE_FOCUS_OUT {
                continue;
            }
            ensure!(
                record.deviceid == xi2::MASTER_KEYBOARD && record.event == window,
                "{order:?} focus-out record {record:?}"
            );
            ensure!(
                record.focus() && record.units == 10,
                "{order:?} focus-out flags focus={} units {}",
                record.focus(),
                record.units
            );
            saw_focus_out = true;
            break;
        }
        ensure!(
            saw_focus_out,
            "{order:?} no XI2 FocusOut record was delivered"
        );
    }
    Ok(())
}

/// C-178: a grab holds one concrete device, routes only its selected records to
/// the grabbing connection, discards that device's unselected records and never
/// takes the other device's records.
pub fn grabs__route_only_their_own_device_and_discard_unselected_records() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(true);
        let (mut owner, major, _) = attach(&mut server, order);
        let mut bystander = Client::connect(&mut server, order);
        let bystander_major =
            extension_identity(&mut bystander, &mut server, order, b"XInputExtension")
                .expect("XI discoverable")
                .0;
        let window = create_window(&mut owner, &mut server, order, 0x8500, 0, 0, 120, 120);
        let other = create_window(&mut owner, &mut server, order, 0x8510, 0, 0, 40, 40);

        // The bystander subscribes to everything the grab could capture, so a
        // leaked record would land on it.
        bystander.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                bystander_major,
                bystander.root,
                &[xi2::Mask::of(
                    xi2::ALL_DEVICES,
                    &[
                        xi2::EVTYPE_BUTTON_PRESS,
                        xi2::EVTYPE_MOTION,
                        xi2::EVTYPE_KEY_PRESS,
                    ],
                )],
            ),
        );
        let _ = bystander.roundtrip(
            &mut server,
            &xi2::query_version(order, bystander_major, 2, 0),
        );

        activate(&mut server, 60, 60);
        set_input_focus(&mut owner, &mut server, order, other);
        while owner.has_pending() {
            let _ = owner.generic_event();
        }
        while bystander.has_pending() {
            let _ = bystander.generic_event();
        }

        // A pointer grab whose mask selects only button presses.
        let reply = owner.roundtrip_reply(
            &mut server,
            &xi2::grab_device(
                order,
                major,
                window,
                xi2::MASTER_POINTER,
                false,
                &[1 << xi2::EVTYPE_BUTTON_PRESS],
            ),
        );
        ensure!(
            reply[0] == 1 && reply[8] == 0,
            "{order:?} XIGrabDevice status {}",
            reply.get(8).copied().unwrap_or(255)
        );

        // Motion is a pointer record the grab does not select: it is discarded,
        // not handed to the subscribers.
        motion(&mut server, 62, 62, 3);
        ensure!(
            !owner.has_pending(),
            "{order:?} an unselected grabbed record reached the grab owner"
        );
        ensure!(
            !bystander.has_pending(),
            "{order:?} an unselected grabbed record reached a subscriber"
        );

        // A key press is the other device's record: the pointer grab must leave
        // it to the ordinary keyboard path.
        assert_eq!(
            server.inject_input(4, 62, 62, 38, 0, 4),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        ensure!(
            !owner.has_pending(),
            "{order:?} the pointer grab took a keyboard record"
        );
        let event = bystander.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_KEY_PRESS && record.deviceid == xi2::MASTER_KEYBOARD,
            "{order:?} key record escaped the pointer grab {record:?}"
        );

        // The selected pointer record goes to the grab owner on the grab window
        // and nowhere else.
        assert_eq!(
            server.inject_input(2, 62, 62, 0, 1, 5),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let event = owner.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_BUTTON_PRESS && record.event == window,
            "{order:?} grabbed record {record:?}"
        );
        ensure!(
            !bystander.has_pending(),
            "{order:?} a grabbed record also reached a subscriber"
        );

        // The `XIAll*` selectors are not devices and cannot hold a grab.
        let (_, _, error_base) =
            extension_identity(&mut owner, &mut server, order, b"XInputExtension")
                .expect("XI discoverable");
        let error = parse_error(
            order,
            &owner.roundtrip(
                &mut server,
                &xi2::grab_device(
                    order,
                    major,
                    window,
                    xi2::ALL_DEVICES,
                    false,
                    &[1 << xi2::EVTYPE_BUTTON_PRESS],
                ),
            ),
        );
        ensure!(
            error.code == error_base && error.bad_value == u32::from(xi2::ALL_DEVICES),
            "{order:?} XIAllDevices grab gave {:?}",
            (error.code, error.bad_value)
        );

        // Naming the other device does not release the pointer grab.
        owner.send_and_pump(
            &mut server,
            &xi2::ungrab_device(order, major, xi2::MASTER_KEYBOARD),
        );
        assert_eq!(
            server.inject_input(2, 62, 62, 0, 1, 6),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let event = owner.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_BUTTON_PRESS && record.event == window,
            "{order:?} a wrong-device ungrab released the pointer grab"
        );
    }
    Ok(())
}

/// C-178: `XIUngrabDevice` needs the owning connection and the held device, and
/// a released grab returns the device's records to the ordinary subscribers.
pub fn ungrab_device__needs_the_owner_and_the_held_device() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(true);
        let (mut owner, major, error_base) = attach(&mut server, order);
        let mut bystander = Client::connect(&mut server, order);
        let bystander_major =
            extension_identity(&mut bystander, &mut server, order, b"XInputExtension")
                .expect("XI discoverable")
                .0;
        let window = create_window(&mut owner, &mut server, order, 0x8520, 0, 0, 80, 80);
        bystander.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                bystander_major,
                bystander.root,
                &[xi2::Mask::of(
                    xi2::MASTER_POINTER,
                    &[xi2::EVTYPE_BUTTON_PRESS],
                )],
            ),
        );
        let _ = bystander.roundtrip(
            &mut server,
            &xi2::query_version(order, bystander_major, 2, 0),
        );
        activate(&mut server, 40, 40);
        while owner.has_pending() {
            let _ = owner.generic_event();
        }
        while bystander.has_pending() {
            let _ = bystander.generic_event();
        }

        let reply = owner.roundtrip_reply(
            &mut server,
            &xi2::grab_device(
                order,
                major,
                window,
                xi2::MASTER_POINTER,
                false,
                &[1 << xi2::EVTYPE_BUTTON_PRESS],
            ),
        );
        ensure!(reply[0] == 1 && reply[8] == 0, "{order:?} grab status");

        // Another connection cannot release it.
        bystander.send_and_pump(
            &mut server,
            &xi2::ungrab_device(order, bystander_major, xi2::MASTER_POINTER),
        );
        assert_eq!(
            server.inject_input(2, 40, 40, 0, 1, 2),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let event = owner.generic_event();
        ensure!(
            xi2::parse_record(order, &event)?.event == window,
            "{order:?} a foreign connection released the grab"
        );
        ensure!(
            !bystander.has_pending(),
            "{order:?} the grab leaked to a subscriber before release"
        );

        // The owner naming a concrete device it does not hold releases nothing.
        owner.send_and_pump(
            &mut server,
            &xi2::ungrab_device(order, major, xi2::MASTER_KEYBOARD),
        );
        assert_eq!(
            server.inject_input(2, 40, 40, 0, 1, 4),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let event = owner.generic_event();
        ensure!(
            xi2::parse_record(order, &event)?.event == window,
            "{order:?} a wrong-device ungrab released the pointer grab"
        );
        ensure!(
            !bystander.has_pending(),
            "{order:?} the grab leaked after a wrong-device ungrab"
        );

        // A `XIAll*` selector is not a device.
        let error = parse_error(
            order,
            &owner.roundtrip(
                &mut server,
                &xi2::ungrab_device(order, major, xi2::ALL_MASTER_DEVICES),
            ),
        );
        ensure!(
            error.code == error_base && error.bad_value == u32::from(xi2::ALL_MASTER_DEVICES),
            "{order:?} XIAllMasterDevices ungrab gave {:?}",
            (error.code, error.bad_value)
        );

        // The owner releases its own device; the next press reaches the
        // subscriber instead of the grab window.
        owner.send_and_pump(
            &mut server,
            &xi2::ungrab_device(order, major, xi2::MASTER_POINTER),
        );
        assert_eq!(
            server.inject_input(2, 40, 40, 0, 1, 3),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let event = bystander.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_BUTTON_PRESS && record.event == bystander.root,
            "{order:?} a released grab still routed to its old window {record:?}"
        );
    }
    Ok(())
}

/// C-178: destroying the grab window retires the grab, and a window reusing the
/// same XID does not inherit it.
pub fn grabs__retire_with_the_window_and_not_with_its_reused_id() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(true);
        let (mut owner, major, _) = attach(&mut server, order);
        let mut bystander = Client::connect(&mut server, order);
        let bystander_major =
            extension_identity(&mut bystander, &mut server, order, b"XInputExtension")
                .expect("XI discoverable")
                .0;
        let window = create_window(&mut owner, &mut server, order, 0x8530, 0, 0, 80, 80);
        bystander.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                bystander_major,
                bystander.root,
                &[xi2::Mask::of(
                    xi2::MASTER_POINTER,
                    &[xi2::EVTYPE_BUTTON_PRESS],
                )],
            ),
        );
        let _ = bystander.roundtrip(
            &mut server,
            &xi2::query_version(order, bystander_major, 2, 0),
        );
        activate(&mut server, 40, 40);
        while owner.has_pending() {
            let _ = owner.generic_event();
        }
        while bystander.has_pending() {
            let _ = bystander.generic_event();
        }
        let reply = owner.roundtrip_reply(
            &mut server,
            &xi2::grab_device(
                order,
                major,
                window,
                xi2::MASTER_POINTER,
                false,
                &[1 << xi2::EVTYPE_BUTTON_PRESS],
            ),
        );
        ensure!(reply[0] == 1 && reply[8] == 0, "{order:?} grab status");

        owner.send_and_pump(&mut server, &core_wire::destroy_window(order, window));
        // Rebuild a window on the same XID.  A lingering grab would take this
        // press because its window is alive again.
        let reused = create_window(&mut owner, &mut server, order, 0x8530, 0, 0, 80, 80);
        ensure!(reused == window, "{order:?} the XID changed on reuse");
        assert_eq!(
            server.inject_input(2, 40, 40, 0, 1, 4),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let event = bystander.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_BUTTON_PRESS && record.event == bystander.root,
            "{order:?} a reused window inherited the retired grab {record:?}"
        );
        ensure!(
            !owner.has_pending(),
            "{order:?} the retired grab still routed to its owner"
        );
    }
    Ok(())
}

/// C-175, C-178: a cancelled seat retires the grab it held, so a reactivated
/// seat routes that device's records to the ordinary subscribers again.
pub fn seat_cancellation__stops_delivery_and_retires_grabs() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(true);
        let (mut client, major, _) = attach(&mut server, order);
        let mut bystander = Client::connect(&mut server, order);
        let bystander_major =
            extension_identity(&mut bystander, &mut server, order, b"XInputExtension")
                .expect("XI discoverable")
                .0;
        let window = create_window(&mut client, &mut server, order, 0x8540, 0, 0, 80, 80);
        client.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                major,
                client.root,
                &[xi2::Mask::of(xi2::ALL_DEVICES, &[xi2::EVTYPE_MOTION])],
            ),
        );
        bystander.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                bystander_major,
                bystander.root,
                &[xi2::Mask::of(
                    xi2::MASTER_POINTER,
                    &[xi2::EVTYPE_BUTTON_PRESS],
                )],
            ),
        );
        let _ = bystander.roundtrip(
            &mut server,
            &xi2::query_version(order, bystander_major, 2, 0),
        );
        activate(&mut server, 12, 12);
        motion(&mut server, 12, 12, 2);
        let event = client.generic_event();
        ensure!(
            xi2::parse_record(order, &event)?.evtype == xi2::EVTYPE_MOTION,
            "{order:?} first motion was not an XI2 record"
        );
        let reply = client.roundtrip_reply(
            &mut server,
            &xi2::grab_device(
                order,
                major,
                window,
                xi2::MASTER_POINTER,
                false,
                &[1 << xi2::EVTYPE_BUTTON_PRESS],
            ),
        );
        ensure!(reply[0] == 1 && reply[8] == 0, "{order:?} grab status");

        assert_eq!(
            server.inject_input(7, 0, 0, 0, 0, 8),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        while client.has_pending() {
            let _ = client.generic_event();
        }
        while bystander.has_pending() {
            let _ = bystander.generic_event();
        }
        // Input while the seat is inactive is refused, so nothing is delivered.
        assert_ne!(
            server.inject_input(1, 30, 30, 0, 0, 9),
            xserver_core::Status::Ok,
            "{order:?} motion was accepted on an inactive seat"
        );
        ensure!(
            !client.has_pending(),
            "{order:?} an inactive seat still delivered an XI2 record"
        );

        // The grab did not survive the cancellation: the first pointer press
        // after reactivation follows the subscription, not the grab window.
        activate(&mut server, 40, 40);
        assert_eq!(
            server.inject_input(2, 41, 41, 0, 1, 11),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let event = bystander.generic_event();
        let record = xi2::parse_record(order, &event)?;
        ensure!(
            record.evtype == xi2::EVTYPE_BUTTON_PRESS && record.event == bystander.root,
            "{order:?} the cancelled seat's grab still routed {record:?}"
        );

        // Reactivating also restores ordinary delivery because the subscription
        // survived; activation itself only commits the position.
        while client.has_pending() {
            let _ = client.generic_event();
        }
        assert_eq!(
            server.inject_input(1, 42, 42, 0, 0, 12),
            xserver_core::Status::Ok
        );
        drive(&mut server);
        let mut saw_motion = false;
        while client.has_pending() {
            let event = client.generic_event();
            if xi2::parse_record(order, &event)?.evtype == xi2::EVTYPE_MOTION {
                saw_motion = true;
                break;
            }
        }
        ensure!(
            saw_motion,
            "{order:?} reactivation did not restore delivery"
        );
    }
    Ok(())
}

/// C-178: `XIChangeCursor` accepts `None` and refuses a cursor resource the
/// subset never defines.
pub fn change_cursor__accepts_none_and_refuses_a_cursor_resource() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(false);
        let (mut client, major, _) = attach(&mut server, order);
        client.send_and_pump(
            &mut server,
            &xi2::change_cursor(order, major, client.root, 0, xi2::MASTER_POINTER),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} XIChangeCursor(None) reported an error"
        );
        let error = parse_error(
            order,
            &client.roundtrip(
                &mut server,
                &xi2::change_cursor(order, major, client.root, 0x00aa_0000, xi2::MASTER_POINTER),
            ),
        );
        ensure!(
            error.code == 6,
            "{order:?} XIChangeCursor on a non-cursor gave code {}",
            error.code
        );
    }
    Ok(())
}

/// The embedded drive loop must not deliver XI2 records for a host frame or
/// surface event; only seat input produces them.
pub fn host_events__produce_no_xi2_records() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xi2_server(true);
        let (mut client, major, _) = attach(&mut server, order);
        client.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                major,
                client.root,
                &[xi2::Mask::of(
                    xi2::ALL_DEVICES,
                    &[
                        xi2::EVTYPE_MOTION,
                        xi2::EVTYPE_KEY_PRESS,
                        xi2::EVTYPE_BUTTON_PRESS,
                    ],
                )],
            ),
        );
        create_window(&mut client, &mut server, order, 0x8600, 0, 0, 50, 50);
        drive(&mut server);
        while server.pop_host_event().is_some() {}
        ensure!(
            !client.has_pending(),
            "{order:?} a host event produced an XI2 record"
        );
    }
    Ok(())
}
