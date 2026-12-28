//! Unit tests for the enclosing module.

use super::*;
use crate::server::{CursorImage, CursorResource, ServerConfig, Window};
use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::rc::Rc;

fn window(parent: u32, id: u32, owner: ClientId) -> Window {
    Window {
        identity: u64::from(id),
        creator_ref: 0,
        parent,
        owner: Some(owner),
        x: 0,
        y: 0,
        width: 4,
        height: 4,
        border_width: 0,
        depth: 24,
        visual: crate::setup::ROOT_VISUAL,
        input_only: false,
        mapped: true,
        override_redirect: false,
        save_under: false,
        bit_gravity: 0,
        background_pixel: 0,
        border_pixel: 0,
        background_none: false,
        properties: BTreeMap::new(),
        selections: BTreeMap::new(),
        children: Vec::new(),
        border_pixels: BTreeMap::new(),
        pixels: crate::pixels::WindowPixels::dense(vec![0; 16]),
        surface: None,
        shape: crate::shape::ShapeState::default(),
        colormap: 0,
        cursor: None,
    }
}

fn cursor(owner: ClientId, pixel: u32) -> Rc<CursorImage> {
    Rc::new(CursorImage {
        owner,
        width: 2,
        height: 2,
        x_hot: 1,
        y_hot: 1,
        source: Vec::new(),
        mask: Vec::new(),
        argb: Some(vec![pixel; 4]),
    })
}

fn change_cursor_request(window: u32, cursor: u32, device: u16) -> Vec<u8> {
    let mut frame = vec![0u8, 42];
    frame.extend_from_slice(&4u16.to_le_bytes());
    frame.extend_from_slice(&window.to_le_bytes());
    frame.extend_from_slice(&cursor.to_le_bytes());
    frame.extend_from_slice(&device.to_le_bytes());
    frame.extend_from_slice(&[0, 0]);
    frame
}

fn free_cursor_request(cursor: u32) -> Vec<u8> {
    let mut frame = vec![95u8, 0];
    frame.extend_from_slice(&2u16.to_le_bytes());
    frame.extend_from_slice(&cursor.to_le_bytes());
    frame
}

