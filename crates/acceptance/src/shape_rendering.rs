//! SHAPE effects on host frames and pointer routing (AC-39, AC-40, AC-41).
//!
//! Frames carry B, G, R, X bytes per pixel; expected colors are set through
//! independent `PolyFillRectangle` requests and read back bit-for-bit.

use xserver_core::{Damage, HostEvent, Server};

use crate::core_wire::{self, WindowAttributes, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{server_with_extensions_embedded, Client};
use crate::shape_wire::{self as shape};
use crate::wirebytes::Order;

const ENABLED_SHAPE: u32 = xserver_core::ENABLED_SHAPE;
const INPUT_MOTION: u32 = 1;
const INPUT_ACTIVATE: u32 = 6;
const POINTER_MOTION_MASK: u32 = 1 << 6;

fn shape_major(server: &mut Server, client: &mut Client, order: Order) -> u8 {
    let (major, _, _) =
        crate::session::extension_identity(client, server, order, b"SHAPE").expect("SHAPE present");
    major
}

fn create_window(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    parent: u32,
    wid: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    border: u16,
    attributes: &WindowAttributes,
) {
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            wid,
            parent,
            x,
            y,
            width,
            height,
            border,
            INPUT_OUTPUT,
            attributes,
        ),
    );
}

fn fill(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    drawable: u32,
    gc: u32,
    color: u32,
) {
    client.send_and_pump(
        server,
        &core_wire::create_gc(order, gc, drawable, core_wire::GC_FOREGROUND, &[color]),
    );
    client.send_and_pump(
        server,
        &core_wire::poly_fill_rectangles(order, drawable, gc, &[(0, 0, 200, 200)]),
    );
}

fn pop_frame(server: &mut Server) -> Option<(xserver_core::SurfaceId, u64, u32, u32, Vec<Damage>)> {
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame {
            surface,
            token,
            width,
            height,
            damage,
            ..
        } = event
        {
            return Some((surface, token.0, width, height, damage));
        }
    }
    None
}

/// Pop the next frame of `surface`, refusing any UPSERT that would move it.
fn pop_frame_after_shape(
    server: &mut Server,
    surface: xserver_core::SurfaceId,
) -> Result<(u64, u32, u32, Vec<Damage>), String> {
    while let Some(event) = server.pop_host_event() {
        match event {
            HostEvent::Upsert {
                surface: changed, ..
            } if changed == surface => {
                return Err("a shape-only edit re-emitted UPSERT geometry".to_owned());
            }
            HostEvent::Frame {
                surface: framed,
                token,
                width,
                height,
                damage,
                ..
            } if framed == surface => {
                return Ok((token.0, width, height, damage));
            }
            _ => {}
        }
    }
    Err("no frame after the shape change".to_owned())
}

fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let offset = ((y * width + x) * 4) as usize;
    [pixels[offset + 2], pixels[offset + 1], pixels[offset]]
}

fn damage_covers(damage: &[Damage], x: u32, y: u32) -> bool {
    damage.iter().any(|rect| {
        x as i64 >= rect.x as i64
            && y as i64 >= rect.y as i64
            && (x as i64) < rect.x as i64 + rect.width as i64
            && (y as i64) < rect.y as i64 + rect.height as i64
    })
}

fn motion_event(event: &[u8], order: Order) -> (u8, u32) {
    assert_eq!(event[0], 6, "expected MotionNotify");
    (event[0], order.u32(&event[12..16]))
}

fn map(client: &mut Client, server: &mut Server, order: Order, window: u32) {
    client.send_and_pump(server, &core_wire::map_window(order, window));
}

