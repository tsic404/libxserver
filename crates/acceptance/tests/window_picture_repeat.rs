//! Window picture `Repeat` behavior (C-65, C-67, TC-258).

use acceptance::core_wire::{self, WindowAttributes, GC_FOREGROUND, INPUT_OUTPUT};
use acceptance::render_wire as render;
use acceptance::session::{self, Client};
use acceptance::wirebytes::Order;
use xserver_core::{Server, ENABLED_RENDER};

const GREEN: u32 = 0x00FF_00;

fn commit(client: &mut Client, server: &mut Server, request: &[u8]) {
    client.send_and_pump(server, request);
    assert!(!client.has_pending(), "void request produced a packet");
}

fn fill(client: &mut Client, server: &mut Server, order: Order, drawable: u32, pixel: u32) {
    let gc = client.xid(0x7A00 + drawable);
    commit(
        client,
        server,
        &core_wire::create_gc(order, gc, drawable, GC_FOREGROUND, &[pixel]),
    );
    commit(
        client,
        server,
        &core_wire::poly_fill_rectangles(order, drawable, gc, &[(0, 0, 4, 4)]),
    );
}

fn read_pixels(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    drawable: u32,
    width: u16,
    height: u16,
) -> Vec<u32> {
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, drawable, 0, 0, width, height, !0),
    );
    assert_eq!(reply[0], 1, "GetImage reply type");
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for index in 0..width as usize * height as usize {
        let start = 32 + index * 4;
        // The setup image byte order is fixed LSBFirst, independent of the
        // connection order.
        pixels.push(u32::from_le_bytes([
            reply[start],
            reply[start + 1],
            reply[start + 2],
            reply[start + 3],
        ]));
    }
    pixels
}

fn picture(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    id: u32,
    drawable: u32,
    repeat: u32,
) {
    commit(
        client,
        server,
        &render::create_picture(
            order,
            major,
            id,
            drawable,
            render::FORMAT_XRGB24,
            render::CP_REPEAT,
            &[render::Attribute {
                bit: render::CP_REPEAT,
                value: repeat,
            }],
        ),
    );
}

#[allow(clippy::too_many_arguments)]
fn composite_sample(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    source: u32,
    destination: u32,
) {
    commit(
        client,
        server,
        &render::composite(
            order,
            major,
            render::OP_SRC,
            source,
            0,
            destination,
            3,
            0,
            0,
            0,
            0,
            0,
            2,
            1,
        ),
    );
}

#[test]
fn window_picture_repeat__normal_samples_like_none() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::server_with_extensions(ENABLED_RENDER);
        let mut client = Client::connect(&mut server, order);
        let render_major = server.registry().find_name(b"RENDER").unwrap().major_opcode;
        client.roundtrip(
            &mut server,
            &render::query_version(order, render_major, 0, 11),
        );

        let root = client.root;
        let window = client.xid(0x7000);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                4,
                4,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::map_window(order, window),
        );
        fill(&mut client, &mut server, order, window, GREEN);

        // Pixel 0 is the window's rightmost column; pixel 1 is one column
        // past it. `Normal` on a window picture must sample it as `None`, so
        // it writes transparent black rather than tiling the window.
        for repeat in [render::REPEAT_NONE, render::REPEAT_NORMAL] {
            let destination = client.xid(0x7010 + repeat);
            commit(
                &mut client,
                &mut server,
                &core_wire::create_pixmap(order, 24, destination, root, 2, 1),
            );
            fill(&mut client, &mut server, order, destination, 0x0000_00FF);
            let destination_picture = client.xid(0x7020 + repeat);
            commit(
                &mut client,
                &mut server,
                &render::create_picture(
                    order,
                    render_major,
                    destination_picture,
                    destination,
                    render::FORMAT_XRGB24,
                    0,
                    &[],
                ),
            );
            let source_picture = client.xid(0x7030 + repeat);
            picture(
                &mut client,
                &mut server,
                order,
                render_major,
                source_picture,
                window,
                repeat,
            );
            composite_sample(
                &mut client,
                &mut server,
                order,
                render_major,
                source_picture,
                destination_picture,
            );
            assert_eq!(
                read_pixels(&mut client, &mut server, order, destination, 2, 1),
                vec![GREEN, 0],
                "{order:?} repeat {repeat} window picture"
            );
        }

        // `ChangePicture` from None to Normal keeps the same rule.
        let destination = client.xid(0x7040);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_pixmap(order, 24, destination, root, 2, 1),
        );
        fill(&mut client, &mut server, order, destination, 0x0000_00FF);
        let destination_picture = client.xid(0x7041);
        commit(
            &mut client,
            &mut server,
            &render::create_picture(
                order,
                render_major,
                destination_picture,
                destination,
                render::FORMAT_XRGB24,
                0,
                &[],
            ),
        );
        let source_picture = client.xid(0x7042);
        picture(
            &mut client,
            &mut server,
            order,
            render_major,
            source_picture,
            window,
            render::REPEAT_NONE,
        );
        commit(
            &mut client,
            &mut server,
            &render::change_picture(
                order,
                render_major,
                source_picture,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_NORMAL,
                }],
            ),
        );
        composite_sample(
            &mut client,
            &mut server,
            order,
            render_major,
            source_picture,
            destination_picture,
        );
        assert_eq!(
            read_pixels(&mut client, &mut server, order, destination, 2, 1),
            vec![GREEN, 0],
            "{order:?} ChangePicture to Normal on a window picture"
        );
        let _ = root;
    }
}

