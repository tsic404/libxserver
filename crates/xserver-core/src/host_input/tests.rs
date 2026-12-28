//! Unit tests for the enclosing host-input module.

use super::*;
use crate::host::Status;
use crate::server::{ClientState, Server, ServerConfig, Window};
use crate::xinput::Xi2Grab;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

fn test_server() -> Server {
    let mut config = ServerConfig::new(b"host input unit".to_vec());
    config.profiles = crate::profile::PROFILE_XI2_MODERN;
    config.abi_major = 2;
    config
        .registry
        .register(crate::registry::xinput_modern_extension())
        .expect("XInputExtension descriptor");
    config
        .registry
        .register(crate::registry::generic_event_extension())
        .expect("Generic Event descriptor");
    config
        .registry
        .register(crate::registry::xkb_extension())
        .expect("XKEYBOARD descriptor");
    let mut server = Server::new(config).expect("host input server starts");
    server.host.seat.active = true;
    server.host.seat.set_host_time(10);
    server
}

fn grant(server: &mut Server, device: u32, detail: u32) {
    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_GRANT_DEVICE,
            device,
            10,
            0,
            0,
            detail,
            0,
            0,
            None,
        ),
        Ok(None)
    );
}

fn submit(server: &mut Server, kind: u32, device: u32, detail: u32, delta: i64) -> Status {
    let (x, y) = if matches!(
        kind,
        HOST_INPUT_KIND_MOTION
            | HOST_INPUT_KIND_BUTTON_PRESS
            | HOST_INPUT_KIND_BUTTON_RELEASE
            | HOST_INPUT_KIND_TOUCH_BEGIN
            | HOST_INPUT_KIND_TOUCH_UPDATE
            | HOST_INPUT_KIND_TOUCH_END
    ) {
        (1, 1)
    } else {
        (0, 0)
    };
    match server.submit_host_input(kind, device, 10, x, y, detail, 0, delta, None) {
        Ok(_) => Status::Ok,
        Err(status) => status,
    }
}

fn apply_last(server: &mut Server) {
    let record = server.host.seat.queue.pop_back().expect("queued record");
    server.host.seat.time_ms = record.time();
    server.apply_input(record);
}

fn two_group_keymap() -> HostInputKeymapData {
    let mut keymap = HostInputKeymapData {
        revision: 1,
        num_groups: 2,
        group_names: [[0u8; 32]; 4],
        keys: std::array::from_fn(|_| HostInputKeyData::default()),
    };
    keymap.group_names[0][..12].copy_from_slice(b"English (US)");
    keymap.group_names[1][..6].copy_from_slice(b"Second");
    let a = &mut keymap.keys[38 - 8];
    a.groups[0].kind = 0;
    a.groups[0].symbols[0] = b'a' as u32;
    a.groups[1].kind = 0;
    a.groups[1].symbols[0] = b'q' as u32;
    let shift = &mut keymap.keys[50 - 8];
    shift.real_mods = 1;
    shift.groups[0].kind = 0;
    shift.groups[0].symbols[0] = 0xFFE1;
    keymap
}

fn add_host_client(server: &mut Server) -> (ClientId, UnixStream) {
    let (stream, peer) = UnixStream::pair().expect("stream pair");
    let client = server.adopt(stream).expect("adopt");
    let record = server.clients.get_mut(&client).expect("client");
    record.state = ClientState::Active;
    record.order = Some(xserver_wire::ByteOrder::Little);
    record.xi2.version = Some((2, 3));
    record.output.clear();
    (client, peer)
}

fn drain_peer(peer: &mut UnixStream) -> Vec<u8> {
    peer.set_nonblocking(true).expect("nonblocking peer");
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match peer.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => panic!("peer read failed: {error}"),
        }
    }
    peer.set_nonblocking(false).expect("blocking peer");
    bytes
}

fn wire_events(mut bytes: Vec<u8>) -> Vec<Vec<u8>> {
    let mut events = Vec::new();
    while let Some(event) = take_wire_event(&mut bytes) {
        events.push(event);
    }
    events
}

fn add_test_window(
    server: &mut Server,
    id: u32,
    parent: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    owner: ClientId,
) {
    let pixels = usize::from(width) * usize::from(height) * 4;
    server.windows.insert(
        id,
        Window {
            identity: u64::from(id),
            creator_ref: 0,
            parent,
            owner: Some(owner),
            x,
            y,
            width,
            height,
            border_width: 0,
            depth: 24,
            visual: crate::setup::ROOT_VISUAL,
            input_only: false,
            mapped: true,
            override_redirect: false,
            save_under: false,
            bit_gravity: 0,
            pixels: crate::pixels::WindowPixels::dense(vec![0; pixels]),
            background_pixel: 0,
            border_pixel: 0,
            background_none: false,
            properties: BTreeMap::new(),
            selections: BTreeMap::new(),
            children: Vec::new(),
            border_pixels: BTreeMap::new(),
            surface: None,
            shape: crate::shape::ShapeState::default(),
            colormap: 0,
            cursor: None,
        },
    );
    server
        .windows
        .get_mut(&parent)
        .expect("parent")
        .children
        .push(id);
}

fn select_test_events(
    server: &mut Server,
    client: ClientId,
    window: u32,
    device: u16,
    evtypes: &[u16],
) {
    let mut words = Vec::new();
    for evtype in evtypes {
        let index = usize::from(*evtype) / 32;
        if words.len() <= index {
            words.resize(index + 1, 0u32);
        }
        words[index] |= 1u32 << (usize::from(*evtype) % 32);
    }
    server
        .clients
        .get_mut(&client)
        .expect("client")
        .xi2
        .selections
        .insert((window, device), words);
}

fn take_wire_event(output: &mut Vec<u8>) -> Option<Vec<u8>> {
    if output.is_empty() {
        return None;
    }
    let length = if output[0] == 35 {
        let units = u32::from_le_bytes(output[4..8].try_into().expect("event units")) as usize;
        32 + units * 4
    } else {
        32
    };
    assert!(output.len() >= length, "truncated wire event");
    Some(output.drain(..length).collect())
}

fn wire_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("wire u32"))
}

#[test]
fn grant_and_revoke_track_slave_identities_and_capabilities() {
    let mut server = test_server();
    assert_eq!(
        server.host_input_device_ids(0),
        Some(vec![MASTER_POINTER, MASTER_KEYBOARD])
    );
    grant(&mut server, 4, 1 | 8 | 16);
    grant(&mut server, 5, 2);
    grant(&mut server, 6, 4);
    assert_eq!(
        server.host_input_device_ids(0),
        Some(vec![MASTER_POINTER, MASTER_KEYBOARD, 4, 5, 6])
    );
    assert_eq!(
        server.host_input_device_kind(4),
        Some(HostInputDeviceKind::Pointer {
            vertical: true,
            horizontal: true
        })
    );
    assert_eq!(
        server.host_input_device_kind(5),
        Some(HostInputDeviceKind::Keyboard)
    );
    assert_eq!(
        server.host_input_device_kind(6),
        Some(HostInputDeviceKind::Touch)
    );
    assert_eq!(
        server
            .host_input_device_classes(4)
            .iter()
            .filter(|class| matches!(class, XiClass::Scroll { .. }))
            .count(),
        2
    );
    assert_eq!(
        server
            .host_input_device_classes(6)
            .iter()
            .filter(|class| matches!(class, XiClass::Touch { .. }))
            .count(),
        1
    );

    // IDs must strictly increase and capabilities must name a legal device.
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_GRANT_DEVICE, 6, 1, 0),
        Status::Invalid
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_GRANT_DEVICE, 7, 3, 0),
        Status::Invalid
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_GRANT_DEVICE, 7, 1 | 2, 0),
        Status::Invalid
    );

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_REVOKE_DEVICE, 4, 20, 0, 0, 0, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.host_input_device_kind(4), None);
    assert_eq!(
        server.host_input_device_ids(0),
        Some(vec![MASTER_POINTER, MASTER_KEYBOARD, 5, 6])
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_REVOKE_DEVICE, 4, 21, 0, 0, 0, 0, 0, None),
        Err(Status::NotFound)
    );
}

