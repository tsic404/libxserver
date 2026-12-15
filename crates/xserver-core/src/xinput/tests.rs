//! Unit tests for the enclosing module.

use super::*;
use crate::server::{CursorImage, CursorResource, ServerConfig, Window};
use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::rc::Rc;

fn window(parent: u32, id: u32, owner: ClientId) -> Window {
    Window {
        identity: u64::from(id),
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
fn xi2_change_cursor__shares_one_override_per_window_and_master() {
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
    let a1 = base_a | 0x21;
    let a2 = base_a | 0x22;
    let b1 = base_b | 0x21;
    let a1_image = cursor(client_a, 0xAAAA);
    let a2_image = cursor(client_a, 0xCCCC);
    let b1_image = cursor(client_b, 0xBBBB);
    let a1_ptr = Rc::as_ptr(&a1_image);
    let a2_ptr = Rc::as_ptr(&a2_image);
    let b1_ptr = Rc::as_ptr(&b1_image);
    let before = server.retained_bytes_used;
    server.retained_bytes_used += a1_image.bytes() + a2_image.bytes() + b1_image.bytes();
    for (id, image) in [(a1, a1_image), (a2, a2_image), (b1, b1_image)] {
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
        &change_cursor_request(first_window, a1, MASTER_POINTER),
    );
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(first_window, MASTER_POINTER)]),
        a1_ptr
    );
    server.xi2_change_cursor(
        client_b,
        ByteOrder::Little,
        2,
        42,
        &change_cursor_request(first_window, b1, ALL_MASTER_DEVICES),
    );
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(first_window, MASTER_POINTER)]),
        b1_ptr
    );

    // A second window keeps its own override.
    server.xi2_change_cursor(
        client_a,
        ByteOrder::Little,
        3,
        42,
        &change_cursor_request(second_window, a2, MASTER_POINTER),
    );
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(second_window, MASTER_POINTER)]),
        a2_ptr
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
        a2_ptr
    );

    // Retiring the second ID keeps its binding and image alive.
    server.free_cursor(client_a, ByteOrder::Little, 5, &free_cursor_request(a2));
    assert_eq!(
        Rc::as_ptr(&server.xi2_cursors[&(second_window, MASTER_POINTER)]),
        a2_ptr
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
    server.free_cursor(client_b, ByteOrder::Little, 7, &free_cursor_request(b1));
    server.free_cursor(client_a, ByteOrder::Little, 8, &free_cursor_request(a1));
    assert_eq!(server.retained_bytes_used, before);
}
#[test]
fn xi2_override__survives_image_owner_disconnect_until_cleared() {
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
