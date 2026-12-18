//! RENDER `Composite` drawable `OutReverse` and `Add` pixel results and
//! ordered operand validation (C-65–C-67, C-70, C-71, C-169, C-204; AC-72,
//! AC-172; TC-349, TC-350).
//!
//! Expected pixels are derived in this module from C-169's rational formulas
//! with half-up rounding, never from the renderer.

use xserver_core::{Server, ENABLED_RENDER, ENABLED_XFIXES_DAMAGE};

use crate::core_wire;
use crate::ensure;
use crate::glyph_wire;
use crate::render_protocol::{
    attach, create_pixmap, fill, image, pixel, pixmap_picture, render_server,
};
use crate::render_wire as render;
use crate::render_wire::Color;
use crate::session::{expect_error, extension_identity, server_with_extensions, Client};
use crate::wirebytes::{Order, Raw};
use crate::xfixes_damage_wire;

const ERROR_BAD_REQUEST: u8 = 1;
const ERROR_BAD_MATCH: u8 = 8;
const ERROR_BAD_LENGTH: u8 = 16;
const ERROR_BAD_IMPLEMENTATION: u8 = 17;
const ONE: i32 = 1 << 16;

/// TC-350's drawable fixture: destination, source and A8 mask with the `Add`
/// read-back the criterion records.
const ADD_DESTINATION: (u8, u8, u8, u8) = (42, 63, 84, 105);
const ADD_SOURCE: (u8, u8, u8, u8) = (214, 209, 205, 255);
const ADD_MASK: u8 = 148;
const ADD_READBACK: (u8, u8, u8, u8) = (166, 184, 203, 253);

fn negotiate(client: &mut Client, server: &mut Server, order: Order, major: u8) {
    client.roundtrip(server, &render::query_version(order, major, 0, 11));
}

/// A fresh RENDER connection at 0.11.
fn render_connection(order: Order) -> (Server, Client, u8, u8) {
    let mut server = render_server();
    let (mut client, major, base) = attach(&mut server, order);
    negotiate(&mut client, &mut server, order, major);
    (server, client, major, base)
}

/// A fresh RENDER connection with the paired DAMAGE monitors enabled.
fn damaged_connection(order: Order) -> (Server, Client, u8, u8) {
    let mut server = server_with_extensions(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE);
    let (mut client, major, base) = attach(&mut server, order);
    negotiate(&mut client, &mut server, order, major);
    (server, client, major, base)
}

fn fresh_xid(client: &Client, next: &mut u32) -> u32 {
    let id = client.xid(*next);
    *next += 1;
    id
}

#[allow(clippy::too_many_arguments)]
fn new_picture(
    client: &mut Client,
    server: &mut Server,
    major: u8,
    next: &mut u32,
    depth: u8,
    format: u32,
    width: u16,
    height: u16,
) -> (u32, u32) {
    let drawable = fresh_xid(client, next);
    let picture = fresh_xid(client, next);
    create_pixmap(client, server, depth, drawable, width, height);
    pixmap_picture(client, server, major, drawable, picture, format, 0, &[]);
    (drawable, picture)
}

fn rgba(red: u8, green: u8, blue: u8, alpha: u8) -> Color {
    Color {
        red: u16::from(red) * 0x101,
        green: u16::from(green) * 0x101,
        blue: u16::from(blue) * 0x101,
        alpha: u16::from(alpha) * 0x101,
    }
}

fn a8_color(alpha: u8) -> Color {
    Color {
        red: 0,
        green: 0,
        blue: 0,
        alpha: u16::from(alpha) * 0x101,
    }
}

fn paint(
    client: &mut Client,
    server: &mut Server,
    major: u8,
    picture: u32,
    color: Color,
    rect: (i16, i16, u16, u16),
) {
    fill(client, server, major, picture, color, &[rect]);
}

fn read_argb(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    x: u16,
    y: u16,
) -> (u8, u8, u8, u8) {
    render::argb(pixel(client, server, drawable, x, y))
}

fn read_rgb(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    x: u16,
    y: u16,
) -> (u8, u8, u8) {
    render::rgb(pixel(client, server, drawable, x, y))
}

fn read_a8(client: &mut Client, server: &mut Server, drawable: u32, x: u16, y: u16) -> u8 {
    let image = image(client, server, drawable, x as i16, y as i16, 1, 1, u32::MAX);
    render::zpixmap_byte(&image, 1, 0, 0)
}

fn set_clip(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    picture: u32,
    rects: &[(i16, i16, u16, u16)],
) {
    client.send_and_pump(
        server,
        &render::set_picture_clip_rectangles(order, major, picture, 0, 0, rects),
    );
    assert!(
        !client.has_pending(),
        "{order:?} SetPictureClipRectangles answered with output"
    );
}

fn clear_clip(client: &mut Client, server: &mut Server, order: Order, major: u8, picture: u32) {
    client.send_and_pump(
        server,
        &render::change_picture(
            order,
            major,
            picture,
            render::CP_CLIP_MASK,
            &[render::Attribute {
                bit: render::CP_CLIP_MASK,
                value: 0,
            }],
        ),
    );
    assert!(
        !client.has_pending(),
        "{order:?} ChangePicture(ClipMask=None) answered with output"
    );
}

fn repeat_picture(client: &mut Client, server: &mut Server, order: Order, major: u8, picture: u32) {
    client.send_and_pump(
        server,
        &render::change_picture(
            order,
            major,
            picture,
            render::CP_REPEAT,
            &[render::Attribute {
                bit: render::CP_REPEAT,
                value: render::REPEAT_NORMAL,
            }],
        ),
    );
    assert!(
        !client.has_pending(),
        "{order:?} ChangePicture(Repeat=Normal) answered with output"
    );
}