#[test]
fn records_validate_static_fields_and_fifo_boundaries() {
    let mut server = test_server();
    server.host.seat.active = false;
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_MOTION, 4, 0, 0),
        Status::Busy
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_REVOKE_DEVICE, 4, 10, 0, 0, 0, 0, 0, None),
        Err(Status::NotFound)
    );
    server.host.seat.active = true;

    assert_eq!(submit(&mut server, 0, 4, 0, 0), Status::Invalid);
    assert_eq!(submit(&mut server, 99, 4, 0, 0), Status::Invalid);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_MOTION, 0, 0, 0),
        Status::Invalid
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_MOTION, 4, 1, 0),
        Status::Invalid
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_MOTION, 4, 0, 1),
        Status::Invalid
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_SCROLL, 4, 2, 0),
        Status::Invalid
    );
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            HOST_INPUT_SCROLL_MAX + 1
        ),
        Status::Invalid
    );
    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_BUTTON_PRESS,
            MASTER_POINTER as u32,
            10,
            0,
            0,
            1,
            0,
            0,
            Some(1)
        ),
        Err(Status::Invalid)
    );

    grant(&mut server, 4, 1);
    grant(&mut server, 5, 2);
    grant(&mut server, 6, 4);
    assert_eq!(server.host.limits.max_queued_input, 64);
    server.host.limits.max_queued_input = 1;
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_MOTION, 4, 0, 0),
        Status::Ok
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_KEY_PRESS, 5, 38, 0),
        Status::Limit
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_REVOKE_DEVICE, 4, 11, 0, 0, 0, 0, 0, None),
        Ok(None)
    );

    server.host.limits.max_queued_input = 64;
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, 0, 0),
        Status::Invalid
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, 10, 0),
        Status::Ok
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, 9, 0),
        Status::Invalid
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_UPDATE, 6, 11, 0),
        Status::NotFound
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_END, 6, 10, 0),
        Status::Ok
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_UPDATE, 6, 10, 0),
        Status::NotFound
    );
    server.host_input.max_begin = u32::MAX;
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, 11, 0),
        Status::Limit
    );
}

#[test]
fn scroll_accumulates_fixed_units_and_updates_native_axis_on_press() {
    let mut server = test_server();
    grant(&mut server, 4, 1 | 8 | 16);
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            HOST_INPUT_SCROLL_UNIT / 2
        ),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(
        server.host_input.scroll[&(4, 2)].value,
        HOST_INPUT_SCROLL_UNIT / 2
    );
    assert_eq!(
        server.host_input.scroll[&(4, 2)].remainder,
        HOST_INPUT_SCROLL_UNIT / 2
    );

    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            HOST_INPUT_SCROLL_UNIT / 2
        ),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(
        server.host_input.scroll[&(4, 2)].value,
        HOST_INPUT_SCROLL_UNIT
    );
    assert_eq!(server.host_input.scroll[&(4, 2)].remainder, 0);

    // A native wheel button moves the axis after delivering the button, and
    // the matching up does not add another unit.
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 5, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(
        server.host_input.scroll[&(4, 2)].value,
        2 * HOST_INPUT_SCROLL_UNIT
    );
    assert_eq!(server.host_input_held_source(true, 5), Some(4));
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_RELEASE, 4, 5, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(
        server.host_input.scroll[&(4, 2)].value,
        2 * HOST_INPUT_SCROLL_UNIT
    );
    assert_eq!(server.host_input_held_source(true, 5), None);

    // Bounds use the committed value independently for both directions.
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX - HOST_INPUT_SCROLL_UNIT,
            remainder: 0,
        },
    );
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            HOST_INPUT_SCROLL_UNIT
        ),
        Status::Ok
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_SCROLL, 4, 2, 1),
        Status::Limit
    );
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            -HOST_INPUT_SCROLL_UNIT
        ),
        Status::Ok
    );
}

#[test]
fn keymap_and_group_validate_revision_and_consume_latch_on_first_down() {
    let mut server = test_server();
    let keymap = two_group_keymap();
    assert_eq!(server.set_host_input_keymap(keymap.clone()), Status::Ok);
    assert_eq!(server.host_input.keymap.revision, 1);
    assert_eq!(
        server.host_input.keymap.level_symbols(38, 0),
        [b'a' as u32, 0]
    );
    assert_eq!(
        server.host_input.keymap.level_symbols(38, 1),
        [b'q' as u32, 0]
    );
    assert_eq!(
        server.set_host_input_keymap(keymap.clone()),
        Status::Invalid
    );
    let mut bad = keymap.clone();
    bad.revision = 2;
    bad.group_names[1][0] = 0;
    assert_eq!(server.set_host_input_keymap(bad), Status::Invalid);

    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_SET_GROUP,
            MASTER_KEYBOARD as u32,
            10,
            0,
            0,
            1,
            0,
            0,
            None
        ),
        Ok(None)
    );
    apply_last(&mut server);
    assert_eq!(server.host_input_group_state(), (0, 1, 1));

    // Latch back to group 0 while the lock stays at 1.
    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_SET_GROUP,
            MASTER_KEYBOARD as u32,
            10,
            0,
            0,
            0x100,
            0,
            0,
            None
        ),
        Ok(None)
    );
    apply_last(&mut server);
    assert_eq!(server.host_input_group_state(), (1, 1, 0));

    grant(&mut server, 5, 2);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_KEY_PRESS, 5, 38, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(server.host_input.latched_group, 0);
    assert_eq!(server.host_input_group_state(), (0, 1, 1));
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_KEY_RELEASE, 5, 38, 0),
        Status::Ok
    );
    apply_last(&mut server);

    // A modifier-only down does not consume the latch.
    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_SET_GROUP,
            MASTER_KEYBOARD as u32,
            10,
            0,
            0,
            0x100,
            0,
            0,
            None
        ),
        Ok(None)
    );
    apply_last(&mut server);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_KEY_PRESS, 5, 50, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(server.host_input.latched_group, 1);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_KEY_RELEASE, 5, 50, 0),
        Status::Ok
    );
    apply_last(&mut server);

    let mut invalid = two_group_keymap();
    invalid.revision = 3;
    invalid.keys[0].groups[2].symbols[0] = 1;
    assert_eq!(server.set_host_input_keymap(invalid), Status::Invalid);
}

