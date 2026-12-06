//! RENDER `PictOp` Clear writes zeroed destination channels (C-67, C-70, TC-260).

use acceptance::core_wire::{self, WindowAttributes, GC_FOREGROUND, INPUT_OUTPUT};
use acceptance::render_wire as render;
use acceptance::session::{self, Client};
use acceptance::wirebytes::Order;
use xserver_core::{Server, ENABLED_RENDER};

const BLUE: u32 = 0x0000_FF;
const BLUE_RGB: (u8, u8, u8) = (0, 0, 255);
const BLUE_ARGB: (u8, u8, u8, u8) = (0, 0, 255, 255);
const BLACK_ARGB: (u8, u8, u8, u8) = (0, 0, 0, 0);
const GREEN_ARGB: (u8, u8, u8, u8) = (0, 255, 0, 255);
const BLACK_RGB: (u8, u8, u8) = (0, 0, 0);
const GREEN_RGB: (u8, u8, u8) = (0, 255, 0);

fn connect(order: Order) -> (Server, Client, u8) {
    let mut server = session::server_with_extensions(ENABLED_RENDER);
    let mut client = Client::connect(&mut server, order);
    let major = server.registry().find_name(b"RENDER").unwrap().major_opcode;
    client.roundtrip(&mut server, &render::query_version(order, major, 0, 11));
    (server, client, major)
}

fn commit(client: &mut Client, server: &mut Server, request: &[u8]) {
    client.send_and_pump(server, request);
    assert!(!client.has_pending(), "request produced a packet");
}

fn red() -> render::Color {
    render::Color {
        red: 0xFFFF,
        green: 0,
        blue: 0,
        alpha: 0xFFFF,
    }
}

fn green() -> render::Color {
    render::Color {
        red: 0,
        green: 0xFFFF,
        blue: 0,
        alpha: 0xFFFF,
    }
}

fn blue() -> render::Color {
    render::Color {
        red: 0,
        green: 0,
        blue: 0xFFFF,
        alpha: 0xFFFF,
    }
}

fn window_pixels(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    window: u32,
) -> Vec<(u8, u8, u8)> {
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, window, 0, 0, 4, 1, u32::MAX),
    );
    let image = core_wire::parse_image(order, &reply);
    (0..4)
        .map(|x| render::rgb(render::zpixmap_pixel(&image, 4, x, 0)))
        .collect()
}

fn pixmap_pixels(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    pixmap: u32,
) -> Vec<(u8, u8, u8, u8)> {
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, pixmap, 0, 0, 4, 1, u32::MAX),
    );
    let image = core_wire::parse_image(order, &reply);
    (0..4)
        .map(|x| render::argb(render::zpixmap_pixel(&image, 4, x, 0)))
        .collect()
}