#[test]
fn xi2_change_cursor_shares_one_override_per_window_and_master() {
    let mut server =
        Server::new(ServerConfig::new(b"xi2 cursor".to_vec())).expect("core profile starts");
    let (_peer_a, stream_a) = UnixStream::pair().expect("local stream pair");
    let client_a = server.adopt(stream_a).expect("adopt the first client");
    server.clients.get_mut(&client_a).unwrap().order = Some(ByteOrder::Little);
    let (_peer_b, stream_b) = UnixStream::pair().expect("local stream pair");
    let client_b = server.adopt(stream_b).expect("adopt the second client");
    server.clients.get_mut(&client_b).unwrap().order = Some(ByteOrder::Little);
    let root = server.root;
    let first_window = 0x0200_0001;
    let second_window = 0x0200_0002;
    server
        .windows
        .insert(first_window, window(root, first_window, client_a));
    server
        .windows
        .insert(second_window, window(root, second_window, client_a));
    server
        .windows
        .get_mut(&root)
        .expect("root")
        .children
        .extend([first_window, second_window]);

    let base_a = server.clients[&client_a].base;
    let base_b = server.clients[&client_b].base;
    let client_a_first_cursor = base_a | 0x21;
    let client_a_second_cursor = base_a | 0x22;
    let client_b_cursor = base_b | 0x21;
    let client_a_first_image = cursor(client_a, 0xAAAA);
    let client_a_second_image = cursor(client_a, 0xCCCC);
    let client_b_image = cursor(client_b, 0xBBBB);
    let client_a_first_ptr = Rc::as_ptr(&client_a_first_image);
    let client_a_second_ptr = Rc::as_ptr(&client_a_second_image);
    let client_b_ptr = Rc::as_ptr(&client_b_image);
    let before = server.retained_bytes_used;
    server.retained_bytes_used +=
        client_a_first_image.bytes() + client_a_second_image.bytes() + client_b_image.bytes();
    for (id, image) in [
        (client_a_first_cursor, client_a_first_image),
        (client_a_second_cursor, client_a_second_image),
        (client_b_cursor, client_b_image),
    ] {
        server
            .cursors
            .insert(id, CursorResource { image, name: None });
    }

    // A binds the first window; B replaces the same actual master override.
    server.xi2_change_cursor(
        client_a,
        ByteOrder::Little,
        1,
        42,
        &change_cursor_request(first_window, client_a_first_cursor, MASTER_POINTER),
    );
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(first_window, MASTER_POINTER)]),
        client_a_first_ptr
    );
    server.xi2_change_cursor(
        client_b,
        ByteOrder::Little,
        2,
        42,
        &change_cursor_request(first_window, client_b_cursor, ALL_MASTER_DEVICES),
    );
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(first_window, MASTER_POINTER)]),
        client_b_ptr
    );

    // A second window keeps its own override.
    server.xi2_change_cursor(
        client_a,
        ByteOrder::Little,
        3,
        42,
        &change_cursor_request(second_window, client_a_second_cursor, MASTER_POINTER),
    );
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(second_window, MASTER_POINTER)]),
        client_a_second_ptr
    );

    // Either connection clearing the first window clears the shared state
    // but leaves the second window alone.
    server.xi2_change_cursor(
        client_a,
        ByteOrder::Little,
        4,
        42,
        &change_cursor_request(first_window, 0, MASTER_POINTER),
    );
    assert!(!server
        .xi2_cursors
        .contains_key(&(first_window, MASTER_POINTER)));
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(second_window, MASTER_POINTER)]),
        client_a_second_ptr
    );

    // Retiring the second ID keeps its binding and image alive.
    server.free_cursor(
        client_a,
        ByteOrder::Little,
        5,
        &free_cursor_request(client_a_second_cursor),
    );
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(second_window, MASTER_POINTER)]),
        client_a_second_ptr
    );

    // Clearing the last binding releases the image; the IDs then release
    // their own charges.
    server.xi2_change_cursor(
        client_b,
        ByteOrder::Little,
        6,
        42,
        &change_cursor_request(second_window, 0, MASTER_POINTER),
    );
    assert!(server.xi2_cursors.is_empty());
    server.free_cursor(
        client_b,
        ByteOrder::Little,
        7,
        &free_cursor_request(client_b_cursor),
    );
    server.free_cursor(
        client_a,
        ByteOrder::Little,
        8,
        &free_cursor_request(client_a_first_cursor),
    );
    assert_eq!(server.retained_bytes_used, before);
}
#[test]
fn xi2_override_survives_image_owner_disconnect_until_cleared() {
    let mut server =
        Server::new(ServerConfig::new(b"xi2 disconnect".to_vec())).expect("core profile");
    let (peer_a, stream_a) = UnixStream::pair().expect("local stream pair");
    let owner = server.adopt(stream_a).expect("adopt the owner");
    server.clients.get_mut(&owner).unwrap().order = Some(ByteOrder::Little);
    let (_peer_b, stream_b) = UnixStream::pair().expect("local stream pair");
    let binder = server.adopt(stream_b).expect("adopt the binder");
    server.clients.get_mut(&binder).unwrap().order = Some(ByteOrder::Little);
    let root = server.root;
    let target = server.clients[&binder].base | 0x31;
    server.windows.insert(target, window(root, target, binder));
    server
        .windows
        .get_mut(&root)
        .expect("root")
        .children
        .push(target);

    let cursor_id = server.clients[&owner].base | 0x21;
    let image = cursor(owner, 0xABCD);
    let image_ptr = Rc::as_ptr(&image);
    let base = server.retained_bytes_used;
    server.retained_bytes_used += image.bytes();
    let pixels = vec![0xABCD; 4];
    server
        .cursors
        .insert(cursor_id, CursorResource { image, name: None });
    server.xi2_change_cursor(
        binder,
        ByteOrder::Little,
        1,
        42,
        &change_cursor_request(target, cursor_id, MASTER_POINTER),
    );
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(target, MASTER_POINTER)]),
        image_ptr
    );
    // The creator retires the ID, then disconnects; the binder's window
    // keeps the override.
    server.free_cursor(owner, ByteOrder::Little, 2, &free_cursor_request(cursor_id));
    drop(peer_a);
    server.run_until_idle();
    assert!(
        !server.clients.contains_key(&owner),
        "owner stayed connected"
    );
    assert!(server.clients.contains_key(&binder), "binder disconnected");
    let bound = &server.xi2_cursors[&(target, MASTER_POINTER)];
    assert_eq!(Rc::as_ptr(bound), image_ptr);
    assert_eq!(bound.argb.as_deref(), Some(pixels.as_slice()));
    assert_eq!((bound.x_hot, bound.y_hot), (1, 1));
    assert_eq!(server.retained_bytes_used, base + 16);

    // Only the binder's own clear releases the image and its charge.
    server.xi2_change_cursor(
        binder,
        ByteOrder::Little,
        3,
        42,
        &change_cursor_request(target, 0, MASTER_POINTER),
    );
    assert!(server.xi2_cursors.is_empty());
    assert_eq!(server.retained_bytes_used, base);
}