/// TC-65: injected pointer hits follow effective input, and a clip-only shrink
/// does not change routing (AC-39).
pub fn pointer_routing_respects_effective_input() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions_embedded(ENABLED_SHAPE, true);
        let mut client = Client::connect(&mut server, order);
        let major = shape_major(&mut server, &mut client, order);
        let lower = client.xid(1);
        let upper = client.xid(2);
        let motion = WindowAttributes {
            event_mask: Some(POINTER_MOTION_MASK),
            ..WindowAttributes::default()
        };
        let root = client.root;
        create_window(
            &mut client,
            &mut server,
            order,
            root,
            lower,
            0,
            0,
            20,
            20,
            0,
            &motion,
        );
        create_window(
            &mut client,
            &mut server,
            order,
            root,
            upper,
            0,
            0,
            20,
            20,
            0,
            &motion,
        );
        map(&mut client, &mut server, order, lower);
        map(&mut client, &mut server, order, upper);

        client.send_and_pump(
            &mut server,
            &shape::rectangles(
                order,
                major,
                shape::OP_SET,
                shape::KIND_BOUNDING,
                shape::ORDERING_UNSORTED,
                upper,
                0,
                0,
                &[shape::rect(0, 0, 10, 20)],
            ),
        );
        client.send_and_pump(
            &mut server,
            &shape::rectangles(
                order,
                major,
                shape::OP_SET,
                shape::KIND_INPUT,
                shape::ORDERING_UNSORTED,
                upper,
                0,
                0,
                &[shape::rect(5, 0, 15, 20)],
            ),
        );

        let status = server.inject_input(INPUT_ACTIVATE, 0, 0, 0, 0, 1);
        ensure!(
            status == xserver_core::Status::Ok,
            "{order:?} seat activation returned {status:?}"
        );
        for _ in 0..8 {
            server.dispatch(4096);
        }

        for (x, expected) in [(7, upper), (2, lower), (12, lower)] {
            let status = server.inject_input(INPUT_MOTION, x, 10, 0, 0, 10);
            ensure!(
                status == xserver_core::Status::Ok,
                "{order:?} motion injection at {x} returned {status:?}"
            );
            for _ in 0..8 {
                server.dispatch(4096);
            }
            let event = client.wait_event(&mut server);
            let (kind, recipient) = motion_event(&event, order);
            ensure!(
                kind == 6 && recipient == expected,
                "{order:?} motion at x={x} went to {recipient:#x}, want {expected:#x}"
            );
            ensure!(
                !client.has_pending(),
                "{order:?} motion at x={x} produced extra deliveries"
            );
        }

        // Clip alone does not change pointer routing.
        client.send_and_pump(
            &mut server,
            &shape::rectangles(
                order,
                major,
                shape::OP_SET,
                shape::KIND_CLIP,
                shape::ORDERING_UNSORTED,
                upper,
                0,
                0,
                &[shape::rect(5, 0, 5, 20)],
            ),
        );
        let status = server.inject_input(INPUT_MOTION, 7, 10, 0, 0, 20);
        ensure!(
            status == xserver_core::Status::Ok,
            "motion after clip rejected"
        );
        for _ in 0..8 {
            server.dispatch(4096);
        }
        let event = client.wait_event(&mut server);
        let (_, recipient) = motion_event(&event, order);
        ensure!(
            recipient == upper,
            "{order:?} clip-only shrink rerouted the overlap to {recipient:#x}"
        );
    }
    Ok(())
}