#[test]
fn touch_sequences_record_begin_update_end_and_revoke_ends_them() {
    let mut server = test_server();
    grant(&mut server, 6, 4);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, 10, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert!(server.host_input.touches.contains_key(&(6, 10)));
    assert_eq!(server.host_input.input_touches.get(&(6, 10)), Some(&true));
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_UPDATE, 6, 10, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(server.host_input.touches[&(6, 10)].x, 1);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_END, 6, 10, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert!(!server.host_input.touches.contains_key(&(6, 10)));
    assert!(!server.host_input.input_touches.contains_key(&(6, 10)));

    // A revoke ends a still-open sequence and clears its device generation.
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, 11, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_REVOKE_DEVICE, 6, 12, 0, 0, 0, 0, 0, None),
        Ok(None)
    );
    assert!(!server.host_input.touches.contains_key(&(6, 11)));
    assert!(!server.host_input.input_touches.contains_key(&(6, 11)));
    assert_eq!(server.host_input_device_kind(6), None);
}

#[test]
fn cancel_releases_host_input_state_and_preserves_the_keymap() {
    let mut server = test_server();
    let keymap = two_group_keymap();
    assert_eq!(server.set_host_input_keymap(keymap.clone()), Status::Ok);
    grant(&mut server, 4, 1);
    grant(&mut server, 5, 2);
    grant(&mut server, 6, 4);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_MOTION, 4, 0, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 1, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_KEY_PRESS, 5, 38, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, 20, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert!(server.host_input_held_source(true, 1).is_some());

    server.host_input_precancel(30);
    assert!(!server.host.seat.buttons.contains(&1));
    assert!(!server.host.seat.keys.contains(&38));
    assert!(!server.host_input.touches.contains_key(&(6, 20)));
    server.host_input_finalize_cancel();
    assert!(server.host_input.devices.is_empty());
    assert!(server.host_input.scroll.is_empty());
    assert!(server.host_input.touches.is_empty());
    assert_eq!(server.host_input.locked_group, 0);
    assert_eq!(server.host_input.latched_group, 0);
    assert_eq!(server.host_input.keymap.revision, 1);
    assert!(server.host_input.master_pointer_source.is_none());
    assert!(server.host_input.master_keyboard_source.is_none());
}

#[test]
fn master_source_switch_emits_no_event_without_clients_but_tracks_state() {
    let mut server = test_server();
    grant(&mut server, 4, 1);
    grant(&mut server, 5, 2);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_MOTION, 4, 0, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(server.host_input.master_pointer_source, Some(4));
    assert_eq!(server.host_input.master_keyboard_source, None);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_KEY_PRESS, 5, 38, 0),
        Status::Ok
    );
    apply_last(&mut server);
    assert_eq!(server.host_input.master_keyboard_source, Some(5));
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_KEY_RELEASE, 5, 38, 0),
        Status::Ok
    );
    apply_last(&mut server);
}

#[test]
fn grant_reuse_reports_invalid_before_device_capacity() {
    let mut server = test_server();
    for device in 4..=35u32 {
        grant(&mut server, device, 2);
    }
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_GRANT_DEVICE, 4, 10, 0, 0, 2, 0, 0, None),
        Err(Status::Invalid)
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_GRANT_DEVICE, 36, 10, 0, 0, 2, 0, 0, None),
        Err(Status::Limit)
    );
}

#[test]
fn touch_capacity_frees_fully_ended_sequences_and_limits_live_ones() {
    let mut server = test_server();
    grant(&mut server, 6, 4);
    for touch in 1..=33u32 {
        assert_eq!(
            submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, touch, 0),
            Status::Ok
        );
        apply_last(&mut server);
        assert_eq!(
            submit(&mut server, HOST_INPUT_KIND_TOUCH_END, 6, touch, 0),
            Status::Ok
        );
        apply_last(&mut server);
    }
    assert!(server.host_input.input_touches.is_empty());
    for touch in 100..132u32 {
        assert_eq!(
            submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, touch, 0),
            Status::Ok
        );
    }
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_TOUCH_BEGIN, 6, 132, 0),
        Status::Limit
    );
}

#[test]
fn native_scroll_and_scroll_reserve_axis_bounds_before_queueing() {
    let mut server = test_server();
    grant(&mut server, 4, 9);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX - HOST_INPUT_SCROLL_UNIT / 2,
            remainder: 0,
        },
    );
    let before = server.host.seat.queue.len();
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            HOST_INPUT_SCROLL_UNIT
        ),
        Status::Limit
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 5, 0),
        Status::Limit
    );
    assert_eq!(server.host.seat.queue.len(), before);
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 4, 0),
        Status::Ok
    );
}

#[test]
fn queued_coordinates_clamp_at_dispatch_with_hit_and_wire_fp1616() {
    let mut server = test_server();
    server.root_width = 80;
    server.root_height = 60;
    let (client, mut peer) = add_host_client(&mut server);
    let root = server.root;
    add_test_window(&mut server, 0x400, root, 19, 0, 1, 1, client);
    add_test_window(&mut server, 0x401, root, 79, 0, 1, 1, client);
    select_test_events(&mut server, client, 0x400, 4, &[6]);
    select_test_events(&mut server, client, 0x401, 4, &[6]);
    select_test_events(&mut server, client, 0x400, 6, &[18, 19, 20]);
    grant(&mut server, 4, 25);
    grant(&mut server, 6, 4);
    assert_eq!(server.dispatch(4096), Status::Ok);
    let _ = drain_peer(&mut peer);

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_MOTION, 4, 10, 1000, -50, 0, 0, 0, None),
        Ok(None)
    );
    match server.host.seat.queue.back().expect("motion queued") {
        InputRecord::HostInputMotion { x, y, .. } => assert_eq!((*x, *y), (1000, -50)),
        other => panic!("unexpected motion record {other:?}"),
    }
    server.root_width = 20;
    server.root_height = 20;
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        (server.host.seat.pointer_x, server.host.seat.pointer_y),
        (19, 0)
    );
    assert_eq!(server.pointer_target(), 0x400);
    let mut motion_bytes = drain_peer(&mut peer);
    let motion = take_wire_event(&mut motion_bytes).expect("motion wire event");
    assert_eq!(motion[0], 35, "XI2 GenericEvent");
    assert_eq!(u16::from_le_bytes(motion[8..10].try_into().unwrap()), 6);
    assert_eq!(wire_u32(&motion, 24), 0x400);
    assert_eq!(wire_u32(&motion, 32) as i32, 19 << 16);
    assert_eq!(wire_u32(&motion, 36) as i32, 0);

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_TOUCH_BEGIN, 6, 20, 1000, -50, 1, 0, 0, None),
        Ok(None)
    );
    match server.host.seat.queue.back().expect("touch queued") {
        InputRecord::HostInputTouch { x, y, .. } => assert_eq!((*x, *y), (1000, -50)),
        other => panic!("unexpected touch record {other:?}"),
    }
    assert_eq!(server.dispatch(4096), Status::Ok);
    let mut touch_bytes = drain_peer(&mut peer);
    let touch = take_wire_event(&mut touch_bytes).expect("touch wire event");
    assert_eq!(u16::from_le_bytes(touch[8..10].try_into().unwrap()), 18);
    assert_eq!(wire_u32(&touch, 24), 0x400);
    assert_eq!(wire_u32(&touch, 32) as i32, 19 << 16);

    let mut server = test_server();
    server.root_width = u16::MAX;
    server.root_height = u16::MAX;
    let (client, mut peer) = add_host_client(&mut server);
    let root = server.root;
    add_test_window(&mut server, 0x410, root, 32_767, 0, 32_768, 1, client);
    select_test_events(&mut server, client, 0x410, 4, &[6]);
    grant(&mut server, 4, 25);
    assert_eq!(server.dispatch(4096), Status::Ok);
    let _ = drain_peer(&mut peer);
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_MOTION, 4, 10, 100_000, -7, 0, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        (server.host.seat.pointer_x, server.host.seat.pointer_y),
        (65_534, 0)
    );
    assert_eq!(server.pointer_target(), 0x410);
    let mut motion_bytes = drain_peer(&mut peer);
    let motion = take_wire_event(&mut motion_bytes).expect("saturated wire event");
    assert_eq!(wire_u32(&motion, 24), 0x410);
    assert_eq!(wire_u32(&motion, 32) as i32, i32::MAX);
    assert_eq!(wire_u32(&motion, 36) as i32, 0);
    assert_eq!(wire_u32(&motion, 40) as i32, 32_767 << 16);
}