#[test]
fn passive_xi2_grab_matches_only_viewable_ancestry_and_retires() {
    let mut server =
        Server::new(ServerConfig::new(b"xi2 passive scope".to_vec())).expect("server starts");
    let (_peer, stream) = UnixStream::pair().expect("local stream pair");
    let owner = server.adopt(stream).expect("adopt owner");
    {
        let client = server.clients.get_mut(&owner).expect("owner");
        client.order = Some(ByteOrder::Little);
        client.state = crate::server::ClientState::Active;
    }
    let root = server.root;
    let parent = 0x0200_0010;
    let child = 0x0200_0011;
    let sibling = 0x0200_0012;
    server.windows.insert(parent, window(root, parent, owner));
    server.windows.insert(child, window(parent, child, owner));
    server.windows.insert(sibling, window(root, sibling, owner));
    server.xi2_passive_grabs.push(Xi2PassiveGrab {
        owner,
        window: parent,
        device: MASTER_KEYBOARD,
        detail: 38,
        mask: vec![1u32 << KEY_PRESS],
        modifiers: vec![0],
        grab_type: 1,
        mode: 1,
        paired_mode: 1,
        owner_events: false,
        generation: 1,
    });
    assert!(
        server
            .matching_xi2_passive_grab(MASTER_KEYBOARD, KEY_PRESS, 38, child)
            .is_some(),
        "a grab on an ancestor must match a viewable descendant"
    );
    assert!(
        server
            .matching_xi2_passive_grab(MASTER_KEYBOARD, KEY_PRESS, 38, sibling)
            .is_none(),
        "a grab must not match an unrelated window"
    );
    assert!(
        server
            .matching_xi2_passive_grab(MASTER_KEYBOARD, KEY_PRESS, 39, child)
            .is_none(),
        "a grab with detail 38 must not match detail 39"
    );
    server.windows.get_mut(&parent).expect("parent").mapped = false;
    assert!(
        server
            .matching_xi2_passive_grab(MASTER_KEYBOARD, KEY_PRESS, 38, child)
            .is_none(),
        "an unviewable parent must not activate a passive grab"
    );
    server.windows.get_mut(&parent).expect("parent").mapped = true;
    server.clients.get_mut(&owner).expect("owner").state =
        crate::server::ClientState::AwaitingSetup;
    assert!(
        server
            .matching_xi2_passive_grab(MASTER_KEYBOARD, KEY_PRESS, 38, child)
            .is_none(),
        "an inactive owner must not activate a passive grab"
    );
    server.clients.get_mut(&owner).expect("owner").state = crate::server::ClientState::Active;
    server.xi2_client_gone(owner);
    assert!(
        server.xi2_passive_grabs.is_empty(),
        "disconnect left a passive registration behind"
    );
    server.xi2_passive_grabs.push(Xi2PassiveGrab {
        owner,
        window: parent,
        device: MASTER_KEYBOARD,
        detail: 38,
        mask: vec![1u32 << KEY_PRESS],
        modifiers: vec![0],
        grab_type: 1,
        mode: 1,
        paired_mode: 1,
        owner_events: false,
        generation: 2,
    });
    server.xi2_window_destroyed(parent);
    assert!(
        server.xi2_passive_grabs.is_empty(),
        "window destruction left a passive registration behind"
    );
}