fn set_filter(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    picture: u32,
    name: &[u8],
) {
    let pad = (4 - name.len() % 4) % 4;
    let units = 3 + ((name.len() + pad) as u16 / 4);
    let raw = Raw::new()
        .u8(major)
        .u8(30)
        .u16(order, units)
        .u32(order, picture)
        .u16(order, name.len() as u16)
        .pad(2)
        .raw(name)
        .pad(pad);
    client.send_and_pump(server, &raw.done());
    assert!(
        !client.has_pending(),
        "{order:?} SetPictureFilter({name:?}) answered with output"
    );
}

fn set_transform(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    picture: u32,
    matrix: [i32; 9],
) {
    client.send_and_pump(
        server,
        &render::set_picture_transform(order, major, picture, matrix),
    );
    assert!(
        !client.has_pending(),
        "{order:?} SetPictureTransform answered with output"
    );
}

fn send_draw(client: &mut Client, server: &mut Server, request: &[u8], context: &str) {
    client.send_and_pump(server, request);
    assert!(!client.has_pending(), "{context} answered with output");
}

/// Round a non-negative rational to the nearest 8-bit code, ties up (C-67).
fn quantize(num: i128, denominator: i128) -> u8 {
    ((2 * num + denominator) / (2 * denominator)).clamp(0, 255) as u8
}

/// C-169 `OutReverse`: each channel is `D * (1 - As')`, one rounding.
/// The mask code is the rational `mask_num / mask_den` in 0..255.
fn out_reverse(dest: u8, source_alpha: u8, mask_num: i128, mask_den: i128) -> u8 {
    let dest = i128::from(dest);
    let alpha = i128::from(source_alpha);
    quantize(
        dest * (65_025 * mask_den - alpha * mask_num),
        65_025 * mask_den,
    )
}

/// C-169 `Add`: each channel is `min(1, D + m * S)`, one rounding.
fn add(dest: u8, source: u8, mask_num: i128, mask_den: i128) -> u8 {
    quantize(
        i128::from(dest) * 255 * mask_den + i128::from(source) * mask_num,
        255 * mask_den,
    )
}

fn four(values: [u8; 4]) -> (u8, u8, u8, u8) {
    (values[0], values[1], values[2], values[3])
}

fn damage_monitor(
    server: &mut Server,
    client: &mut Client,
    order: Order,
    drawable: u32,
    monitor: u32,
) -> u8 {
    let (xfixes_major, _, _) =
        extension_identity(client, server, order, b"XFIXES").expect("XFIXES is discoverable");
    let (damage_major, event_base, _) =
        extension_identity(client, server, order, b"DAMAGE").expect("DAMAGE is discoverable");
    client.roundtrip(
        server,
        &xfixes_damage_wire::query_version(order, xfixes_major, 0, 2, 0),
    );
    client.roundtrip(
        server,
        &xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
    );
    client.send_and_pump(
        server,
        &xfixes_damage_wire::damage_create(order, damage_major, monitor, drawable, 0),
    );
    event_base
}

fn drain_damage(client: &mut Client, event_base: u8) -> Vec<xfixes_damage_wire::DamageEvent> {
    let order = client.order;
    let mut events = Vec::new();
    while client.has_pending() {
        let bytes = client.event();
        if bytes[0] != event_base {
            panic!("unexpected packet while draining damage: type {}", bytes[0]);
        }
        events.push(xfixes_damage_wire::parse_damage_event(order, &bytes));
    }
    events
}