#[test]
fn scroll_bounds_do_not_cancel_and_frozen_derivatives_do_not_reintegrate() {
    let mut server = test_server();
    let (client, mut peer) = add_host_client(&mut server);
    let root = server.root;
    select_test_events(&mut server, client, root, 4, &[4, 5, 6]);
    grant(&mut server, 4, 25);
    assert_eq!(server.dispatch(4096), Status::Ok);
    let _ = drain_peer(&mut peer);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX - HOST_INPUT_SCROLL_UNIT,
            remainder: 0,
        },
    );
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            HOST_INPUT_SCROLL_UNIT
        ),
        Status::Ok,
        "exact upper boundary must be accepted"
    );
    let before = server.host.seat.queue.len();
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            HOST_INPUT_SCROLL_UNIT
        ),
        Status::Limit
    );
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            -HOST_INPUT_SCROLL_UNIT
        ),
        Status::Ok,
        "a negative record must not cancel a rejected positive one"
    );
    assert_eq!(server.host.seat.queue.len(), before + 1);
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            HOST_INPUT_SCROLL_UNIT
        ),
        Status::Limit,
        "queued positive and negative records must not cancel for admission"
    );
    assert_eq!(server.host.seat.queue.len(), before + 1);
    assert_eq!(server.dispatch(4096), Status::Ok);
    let events = wire_events(drain_peer(&mut peer));
    assert_eq!(events.len(), 6, "boundary scroll wire events: {events:?}");
    assert_eq!(u16::from_le_bytes(events[0][8..10].try_into().unwrap()), 6);
    assert_eq!(wire_u32(&events[0], 88), 0x7FFF_FFFF);
    assert_eq!(wire_u32(&events[0], 92), 0xFFFF_FFFF);
    assert_eq!(u16::from_le_bytes(events[3][8..10].try_into().unwrap()), 6);
    let restored =
        ((wire_u32(&events[3], 88) as i32 as i64) << 32) | i64::from(wire_u32(&events[3], 92));
    assert_eq!(
        restored,
        i64::MAX - HOST_INPUT_SCROLL_UNIT,
        "negative record after the boundary produced the wrong axis value"
    );
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(i64::MAX - HOST_INPUT_SCROLL_UNIT)
    );

    let mut server = test_server();
    grant(&mut server, 4, 25);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX,
            remainder: 0,
        },
    );
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            -HOST_INPUT_SCROLL_UNIT
        ),
        Status::Ok
    );
    let before = server.host.seat.queue.len();
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            HOST_INPUT_SCROLL_UNIT
        ),
        Status::Limit
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 5, 0),
        Status::Limit
    );
    assert_eq!(server.host.seat.queue.len(), before);

    let mut server = test_server();
    grant(&mut server, 4, 25);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MIN + HOST_INPUT_SCROLL_UNIT / 2,
            remainder: 0,
        },
    );
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            -HOST_INPUT_SCROLL_UNIT
        ),
        Status::Limit
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 4, 0),
        Status::Limit
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 5, 0),
        Status::Ok
    );

    let mut server = test_server();
    let (client, mut peer) = add_host_client(&mut server);
    let root = server.root;
    select_test_events(&mut server, client, root, 4, &[4, 5, 6]);
    grant(&mut server, 4, 25);
    assert_eq!(server.dispatch(4096), Status::Ok);
    let _ = drain_peer(&mut peer);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MIN + HOST_INPUT_SCROLL_UNIT / 2,
            remainder: 0,
        },
    );
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            -HOST_INPUT_SCROLL_UNIT
        ),
        Status::Limit,
        "lower overflow must be rejected"
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 4, 0),
        Status::Limit,
        "negative native button must not pass the lower bound"
    );
    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 5, 0),
        Status::Ok,
        "positive native button must not be cancelled by a negative bound"
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    let events = wire_events(drain_peer(&mut peer));
    let motion = events
        .iter()
        .find(|event| u16::from_le_bytes(event[8..10].try_into().unwrap()) == 6)
        .expect("derived scroll motion");
    let value = ((wire_u32(motion, 88) as i32 as i64) << 32) | i64::from(wire_u32(motion, 92));
    assert_eq!(
        value,
        i64::MIN + 3 * (HOST_INPUT_SCROLL_UNIT / 2),
        "lower-bound scroll applied the wrong committed value"
    );
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(i64::MIN + 3 * (HOST_INPUT_SCROLL_UNIT / 2))
    );

    let mut server = test_server();
    let (client, mut peer) = add_host_client(&mut server);
    let root = server.root;
    select_test_events(&mut server, client, root, 4, &[4, 5, 6]);
    grant(&mut server, 4, 25);
    grant(&mut server, 5, 25);
    assert_eq!(server.dispatch(4096), Status::Ok);
    let _ = drain_peer(&mut peer);
    let unrelated_generation: u64 =
        u64::from(server.xi2_grabs.keys().copied().max().unwrap_or(0) + 100);
    server.xi2_grabs.insert(
        5,
        Xi2Grab {
            owner: client,
            window: root,
            device: 5,
            mask: vec![1u32 << 6],
            generation: unrelated_generation,
            owner_events: false,
            mode: 1,
            paired_mode: 1,
            grab_time: 0,
            passive_trigger: None,
            trigger_source: None,
            freeze_event: None,
            thawed: false,
            paired_thawed: false,
            allow_one: false,
        },
    );
    server.host.seat.pointer_grab = Some(crate::input::PointerGrab {
        owner: client,
        window: root,
        owner_events: false,
        event_mask: 0,
        passive: false,
        implicit: false,
        pointer_mode: 0,
        keyboard_mode: 1,
        generation: 1,
        grab_time: 0,
        pointer_thawed: false,
        keyboard_thawed: false,
        pointer_freeze_event: None,
        keyboard_freeze_event: None,
    });
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            3 * HOST_INPUT_SCROLL_UNIT
        ),
        Status::Ok
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_MOTION, 4, 11, 5, 5, 0, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        None,
        "frozen scroll committed before unfreeze"
    );
    assert_eq!(
        server.host.seat.frozen.len(),
        2,
        "FIFO records stayed frozen"
    );
    assert!(
        drain_peer(&mut peer).is_empty(),
        "frozen scroll emitted wire events"
    );
    server.host.seat.set_pointer_grab(None);
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(3 * HOST_INPUT_SCROLL_UNIT)
    );
    assert_eq!(
        server.xi2_grabs.get(&5).map(|grab| grab.generation),
        Some(unrelated_generation),
        "unrelated grab did not survive scroll settlement"
    );
    let events = wire_events(drain_peer(&mut peer));
    assert_eq!(events.len(), 8, "scroll wire events {:?}", events.len());
    let scroll_motion = &events[0];
    assert_eq!(
        u16::from_le_bytes(scroll_motion[8..10].try_into().unwrap()),
        6
    );
    assert_eq!(wire_u32(scroll_motion, 12), 10);
    assert_eq!(wire_u32(scroll_motion, 56), 0, "cooked scroll flags");
    assert_eq!(wire_u32(scroll_motion, 84), 1 << 2, "axis 2 mask");
    assert_eq!(wire_u32(scroll_motion, 88) as i32, 3);
    assert_eq!(wire_u32(scroll_motion, 92), 0);
    for (index, event) in events[1..7].iter().enumerate() {
        let press = index % 2 == 0;
        let expected_type = if press { 4 } else { 5 };
        assert_eq!(
            u16::from_le_bytes(event[8..10].try_into().unwrap()),
            expected_type
        );
        assert_eq!(wire_u32(event, 16), 5, "derived scroll button");
        assert_ne!(wire_u32(event, 56) & (1 << 16), 0, "PointerEmulated");
    }
    let fifo_motion = &events[7];
    assert_eq!(
        u16::from_le_bytes(fifo_motion[8..10].try_into().unwrap()),
        6
    );
    assert_eq!(wire_u32(fifo_motion, 12), 11);
    assert_eq!(wire_u32(fifo_motion, 24), root);
}