#[test]
fn pixmap_picture_repeat__normal_still_tiles() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::server_with_extensions(ENABLED_RENDER);
        let mut client = Client::connect(&mut server, order);
        let render_major = server.registry().find_name(b"RENDER").unwrap().major_opcode;
        client.roundtrip(
            &mut server,
            &render::query_version(order, render_major, 0, 11),
        );
        let root = client.root;

        let source = client.xid(0x7100);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_pixmap(order, 24, source, root, 1, 1),
        );
        let source_gc = client.xid(0x7101);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(order, source_gc, source, GC_FOREGROUND, &[GREEN]),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::poly_fill_rectangles(order, source, source_gc, &[(0, 0, 1, 1)]),
        );
        let source_picture = client.xid(0x7102);
        picture(
            &mut client,
            &mut server,
            order,
            render_major,
            source_picture,
            source,
            render::REPEAT_NORMAL,
        );

        let destination = client.xid(0x7103);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_pixmap(order, 24, destination, root, 2, 1),
        );
        let destination_gc = client.xid(0x7104);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                destination_gc,
                destination,
                GC_FOREGROUND,
                &[0x0000_00FF],
            ),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::poly_fill_rectangles(order, destination, destination_gc, &[(0, 0, 2, 1)]),
        );
        let destination_picture = client.xid(0x7105);
        commit(
            &mut client,
            &mut server,
            &render::create_picture(
                order,
                render_major,
                destination_picture,
                destination,
                render::FORMAT_XRGB24,
                0,
                &[],
            ),
        );
        commit(
            &mut client,
            &mut server,
            &render::composite(
                order,
                render_major,
                render::OP_SRC,
                source_picture,
                0,
                destination_picture,
                0,
                0,
                0,
                0,
                0,
                0,
                2,
                1,
            ),
        );
        assert_eq!(
            read_pixels(&mut client, &mut server, order, destination, 2, 1),
            vec![GREEN, GREEN],
            "{order:?} Normal tiles a pixmap source"
        );
    }
}

#[test]
fn window_picture_repeat__pad_and_reflect_remain_rejected() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::server_with_extensions(ENABLED_RENDER);
        let mut client = Client::connect(&mut server, order);
        let render_major = server.registry().find_name(b"RENDER").unwrap().major_opcode;
        client.roundtrip(
            &mut server,
            &render::query_version(order, render_major, 0, 11),
        );
        let root = client.root;
        let window = client.xid(0x7200);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                0,
                0,
                2,
                2,
                0,
                INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        for (index, repeat) in [render::REPEAT_PAD, render::REPEAT_REFLECT]
            .into_iter()
            .enumerate()
        {
            let picture = client.xid(0x7210 + index as u32);
            let error = session::expect_error(
                &mut client,
                &mut server,
                &render::create_picture(
                    order,
                    render_major,
                    picture,
                    window,
                    render::FORMAT_XRGB24,
                    render::CP_REPEAT,
                    &[render::Attribute {
                        bit: render::CP_REPEAT,
                        value: repeat,
                    }],
                ),
            );
            assert_eq!(
                error.code, 17,
                "{order:?} window picture repeat {repeat} must stay BadImplementation"
            );
        }
    }
}