/// TC-66: a frame after a bounding-shape change shows the cut-out outline,
/// damages the changed pixels, and leaves the older lease intact (AC-40).
pub fn frames_reflect_bounding_changes_and_damage() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server_with_extensions_embedded(ENABLED_SHAPE, true);
    let mut client = Client::connect(&mut server, order);
    let major = shape_major(&mut server, &mut client, order);
    let top = client.xid(1);
    let child = client.xid(2);
    let top_gc = client.xid(3);
    let child_gc = client.xid(4);
    let root = client.root;
    create_window(
        &mut client,
        &mut server,
        order,
        root,
        top,
        0,
        0,
        40,
        20,
        0,
        &WindowAttributes::default(),
    );
    create_window(
        &mut client,
        &mut server,
        order,
        top,
        child,
        5,
        5,
        10,
        10,
        0,
        &WindowAttributes::default(),
    );
    fill(&mut client, &mut server, order, top, top_gc, 0x00FF_0000);
    fill(
        &mut client,
        &mut server,
        order,
        child,
        child_gc,
        0x0000_00FF,
    );
    map(&mut client, &mut server, order, child);
    map(&mut client, &mut server, order, top);

    let (surface, token, width, height, _) = pop_frame(&mut server)
        .ok_or_else(|| "no initial frame for the shaped surface".to_owned())?;
    let first = server
        .frame_pixels(token)
        .ok_or_else(|| "no pixels for the initial lease".to_owned())?
        .to_vec();
    ensure!(
        (width, height) == (40, 20),
        "initial frame is {width}x{height}"
    );
    ensure!(
        pixel(&first, width, 25, 10) == [255, 0, 0],
        "initial hole point is not the top-level fill"
    );
    ensure!(
        pixel(&first, width, 7, 7) == [0, 0, 255],
        "initial child point is not the child fill"
    );

    // Cut a hole at x 20..30, y 5..15 out of the top-level bounding shape.
    client.send_and_pump(
        &mut server,
        &shape::rectangles(
            order,
            major,
            shape::OP_SET,
            shape::KIND_BOUNDING,
            shape::ORDERING_UNSORTED,
            top,
            0,
            0,
            &[
                shape::rect(0, 0, 40, 5),
                shape::rect(0, 15, 40, 5),
                shape::rect(0, 5, 20, 10),
                shape::rect(30, 5, 10, 10),
            ],
        ),
    );
    let (second_token, second_width, second_height, damage) =
        pop_frame_after_shape(&mut server, surface)?;
    ensure!(
        (second_width, second_height) == (width, height),
        "the shape edit changed frame geometry from {width}x{height} to {second_width}x{second_height}"
    );
    let second = server
        .frame_pixels(second_token)
        .ok_or_else(|| "no pixels for the post-change lease".to_owned())?
        .to_vec();
    ensure!(
        pixel(&second, second_width, 25, 10) == [0, 0, 0],
        "the cut-out hole is not zero RGB"
    );
    ensure!(
        pixel(&second, second_width, 2, 2) == [255, 0, 0],
        "retained top-level pixels lost their color"
    );
    ensure!(
        pixel(&second, second_width, 7, 7) == [0, 0, 255],
        "the child color changed with the top-level shape"
    );
    ensure!(
        damage_covers(&damage, 25, 10),
        "damage does not cover the changed hole pixels: {damage:?}"
    );
    ensure!(
        pixel(&first, width, 25, 10) == [255, 0, 0],
        "the older lease changed after the shape edit"
    );
    server.finish_frame(token);
    server.finish_frame(second_token);
    Ok(())
}

/// TC-67: shrinking a viewable parent's clip reveals its `BorderPixel` where
/// the child no longer covers the parent (AC-41).
pub fn clip_changes_reveal_border_pixels() -> Result<(), String> {
    let order = Order::Le;
    let mut server = server_with_extensions_embedded(ENABLED_SHAPE, true);
    let mut client = Client::connect(&mut server, order);
    let major = shape_major(&mut server, &mut client, order);
    let parent = client.xid(1);
    let child = client.xid(2);
    let parent_gc = client.xid(3);
    let child_gc = client.xid(4);
    let parent_attributes = WindowAttributes {
        border_pixel: Some(0x0000_FF00),
        ..WindowAttributes::default()
    };
    let root = client.root;
    create_window(
        &mut client,
        &mut server,
        order,
        root,
        parent,
        0,
        0,
        30,
        30,
        0,
        &parent_attributes,
    );
    create_window(
        &mut client,
        &mut server,
        order,
        parent,
        child,
        5,
        5,
        10,
        10,
        0,
        &WindowAttributes::default(),
    );
    fill(
        &mut client,
        &mut server,
        order,
        parent,
        parent_gc,
        0x0000_0000,
    );
    fill(
        &mut client,
        &mut server,
        order,
        child,
        child_gc,
        0x0000_00FF,
    );
    map(&mut client, &mut server, order, child);
    map(&mut client, &mut server, order, parent);
    pop_frame(&mut server).ok_or_else(|| "no initial parent frame".to_owned())?;

    client.send_and_pump(
        &mut server,
        &shape::rectangles(
            order,
            major,
            shape::OP_SET,
            shape::KIND_CLIP,
            shape::ORDERING_UNSORTED,
            parent,
            0,
            0,
            &[shape::rect(0, 0, 30, 10), shape::rect(0, 10, 10, 20)],
        ),
    );
    let (_, token, width, _, _) =
        pop_frame(&mut server).ok_or_else(|| "no frame after the clip change".to_owned())?;
    let pixels = server
        .frame_pixels(token)
        .ok_or_else(|| "no pixels for the clip-change lease".to_owned())?
        .to_vec();
    ensure!(
        pixel(&pixels, width, 7, 7) == [0, 0, 255],
        "point still inside the clip lost the child color"
    );
    ensure!(
        pixel(&pixels, width, 12, 12) == [0, 255, 0],
        "point left only in bounding is not the parent BorderPixel"
    );
    Ok(())
}