fn xkb_group_atoms(server: &mut Server, peer: &mut UnixStream, major: u8) -> Vec<u32> {
    let request = [major, 17, 3, 0, 0, 1, 0, 0, 0, 0x10, 0, 0];
    peer.write_all(&request).expect("write XKB GetNames");
    assert_eq!(server.dispatch(4096), Status::Ok);
    let reply = drain_peer(peer);
    assert_eq!(reply[0], 1, "XKB GetNames did not reply");
    assert_eq!(&reply[8..12], &[0, 0x10, 0, 0], "names mask changed");
    let count = reply[15].count_ones() as usize;
    (0..count)
        .map(|index| {
            let offset = 32 + index * 4;
            u32::from_le_bytes(reply[offset..offset + 4].try_into().expect("atom"))
        })
        .collect()
}

#[test]
fn keymap_atom_limit_leaves_map_revision_and_atom_table_unchanged() {
    let mut server = test_server();
    let extension = server
        .registry
        .find_name(b"XKEYBOARD")
        .expect("registered XKEYBOARD");
    let xkb_major = extension.major_opcode;
    let xkb_event = extension.event_base.expect("XKEYBOARD event base");
    let (client, mut peer) = add_host_client(&mut server);
    {
        let client = server.clients.get_mut(&client).expect("client");
        client.xkb.negotiated = true;
        client.xkb.map_details = (1 << 1) | (1 << 2);
        client.xkb.names_details = 1 << 12;
        client.xkb.state_details = 0x3fff;
    }
    let first = two_group_keymap();
    let first_snapshot = first.clone();
    assert_eq!(server.set_host_input_keymap(first), Status::Ok);
    assert_eq!(server.dispatch(4096), Status::Ok);
    let events = wire_events(drain_peer(&mut peer));
    assert!(
        events.iter().any(|event| event[0] == 34),
        "successful keymap change did not emit MappingNotify"
    );
    assert!(
        events
            .iter()
            .any(|event| event[0] == xkb_event && event[1] == 1),
        "selected MapNotify was not delivered"
    );
    assert!(
        events
            .iter()
            .any(|event| event[0] == xkb_event && event[1] == 6),
        "selected NamesNotify was not delivered"
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_SET_GROUP, 3, 20, 0, 0, 1, 0, 0, None),
        Ok(None)
    );
    apply_last(&mut server);
    assert_eq!(server.dispatch(4096), Status::Ok);
    let events = wire_events(drain_peer(&mut peer));
    assert!(
        events
            .iter()
            .any(|event| event[0] == xkb_event && event[1] == 2),
        "selected StateNotify was not delivered"
    );
    let old_names = xkb_group_atoms(&mut server, &mut peer, xkb_major);
    let old_atoms = server.atoms.id(b"English (US)");
    let second_atom = server.atoms.id(b"Second").expect("installed group atom");
    let mut next = two_group_keymap();
    next.revision = 2;
    next.num_groups = 3;
    next.group_names[1] = [0u8; 32];
    next.group_names[1][..5].copy_from_slice(b"Third");
    next.group_names[2] = [0u8; 32];
    next.group_names[2][..6].copy_from_slice(b"Fourth");
    // Exactly one Atom ID can be allocated: a per-name implementation would
    // leak `Third` before `Fourth` fails, while the atomic transaction leaves
    // neither new name in the table and sends no keymap notification.
    server.atoms.leave_one_atom_for_test();
    assert_eq!(server.set_host_input_keymap(next), Status::Limit);
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert!(
        wire_events(drain_peer(&mut peer)).is_empty(),
        "failed keymap replacement emitted notifications"
    );
    assert_eq!(
        xkb_group_atoms(&mut server, &mut peer, xkb_major),
        old_names,
        "clients did not read the old group-name snapshot"
    );
    assert_eq!(server.host_input.keymap, first_snapshot);
    assert_eq!(server.host_input.keymap.revision, 1);
    assert_eq!(server.host_input.keymap.group_name(0), b"English (US)");
    assert_eq!(server.host_input.keymap.group_name(1), b"Second");
    assert_eq!(server.atoms.id(b"English (US)"), old_atoms);
    assert_eq!(server.atoms.id(b"Second"), Some(second_atom));
    assert_eq!(server.atoms.id(b"Third"), None);
    assert_eq!(server.atoms.id(b"Fourth"), None);
    assert!(
        server.clients[&client].output.is_empty(),
        "failed keymap replacement left queued notifications"
    );
}

#[test]
fn native_scroll_candidate_reserves_when_held_down_is_tracked() {
    let mut server = test_server();
    server.input_pairing = true;
    grant(&mut server, 4, 1 | 8 | 16);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX - HOST_INPUT_SCROLL_UNIT,
            remainder: 0,
        },
    );
    let original = server
        .submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 4, 10, 1, 1, 5, 0, 0, Some(0))
        .expect("original tracked scroll down admitted")
        .expect("tracked press credential");
    apply_last(&mut server);
    assert_eq!(server.host_input.scroll[&(4, 2)].value, i64::MAX);
    assert!(server.host.seat.buttons.contains(&5));
    assert_eq!(server.host_input_held_source(true, 5), Some(4));

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 4, 11, 1, 1, 5, 0, 0, None),
        Err(Status::Limit),
        "candidate native scroll down skipped its reservation while the held down was cancellable"
    );

    let outcome = server
        .finish_tracked_press(original, 20, 2)
        .expect("cancel tracked scroll down");
    assert_eq!(
        (outcome.outcome, outcome.reason, outcome.release_count),
        (2, 1, 0)
    );
    assert!(
        server.host.seat.queue.is_empty(),
        "rejected candidate remained queued"
    );
    assert_eq!(
        server.host_input.scroll[&(4, 2)].value,
        i64::MAX,
        "per-press cancellation turned a queued record into an out-of-bounds commit"
    );
    assert!(!server.host.seat.buttons.contains(&5));
    assert_eq!(server.host_input_held_source(true, 5), None);

    assert_eq!(
        submit(&mut server, HOST_INPUT_KIND_BUTTON_PRESS, 4, 4, 0),
        Status::Ok,
        "axis did not remain usable after the cancelled tracked down"
    );
    apply_last(&mut server);
    assert_eq!(
        server.host_input.scroll[&(4, 2)].value,
        i64::MAX - HOST_INPUT_SCROLL_UNIT
    );
}

