//! Window picture polygon mode coverage (C-65, C-69, TC-259).

use acceptance::core_wire::{self, WindowAttributes, GC_FOREGROUND, INPUT_OUTPUT};
use acceptance::render_wire as render;
use acceptance::session::{self, Client};
use acceptance::wirebytes::Order;
use xserver_core::{Server, ENABLED_RENDER};

const BLUE: u32 = 0x0000_FF;
const GREEN_RGB: (u8, u8, u8) = (0, 255, 0);
const RED_RGB: (u8, u8, u8) = (255, 0, 0);
const EDGE_RGB: (u8, u8, u8) = (120, 0, 135);
const BLUE_RGB: (u8, u8, u8) = (0, 0, 255);

fn commit(client: &mut Client, server: &mut Server, request: &[u8]) {
    client.send_and_pump(server, request);
    assert!(!client.has_pending(), "RENDER request produced a packet");
}

fn blue_window(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    window: u32,
    gc: u32,
    x: i16,
    y: i16,
) {
    let root = client.root;
    commit(
        client,
        server,
        &core_wire::create_window(
            order,
            window,
            root,
            x,
            y,
            4,
            1,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
    commit(client, server, &core_wire::map_window(order, window));
    commit(
        client,
        server,
        &core_wire::create_gc(order, gc, window, GC_FOREGROUND, &[BLUE]),
    );
    commit(
        client,
        server,
        &core_wire::poly_fill_rectangles(order, window, gc, &[(0, 0, 4, 1)]),
    );
}

fn picture(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    id: u32,
    drawable: u32,
    poly_mode: u32,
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
            render::CP_POLY_MODE,
            &[render::Attribute {
                bit: render::CP_POLY_MODE,
                value: poly_mode,
            }],
        ),
    );
}

fn read_window(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    window: u32,
) -> Vec<(u8, u8, u8)> {
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, window, 0, 0, 4, 1, !0),
    );
    assert_eq!(reply[0], 1, "GetImage reply type");
    let mut pixels = Vec::new();
    for index in 0..4 {
        let start = 32 + index * 4;
        // The setup image byte order is fixed LSBFirst.
        let pixel = u32::from_le_bytes([
            reply[start],
            reply[start + 1],
            reply[start + 2],
            reply[start + 3],
        ]);
        pixels.push((
            ((pixel >> 16) & 0xFF) as u8,
            ((pixel >> 8) & 0xFF) as u8,
            (pixel & 0xFF) as u8,
        ));
    }
    pixels
}

fn exercise(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    window: u32,
    picture: u32,
    solid: u32,
    reset_gc: u32,
) {
    commit(
        client,
        server,
        &render::fill_rectangles(
            order,
            major,
            render::OP_SRC,
            picture,
            render::Color {
                red: 0,
                green: 0xFFFF,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(0, 0, 1, 1)],
        ),
    );
    assert_eq!(
        read_window(client, server, order, window),
        vec![GREEN_RGB, BLUE_RGB, BLUE_RGB, BLUE_RGB],
        "{order:?} fill before the trapezoid"
    );

    // Red over blue with A8 coverage of x=[1, 2.5), y=[0, 1).
    let fixed = |value: f64| (value * 65536.0) as i32;
    let trap = render::Trap {
        top: fixed(0.0),
        bottom: fixed(1.0),
        left: (fixed(1.0), fixed(0.0), fixed(1.0), fixed(1.0)),
        right: (fixed(2.5), fixed(0.0), fixed(2.5), fixed(1.0)),
    };
    commit(
        client,
        server,
        &render::trapezoids(
            order,
            major,
            render::OP_OVER,
            solid,
            picture,
            render::FORMAT_A8,
            0,
            0,
            &[trap],
        ),
    );
    assert_eq!(
        read_window(client, server, order, window),
        vec![GREEN_RGB, RED_RGB, EDGE_RGB, BLUE_RGB],
        "{order:?} trapezoid coverage"
    );

    // Reset to blue for the next trial.
    commit(
        client,
        server,
        &core_wire::poly_fill_rectangles(order, window, reset_gc, &[(0, 0, 4, 1)]),
    );
}

#[test]
fn window_picture_poly_mode__imprecise_matches_precise() {
    for order in [Order::Le, Order::Be] {
        let mut server = session::server_with_extensions(ENABLED_RENDER);
        let mut client = Client::connect(&mut server, order);
        let render_major = server.registry().find_name(b"RENDER").unwrap().major_opcode;
        client.roundtrip(
            &mut server,
            &render::query_version(order, render_major, 0, 11),
        );

        let precise_window = client.xid(0x7300);
        let imprecise_window = client.xid(0x7301);
        let precise_gc = client.xid(0x7302);
        let imprecise_gc = client.xid(0x7303);
        blue_window(
            &mut client,
            &mut server,
            order,
            precise_window,
            precise_gc,
            0,
            0,
        );
        blue_window(
            &mut client,
            &mut server,
            order,
            imprecise_window,
            imprecise_gc,
            0,
            2,
        );

        let solid = client.xid(0x7304);
        commit(
            &mut client,
            &mut server,
            &render::create_solid_fill(
                order,
                render_major,
                solid,
                render::Color {
                    red: 0xFFFF,
                    green: 0,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ),
        );

        let precise_picture = client.xid(0x7305);
        let imprecise_picture = client.xid(0x7306);
        picture(
            &mut client,
            &mut server,
            order,
            render_major,
            precise_picture,
            precise_window,
            0,
        );
        picture(
            &mut client,
            &mut server,
            order,
            render_major,
            imprecise_picture,
            imprecise_window,
            1,
        );

        exercise(
            &mut client,
            &mut server,
            order,
            render_major,
            precise_window,
            precise_picture,
            solid,
            precise_gc,
        );
        exercise(
            &mut client,
            &mut server,
            order,
            render_major,
            imprecise_window,
            imprecise_picture,
            solid,
            imprecise_gc,
        );

        // Change the precise picture to Imprecise and repeat the same pixels.
        commit(
            &mut client,
            &mut server,
            &render::change_picture(
                order,
                render_major,
                precise_picture,
                render::CP_POLY_MODE,
                &[render::Attribute {
                    bit: render::CP_POLY_MODE,
                    value: 1,
                }],
            ),
        );
        exercise(
            &mut client,
            &mut server,
            order,
            render_major,
            precise_window,
            precise_picture,
            solid,
            precise_gc,
        );
    }
}