/// TC-260: Clear zeroes RGB and alpha regardless of the fill color, then
/// `Src` can repaint one pixel.
#[test]
fn fill_rectangles_clear__zeroes_rgb_and_alpha() {
    for order in [Order::Le, Order::Be] {
        let (mut server, mut client, major) = connect(order);
        let root = client.root;

        let window = client.xid(0x7400);
        let gc = client.xid(0x7401);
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
                1,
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
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(order, gc, window, GC_FOREGROUND, &[BLUE]),
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::poly_fill_rectangles(order, window, gc, &[(0, 0, 4, 1)]),
        );
        let window_picture = client.xid(0x7402);
        commit(
            &mut client,
            &mut server,
            &render::create_picture(
                order,
                major,
                window_picture,
                window,
                render::FORMAT_XRGB24,
                0,
                &[],
            ),
        );

        let pixmap = client.xid(0x7403);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_pixmap(order, 32, pixmap, root, 4, 1),
        );
        let pixmap_picture = client.xid(0x7404);
        commit(
            &mut client,
            &mut server,
            &render::create_picture(
                order,
                major,
                pixmap_picture,
                pixmap,
                render::FORMAT_ARGB32,
                0,
                &[],
            ),
        );
        commit(
            &mut client,
            &mut server,
            &render::fill_rectangles(
                order,
                major,
                render::OP_SRC,
                pixmap_picture,
                blue(),
                &[(0, 0, 4, 1)],
            ),
        );

        assert_eq!(
            window_pixels(&mut client, &mut server, order, window),
            vec![BLUE_RGB; 4],
            "{order:?} window before Clear"
        );
        assert_eq!(
            pixmap_pixels(&mut client, &mut server, order, pixmap),
            vec![BLUE_ARGB; 4],
            "{order:?} pixmap before Clear"
        );

        // Clear ignores the opaque red fill color.
        for (picture, drawable) in [(window_picture, window), (pixmap_picture, pixmap)] {
            commit(
                &mut client,
                &mut server,
                &render::fill_rectangles(
                    order,
                    major,
                    render::OP_CLEAR,
                    picture,
                    red(),
                    &[(1, 0, 2, 1)],
                ),
            );
            if drawable == window {
                assert_eq!(
                    window_pixels(&mut client, &mut server, order, window),
                    vec![BLUE_RGB, BLACK_RGB, BLACK_RGB, BLUE_RGB],
                    "{order:?} window after Clear"
                );
            } else {
                assert_eq!(
                    pixmap_pixels(&mut client, &mut server, order, pixmap),
                    vec![BLUE_ARGB, BLACK_ARGB, BLACK_ARGB, BLUE_ARGB],
                    "{order:?} pixmap after Clear keeps alpha zero"
                );
            }
        }

        // Src repaints pixel 2 opaque green.
        for (picture, drawable) in [(window_picture, window), (pixmap_picture, pixmap)] {
            commit(
                &mut client,
                &mut server,
                &render::fill_rectangles(
                    order,
                    major,
                    render::OP_SRC,
                    picture,
                    green(),
                    &[(2, 0, 1, 1)],
                ),
            );
            if drawable == window {
                assert_eq!(
                    window_pixels(&mut client, &mut server, order, window),
                    vec![BLUE_RGB, BLACK_RGB, GREEN_RGB, BLUE_RGB],
                    "{order:?} window after Src repaint"
                );
            } else {
                assert_eq!(
                    pixmap_pixels(&mut client, &mut server, order, pixmap),
                    vec![BLUE_ARGB, BLACK_ARGB, GREEN_ARGB, BLUE_ARGB],
                    "{order:?} pixmap after Src repaint"
                );
            }
        }
    }
}

/// C-70: Composite and Trapezoids also accept Clear and zero their
/// destination region.
#[test]
fn composite_and_trapezoids_clear__zero_destination_region() {
    for order in [Order::Le, Order::Be] {
        let (mut server, mut client, major) = connect(order);
        let root = client.root;
        let pixmap = client.xid(0x7410);
        commit(
            &mut client,
            &mut server,
            &core_wire::create_pixmap(order, 32, pixmap, root, 4, 1),
        );
        let picture = client.xid(0x7411);
        commit(
            &mut client,
            &mut server,
            &render::create_picture(order, major, picture, pixmap, render::FORMAT_ARGB32, 0, &[]),
        );
        commit(
            &mut client,
            &mut server,
            &render::fill_rectangles(
                order,
                major,
                render::OP_SRC,
                picture,
                blue(),
                &[(0, 0, 4, 1)],
            ),
        );
        let solid = client.xid(0x7412);
        commit(
            &mut client,
            &mut server,
            &render::create_solid_fill(order, major, solid, red()),
        );

        commit(
            &mut client,
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_CLEAR,
                solid,
                0,
                picture,
                0,
                0,
                0,
                0,
                1,
                0,
                2,
                1,
            ),
        );
        assert_eq!(
            pixmap_pixels(&mut client, &mut server, order, pixmap),
            vec![BLUE_ARGB, BLACK_ARGB, BLACK_ARGB, BLUE_ARGB],
            "{order:?} Composite Clear"
        );

        commit(
            &mut client,
            &mut server,
            &render::fill_rectangles(
                order,
                major,
                render::OP_SRC,
                picture,
                blue(),
                &[(0, 0, 4, 1)],
            ),
        );
        let fixed = |value: f64| (value * 65536.0) as i32;
        let trap = render::Trap {
            top: fixed(0.0),
            bottom: fixed(1.0),
            left: (fixed(1.0), fixed(0.0), fixed(1.0), fixed(1.0)),
            right: (fixed(2.0), fixed(0.0), fixed(2.0), fixed(1.0)),
        };
        commit(
            &mut client,
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_CLEAR,
                solid,
                picture,
                render::FORMAT_A8,
                0,
                0,
                &[trap],
            ),
        );
        let pixels = pixmap_pixels(&mut client, &mut server, order, pixmap);
        assert_eq!(
            pixels,
            vec![BLUE_ARGB, BLACK_ARGB, BLUE_ARGB, BLUE_ARGB],
            "{order:?} Trapezoids Clear leaves only the covered pixel zero"
        );
    }
}