#[test]
fn xi2_grab_routing_and_passive_finish_use_actual_scope() {
    let mut server =
        Server::new(ServerConfig::new(b"xi2 grab route".to_vec())).expect("server starts");
    let (_peer, stream) = UnixStream::pair().expect("local stream pair");
    let owner = server.adopt(stream).expect("adopt owner");
    server.clients.get_mut(&owner).expect("owner").order = Some(ByteOrder::Little);
    let root = server.root;
    let parent = 0x0200_0020;
    let child = 0x0200_0021;
    server.windows.insert(parent, window(root, parent, owner));
    server.windows.insert(child, window(parent, child, owner));
    server.install_xi2_grab(Xi2Grab {
        owner,
        window: parent,
        device: MASTER_POINTER,
        mask: vec![1u32 << BUTTON_RELEASE],
        generation: 11,
        owner_events: true,
        mode: 1,
        paired_mode: 1,
        grab_time: 1,
        passive_trigger: None,
        trigger_source: None,
        freeze_event: None,
        thawed: false,
        paired_thawed: false,
        allow_one: false,
    });
    server
        .clients
        .get_mut(&owner)
        .expect("owner")
        .xi2
        .selections
        .insert((child, MASTER_POINTER), vec![1u32 << BUTTON_RELEASE]);
    assert_eq!(
        server.xi2_route_targets(MASTER_POINTER, BUTTON_RELEASE, child),
        [(owner, child)].into_iter().collect(),
        "owner_events must route the selected record to the actual target"
    );
    server
        .clients
        .get_mut(&owner)
        .expect("owner")
        .xi2
        .selections
        .clear();
    assert_eq!(
        server.xi2_route_targets(MASTER_POINTER, BUTTON_RELEASE, child),
        [(owner, parent)].into_iter().collect(),
        "an unselected target must fall back to the grab window"
    );
    assert!(
        server
            .xi2_route_targets(MASTER_POINTER, KEY_PRESS, child)
            .is_empty(),
        "a record outside the grab mask must be discarded"
    );
    server.install_xi2_grab(Xi2Grab {
        owner,
        window: parent,
        device: MASTER_KEYBOARD,
        mask: vec![1u32 << KEY_PRESS],
        generation: 12,
        owner_events: false,
        mode: 0,
        paired_mode: 1,
        grab_time: 2,
        passive_trigger: Some((KEY_PRESS, 38)),
        trigger_source: None,
        freeze_event: None,
        thawed: false,
        paired_thawed: false,
        allow_one: false,
    });
    server.xi2_end_passive_control_up(MASTER_KEYBOARD, false, 39);
    assert!(
        server.xi2_grabs.contains_key(&MASTER_KEYBOARD),
        "an unrelated control release ended the passive grab"
    );
    server.xi2_end_passive_control_up(MASTER_KEYBOARD, false, 38);
    assert!(
        !server.xi2_grabs.contains_key(&MASTER_KEYBOARD),
        "the triggering control release kept the passive grab"
    );
    server.install_xi2_grab(Xi2Grab {
        owner,
        window: parent,
        device: MASTER_KEYBOARD,
        mask: vec![1u32 << KEY_PRESS],
        generation: 13,
        owner_events: false,
        mode: 1,
        paired_mode: 1,
        grab_time: 3,
        passive_trigger: None,
        trigger_source: None,
        freeze_event: None,
        thawed: false,
        paired_thawed: false,
        allow_one: false,
    });
    server.xi2_end_passive_control_up(MASTER_KEYBOARD, false, 38);
    assert!(
        server.xi2_grabs.contains_key(&MASTER_KEYBOARD),
        "finish cleanup ended an explicit grab"
    );
}