#[test]
fn queued_cross_source_release_reserves_native_scroll_down() {
    let mut server = test_server();
    grant(&mut server, 4, 25);
    grant(&mut server, 5, 1);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX,
            remainder: 0,
        },
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 5, 10, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(server.host_input_held_source(true, 5), Some(5));

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_RELEASE, 5, 11, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    let queued = server.host.seat.queue.len();
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 4, 12, 1, 1, 5, 0, 0, None),
        Err(Status::Limit),
        "queued owning release did not reserve the native scroll down"
    );
    assert_eq!(
        server.host.seat.queue.len(),
        queued,
        "rejected native scroll down stayed queued"
    );
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(i64::MAX),
        "rejected native scroll down changed the axis"
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(i64::MAX)
    );
    assert!(
        !server.host.seat.buttons.contains(&5),
        "rejected native scroll down became a committed press"
    );
    assert_eq!(server.host_input_held_source(true, 5), None);
}

#[test]
fn foreign_release_does_not_clear_held_native_scroll_down() {
    let mut server = test_server();
    grant(&mut server, 4, 25);
    grant(&mut server, 5, 1);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX,
            remainder: 0,
        },
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 5, 10, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(server.host_input_held_source(true, 5), Some(5));

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_RELEASE, 4, 11, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 4, 12, 1, 1, 5, 0, 0, None),
        Err(Status::Limit),
        "a foreign release exempted a possibly effective native scroll down"
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input_held_source(true, 5),
        Some(5),
        "non-owning release changed the held source"
    );
    assert!(server.host.seat.buttons.contains(&5));
    assert!(!server.host_input.scroll_emulated.contains(&(4, 5)));
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(i64::MAX)
    );

    // In bounds, a foreign release still stays a no-op: the candidate is
    // admitted and dropped at dispatch without changing held or the axis.
    let mut server = test_server();
    grant(&mut server, 4, 25);
    grant(&mut server, 5, 1);
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 5, 10, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_RELEASE, 4, 11, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 4, 12, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input_held_source(true, 5),
        Some(5),
        "non-owning release cleared the held source"
    );
    assert!(server.host.seat.buttons.contains(&5));
    assert!(!server.host_input.scroll_emulated.contains(&(4, 5)));
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        None,
        "dropped native scroll down changed the axis"
    );
}

#[test]
fn revocable_held_source_reserves_native_scroll_down() {
    let mut server = test_server();
    grant(&mut server, 4, 25);
    grant(&mut server, 5, 1);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX,
            remainder: 0,
        },
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 5, 10, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(server.host_input_held_source(true, 5), Some(5));

    let queued = server.host.seat.queue.len();
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 4, 11, 1, 1, 5, 0, 0, None),
        Err(Status::Limit),
        "candidate native scroll down skipped its reservation while the held source could be revoked"
    );
    assert_eq!(
        server.host.seat.queue.len(),
        queued,
        "rejected native scroll down stayed queued"
    );
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(i64::MAX),
        "rejected native scroll down changed the axis"
    );

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_REVOKE_DEVICE, 5, 12, 0, 0, 0, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(i64::MAX),
        "revocation turned the rejected native scroll down into a commit"
    );
    assert!(!server.host_input.scroll_emulated.contains(&(4, 5)));
    assert_eq!(server.host_input_held_source(true, 5), None);
    assert!(server.host.seat.queue.is_empty());
    assert_eq!(
        submit(
            &mut server,
            HOST_INPUT_KIND_SCROLL,
            4,
            2,
            -HOST_INPUT_SCROLL_UNIT
        ),
        Status::Ok,
        "axis did not remain usable after the revoked holder"
    );
}

#[test]
fn same_device_duplicate_scroll_down_does_not_reserve() {
    let mut server = test_server();
    server.input_pairing = true;
    let (client, mut peer) = add_host_client(&mut server);
    let root = server.root;
    select_test_events(&mut server, client, root, 4, &[4, 5, 6]);
    grant(&mut server, 4, 1 | 8 | 16);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX - HOST_INPUT_SCROLL_UNIT,
            remainder: 0,
        },
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    let _ = drain_peer(&mut peer);

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 4, 10, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(server.host_input_held_source(true, 5), Some(4));
    assert!(server.host.seat.buttons.contains(&5));
    assert_eq!(server.host_input.scroll[&(4, 2)].value, i64::MAX);
    assert_eq!(server.host_input.scroll[&(4, 2)].remainder, 0);
    let first = wire_events(drain_peer(&mut peer));
    assert_eq!(
        first.len(),
        2,
        "expected the first press and axis motion: {first:?}"
    );

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 4, 11, 1, 1, 5, 0, 0, None),
        Ok(None),
        "same-device duplicate scroll down was rejected at the upper bound"
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    let duplicate = wire_events(drain_peer(&mut peer));
    assert!(
        duplicate.is_empty(),
        "duplicate scroll down emitted another button or axis event: {duplicate:?}"
    );
    assert_eq!(server.host_input_held_source(true, 5), Some(4));
    assert!(server.host.seat.buttons.contains(&5));
    assert_eq!(server.host_input.scroll[&(4, 2)].value, i64::MAX);
    assert_eq!(server.host_input.scroll[&(4, 2)].remainder, 0);
    assert!(server.host.seat.queue.is_empty());
}

#[test]
fn queued_native_down_from_other_source_reserves_scroll() {
    let mut server = test_server();
    grant(&mut server, 4, 25);
    grant(&mut server, 5, 1);
    server.host_input.scroll.insert(
        (4, 2),
        HostInputScrollAxis {
            value: i64::MAX - HOST_INPUT_SCROLL_UNIT,
            remainder: 0,
        },
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 5, 10, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(server.host_input_held_source(true, 5), Some(5));

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_PRESS, 4, 11, 1, 1, 5, 0, 0, None),
        Ok(None),
        "in-bounds queued native scroll down was rejected"
    );
    let queued = server.host.seat.queue.len();
    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_SCROLL,
            4,
            12,
            0,
            0,
            2,
            0,
            HOST_INPUT_SCROLL_UNIT,
            None
        ),
        Err(Status::Limit),
        "queued native scroll down from another source did not reserve the scroll"
    );
    assert_eq!(
        server.host.seat.queue.len(),
        queued,
        "rejected scroll stayed queued"
    );

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_REVOKE_DEVICE, 5, 13, 0, 0, 0, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(i64::MAX),
        "revocation turned the queued native scroll down into an out-of-bounds commit"
    );
    assert_eq!(server.host_input_held_source(true, 5), Some(4));
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_BUTTON_RELEASE, 4, 14, 1, 1, 5, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(server.host_input_held_source(true, 5), None);
}

