//! Unit tests for the enclosing module.

use super::*;
use crate::server::ServerConfig;
use std::cell::RefCell;
use std::os::unix::net::UnixStream;

/// One extension request frame: opcode byte, minor byte, unit length, payload.
fn extension_request(minor: u8, payload: &[u8]) -> Vec<u8> {
    let units = 1 + payload.len() / 4;
    let mut frame = vec![0u8, minor];
    frame.extend_from_slice(&(units as u16).to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

fn create_cursor_request(cid: u32, source: u32, x: u16, y: u16) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&cid.to_le_bytes());
    payload.extend_from_slice(&source.to_le_bytes());
    payload.extend_from_slice(&x.to_le_bytes());
    payload.extend_from_slice(&y.to_le_bytes());
    extension_request(27, &payload)
}

fn free_picture_request(picture: u32) -> Vec<u8> {
    extension_request(7, &picture.to_le_bytes())
}

fn free_cursor_request(cursor: u32) -> Vec<u8> {
    let mut frame = vec![95u8, 0];
    frame.extend_from_slice(&2u16.to_le_bytes());
    frame.extend_from_slice(&cursor.to_le_bytes());
    frame
}

fn pixmap(owner: ClientId, identity: u64, pixels: Vec<u32>) -> Pixmap {
    Pixmap {
        identity,
        owner,
        width: 2,
        height: 2,
        depth: 32,
        pixels: Rc::new(RefCell::new(pixels)),
        bitmap: None,
        bytes: 16,
        shared: None,
    }
}

fn argb_picture(owner: ClientId, source: u32) -> Picture {
    Picture {
        owner,
        format: RenderFormat::Argb32,
        source: PictureSource::LivePixmap(source),
        repeat_normal: false,
        clip: None,
        poly_smooth: false,
        transform: PictureTransform::identity(),
        gradient: None,
        bilinear: false,
        repeat_pad: false,
    }
}

fn cursor_server() -> (Server, ClientId, u32, u32, u32) {
    let mut server =
        Server::new(ServerConfig::new(b"cursor module".to_vec())).expect("core profile starts");
    let (_peer, stream) = UnixStream::pair().expect("local stream pair");
    let client = server.adopt(stream).expect("adopt a local client");
    server.clients.get_mut(&client).unwrap().order = Some(ByteOrder::Little);
    let base = server.clients[&client].base;
    let source = base | 0x11;
    let picture = base | 0x12;
    let first_pixels = vec![0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444];
    server
        .pixmaps
        .insert(source, pixmap(client, 1, first_pixels));
    server
        .pictures
        .insert(picture, argb_picture(client, source));
    let root = server.root;
    (server, client, source, picture, root)
}