#[test]
fn modern_extension_does_not_advertise_selected_events_request() {
    let descriptor = crate::registry::xinput_modern_extension();
    assert!(
        !descriptor.request_minors.contains(&60),
        "minor 60 is outside the frozen xi2_modern request set"
    );
}

#[test]
fn passive_grabs_prefer_root_to_target_order() {
    let mut server =
        Server::new(ServerConfig::new(b"xi2 passive order".to_vec())).expect("server starts");
    let (_peer, stream) = UnixStream::pair().expect("local stream pair");
    let owner = server.adopt(stream).expect("adopt owner");
    {
        let client = server.clients.get_mut(&owner).expect("owner");
        client.order = Some(ByteOrder::Little);
        client.state = crate::server::ClientState::Active;
    }
    let root = server.root;
    let parent = 0x0200_0030;
    let child = 0x0200_0031;
    server.windows.insert(parent, window(root, parent, owner));
    server.windows.insert(child, window(parent, child, owner));
    for (window_id, detail) in [(root, 0u32), (child, 0u32)] {
        server.xi2_passive_grabs.push(Xi2PassiveGrab {
            owner,
            window: window_id,
            device: MASTER_KEYBOARD,
            detail,
            mask: vec![1u32 << KEY_PRESS],
            modifiers: vec![0],
            grab_type: 1,
            mode: 1,
            paired_mode: 1,
            owner_events: false,
            generation: 3,
        });
    }
    let matched = server
        .matching_xi2_passive_grab(MASTER_KEYBOARD, KEY_PRESS, 38, child)
        .expect("root passive grab matches");
    assert_eq!(matched.window, root, "root-to-target order must win");
}

#[test]
fn device_grabs_route_independently_per_device() {
    let mut server =
        Server::new(ServerConfig::new(b"xi2 device grabs".to_vec())).expect("server starts");
    let (_peer_a, stream_a) = UnixStream::pair().expect("local stream pair");
    let owner_a = server.adopt(stream_a).expect("adopt owner A");
    let (_peer_b, stream_b) = UnixStream::pair().expect("local stream pair");
    let owner_b = server.adopt(stream_b).expect("adopt owner B");
    for owner in [owner_a, owner_b] {
        let client = server.clients.get_mut(&owner).expect("client");
        client.order = Some(ByteOrder::Little);
        client.state = crate::server::ClientState::Active;
    }
    let root = server.root;
    let window_id = 0x0200_0032;
    server
        .windows
        .insert(window_id, window(root, window_id, owner_a));
    server.install_xi2_grab(Xi2Grab {
        owner: owner_a,
        window: window_id,
        device: MASTER_POINTER,
        mask: vec![1u32 << BUTTON_PRESS],
        generation: 21,
        owner_events: false,
        mode: 1,
        paired_mode: 1,
        grab_time: 1,
        passive_trigger: None,
        trigger_source: None,
        freeze_event: None,
        thawed: false,
        paired_thawed: false,
        allow_one: false,
    });
    server.install_xi2_grab(Xi2Grab {
        owner: owner_b,
        window: window_id,
        device: MASTER_KEYBOARD,
        mask: vec![1u32 << KEY_PRESS],
        generation: 22,
        owner_events: false,
        mode: 1,
        paired_mode: 1,
        grab_time: 2,
        passive_trigger: None,
        trigger_source: None,
        freeze_event: None,
        thawed: false,
        paired_thawed: false,
        allow_one: false,
    });
    assert_eq!(
        server.xi2_route_targets(MASTER_POINTER, BUTTON_PRESS, window_id),
        [(owner_a, window_id)].into_iter().collect()
    );
    assert_eq!(
        server.xi2_route_targets(MASTER_KEYBOARD, KEY_PRESS, window_id),
        [(owner_b, window_id)].into_iter().collect()
    );
    assert!(server.xi2_grabs.len() == 2);
}