#[test]
fn frozen_scroll_tail_settles_before_later_scroll_same_device() {
    let mut server = test_server();
    server.input_pairing = true;
    server.host.limits.max_queued_input = 3;
    let (client, mut peer) = add_host_client(&mut server);
    let root = server.root;
    select_test_events(&mut server, client, root, 4, &[4, 5, 6]);
    select_test_events(&mut server, client, root, 5, &[6]);
    grant(&mut server, 4, 25);
    grant(&mut server, 5, 25);
    server
        .xi2_passive_grabs
        .push(crate::xinput::Xi2PassiveGrab {
            owner: client,
            window: root,
            device: MASTER_POINTER,
            detail: 5,
            mask: vec![1u32 << 4],
            modifiers: vec![0],
            grab_type: 0,
            mode: 0,
            paired_mode: 1,
            owner_events: false,
            generation: 1,
        });
    assert_eq!(server.dispatch(4096), Status::Ok);
    let _ = drain_peer(&mut peer);

    for time in [10, 11] {
        assert_eq!(
            server.submit_host_input(
                HOST_INPUT_KIND_SCROLL,
                4,
                time,
                0,
                0,
                2,
                0,
                3 * HOST_INPUT_SCROLL_UNIT,
                None,
            ),
            Ok(None)
        );
    }
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_MOTION, 5, 12, 5, 5, 0, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(3 * HOST_INPUT_SCROLL_UNIT),
        "first scroll was not integrated exactly once"
    );
    assert_eq!(server.host_input.scroll_pending.len(), 1);
    assert_eq!(server.host.seat.frozen.len(), 2);
    assert!(server.host.seat.queue.is_empty());
    let _ = drain_peer(&mut peer);

    server.xi2_passive_grabs.clear();
    server.clear_xi2_grab();
    assert_eq!(server.dispatch(1), Status::Ok);
    while server.flush_chunk(client) {}
    assert_eq!(
        server.host_input.scroll_pending.len(),
        1,
        "pending scroll tail was not runnable first"
    );
    assert_eq!(
        server.host.seat.frozen.len(),
        1,
        "later same-device scroll left the frozen queue"
    );
    let independent = wire_events(drain_peer(&mut peer));
    assert_eq!(
        independent.len(),
        1,
        "independent device was blocked by the pending scroll tail: {independent:?}"
    );
    assert_eq!(
        u16::from_le_bytes(independent[0][8..10].try_into().unwrap()),
        6
    );
    assert_eq!(
        u16::from_le_bytes(independent[0][10..12].try_into().unwrap()),
        5,
        "first post-thaw event was not the independent device motion"
    );
    assert_eq!(wire_u32(&independent[0], 84), 3);
    assert_eq!(wire_u32(&independent[0], 88), 0);
    assert_eq!(wire_u32(&independent[0], 92), 0);

    assert_eq!(server.dispatch(4096), Status::Ok);
    let events = wire_events(drain_peer(&mut peer));
    assert_eq!(
        events.len(),
        12,
        "expected settled tail, second motion and second button pair: {events:?}"
    );
    let expected_tail = [5u16, 4, 5, 4, 5];
    for (index, expected) in expected_tail.iter().enumerate() {
        assert_eq!(
            u16::from_le_bytes(events[index][8..10].try_into().unwrap()),
            *expected,
            "first scroll tail event {index} out of order"
        );
        assert_eq!(wire_u32(&events[index], 16), 5);
    }
    let second_motion = &events[5];
    assert_eq!(
        u16::from_le_bytes(second_motion[8..10].try_into().unwrap()),
        6
    );
    assert_eq!(
        u16::from_le_bytes(second_motion[10..12].try_into().unwrap()),
        4,
        "second scroll motion arrived before the first tail settled"
    );
    assert_eq!(wire_u32(second_motion, 84), 1 << 2);
    let value = ((wire_u32(second_motion, 88) as i32 as i64) << 32)
        | i64::from(wire_u32(second_motion, 92));
    assert_eq!(value, 6 * HOST_INPUT_SCROLL_UNIT);
    let expected_second = [4u16, 5, 4, 5, 4, 5];
    for (offset, expected) in expected_second.iter().enumerate() {
        let event = &events[6 + offset];
        assert_eq!(
            u16::from_le_bytes(event[8..10].try_into().unwrap()),
            *expected,
            "second scroll derived button {offset} out of order"
        );
        assert_eq!(wire_u32(event, 16), 5);
        assert_ne!(wire_u32(event, 56) & (1 << 16), 0, "PointerEmulated");
    }
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(6 * HOST_INPUT_SCROLL_UNIT),
        "scrolls were not integrated exactly once"
    );
    assert!(server.host_input.scroll_pending.is_empty());
    assert!(server.host.seat.frozen.is_empty());
    assert!(server.host.seat.queue.is_empty());
}

fn frozen_and_independent_scroll_tails_server() -> (Server, ClientId, UnixStream) {
    let mut server = test_server();
    server.input_pairing = true;
    server.host.limits.max_queued_input = 4;
    let (client, mut peer) = add_host_client(&mut server);
    let root = server.root;
    select_test_events(&mut server, client, root, 4, &[4, 5, 6]);
    select_test_events(&mut server, client, root, 5, &[4, 5, 6]);
    grant(&mut server, 4, 1 | 8);
    grant(&mut server, 5, 1 | 16);
    server
        .xi2_passive_grabs
        .push(crate::xinput::Xi2PassiveGrab {
            owner: client,
            window: root,
            device: 4,
            detail: 5,
            mask: vec![1u32 << 4],
            modifiers: vec![0],
            grab_type: 0,
            mode: 0,
            paired_mode: 1,
            owner_events: false,
            generation: 1,
        });
    assert_eq!(server.dispatch(4096), Status::Ok);
    let _ = drain_peer(&mut peer);

    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_SCROLL,
            4,
            10,
            0,
            0,
            2,
            0,
            HOST_INPUT_SCROLL_UNIT,
            None
        ),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(HOST_INPUT_SCROLL_UNIT),
        "frozen device scroll was not integrated exactly once"
    );
    assert_eq!(server.host_input.scroll_pending.len(), 1);
    assert!(server.host_input_slave_grabbed(4));
    assert!(server.host.seat.frozen.is_empty());
    let frozen_setup = wire_events(drain_peer(&mut peer));
    assert_eq!(
        frozen_setup.len(),
        2,
        "expected frozen device motion and derived press: {frozen_setup:?}"
    );

    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_SCROLL,
            5,
            11,
            0,
            0,
            3,
            0,
            9 * HOST_INPUT_SCROLL_UNIT,
            None
        ),
        Ok(None)
    );
    assert_eq!(server.dispatch(1), Status::Ok);
    while server.flush_chunk(client) {}
    assert_eq!(
        server.host_input.scroll.get(&(5, 3)).map(|axis| axis.value),
        Some(9 * HOST_INPUT_SCROLL_UNIT),
        "independent scroll was not integrated exactly once"
    );
    assert_eq!(
        server.host_input.scroll_pending.len(),
        2,
        "independent scroll tail did not coexist with the frozen tail"
    );
    let independent_setup = wire_events(drain_peer(&mut peer));
    assert_eq!(
        independent_setup.len(),
        17,
        "expected independent scroll motion plus sixteen derived steps: {independent_setup:?}"
    );
    (server, client, peer)
}