#[test]
fn render_cursor_image__keeps_pixels_and_hotspot_across_source_release_repaint_and_id_reuse() {
    let (mut server, client, source, picture, root) = cursor_server();
    let cursor = server.clients[&client].base | 0x13;
    let second_source = server.clients[&client].base | 0x14;
    let second_picture = server.clients[&client].base | 0x15;
    let first_pixels = vec![0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444];

    server.render_create_cursor(
        client,
        ByteOrder::Little,
        1,
        0x80,
        &create_cursor_request(cursor, picture, 1, 1),
    );
    {
        let image = server.cursors[&cursor].image.as_ref();
        assert_eq!(image.argb.as_deref(), Some(first_pixels.as_slice()));
        assert_eq!((image.x_hot, image.y_hot), (1, 1));
        // Bind through the CWCursor lifecycle; the expression owns no
        // extra strong reference afterwards.
        let bound = Rc::clone(&server.cursors[&cursor].image);
        server.bind_window_cursor(root, Some(bound));
    }

    // Repainting the source pixmap after CreateCursor leaves the snapshot alone.
    server
        .pixmaps
        .get_mut(&source)
        .expect("source")
        .pixels
        .borrow_mut()[0] = 0xDEAD_BEEF;
    assert_eq!(
        server.windows[&root]
            .cursor
            .as_ref()
            .expect("bound cursor")
            .argb
            .as_deref(),
        Some(first_pixels.as_slice())
    );

    // Freeing the source Picture and pixmap still leaves the cursor image live.
    server.render_free_picture(
        client,
        ByteOrder::Little,
        2,
        0x80,
        &free_picture_request(picture),
    );
    server.pixmaps.remove(&source);
    assert_eq!(
        server.windows[&root]
            .cursor
            .as_ref()
            .expect("bound cursor")
            .argb
            .as_deref(),
        Some(first_pixels.as_slice())
    );

    // FreeCursor retires the ID but a bound window keeps the same image.
    server.free_cursor(client, ByteOrder::Little, 3, &free_cursor_request(cursor));
    assert!(server.cursors.get(&cursor).is_none());
    assert_eq!(
        server.windows[&root]
            .cursor
            .as_ref()
            .expect("bound cursor")
            .argb
            .as_deref(),
        Some(first_pixels.as_slice())
    );
    assert_eq!(
        (
            server.windows[&root].cursor.as_ref().unwrap().x_hot,
            server.windows[&root].cursor.as_ref().unwrap().y_hot
        ),
        (1, 1)
    );

    // Reusing the ID installs a distinct image without retargeting the binding.
    let second_pixels = vec![0xAAAA_AAAA, 0xBBBB_BBBB, 0xCCCC_CCCC, 0xDDDD_DDDD];
    server
        .pixmaps
        .insert(second_source, pixmap(client, 2, second_pixels.clone()));
    server
        .pictures
        .insert(second_picture, argb_picture(client, second_source));
    server.render_create_cursor(
        client,
        ByteOrder::Little,
        4,
        0x80,
        &create_cursor_request(cursor, second_picture, 0, 1),
    );
    assert!(!Rc::ptr_eq(
        server.windows[&root].cursor.as_ref().expect("bound cursor"),
        &server.cursors[&cursor].image
    ));
    assert_eq!(
        server.windows[&root]
            .cursor
            .as_ref()
            .expect("bound cursor")
            .argb
            .as_deref(),
        Some(first_pixels.as_slice())
    );
    assert_eq!(
        (
            server.cursors[&cursor].image.x_hot,
            server.cursors[&cursor].image.y_hot
        ),
        (0, 1)
    );
}

#[test]
fn cursor_image__releases_the_last_binding_and_reclaims_its_pixels() {
    let (mut server, client, _source, picture, root) = cursor_server();
    let base = server.clients[&client].base;
    let first = base | 0x13;
    let second = base | 0x14;
    let before = server.retained_bytes_used;
    let pixels = vec![0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444];

    server.render_create_cursor(
        client,
        ByteOrder::Little,
        1,
        0x80,
        &create_cursor_request(first, picture, 1, 1),
    );
    assert_eq!(server.retained_bytes_used, before + 16);
    server.render_create_cursor(
        client,
        ByteOrder::Little,
        2,
        0x80,
        &create_cursor_request(second, picture, 0, 0),
    );
    assert_eq!(server.retained_bytes_used, before + 32);
    let image = Rc::clone(&server.cursors[&first].image);
    server.bind_window_cursor(root, Some(image));

    // Retiring the ID leaves the image charged through its binding (C-206).
    server.free_cursor(client, ByteOrder::Little, 3, &free_cursor_request(first));
    assert_eq!(server.retained_bytes_used, before + 32);
    assert_eq!(
        server.windows[&root]
            .cursor
            .as_ref()
            .expect("bound cursor")
            .argb
            .as_deref(),
        Some(pixels.as_slice())
    );

    // The last binding releases the image and its pixel charge.
    server.bind_window_cursor(root, None);
    assert!(server.windows[&root].cursor.is_none());
    assert_eq!(server.retained_bytes_used, before + 16);
    server.free_cursor(client, ByteOrder::Little, 4, &free_cursor_request(second));
    assert_eq!(server.retained_bytes_used, before);
}