/// TC-350 / AC-172: drawable-backed `OutReverse` and `Add` follow C-169's
/// premultiplied channel formulas and C-67/C-69 sampling in both byte orders.
pub fn out_reverse_and_add__compose_premultiplied_channels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // 1. OutReverse with an A8 source and no mask.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let (dst, dst_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            let (_src, src_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                8,
                render::FORMAT_A8,
                2,
                2,
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(100, 150, 200, 250),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                src_picture,
                a8_color(148),
                (0, 0, 2, 2),
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_OUT_REVERSE,
                    src_picture,
                    0,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    2,
                ),
                "OutReverse A8 source",
            );
            let expected = four([
                out_reverse(100, 148, 255, 1),
                out_reverse(150, 148, 255, 1),
                out_reverse(200, 148, 255, 1),
                out_reverse(250, 148, 255, 1),
            ]);
            ensure!(
                expected == (42, 63, 84, 105),
                "{order:?} OutReverse A8 oracle produced {expected:?}"
            );
            for (x, y) in [(0, 0), (1, 1)] {
                let actual = read_argb(&mut client, &mut server, dst, x, y);
                ensure!(
                    actual == expected,
                    "{order:?} OutReverse A8 pixel ({x},{y}) is {actual:?}"
                );
            }
        }

        // 2a. OutReverse with an A8 mask.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let (dst, dst_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            let (_src, src_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            let (_mask, mask_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                8,
                render::FORMAT_A8,
                2,
                2,
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(200, 100, 0, 200),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                src_picture,
                rgba(0, 0, 0, 255),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                mask_picture,
                a8_color(128),
                (0, 0, 2, 2),
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_OUT_REVERSE,
                    src_picture,
                    mask_picture,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    2,
                ),
                "OutReverse A8 mask",
            );
            let expected = four([
                out_reverse(200, 255, 128, 1),
                out_reverse(100, 255, 128, 1),
                out_reverse(0, 255, 128, 1),
                out_reverse(200, 255, 128, 1),
            ]);
            ensure!(
                expected == (100, 50, 0, 100),
                "{order:?} OutReverse A8 mask oracle produced {expected:?}"
            );
            for (x, y) in [(0, 0), (1, 1)] {
                let actual = read_argb(&mut client, &mut server, dst, x, y);
                ensure!(
                    actual == expected,
                    "{order:?} OutReverse A8 mask pixel ({x},{y}) is {actual:?}"
                );
            }
        }

        // 2b. OutReverse with an A1 mask.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let (dst, dst_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                1,
            );
            let (_src, src_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                1,
            );
            let (_mask, mask_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                1,
                render::FORMAT_A1,
                2,
                1,
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(200, 100, 0, 200),
                (0, 0, 2, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                src_picture,
                rgba(0, 0, 0, 255),
                (0, 0, 2, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                mask_picture,
                rgba(255, 255, 255, 255),
                (0, 0, 1, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                mask_picture,
                rgba(0, 0, 0, 0),
                (1, 0, 1, 1),
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_OUT_REVERSE,
                    src_picture,
                    mask_picture,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    1,
                ),
                "OutReverse A1 mask",
            );
            let cleared = read_argb(&mut client, &mut server, dst, 0, 0);
            let kept = read_argb(&mut client, &mut server, dst, 1, 0);
            ensure!(
                cleared == (0, 0, 0, 0),
                "{order:?} OutReverse A1 mask 1 pixel is {cleared:?}"
            );
            ensure!(
                kept == (200, 100, 0, 200),
                "{order:?} OutReverse A1 mask 0 pixel is {kept:?}"
            );
        }

        // 2c. A source or mask clip excluding a tap suppresses the write.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let (dst, dst_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                1,
            );
            let (_src, src_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                1,
            );
            let (_mask, mask_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                8,
                render::FORMAT_A8,
                2,
                1,
            );
            let request = render::composite(
                order,
                major,
                render::OP_OUT_REVERSE,
                src_picture,
                mask_picture,
                dst_picture,
                0,
                0,
                0,
                0,
                0,
                0,
                2,
                1,
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(200, 100, 0, 200),
                (0, 0, 2, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                src_picture,
                rgba(0, 0, 0, 255),
                (0, 0, 2, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                mask_picture,
                a8_color(128),
                (0, 0, 2, 1),
            );
            set_clip(
                &mut client,
                &mut server,
                order,
                major,
                src_picture,
                &[(1, 0, 1, 1)],
            );
            send_draw(
                &mut client,
                &mut server,
                &request,
                "source-clipped OutReverse",
            );
            let clipped = read_argb(&mut client, &mut server, dst, 0, 0);
            let written = read_argb(&mut client, &mut server, dst, 1, 0);
            ensure!(
                clipped == (200, 100, 0, 200),
                "{order:?} a source-clipped tap changed the pixel to {clipped:?}"
            );
            ensure!(
                written == (100, 50, 0, 100),
                "{order:?} an in-clip source tap read {written:?}"
            );
            set_clip(
                &mut client,
                &mut server,
                order,
                major,
                src_picture,
                &[(0, 0, 2, 1)],
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(200, 100, 0, 200),
                (0, 0, 2, 1),
            );
            set_clip(
                &mut client,
                &mut server,
                order,
                major,
                mask_picture,
                &[(1, 0, 1, 1)],
            );
            send_draw(
                &mut client,
                &mut server,
                &request,
                "mask-clipped OutReverse",
            );
            let clipped = read_argb(&mut client, &mut server, dst, 0, 0);
            let written = read_argb(&mut client, &mut server, dst, 1, 0);
            ensure!(
                clipped == (200, 100, 0, 200),
                "{order:?} a mask-clipped tap changed the pixel to {clipped:?}"
            );
            ensure!(
                written == (100, 50, 0, 100),
                "{order:?} an in-clip mask tap read {written:?}"
            );
        }

        // 3a. Add with an A8 mask.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let (dst, dst_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            let (_src, src_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            let (_mask, mask_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                8,
                render::FORMAT_A8,
                2,
                2,
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(42, 63, 84, 105),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                src_picture,
                rgba(214, 209, 205, 255),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                mask_picture,
                a8_color(148),
                (0, 0, 2, 2),
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_ADD,
                    src_picture,
                    mask_picture,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    2,
                ),
                "Add A8 mask",
            );
            let expected = four([
                add(42, 214, 148, 1),
                add(63, 209, 148, 1),
                add(84, 205, 148, 1),
                add(105, 255, 148, 1),
            ]);
            ensure!(
                expected == (166, 184, 203, 253),
                "{order:?} Add A8 mask oracle produced {expected:?}"
            );
            for (x, y) in [(0, 0), (1, 1)] {
                let actual = read_argb(&mut client, &mut server, dst, x, y);
                ensure!(
                    actual == expected,
                    "{order:?} Add A8 mask pixel ({x},{y}) is {actual:?}"
                );
            }
        }

        // 3b. Add clamps each channel independently at overflow.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let (dst, dst_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            let (_src, src_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(200, 200, 200, 220),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                src_picture,
                rgba(180, 100, 50, 200),
                (0, 0, 2, 2),
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_ADD,
                    src_picture,
                    0,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    2,
                ),
                "Add overflow",
            );
            let expected = four([
                add(200, 180, 255, 1),
                add(200, 100, 255, 1),
                add(200, 50, 255, 1),
                add(220, 200, 255, 1),
            ]);
            ensure!(
                expected == (255, 255, 250, 255),
                "{order:?} Add overflow oracle produced {expected:?}"
            );
            for (x, y) in [(0, 0), (1, 1)] {
                let actual = read_argb(&mut client, &mut server, dst, x, y);
                ensure!(
                    actual == expected,
                    "{order:?} Add overflow pixel ({x},{y}) is {actual:?}"
                );
            }
        }

        // 4a. Add on XRGB24.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let (dst, dst_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                24,
                render::FORMAT_XRGB24,
                2,
                2,
            );
            let (_src, src_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                24,
                render::FORMAT_XRGB24,
                2,
                2,
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(100, 50, 25, 255),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                src_picture,
                rgba(200, 50, 250, 255),
                (0, 0, 2, 2),
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_ADD,
                    src_picture,
                    0,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    2,
                ),
                "Add XRGB24",
            );
            let expected = (
                add(100, 200, 255, 1),
                add(50, 50, 255, 1),
                add(25, 250, 255, 1),
            );
            ensure!(
                expected == (255, 100, 255),
                "{order:?} Add XRGB24 oracle produced {expected:?}"
            );
            for (x, y) in [(0, 0), (1, 1)] {
                let actual = read_rgb(&mut client, &mut server, dst, x, y);
                ensure!(
                    actual == expected,
                    "{order:?} Add XRGB24 pixel ({x},{y}) is {actual:?}"
                );
            }
        }

        // 4b. Aliased Add reads pre-request source pixels.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let drawable = fresh_xid(&client, &mut next);
            create_pixmap(&mut client, &mut server, 8, drawable, 3, 1);
            let source_picture = fresh_xid(&client, &mut next);
            pixmap_picture(
                &mut client,
                &mut server,
                major,
                drawable,
                source_picture,
                render::FORMAT_A8,
                0,
                &[],
            );
            let destination_picture = fresh_xid(&client, &mut next);
            pixmap_picture(
                &mut client,
                &mut server,
                major,
                drawable,
                destination_picture,
                render::FORMAT_A8,
                0,
                &[],
            );
            paint(
                &mut client,
                &mut server,
                major,
                destination_picture,
                a8_color(20),
                (0, 0, 3, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                destination_picture,
                a8_color(40),
                (1, 0, 1, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                destination_picture,
                a8_color(80),
                (2, 0, 1, 1),
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_ADD,
                    source_picture,
                    0,
                    destination_picture,
                    0,
                    0,
                    0,
                    0,
                    1,
                    0,
                    2,
                    1,
                ),
                "aliased Add",
            );
            let expected = [add(20, 0, 255, 1), add(40, 20, 255, 1), add(80, 40, 255, 1)];
            ensure!(
                expected == [20, 60, 120],
                "{order:?} aliased Add oracle produced {expected:?}"
            );
            for (x, value) in expected.iter().enumerate() {
                let actual = read_a8(&mut client, &mut server, drawable, x as u16, 0);
                ensure!(
                    actual == *value,
                    "{order:?} aliased Add pixel {x} is {actual}"
                );
            }
        }

        // 4c. Aliased Add with only the last destination pixel clipped keeps
        // the original source registration.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let drawable = fresh_xid(&client, &mut next);
            create_pixmap(&mut client, &mut server, 8, drawable, 3, 1);
            let source_picture = fresh_xid(&client, &mut next);
            pixmap_picture(
                &mut client,
                &mut server,
                major,
                drawable,
                source_picture,
                render::FORMAT_A8,
                0,
                &[],
            );
            let destination_picture = fresh_xid(&client, &mut next);
            pixmap_picture(
                &mut client,
                &mut server,
                major,
                drawable,
                destination_picture,
                render::FORMAT_A8,
                0,
                &[],
            );
            paint(
                &mut client,
                &mut server,
                major,
                destination_picture,
                a8_color(20),
                (0, 0, 3, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                destination_picture,
                a8_color(40),
                (1, 0, 1, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                destination_picture,
                a8_color(80),
                (2, 0, 1, 1),
            );
            set_clip(
                &mut client,
                &mut server,
                order,
                major,
                destination_picture,
                &[(2, 0, 1, 1)],
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_ADD,
                    source_picture,
                    0,
                    destination_picture,
                    0,
                    0,
                    0,
                    0,
                    1,
                    0,
                    2,
                    1,
                ),
                "clipped aliased Add",
            );
            let expected = [20, 40, add(80, 40, 255, 1)];
            ensure!(
                expected == [20, 40, 120],
                "{order:?} clipped aliased Add oracle produced {expected:?}"
            );
            for (x, value) in expected.iter().enumerate() {
                let actual = read_a8(&mut client, &mut server, drawable, x as u16, 0);
                ensure!(
                    actual == *value,
                    "{order:?} clipped aliased Add pixel {x} is {actual}"
                );
            }
        }

        // 5a. Repeat=None and Repeat=Normal on an A8 source.
        for op in [render::OP_OUT_REVERSE, render::OP_ADD] {
            for repeat in [false, true] {
                let (mut server, mut client, major, _) = render_connection(order);
                let mut next = 1u32;
                let (dst, dst_picture) = new_picture(
                    &mut client,
                    &mut server,
                    major,
                    &mut next,
                    8,
                    render::FORMAT_A8,
                    2,
                    2,
                );
                let (_src, src_picture) = new_picture(
                    &mut client,
                    &mut server,
                    major,
                    &mut next,
                    8,
                    render::FORMAT_A8,
                    2,
                    2,
                );
                paint(
                    &mut client,
                    &mut server,
                    major,
                    dst_picture,
                    a8_color(200),
                    (0, 0, 2, 2),
                );
                paint(
                    &mut client,
                    &mut server,
                    major,
                    src_picture,
                    a8_color(128),
                    (0, 0, 2, 2),
                );
                if repeat {
                    repeat_picture(&mut client, &mut server, order, major, src_picture);
                }
                send_draw(
                    &mut client,
                    &mut server,
                    &render::composite(
                        order,
                        major,
                        op,
                        src_picture,
                        0,
                        dst_picture,
                        2,
                        0,
                        0,
                        0,
                        0,
                        0,
                        1,
                        1,
                    ),
                    "Repeat A8 draw",
                );
                let sampled_alpha = if repeat { 128 } else { 0 };
                let expected = if op == render::OP_OUT_REVERSE {
                    out_reverse(200, sampled_alpha, 255, 1)
                } else {
                    add(200, sampled_alpha, 255, 1)
                };
                let literal = if repeat {
                    if op == render::OP_OUT_REVERSE {
                        100
                    } else {
                        255
                    }
                } else {
                    200
                };
                ensure!(
                    expected == literal,
                    "{order:?} Repeat oracle produced {expected}, expected {literal}"
                );
                let actual = read_a8(&mut client, &mut server, dst, 0, 0);
                ensure!(
                    actual == expected,
                    "{order:?} op {op} repeat {repeat} pixel is {actual}"
                );
            }
        }

        // 5b. A bilinear A8 mask carries its weighted fraction into Add.
        {
            let (mut server, mut client, major, _) = render_connection(order);
            let mut next = 1u32;
            let (dst, dst_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            let (_src, src_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            let (_mask, mask_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                8,
                render::FORMAT_A8,
                2,
                1,
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(10, 0, 0, 10),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                src_picture,
                rgba(200, 0, 0, 200),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                mask_picture,
                a8_color(255),
                (0, 0, 2, 1),
            );
            paint(
                &mut client,
                &mut server,
                major,
                mask_picture,
                a8_color(128),
                (1, 0, 1, 1),
            );
            set_filter(
                &mut client,
                &mut server,
                order,
                major,
                mask_picture,
                b"bilinear",
            );
            set_transform(
                &mut client,
                &mut server,
                order,
                major,
                mask_picture,
                [ONE, 0, 32_768, 0, ONE, 0, 0, 0, ONE],
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_ADD,
                    src_picture,
                    mask_picture,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    1,
                    1,
                ),
                "bilinear mask Add",
            );
            // Mask sample is the 191.5/255 weighted average of 255 and 128.
            let expected = four([
                add(10, 200, 383, 2),
                add(0, 0, 383, 2),
                add(0, 0, 383, 2),
                add(10, 200, 383, 2),
            ]);
            ensure!(
                expected == (160, 0, 0, 160),
                "{order:?} bilinear mask oracle produced {expected:?}"
            );
            let actual = read_argb(&mut client, &mut server, dst, 0, 0);
            ensure!(
                actual == expected,
                "{order:?} bilinear mask Add pixel is {actual:?}"
            );
        }
    }
    Ok(())
}