#[test]
fn independent_pending_scroll_tail_reports_runnable_work() {
    let (server, _client, _peer) = frozen_and_independent_scroll_tails_server();
    assert!(
        server.has_runnable_work(),
        "independent pending scroll tail was not reported as runnable work"
    );
}

#[test]
fn frozen_scroll_tail_does_not_block_independent_pending_tail() {
    let (mut server, _client, mut peer) = frozen_and_independent_scroll_tails_server();

    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_MOTION, 5, 12, 5, 5, 0, 0, 0, None),
        Ok(None)
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    let events = wire_events(drain_peer(&mut peer));
    assert_eq!(
        events.len(),
        3,
        "expected the remaining button pair before the later motion: {events:?}"
    );
    assert_eq!(u16::from_le_bytes(events[0][8..10].try_into().unwrap()), 4);
    assert_eq!(u16::from_le_bytes(events[0][10..12].try_into().unwrap()), 5);
    assert_eq!(wire_u32(&events[0], 16), 7);
    assert_eq!(u16::from_le_bytes(events[1][8..10].try_into().unwrap()), 5);
    assert_eq!(u16::from_le_bytes(events[1][10..12].try_into().unwrap()), 5);
    assert_eq!(wire_u32(&events[1], 16), 7);
    assert_eq!(u16::from_le_bytes(events[2][8..10].try_into().unwrap()), 6);
    assert_eq!(u16::from_le_bytes(events[2][10..12].try_into().unwrap()), 5);
    assert_eq!(wire_u32(&events[2], 12), 12);
    assert_eq!(
        server.host_input.scroll_pending.len(),
        1,
        "frozen tail left the pending queue while its device stayed frozen"
    );
    assert_eq!(server.host_input_held_source(true, 5), Some(4));
    assert!(server.host_input.scroll_emulated.contains(&(4, 5)));
    assert_eq!(
        server.host_input.scroll.get(&(5, 3)).map(|axis| axis.value),
        Some(9 * HOST_INPUT_SCROLL_UNIT),
        "independent tail integrated the axis a second time"
    );

    server.clear_xi2_grab_for(4);
    assert_eq!(server.dispatch(4096), Status::Ok);
    let events = wire_events(drain_peer(&mut peer));
    assert_eq!(
        events.len(),
        1,
        "frozen tail did not settle alone: {events:?}"
    );
    assert_eq!(u16::from_le_bytes(events[0][8..10].try_into().unwrap()), 5);
    assert_eq!(u16::from_le_bytes(events[0][10..12].try_into().unwrap()), 4);
    assert_eq!(wire_u32(&events[0], 16), 5);
    assert!(server.host_input.scroll_pending.is_empty());
    assert!(server.host_input.scroll_emulated.is_empty());
    assert!(server.host.seat.buttons.is_empty());
    assert_eq!(server.host_input_held_source(true, 5), None);
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(HOST_INPUT_SCROLL_UNIT)
    );
    assert_eq!(
        server.host_input.scroll.get(&(5, 3)).map(|axis| axis.value),
        Some(9 * HOST_INPUT_SCROLL_UNIT)
    );
}

fn frozen_scroll_remainder_server() -> (Server, ClientId, UnixStream) {
    let mut server = test_server();
    server.input_pairing = true;
    server.host.limits.max_queued_input = 1;
    let (client, peer) = add_host_client(&mut server);
    let root = server.root;
    grant(&mut server, 4, 1 | 8 | 16);
    server
        .xi2_passive_grabs
        .push(crate::xinput::Xi2PassiveGrab {
            owner: client,
            window: root,
            device: MASTER_POINTER,
            detail: 5,
            mask: vec![1u32 << 4],
            modifiers: vec![0],
            grab_type: 0,
            mode: 0,
            paired_mode: 1,
            owner_events: false,
            generation: 1,
        });
    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_SCROLL,
            4,
            10,
            0,
            0,
            2,
            0,
            3 * HOST_INPUT_SCROLL_UNIT,
            None,
        ),
        Ok(None)
    );
    for _ in 0..4 {
        let _ = server.dispatch(4096);
    }
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(3 * HOST_INPUT_SCROLL_UNIT),
        "original scroll record was not integrated exactly once"
    );
    assert_eq!(
        server.host_input.scroll_pending.len(),
        1,
        "derived scroll remainder did not stay pending after the synchronous grab"
    );
    assert!(server.host.seat.queue.is_empty());
    assert!(server.host.seat.frozen.is_empty());
    (server, client, peer)
}

#[test]
fn frozen_scroll_remainder_holds_shared_queue_slot_until_settled() {
    let (mut server, _client, _peer) = frozen_scroll_remainder_server();
    assert_eq!(
        server.inject_input(1, 10, 10, 0, 0, 100),
        Status::Limit,
        "old input entry ignored the frozen scroll remainder"
    );
    assert_eq!(
        server.inject_tracked_press(2, 10, 10, 0, 1, 101),
        Err(Status::Limit),
        "tracked entry ignored the frozen scroll remainder"
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_MOTION, 4, 102, 10, 10, 0, 0, 0, None),
        Err(Status::Limit),
        "host input entry ignored the frozen scroll remainder"
    );

    server.xi2_passive_grabs.clear();
    server.clear_xi2_grab();
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert!(server.host_input.scroll_pending.is_empty());
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(3 * HOST_INPUT_SCROLL_UNIT),
        "derived scroll buttons re-integrated the axis"
    );
    assert_eq!(
        server.inject_input(1, 10, 10, 0, 0, 200),
        Status::Ok,
        "old input did not retry after the frozen remainder settled"
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    let tracked = server
        .inject_tracked_press(2, 10, 10, 0, 1, 201)
        .expect("tracked input did not retry after settlement");
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server
            .finish_tracked_press(tracked, 202, 2)
            .map(|outcome| outcome.outcome),
        Ok(2)
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_MOTION, 4, 203, 10, 10, 0, 0, 0, None),
        Ok(None),
        "host input did not retry after the frozen remainder settled"
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.host_input.scroll.get(&(4, 2)).map(|axis| axis.value),
        Some(3 * HOST_INPUT_SCROLL_UNIT),
        "settlement re-integrated the scroll axis"
    );

    let (mut server, _client, _peer) = frozen_scroll_remainder_server();
    assert_eq!(server.inject_input(1, 10, 10, 0, 0, 100), Status::Limit);
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_REVOKE_DEVICE, 4, 103, 0, 0, 0, 0, 0, None),
        Ok(None)
    );
    assert!(server.host_input.scroll_pending.is_empty());
    assert_eq!(
        server.inject_input(1, 10, 10, 0, 0, 200),
        Status::Ok,
        "old input did not retry after revoking the frozen source"
    );
    assert_eq!(server.dispatch(4096), Status::Ok);
    assert_eq!(
        server.submit_host_input(
            HOST_INPUT_KIND_GRANT_DEVICE,
            5,
            104,
            0,
            0,
            1 | 8 | 16,
            0,
            0,
            None
        ),
        Ok(None)
    );
    assert_eq!(
        server.submit_host_input(HOST_INPUT_KIND_MOTION, 5, 105, 10, 10, 0, 0, 0, None),
        Ok(None),
        "host input did not retry after revoking the frozen source"
    );
}