#[test]
fn cursor_creation__rejects_beyond_retained_budget_and_reuses_the_xid() {
    let (mut server, client, _source, picture, _root) = cursor_server();
    let base = server.clients[&client].base;
    let first = base | 0x13;
    let second = base | 0x14;
    let before = server.retained_bytes_used;

    server.render_create_cursor(
        client,
        ByteOrder::Little,
        1,
        0x80,
        &create_cursor_request(first, picture, 1, 1),
    );
    assert_eq!(server.retained_bytes_used, before + 16);
    server.host.limits.max_pixmap_bytes = server.retained_bytes_used;
    server.render_create_cursor(
        client,
        ByteOrder::Little,
        2,
        0x80,
        &create_cursor_request(second, picture, 0, 0),
    );
    assert_eq!(
        server.clients[&client].output.get(1).copied(),
        Some(ERROR_ALLOC),
        "a full retained budget must answer BadAlloc"
    );
    assert!(server.cursors.get(&second).is_none());
    assert!(!server.resource_used(second));
    assert_eq!(server.retained_bytes_used, before + 16);
    server.clients.get_mut(&client).unwrap().output.clear();

    // Releasing the first image restores capacity and the rejected XID.
    server.free_cursor(client, ByteOrder::Little, 3, &free_cursor_request(first));
    assert_eq!(server.retained_bytes_used, before);
    server.host.limits.max_pixmap_bytes = before + 16;
    server.render_create_cursor(
        client,
        ByteOrder::Little,
        4,
        0x80,
        &create_cursor_request(second, picture, 0, 0),
    );
    assert!(server.cursors.contains_key(&second));
    assert_eq!(server.retained_bytes_used, before + 16);
}
fn set_cursor_name_request(cursor: u32, name: &[u8]) -> Vec<u8> {
    let pad = (4 - name.len() % 4) % 4;
    let units = 3 + (name.len() + pad) as u16 / 4;
    let mut frame = vec![0u8, 23];
    frame.extend_from_slice(&units.to_le_bytes());
    frame.extend_from_slice(&cursor.to_le_bytes());
    frame.extend_from_slice(&(name.len() as u16).to_le_bytes());
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(name);
    frame.resize(frame.len() + pad, 0);
    frame
}

#[test]
fn cursor_name__records_the_atom_without_changing_the_image() {
    let (mut server, client, _source, picture, root) = cursor_server();
    let cursor = server.clients[&client].base | 0x13;
    server.render_create_cursor(
        client,
        ByteOrder::Little,
        1,
        0x80,
        &create_cursor_request(cursor, picture, 1, 1),
    );
    let image = Rc::clone(&server.cursors[&cursor].image);
    server.bind_window_cursor(root, Some(image));
    let bound = server.windows[&root].cursor.as_ref().expect("bound cursor");
    let bound_ptr = Rc::as_ptr(bound);
    let pixels = bound.argb.clone().expect("cursor pixels");
    let hotspot = (bound.x_hot, bound.y_hot);
    let name = b"g13-core-name";
    assert!(server.atoms.id(name).is_none());
    let before = server.retained_bytes_used;
    server.xfixes_set_cursor_name(
        client,
        ByteOrder::Little,
        1,
        0x80,
        &set_cursor_name_request(cursor, name),
    );
    let atom = server.atoms.id(name).expect("naming interned the atom");
    assert_eq!(server.cursors[&cursor].name, Some(atom));
    let bound = server.windows[&root]
        .cursor
        .as_ref()
        .expect("naming kept the window binding");
    assert_eq!(Rc::as_ptr(bound), bound_ptr);
    assert_eq!(bound.argb.as_deref(), Some(pixels.as_slice()));
    assert_eq!((bound.x_hot, bound.y_hot), hotspot);
    assert_eq!(server.retained_bytes_used, before + name.len());
}
fn client_window(owner: ClientId, id: u32, parent: u32) -> crate::server::Window {
    crate::server::Window {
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
        properties: std::collections::BTreeMap::new(),
        selections: std::collections::BTreeMap::new(),
        children: Vec::new(),
        pixels: crate::pixels::WindowPixels::dense(vec![0; 16]),
        surface: None,
        border_pixels: std::collections::BTreeMap::new(),
        shape: crate::shape::ShapeState::default(),
        colormap: 0,
        cursor: None,
    }
}