/// TC-349 / AC-72: `Composite` `OutReverse` and `Add` validation order,
/// rejection atomicity, negotiation gate, no-op forms and recovery in both
/// byte orders.
pub fn composite_operand_errors__follow_ordered_validation_and_recover() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // Negotiation gate: a complete wrong-length frame is BadLength, and a
        // correct-length frame with an invalid XID before negotiation is
        // BadRequest; the same connection recovers after negotiating.
        {
            let mut server = render_server();
            let (mut client, major, _) = attach(&mut server, order);
            let mut next = 1u32;
            let missing = fresh_xid(&client, &mut next);
            let short = Raw::new()
                .u8(major)
                .u8(8)
                .u16(order, 8)
                .u8(render::OP_SRC)
                .pad(3)
                .u32(order, missing)
                .u32(order, 0)
                .u32(order, missing)
                .i16(order, 0)
                .i16(order, 0)
                .i16(order, 0)
                .i16(order, 0)
                .i16(order, 0)
                .i16(order, 0)
                .done();
            let error = expect_error(&mut client, &mut server, &short);
            ensure!(
                error.code == ERROR_BAD_LENGTH,
                "{order:?} pre-negotiation short frame answered {}/{}",
                error.code,
                error.bad_value
            );
            let full = render::composite(
                order,
                major,
                render::OP_SRC,
                missing,
                0,
                missing,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                1,
            );
            let error = expect_error(&mut client, &mut server, &full);
            ensure!(
                error.code == ERROR_BAD_REQUEST && error.minor == 8,
                "{order:?} pre-negotiation Composite answered {}/{} minor {}",
                error.code,
                error.bad_value,
                error.minor
            );
            negotiate(&mut client, &mut server, order, major);
            let mut next = 1u32;
            let (dst, dst_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            let (_src, src_picture) = new_picture(
                &mut client,
                &mut server,
                major,
                &mut next,
                32,
                render::FORMAT_ARGB32,
                2,
                2,
            );
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(10, 0, 0, 10),
                (0, 0, 2, 2),
            );
            paint(
                &mut client,
                &mut server,
                major,
                src_picture,
                rgba(200, 0, 0, 200),
                (0, 0, 2, 2),
            );
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_ADD,
                    src_picture,
                    0,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    2,
                ),
                "post-negotiation recovery",
            );
            let actual = read_argb(&mut client, &mut server, dst, 0, 0);
            let expected = (
                add(10, 200, 255, 1),
                add(0, 0, 255, 1),
                add(0, 0, 255, 1),
                add(10, 200, 255, 1),
            );
            ensure!(
                actual == expected,
                "{order:?} post-negotiation Add read {actual:?}, expected {expected:?}"
            );
        }

        let (mut server, mut client, major, base) = damaged_connection(order);
        let mut next = 1u32;
        let (dst_drawable, dst_picture) = new_picture(
            &mut client,
            &mut server,
            major,
            &mut next,
            32,
            render::FORMAT_ARGB32,
            2,
            2,
        );
        let (_src_drawable, src_picture) = new_picture(
            &mut client,
            &mut server,
            major,
            &mut next,
            32,
            render::FORMAT_ARGB32,
            2,
            2,
        );
        let (_mask_drawable, mask_picture) = new_picture(
            &mut client,
            &mut server,
            major,
            &mut next,
            8,
            render::FORMAT_A8,
            2,
            2,
        );
        let (_rgb_mask_drawable, rgb_mask_picture) = new_picture(
            &mut client,
            &mut server,
            major,
            &mut next,
            24,
            render::FORMAT_XRGB24,
            2,
            2,
        );
        let solid_source = fresh_xid(&client, &mut next);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, solid_source, rgba(255, 0, 0, 255)),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} solid source creation answered"
        );
        let solid_mask = fresh_xid(&client, &mut next);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, solid_mask, rgba(128, 128, 128, 128)),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} solid mask creation answered"
        );
        let solid_destination = fresh_xid(&client, &mut next);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, solid_destination, rgba(0, 0, 0, 0)),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} solid destination creation answered"
        );
        let absent_source = fresh_xid(&client, &mut next);
        let absent_mask = fresh_xid(&client, &mut next);
        let absent_destination = fresh_xid(&client, &mut next);
        let gradient = fresh_xid(&client, &mut next);
        client.send_and_pump(
            &mut server,
            &render::create_linear_gradient(
                order,
                major,
                gradient,
                (0, 0),
                (ONE, 0),
                &[(0, rgba(255, 0, 0, 255)), (ONE, rgba(0, 0, 0, 0))],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} gradient creation answered"
        );
        client.send_and_pump(&mut server, &render::free_picture(order, major, gradient));
        ensure!(!client.has_pending(), "{order:?} gradient free answered");
        let mut foreign = Client::connect(&mut server, order);
        let (foreign_major, _, _) = extension_identity(&mut foreign, &mut server, order, b"RENDER")
            .expect("RENDER is discoverable on the foreign connection");
        negotiate(&mut foreign, &mut server, order, foreign_major);
        let mut foreign_next = 1u32;
        let foreign_drawable = fresh_xid(&foreign, &mut foreign_next);
        let foreign_mask = fresh_xid(&foreign, &mut foreign_next);
        create_pixmap(&mut foreign, &mut server, 8, foreign_drawable, 1, 1);
        pixmap_picture(
            &mut foreign,
            &mut server,
            foreign_major,
            foreign_drawable,
            foreign_mask,
            render::FORMAT_A8,
            0,
            &[],
        );
        let glyph_set = fresh_xid(&client, &mut next);
        client.send_and_pump(
            &mut server,
            &glyph_wire::create_glyph_set(order, major, glyph_set, glyph_wire::FORMAT_A8),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} glyph set creation answered"
        );
        let upload = [glyph_wire::Upload {
            id: 1,
            metrics: glyph_wire::Metrics {
                width: 1,
                height: 1,
                x: 0,
                y: 0,
                x_off: 0,
                y_off: 0,
            },
            image: &[0xFF, 0, 0, 0],
        }];
        client.send_and_pump(
            &mut server,
            &glyph_wire::add_glyphs(order, major, glyph_set, &upload),
        );
        ensure!(!client.has_pending(), "{order:?} glyph upload answered");

        let monitor = fresh_xid(&client, &mut next);
        let damage_event = damage_monitor(&mut server, &mut client, order, dst_drawable, monitor);
        paint(
            &mut client,
            &mut server,
            major,
            dst_picture,
            rgba(
                ADD_DESTINATION.0,
                ADD_DESTINATION.1,
                ADD_DESTINATION.2,
                ADD_DESTINATION.3,
            ),
            (0, 0, 2, 2),
        );
        paint(
            &mut client,
            &mut server,
            major,
            src_picture,
            rgba(ADD_SOURCE.0, ADD_SOURCE.1, ADD_SOURCE.2, ADD_SOURCE.3),
            (0, 0, 2, 2),
        );
        paint(
            &mut client,
            &mut server,
            major,
            mask_picture,
            a8_color(ADD_MASK),
            (0, 0, 2, 2),
        );
        let _ = drain_damage(&mut client, damage_event);

        let request = |op: u8, src: u32, mask: u32, dst: u32| {
            render::composite(order, major, op, src, mask, dst, 0, 0, 0, 0, 0, 0, 1, 1)
        };
        let mut cases = Vec::new();
        for (label, op) in [
            ("OutReverse", render::OP_OUT_REVERSE),
            ("Add", render::OP_ADD),
        ] {
            cases.push((
                format!("{label} solid source"),
                request(op, solid_source, 0, dst_picture),
                ERROR_BAD_IMPLEMENTATION,
                solid_source,
            ));
            cases.push((
                format!("{label} XRGB24 mask"),
                request(op, src_picture, rgb_mask_picture, dst_picture),
                ERROR_BAD_IMPLEMENTATION,
                rgb_mask_picture,
            ));
            cases.push((
                format!("{label} solid mask"),
                request(op, src_picture, solid_mask, dst_picture),
                ERROR_BAD_IMPLEMENTATION,
                solid_mask,
            ));
            cases.push((
                format!("{label} solid destination with XRGB24 mask"),
                request(op, src_picture, rgb_mask_picture, solid_destination),
                ERROR_BAD_MATCH,
                solid_destination,
            ));
            cases.push((
                format!("{label} absent source before absent mask"),
                request(op, absent_source, absent_mask, dst_picture),
                base + 1,
                absent_source,
            ));
            cases.push((
                format!("{label} absent mask before absent destination"),
                request(op, src_picture, absent_mask, absent_destination),
                base + 1,
                absent_mask,
            ));
            cases.push((
                format!("{label} wrong-type destination"),
                request(op, src_picture, 0, dst_drawable),
                base + 1,
                dst_drawable,
            ));
            cases.push((
                format!("{label} foreign mask"),
                request(op, src_picture, foreign_mask, dst_picture),
                base + 1,
                foreign_mask,
            ));
            cases.push((
                format!("{label} freed gradient source"),
                request(op, gradient, 0, dst_picture),
                base + 1,
                gradient,
            ));
        }
        cases.push((
            "drawable In".to_string(),
            request(render::OP_IN, src_picture, 0, dst_picture),
            ERROR_BAD_IMPLEMENTATION,
            u32::from(render::OP_IN),
        ));
        cases.push((
            "undefined operator with invalid XID".to_string(),
            request(255, absent_source, 0, absent_destination),
            base + 2,
            255,
        ));
        for (label, op) in [
            ("OutReverse", render::OP_OUT_REVERSE),
            ("Add", render::OP_ADD),
        ] {
            cases.push((
                format!("{label} FillRectangles"),
                render::fill_rectangles(
                    order,
                    major,
                    op,
                    dst_picture,
                    Color::default(),
                    &[(0, 0, 1, 1)],
                ),
                ERROR_BAD_IMPLEMENTATION,
                u32::from(op),
            ));
            let trap = render::Trap {
                top: 0,
                bottom: ONE,
                left: (0, 0, 0, ONE),
                right: (ONE, 0, ONE, ONE),
            };
            cases.push((
                format!("{label} Trapezoids"),
                render::trapezoids(order, major, op, src_picture, dst_picture, 0, 0, 0, &[trap]),
                ERROR_BAD_IMPLEMENTATION,
                u32::from(op),
            ));
            cases.push((
                format!("{label} CompositeGlyphs8"),
                glyph_wire::composite_glyphs(
                    order,
                    major,
                    23,
                    op,
                    src_picture,
                    dst_picture,
                    0,
                    glyph_set,
                    0,
                    0,
                    &[glyph_wire::Element::Glyphs8 {
                        dx: 0,
                        dy: 0,
                        ids: vec![1],
                    }],
                ),
                ERROR_BAD_IMPLEMENTATION,
                u32::from(op),
            ));
            cases.push((
                format!("{label} CompositeGlyphs16"),
                glyph_wire::composite_glyphs(
                    order,
                    major,
                    24,
                    op,
                    src_picture,
                    dst_picture,
                    0,
                    glyph_set,
                    0,
                    0,
                    &[glyph_wire::Element::Glyphs16 {
                        dx: 0,
                        dy: 0,
                        ids: vec![1],
                    }],
                ),
                ERROR_BAD_IMPLEMENTATION,
                u32::from(op),
            ));
        }

        for (label, bytes, code, bad_value) in cases {
            paint(
                &mut client,
                &mut server,
                major,
                dst_picture,
                rgba(
                    ADD_DESTINATION.0,
                    ADD_DESTINATION.1,
                    ADD_DESTINATION.2,
                    ADD_DESTINATION.3,
                ),
                (0, 0, 2, 2),
            );
            let _ = drain_damage(&mut client, damage_event);
            let error = expect_error(&mut client, &mut server, &bytes);
            ensure!(
                error.code == code && error.bad_value == bad_value,
                "{order:?} {label} answered {}/{}, expected {code}/{bad_value}",
                error.code,
                error.bad_value
            );
            ensure!(
                !client.has_pending(),
                "{order:?} {label} left an unexpected packet"
            );
            let unchanged = read_argb(&mut client, &mut server, dst_drawable, 0, 0);
            ensure!(
                unchanged == ADD_DESTINATION,
                "{order:?} {label} changed the pixels to {unchanged:?}"
            );
            let valid = render::composite(
                order,
                major,
                render::OP_ADD,
                src_picture,
                mask_picture,
                dst_picture,
                0,
                0,
                0,
                0,
                0,
                0,
                2,
                2,
            );
            client.send_and_pump(&mut server, &valid);
            let events = drain_damage(&mut client, damage_event);
            ensure!(
                !events.is_empty(),
                "{order:?} {label} follow-up reported no damage"
            );
            ensure!(
                !client.has_pending(),
                "{order:?} {label} follow-up left an unexpected event"
            );
            let actual = read_argb(&mut client, &mut server, dst_drawable, 0, 0);
            ensure!(
                actual == ADD_READBACK,
                "{order:?} {label} follow-up read {actual:?}, expected {ADD_READBACK:?}"
            );
        }

        // A rejected request preserves the destination clip attribute.
        paint(
            &mut client,
            &mut server,
            major,
            dst_picture,
            rgba(
                ADD_DESTINATION.0,
                ADD_DESTINATION.1,
                ADD_DESTINATION.2,
                ADD_DESTINATION.3,
            ),
            (0, 0, 2, 2),
        );
        let _ = drain_damage(&mut client, damage_event);
        set_clip(
            &mut client,
            &mut server,
            order,
            major,
            dst_picture,
            &[(0, 0, 1, 1)],
        );
        let rejected = request(render::OP_OUT_REVERSE, solid_source, 0, dst_picture);
        let error = expect_error(&mut client, &mut server, &rejected);
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} clipped rejection answered {}/{}",
            error.code,
            error.bad_value
        );
        ensure!(
            !client.has_pending(),
            "{order:?} clipped rejection left an unexpected packet"
        );
        let valid = render::composite(
            order,
            major,
            render::OP_ADD,
            src_picture,
            mask_picture,
            dst_picture,
            0,
            0,
            0,
            0,
            0,
            0,
            2,
            2,
        );
        client.send_and_pump(&mut server, &valid);
        let events = drain_damage(&mut client, damage_event);
        ensure!(
            !events.is_empty(),
            "{order:?} clipped follow-up reported no damage"
        );
        let inside = read_argb(&mut client, &mut server, dst_drawable, 0, 0);
        let outside = read_argb(&mut client, &mut server, dst_drawable, 1, 1);
        ensure!(
            inside == ADD_READBACK,
            "{order:?} the in-clip pixel read {inside:?}"
        );
        ensure!(
            outside == ADD_DESTINATION,
            "{order:?} the out-of-clip pixel read {outside:?}"
        );
        clear_clip(&mut client, &mut server, order, major, dst_picture);

        // Zero-area and fully clipped requests are void no-ops.
        paint(
            &mut client,
            &mut server,
            major,
            dst_picture,
            rgba(
                ADD_DESTINATION.0,
                ADD_DESTINATION.1,
                ADD_DESTINATION.2,
                ADD_DESTINATION.3,
            ),
            (0, 0, 2, 2),
        );
        let _ = drain_damage(&mut client, damage_event);
        for op in [render::OP_OUT_REVERSE, render::OP_ADD] {
            for (width, height) in [(0u16, 2u16), (2u16, 0u16)] {
                send_draw(
                    &mut client,
                    &mut server,
                    &render::composite(
                        order,
                        major,
                        op,
                        src_picture,
                        mask_picture,
                        dst_picture,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        width,
                        height,
                    ),
                    "zero-area operator draw",
                );
            }
        }
        ensure!(
            !client.has_pending(),
            "{order:?} a zero-area draw left an unexpected packet"
        );
        let unchanged = read_argb(&mut client, &mut server, dst_drawable, 0, 0);
        ensure!(
            unchanged == ADD_DESTINATION,
            "{order:?} a zero-area draw changed the pixel to {unchanged:?}"
        );
        set_clip(&mut client, &mut server, order, major, dst_picture, &[]);
        for op in [render::OP_OUT_REVERSE, render::OP_ADD] {
            send_draw(
                &mut client,
                &mut server,
                &render::composite(
                    order,
                    major,
                    op,
                    src_picture,
                    mask_picture,
                    dst_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    2,
                ),
                "fully clipped operator draw",
            );
        }
        ensure!(
            !client.has_pending(),
            "{order:?} a fully clipped draw left an unexpected packet"
        );
        let unchanged = read_argb(&mut client, &mut server, dst_drawable, 0, 0);
        ensure!(
            unchanged == ADD_DESTINATION,
            "{order:?} a fully clipped draw changed the pixel to {unchanged:?}"
        );
        clear_clip(&mut client, &mut server, order, major, dst_picture);

        // A mapped XRGB24 window contributes damage only for an accepted
        // pixel-changing draw.
        let window = fresh_xid(&client, &mut next);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                2,
                2,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let window_picture = fresh_xid(&client, &mut next);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            window,
            window_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        let window_monitor = fresh_xid(&client, &mut next);
        let window_damage = damage_monitor(&mut server, &mut client, order, window, window_monitor);
        let _ = drain_damage(&mut client, window_damage);
        paint(
            &mut client,
            &mut server,
            major,
            window_picture,
            rgba(0, 255, 0, 255),
            (0, 0, 2, 2),
        );
        let _ = drain_damage(&mut client, window_damage);
        let rejected = render::composite(
            order,
            major,
            render::OP_ADD,
            solid_source,
            0,
            window_picture,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
            1,
        );
        let error = expect_error(&mut client, &mut server, &rejected);
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} window rejection answered {}/{}",
            error.code,
            error.bad_value
        );
        ensure!(
            !client.has_pending(),
            "{order:?} a rejected window draw left an unexpected packet"
        );
        let accepted = render::composite(
            order,
            major,
            render::OP_ADD,
            src_picture,
            0,
            window_picture,
            0,
            0,
            0,
            0,
            0,
            0,
            2,
            2,
        );
        client.send_and_pump(&mut server, &accepted);
        let written = drain_damage(&mut client, window_damage);
        ensure!(
            written
                .iter()
                .any(|event| event.drawable == window && event.damage == window_monitor),
            "{order:?} an accepted window draw reported no damage: {written:?}"
        );

        // Source or mask clip suppression: no committed pixel means no damage.
        for op in [render::OP_OUT_REVERSE, render::OP_ADD] {
            for mask_clipped in [false, true] {
                paint(
                    &mut client,
                    &mut server,
                    major,
                    window_picture,
                    rgba(0, 255, 0, 255),
                    (0, 0, 2, 2),
                );
                let _ = drain_damage(&mut client, window_damage);
                let request = render::composite(
                    order,
                    major,
                    op,
                    src_picture,
                    mask_picture,
                    window_picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    1,
                    1,
                );
                if mask_clipped {
                    set_clip(&mut client, &mut server, order, major, mask_picture, &[]);
                } else {
                    set_clip(&mut client, &mut server, order, major, src_picture, &[]);
                }
                client.send_and_pump(&mut server, &request);
                ensure!(
                    !client.has_pending(),
                    "{order:?} op {op} mask-clipped {mask_clipped}: a suppressed draw produced a packet"
                );
                let unchanged = read_rgb(&mut client, &mut server, window, 0, 0);
                ensure!(
                    unchanged == (0, 255, 0),
                    "{order:?} op {op} mask-clipped {mask_clipped}: a suppressed draw changed the pixel to {unchanged:?}"
                );
                if mask_clipped {
                    clear_clip(&mut client, &mut server, order, major, mask_picture);
                } else {
                    clear_clip(&mut client, &mut server, order, major, src_picture);
                }
                client.send_and_pump(&mut server, &request);
                let events = drain_damage(&mut client, window_damage);
                ensure!(
                    events
                        .iter()
                        .any(|event| event.drawable == window && event.damage == window_monitor),
                    "{order:?} op {op} mask-clipped {mask_clipped}: an unclipped draw reported no damage"
                );
                ensure!(
                    !client.has_pending(),
                    "{order:?} op {op} mask-clipped {mask_clipped}: an unclipped draw left a packet"
                );
                let changed = read_rgb(&mut client, &mut server, window, 0, 0);
                let expected = if op == render::OP_OUT_REVERSE {
                    (
                        out_reverse(0, 255, 148, 1),
                        out_reverse(255, 255, 148, 1),
                        out_reverse(0, 255, 148, 1),
                    )
                } else {
                    (
                        add(0, 214, 148, 1),
                        add(255, 209, 148, 1),
                        add(0, 205, 148, 1),
                    )
                };
                ensure!(
                    changed == expected,
                    "{order:?} op {op} mask-clipped {mask_clipped}: the unclipped draw read {changed:?}, expected {expected:?}"
                );
            }
        }
    }
    Ok(())
}