#[test]
fn cursor_binding__survives_image_owner_disconnect_until_unbound() {
    let mut server =
        Server::new(ServerConfig::new(b"cursor disconnect".to_vec())).expect("core profile");
    let (peer_a, stream_a) = UnixStream::pair().expect("local stream pair");
    let owner = server.adopt(stream_a).expect("adopt the owner");
    server.clients.get_mut(&owner).unwrap().order = Some(ByteOrder::Little);
    let (_peer_b, stream_b) = UnixStream::pair().expect("local stream pair");
    let binder = server.adopt(stream_b).expect("adopt the binder");
    server.clients.get_mut(&binder).unwrap().order = Some(ByteOrder::Little);
    let root = server.root;
    let window = server.clients[&binder].base | 0x31;
    server
        .windows
        .insert(window, client_window(binder, window, root));
    server
        .windows
        .get_mut(&root)
        .expect("root")
        .children
        .push(window);

    let source = server.clients[&owner].base | 0x11;
    let picture = server.clients[&owner].base | 0x12;
    let cursor = server.clients[&owner].base | 0x13;
    let pixels = vec![0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444];
    server
        .pixmaps
        .insert(source, pixmap(binder, 1, pixels.clone()));
    server.pictures.insert(picture, argb_picture(owner, source));
    server.retained_bytes_used += 16; // source pixmap retained by the binder
    let base = server.retained_bytes_used;
    server.render_create_cursor(
        owner,
        ByteOrder::Little,
        1,
        0x80,
        &create_cursor_request(cursor, picture, 1, 1),
    );
    let image = Rc::clone(&server.cursors[&cursor].image);
    let image_ptr = Rc::as_ptr(&image);
    server.bind_window_cursor(window, Some(image));
    assert_eq!(server.retained_bytes_used, base + 16);
    // The creator retires the ID; the binder's window keeps the image.
    server.free_cursor(owner, ByteOrder::Little, 2, &free_cursor_request(cursor));
    drop(peer_a);
    server.run_until_idle();
    assert!(
        !server.clients.contains_key(&owner),
        "owner stayed connected"
    );
    assert!(server.clients.contains_key(&binder), "binder disconnected");
    let bound = server.windows[&window]
        .cursor
        .as_ref()
        .expect("binder kept the cursor after the owner left");
    assert_eq!(Rc::as_ptr(bound), image_ptr);
    assert_eq!(bound.argb.as_deref(), Some(pixels.as_slice()));
    assert_eq!((bound.x_hot, bound.y_hot), (1, 1));
    assert_eq!(server.retained_bytes_used, base + 16);

    // The binder's own unbind releases the image and its charge.
    server.bind_window_cursor(window, None);
    assert_eq!(server.retained_bytes_used, base);
}

/// Damage rows keep the exact 32-bit bounds of the changed pixels, including
/// coordinates past `i16::MAX`.  No server, connection or frame queue is
/// involved: the row bounds are the whole input.
#[test]
fn damage_rows__keep_bounds_beyond_i16() {
    use crate::host::Damage;

    let mut damage: Vec<Damage> = Vec::new();
    push_row_damage(&mut damage, &[(32_800, 0), (34_999, 3)]);
    assert_eq!(
        damage,
        vec![Damage {
            x: 32_800,
            y: 0,
            width: 2_200,
            height: 4,
        }],
        "changed rows past i16::MAX lost their x bounds"
    );

    damage.clear();
    push_row_damage(&mut damage, &[(5, 40_000), (7, 40_002)]);
    assert_eq!(
        damage,
        vec![Damage {
            x: 5,
            y: 40_000,
            width: 3,
            height: 3,
        }],
        "changed rows past i16::MAX lost their y bounds"
    );

    damage.clear();
    push_row_damage(&mut damage, &[(0, 0), (0, 0)]);
    assert_eq!(
        damage,
        vec![Damage {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }],
        "a single changed pixel is not a 1x1 rectangle"
    );

    damage.clear();
    push_row_damage(&mut damage, &[]);
    assert!(damage.is_empty(), "no changed rows produced damage");
}

/// An opaque red gradient plane: every sample yields the same premultiplied
/// value, so this test asserts which pixels get sampled, not what they contain.
fn red_gradient_picture(owner: ClientId) -> Picture {
    Picture {
        owner,
        format: RenderFormat::Argb32,
        source: PictureSource::Gradient,
        repeat_normal: false,
        clip: None,
        poly_smooth: false,
        transform: PictureTransform::identity(),
        gradient: Some(Rc::new(Gradient {
            // Wide enough that every sample of the test rectangles stays
            // inside the stop interval under `Repeat=None`.
            p1: (0, 0),
            p2: (16 * FIXED_ONE as i32, 0),
            stops: [
                GradientStop {
                    position: 0,
                    red: 0xFFFF,
                    green: 0,
                    blue: 0,
                    alpha: 0xFFFF,
                },
                GradientStop {
                    position: FIXED_ONE as i32,
                    red: 0xFFFF,
                    green: 0,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ],
        })),
        bilinear: false,
        repeat_pad: false,
    }
}

#[test]
fn gradient_composite_samples__skip_pixels_the_destination_drops() {
    let (mut server, client, _source, destination, _root) = cursor_server();
    // `cursor_server` installs a 2x2 ARGB32 pixmap Picture; clip it to (1,1).
    server
        .pictures
        .get_mut(&destination)
        .expect("destination picture")
        .clip = Some(PictureClip {
        rects: vec![RegionRect::new(1, 1, 1, 1)],
        origin_x: 0,
        origin_y: 0,
    });
    let destination = server.pictures[&destination].clone();
    let gradient = red_gradient_picture(client);
    let request = CompositeRequest {
        op: OP_SRC,
        src: 0,
        mask: 0,
        dst: 0,
        src_x: 2,
        src_y: 1,
        mask_x: 0,
        mask_y: 0,
        dst_x: 0,
        dst_y: 0,
        width: 2,
        height: 2,
    };
    let clip = server.destination_clip(&destination);
    let samples = server.gradient_composite_samples(&gradient, &destination, &clip, &request);
    let retained: Vec<bool> = samples.iter().map(|sample| sample.is_some()).collect();
    assert_eq!(
        retained,
        [false, false, false, true],
        "only the clipped-in pixel may be sampled"
    );
    assert_eq!(
        samples[3],
        Some(Sample {
            red: 0xFFFF,
            green: 0,
            blue: 0,
            alpha: 0xFFFF,
        }),
        "the retained pixel keeps its registered sample"
    );

    // A rectangle wider than the drawable drops the pixels beyond its bounds,
    // whatever the clip admits.
    let request = CompositeRequest {
        width: 3,
        height: 3,
        ..request
    };
    let samples = server.gradient_composite_samples(&gradient, &destination, &clip, &request);
    let retained: Vec<bool> = samples.iter().map(|sample| sample.is_some()).collect();
    assert_eq!(
        retained,
        [false, false, false, false, true, false, false, false, false],
        "pixels outside the drawable are never sampled"
    );
}
