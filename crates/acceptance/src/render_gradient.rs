//! RENDER bounded Picture transforms and the two-stop gradient source
//! (C-62, C-64–C-71, C-204; AC-63, AC-66, AC-68, AC-69, AC-72;
//! TC-106, TC-116, TC-343–TC-349).
//!
//! Expected pixels are computed in this module from the frozen clauses, never
//! from the renderer: coordinates are exact 16.16 integers and channels are
//! rounded with the clause's own half-up rule.

use xserver_core::{Server, ENABLED_RENDER, ENABLED_XFIXES_DAMAGE};

use crate::core_wire;
use crate::ensure;
use crate::glyph_wire;
use crate::render_protocol::{attach, create_pixmap, fill, pixel, pixmap_picture, render_server};
use crate::render_wire as render;
use crate::render_wire::{Color, Trap};
use crate::session::{expect_error, extension_identity, server_with_extensions, Client};
use crate::wirebytes::{Order, Raw};
use crate::xfixes_damage_wire;

const ERROR_BAD_REQUEST: u8 = 1;
const ERROR_BAD_VALUE: u8 = 2;
const ERROR_BAD_MATCH: u8 = 8;
const ERROR_BAD_LENGTH: u8 = 16;
const ERROR_BAD_IMPLEMENTATION: u8 = 17;
const ERROR_BAD_ID_CHOICE: u8 = 14;

const ONE: i32 = 1 << 16;
const HALF: i32 = 1 << 15;

fn negotiate(client: &mut Client, server: &mut Server, order: Order, major: u8, minor: u32) {
    client.roundtrip(server, &render::query_version(order, major, 0, minor));
}

fn matrix(sx: i32, sy: i32, tx: i32, ty: i32) -> [i32; 9] {
    [sx, 0, tx, 0, sy, ty, 0, 0, ONE]
}

fn opaque(red: u16, green: u16, blue: u16) -> Color {
    Color {
        red,
        green,
        blue,
        alpha: 0xFFFF,
    }
}

fn black() -> Color {
    opaque(0, 0, 0)
}

fn white() -> Color {
    opaque(0xFFFF, 0xFFFF, 0xFFFF)
}

fn red() -> Color {
    opaque(0xFFFF, 0, 0)
}

fn green() -> Color {
    opaque(0, 0xFFFF, 0)
}

fn blue() -> Color {
    opaque(0, 0, 0xFFFF)
}

/// Round `channel * 255 / 65535` to the nearest 8-bit code, ties up (C-67).
fn quantize(channel: u32) -> u8 {
    ((u64::from(channel) * 255 * 2 + 65535) / (2 * 65535)) as u8
}

fn argb(red: u8, green: u8, blue: u8, alpha: u8) -> u32 {
    (u32::from(alpha) << 24) | (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue)
}

fn rgb(red: u8, green: u8, blue: u8) -> u32 {
    (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue)
}

/// Round `value / denominator` to nearest, ties toward positive infinity.
fn round_div(value: u64, denominator: u64) -> u32 {
    ((2 * value + denominator) / (2 * denominator)) as u32
}

/// Interpolate a straight 16-bit channel between two stops at `t = num/den`.
fn interpolate_straight(first: u32, last: u32, num: u64, den: u64) -> u32 {
    round_div(u64::from(first) * (den - num) + u64::from(last) * num, den)
}

/// Premultiply a rounded straight channel by a rounded alpha (C-69).
fn premultiply(channel: u32, alpha: u32) -> u32 {
    round_div(u64::from(channel) * u64::from(alpha), 65535)
}

/// The captured Mousepad 0.6.5 `CreateLinearGradient` frame at sequence 869
/// (`cand-wire.log`, `bytes=52`). Decoded here instead of hardcoding sampler
/// expectations: stops `0.0625`/`1.0` and their four 16-bit channels.
const FIXTURE_GRADIENT_FRAME: &str = "82220d007e0008010000000000001000000000000000f0ff020000000010000000000100ededebebe9e9fffff6f6f5f5f4f4ffff";

fn fixture_bytes() -> Vec<u8> {
    (0..FIXTURE_GRADIENT_FRAME.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&FIXTURE_GRADIENT_FRAME[index..index + 2], 16)
                .expect("fixture hex pair")
        })
        .collect()
}

/// Decode the fixture request independently of the server codec.
fn decode_fixture_gradient() -> ((i32, i32), (i32, i32), Vec<(i32, Color)>) {
    let bytes = fixture_bytes();
    assert_eq!(bytes.len(), 52, "fixture gradient frame");
    let read = |offset: usize| i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let count = read(24) as usize;
    let mut positions = Vec::with_capacity(count);
    for index in 0..count {
        positions.push(read(28 + 4 * index));
    }
    let colors_at = 28 + 4 * count;
    let mut stops = Vec::with_capacity(count);
    for (index, position) in positions.into_iter().enumerate() {
        let color = &bytes[colors_at + 8 * index..colors_at + 8 * index + 8];
        let channel = |slot: usize| u16::from_le_bytes([color[2 * slot], color[2 * slot + 1]]);
        stops.push((
            position,
            Color {
                red: channel(0),
                green: channel(1),
                blue: channel(2),
                alpha: channel(3),
            },
        ));
    }
    ((read(8), read(12)), (read(16), read(20)), stops)
}

/// Interpolate the fixture stops at `t = num/den` and premultiply, using the
/// clause's half-up rounding. The transparent sentinel is all zero.
fn fixture_channels(stops: &[(i32, Color)], num: i64, den: i64, pad: bool) -> (u16, u16, u16, u16) {
    let (first_pos, first) = stops[0];
    let (last_pos, last) = stops[1];
    let first_pos = i64::from(first_pos);
    let last_pos = i64::from(last_pos);
    let mut scaled = num * 65_536;
    if scaled < first_pos * den {
        if !pad {
            return (0, 0, 0, 0);
        }
        scaled = first_pos * den;
    } else if scaled > last_pos * den {
        if !pad {
            return (0, 0, 0, 0);
        }
        scaled = last_pos * den;
    }
    let span_num = scaled - first_pos * den;
    let span_den = (last_pos - first_pos) * den;
    let interp = |a: u16, b: u16| -> u16 {
        let value = i64::from(a) * (span_den - span_num) + i64::from(b) * span_num;
        ((2 * value + span_den) / (2 * span_den)) as u16
    };
    let alpha = interp(first.alpha, last.alpha);
    let premultiply = |channel: u16| -> u16 {
        ((2 * i64::from(channel) * i64::from(alpha) + 65_535) / (2 * 65_535)) as u16
    };
    (
        premultiply(interp(first.red, last.red)),
        premultiply(interp(first.green, last.green)),
        premultiply(interp(first.blue, last.blue)),
        alpha,
    )
}

/// Create a DAMAGE monitor and negotiate the paired extensions.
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
    assert!(
        !client.has_pending(),
        "{order:?} DamageCreate answered with output"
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

#[allow(clippy::too_many_arguments)]
fn probe_gradient_pad(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    gradient: u32,
    destination_picture: u32,
    destination_pixmap: u32,
    expected: u32,
    context: &str,
) {
    draw_gradient_trap(
        client,
        server,
        order,
        major,
        gradient,
        destination_picture,
        0,
        0,
        rect_trap(0, 0, 1, 1),
    );
    let actual = pixel(client, server, destination_pixmap, 0, 0);
    assert_eq!(
        actual, expected,
        "{order:?} {context}: gradient state changed (pixel {actual:#010x})"
    );
}

fn rect_trap(left: i32, top: i32, right: i32, bottom: i32) -> Trap {
    Trap {
        top: top * ONE,
        bottom: bottom * ONE,
        left: (left * ONE, top * ONE, left * ONE, bottom * ONE),
        right: (right * ONE, top * ONE, right * ONE, bottom * ONE),
    }
}

fn create_gradient(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    xid: u32,
    p1: (i32, i32),
    p2: (i32, i32),
    stops: &[(i32, Color)],
) {
    client.send_and_pump(
        server,
        &render::create_linear_gradient(order, major, xid, p1, p2, stops),
    );
    assert!(
        !client.has_pending(),
        "{order:?} CreateLinearGradient answered with output"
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

fn draw_gradient_trap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    source: u32,
    destination: u32,
    src_x: i16,
    src_y: i16,
    trap: Trap,
) {
    draw_gradient_trap_op(
        client,
        server,
        order,
        major,
        render::OP_SRC,
        source,
        destination,
        src_x,
        src_y,
        trap,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_gradient_trap_op(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    op: u8,
    source: u32,
    destination: u32,
    src_x: i16,
    src_y: i16,
    trap: Trap,
) {
    client.send_and_pump(
        server,
        &render::trapezoids(
            order,
            major,
            op,
            source,
            destination,
            0,
            src_x,
            src_y,
            &[trap],
        ),
    );
    if client.has_pending() {
        let packet = client.packet();
        let error = crate::session::parse_error(client.order, &packet);
        panic!(
            "{order:?} Trapezoids answered with code {}/{}/{}",
            error.code, error.major, error.minor
        );
    }
}

/// Send a trapezoid draw without treating a queued DAMAGE event as an error.
#[allow(clippy::too_many_arguments)]
fn send_gradient_trap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    source: u32,
    destination: u32,
    src_x: i16,
    src_y: i16,
    trap: Trap,
) {
    client.send_and_pump(
        server,
        &render::trapezoids(
            order,
            major,
            render::OP_SRC,
            source,
            destination,
            0,
            src_x,
            src_y,
            &[trap],
        ),
    );
}

fn composite_src(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    source: u32,
    destination: u32,
    width: u16,
    height: u16,
) {
    client.send_and_pump(
        server,
        &render::composite(
            order,
            major,
            render::OP_SRC,
            source,
            0,
            destination,
            0,
            0,
            0,
            0,
            0,
            0,
            width,
            height,
        ),
    );
    assert!(
        !client.has_pending(),
        "{order:?} Composite answered with output"
    );
}

fn two_pixel_source(
    client: &mut Client,
    server: &mut Server,
    _order: Order,
    major: u8,
    pixmap: u32,
    picture: u32,
) {
    create_pixmap(client, server, 24, pixmap, 2, 1);
    pixmap_picture(
        client,
        server,
        major,
        pixmap,
        picture,
        render::FORMAT_XRGB24,
        0,
        &[],
    );
    fill(client, server, major, picture, red(), &[(0, 0, 1, 1)]);
    fill(client, server, major, picture, green(), &[(1, 0, 1, 1)]);
}

fn read_pair(client: &mut Client, server: &mut Server, drawable: u32) -> Result<[u32; 2], String> {
    Ok([
        pixel(client, server, drawable, 0, 0),
        pixel(client, server, drawable, 1, 0),
    ])
}

/// TC-106: bounded transforms are admitted at 0.6 and above, and every
/// ordered rejection leaves prior state and the connection intact (AC-63).
pub fn picture_transform__admits_bounded_subset_with_ordered_errors() -> Result<(), String> {
    // Version gates on fresh connections.
    for order in [Order::Le, Order::Be] {
        for (negotiated, admitted) in [
            (None, false),
            (Some(5), false),
            (Some(6), true),
            (Some(11), true),
        ] {
            let mut server = render_server();
            let (mut client, major, _) = attach(&mut server, order);
            let pixmap = client.xid(1);
            let picture = client.xid(2);
            create_pixmap(&mut client, &mut server, 32, pixmap, 1, 1);
            pixmap_picture(
                &mut client,
                &mut server,
                major,
                pixmap,
                picture,
                render::FORMAT_ARGB32,
                0,
                &[],
            );
            if let Some(minor) = negotiated {
                negotiate(&mut client, &mut server, order, major, minor);
            }
            let request =
                render::set_picture_transform(order, major, picture, matrix(ONE, ONE, 0, 0));
            if admitted {
                client.send_and_pump(&mut server, &request);
                ensure!(
                    !client.has_pending(),
                    "{order:?} identity transform at {negotiated:?} answered with output"
                );
            } else {
                let error = expect_error(&mut client, &mut server, &request);
                ensure!(
                    error.code == ERROR_BAD_REQUEST && error.minor == 28,
                    "{order:?} transform at {negotiated:?} answered {}",
                    error.code
                );
            }
        }
    }

    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, base) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);
        let pixmap = client.xid(1);
        let picture = client.xid(2);
        create_pixmap(&mut client, &mut server, 32, pixmap, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_ARGB32,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            red(),
            &[(0, 0, 2, 1)],
        );
        let before =
            crate::render_protocol::image(&mut client, &mut server, pixmap, 0, 0, 2, 1, u32::MAX);
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            picture,
            matrix(ONE, ONE, 0, 0),
        );
        let after =
            crate::render_protocol::image(&mut client, &mut server, pixmap, 0, 0, 2, 1, u32::MAX);
        ensure!(
            before.data == after.data,
            "{order:?} a transform success wrote drawable pixels"
        );

        let solid = client.xid(3);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, solid, red()),
        );
        ensure!(!client.has_pending(), "{order:?} CreateSolidFill answered");

        let mut foreign = Client::connect(&mut server, order);
        let foreign_picture = foreign.xid(2);
        pixmap_picture(
            &mut foreign,
            &mut server,
            major,
            pixmap,
            foreign_picture,
            render::FORMAT_ARGB32,
            0,
            &[],
        );

        // Framing wins over an invalid XID.
        let missing = client.xid(90);
        let short = Raw::new()
            .u8(major)
            .u8(28)
            .u16(order, 10)
            .u32(order, missing)
            .pad(32)
            .done();
        let error = expect_error(&mut client, &mut server, &short);
        ensure!(
            error.code == ERROR_BAD_LENGTH && error.minor == 28,
            "{order:?} a short transform frame answered {}",
            error.code
        );

        let rejections: [([i32; 9], u32, u8); 8] = [
            (matrix(ONE, ONE, 0, 0), missing, base + 1),
            (matrix(ONE, ONE, 0, 0), pixmap, base + 1),
            (matrix(ONE, ONE, 0, 0), foreign_picture, base + 1),
            (matrix(ONE, ONE, 0, 0), solid, ERROR_BAD_MATCH),
            (matrix(0, 0, 0, 0), solid, ERROR_BAD_MATCH),
            (matrix(2 * ONE, ONE, 0, 0), picture, ERROR_BAD_REQUEST),
            (
                [ONE, 1, 0, 0, ONE, 0, 0, 0, ONE],
                picture,
                ERROR_BAD_REQUEST,
            ),
            (matrix(0, 0, 0, 0), picture, ERROR_BAD_VALUE),
        ];
        for (matrix, target, expected) in rejections {
            let error = expect_error(
                &mut client,
                &mut server,
                &render::set_picture_transform(order, major, target, matrix),
            );
            ensure!(
                error.code == expected && error.minor == 28,
                "{order:?} transform rejection answered {}, expected {expected}",
                error.code
            );
        }
        // A bad XID wins over a nonsingular out-of-subset matrix.
        let error = expect_error(
            &mut client,
            &mut server,
            &render::set_picture_transform(order, major, missing, matrix(2 * ONE, ONE, 0, 0)),
        );
        ensure!(
            error.code == base + 1,
            "{order:?} bad XID with out-of-subset matrix answered {}",
            error.code
        );

        // Minor 31 stays excluded and claims no ID.
        let cursor = client.xid(50);
        let anim = Raw::new()
            .u8(major)
            .u8(31)
            .u16(order, 2)
            .u32(order, cursor)
            .done();
        let error = expect_error(&mut client, &mut server, &anim);
        ensure!(
            error.code == ERROR_BAD_REQUEST && error.minor == 31,
            "{order:?} CreateAnimCursor answered {}",
            error.code
        );
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, cursor, red()),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} CreateAnimCursor consumed the free cursor ID"
        );
        let reply = client.roundtrip(&mut server, &render::query_version(order, major, 0, 11));
        ensure!(
            render::parse_version(order, &reply).minor == 11,
            "{order:?} the connection did not answer after transform errors"
        );
    }
    Ok(())
}

/// TC-343: gradient creation admission, error precedence and free-XID reuse
/// (AC-63, C-64, C-70).
pub fn linear_gradient__creation_and_operand_errors_follow_the_contract() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // Before negotiation and at 0.10 the request is BadRequest.
        for negotiated in [None, Some(10)] {
            let mut server = render_server();
            let (mut client, major, _) = attach(&mut server, order);
            if let Some(minor) = negotiated {
                negotiate(&mut client, &mut server, order, major, minor);
            }
            let gradient = client.xid(1);
            let request = render::create_linear_gradient(
                order,
                major,
                gradient,
                (0, 0),
                (ONE, 0),
                &[(0, black()), (ONE, white())],
            );
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == ERROR_BAD_REQUEST && error.minor == 34,
                "{order:?} gradient at {negotiated:?} answered {}",
                error.code
            );
        }

        let mut server = server_with_extensions(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE);
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);
        let pixmap = client.xid(2);
        let picture = client.xid(3);
        create_pixmap(&mut client, &mut server, 32, pixmap, 1, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_ARGB32,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            red(),
            &[(0, 0, 1, 1)],
        );
        let monitor = client.xid(70);
        let damage_event = damage_monitor(&mut server, &mut client, order, pixmap, monitor);
        let before =
            crate::render_protocol::image(&mut client, &mut server, pixmap, 0, 0, 1, 1, u32::MAX);
        let gradient = client.xid(1);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            (0, 0),
            (ONE, 0),
            &[(0, black()), (ONE, white())],
        );
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} creating a gradient reported damage"
        );
        ensure!(
            crate::render_protocol::image(&mut client, &mut server, pixmap, 0, 0, 1, 1, u32::MAX)
                .data
                == before.data,
            "{order:?} creating a gradient wrote drawable pixels"
        );

        // An occupied XID wins over operand checks and reports no damage.
        let error = expect_error(
            &mut client,
            &mut server,
            &render::create_linear_gradient(
                order,
                major,
                gradient,
                (0, 0),
                (0, 0),
                &[(0, black()), (ONE, white())],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_ID_CHOICE,
            "{order:?} occupied gradient XID answered {}",
            error.code
        );
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} a rejected gradient creation reported damage"
        );
        ensure!(
            crate::render_protocol::image(&mut client, &mut server, pixmap, 0, 0, 1, 1, u32::MAX)
                .data
                == before.data,
            "{order:?} a rejected gradient creation wrote drawable pixels"
        );

        // A truncated stop payload is BadLength before operand checks.
        let truncated = Raw::new()
            .u8(major)
            .u8(34)
            .u16(order, 7)
            .u32(order, client.xid(60))
            .u32(order, 0)
            .u32(order, 0)
            .u32(order, ONE as u32)
            .u32(order, 0)
            .u32(order, 2)
            .done();
        let error = expect_error(&mut client, &mut server, &truncated);
        ensure!(
            error.code == ERROR_BAD_LENGTH && error.minor == 34,
            "{order:?} truncated gradient payload answered {}",
            error.code
        );

        let free = client.xid(61);
        let operand_cases: [((i32, i32), (i32, i32), Vec<(i32, Color)>, u8); 7] = [
            (
                (0, 0),
                (0, 0),
                vec![(0, black()), (ONE, white())],
                ERROR_BAD_VALUE,
            ),
            (
                (0, 0),
                (ONE, 0),
                vec![(-1, black()), (ONE, white())],
                ERROR_BAD_VALUE,
            ),
            (
                (0, 0),
                (ONE, 0),
                vec![(0, black()), (ONE + 1, white())],
                ERROR_BAD_VALUE,
            ),
            (
                (0, 0),
                (ONE, 0),
                vec![(ONE, black()), (0, white())],
                ERROR_BAD_VALUE,
            ),
            (
                (0, 0),
                (ONE, 0),
                vec![(0, black())],
                ERROR_BAD_IMPLEMENTATION,
            ),
            (
                (0, 0),
                (ONE, 0),
                vec![(0, black()), (HALF, white()), (ONE, black())],
                ERROR_BAD_IMPLEMENTATION,
            ),
            (
                (0, 0),
                (ONE, 0),
                vec![(HALF, black()), (HALF, white())],
                ERROR_BAD_VALUE,
            ),
        ];
        for (p1, p2, stops, expected) in operand_cases {
            let error = expect_error(
                &mut client,
                &mut server,
                &render::create_linear_gradient(order, major, free, p1, p2, &stops),
            );
            ensure!(
                error.code == expected && error.minor == 34,
                "{order:?} gradient operand rejection answered {}, expected {expected}",
                error.code
            );
        }
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} gradient operand rejections reported damage"
        );
        ensure!(
            crate::render_protocol::image(&mut client, &mut server, pixmap, 0, 0, 1, 1, u32::MAX)
                .data
                == before.data,
            "{order:?} gradient operand rejections wrote drawable pixels"
        );
        // Free-XID rejections leave the ID reusable.
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            free,
            (0, 0),
            (ONE, 0),
            &[(0, black()), (ONE, white())],
        );
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} reusing a rejected gradient XID reported damage"
        );
        // The same connection still draws with the admitted gradient and
        // reports that committed write to the monitor.
        send_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            picture,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        let written = drain_damage(&mut client, damage_event);
        ensure!(
            written
                .iter()
                .any(|event| event.drawable == pixmap && event.damage == monitor),
            "{order:?} a valid gradient draw reported no damage: {written:?}"
        );
        let channel = quantize(interpolate_straight(0, 0xFFFF, 1, 2));
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == argb(channel, channel, channel, 0xFF),
            "{order:?} the valid gradient draw pixel is {:#010x}",
            pixel(&mut client, &mut server, pixmap, 0, 0)
        );
        let reply = client.roundtrip(&mut server, &render::query_version(order, major, 0, 11));
        ensure!(
            render::parse_version(order, &reply).minor == 11,
            "{order:?} the connection did not answer after gradient errors"
        );
    }
    Ok(())
}

/// TC-344 and TC-345: gradient trapezoids follow C-69 registration, the
/// bounded transform, both filters, premultiplication and repeat (AC-66,
/// AC-68).
pub fn gradient_trapezoids__sample_registered_transformed_pixels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);
        let pixmap = client.xid(1);
        let destination = client.xid(2);
        create_pixmap(&mut client, &mut server, 32, pixmap, 128, 96);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            destination,
            render::FORMAT_ARGB32,
            0,
            &[],
        );

        // Identity transform: endpoints (0.5,0.5)->(2.5,0.5), black/white.
        let gradient = client.xid(3);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            (HALF, HALF),
            (5 * HALF, HALF),
            &[(0, black()), (ONE, white())],
        );
        draw_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            destination,
            0,
            0,
            rect_trap(0, 0, 4, 1),
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == argb(0, 0, 0, 0xFF),
            "{order:?} identity t=0 pixel is {:#010x}",
            pixel(&mut client, &mut server, pixmap, 0, 0)
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 2, 0) == argb(0xFF, 0xFF, 0xFF, 0xFF),
            "{order:?} identity t=1 pixel is {:#010x}",
            pixel(&mut client, &mut server, pixmap, 2, 0)
        );

        // Nearest vs bilinear at continuous source point (1,1): endpoints
        // (0,0)->(2,0), translation (0.5,0.5), black/white stops.
        let sampled = client.xid(4);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            sampled,
            (0, 0),
            (2 * ONE, 0),
            &[(0, black()), (ONE, white())],
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            sampled,
            matrix(ONE, ONE, HALF, HALF),
        );
        draw_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            sampled,
            destination,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        let nearest_red = quantize(0xBFFF);
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0)
                == argb(nearest_red, nearest_red, nearest_red, 0xFF),
            "{order:?} nearest sample is {:#010x}",
            pixel(&mut client, &mut server, pixmap, 0, 0)
        );
        client.send_and_pump(
            &mut server,
            &set_filter_request(order, major, sampled, b"bilinear", &[]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} gradient bilinear filter answered"
        );
        draw_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            sampled,
            destination,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        let bilinear_red = quantize(0x8000);
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0)
                == argb(bilinear_red, bilinear_red, bilinear_red, 0xFF),
            "{order:?} bilinear sample is {:#010x}",
            pixel(&mut client, &mut server, pixmap, 0, 0)
        );

        // Midpoint premultiplication: straight-channel interpolation followed
        // by premultiplication gives red 0x6000 and alpha 0xC000 at t=1/2.
        let midpoint = client.xid(5);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            midpoint,
            (0, 0),
            (ONE, 0),
            &[
                (
                    0,
                    Color {
                        red: 0xFFFF,
                        green: 0,
                        blue: 0,
                        alpha: 0x8000,
                    },
                ),
                (
                    ONE,
                    Color {
                        red: 0,
                        green: 0,
                        blue: 0,
                        alpha: 0xFFFF,
                    },
                ),
            ],
        );
        draw_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            midpoint,
            destination,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        let red16 = premultiply(
            interpolate_straight(0xFFFF, 0, 1, 2),
            interpolate_straight(0x8000, 0xFFFF, 1, 2),
        );
        let alpha16 = interpolate_straight(0x8000, 0xFFFF, 1, 2);
        ensure!(
            (red16, alpha16) == (0x6000, 0xC000),
            "{order:?} midpoint oracle gave {red16:#06x}/{alpha16:#06x}"
        );
        let expected_midpoint = argb(quantize(red16), 0, 0, quantize(alpha16));
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == expected_midpoint,
            "{order:?} midpoint pixel is {:#010x}, expected {expected_midpoint:#010x}",
            pixel(&mut client, &mut server, pixmap, 0, 0)
        );

        // t=-1: Pad clamps to opaque black, None stays transparent black,
        // distinguished with both Src and Over on a blue destination.
        let outside = client.xid(6);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            outside,
            (3 * HALF, HALF),
            (5 * HALF, HALF),
            &[(0, black()), (ONE, white())],
        );
        let paint_blue = |client: &mut Client, server: &mut Server| {
            fill(client, server, major, destination, blue(), &[(0, 0, 1, 1)]);
        };
        paint_blue(&mut client, &mut server);
        draw_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            outside,
            destination,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == 0,
            "{order:?} Repeat=None outside stop interval was not transparent"
        );
        paint_blue(&mut client, &mut server);
        draw_gradient_trap_op(
            &mut client,
            &mut server,
            order,
            major,
            render::OP_OVER,
            outside,
            destination,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == argb(0, 0, 0xFF, 0xFF),
            "{order:?} Over with Repeat=None changed the destination"
        );
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                outside,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_PAD,
                }],
            ),
        );
        ensure!(!client.has_pending(), "{order:?} Repeat=Pad answered");
        paint_blue(&mut client, &mut server);
        draw_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            outside,
            destination,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == argb(0, 0, 0, 0xFF),
            "{order:?} Repeat=Pad did not clamp to the first stop"
        );
        paint_blue(&mut client, &mut server);
        draw_gradient_trap_op(
            &mut client,
            &mut server,
            order,
            major,
            render::OP_OVER,
            outside,
            destination,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == argb(0, 0, 0, 0xFF),
            "{order:?} Over with Pad did not write the clamped stop"
        );

        // Captured vertical fixture: decode the recorded request bytes, then
        // apply C-69 registration before the transform. Registered
        // t=1008/1024 gives red 0xf6cf; omitting registration gives t=-656/1024
        // and Pad's clamped red 0xeded, which the draw must reject.
        let (fixture_p1, fixture_p2, fixture_stops) = decode_fixture_gradient();
        ensure!(
            fixture_p1 == (0, 16 * ONE) && fixture_p2 == (0, -16 * ONE),
            "{order:?} fixture endpoints decoded as {fixture_p1:?}/{fixture_p2:?}"
        );
        ensure!(
            fixture_stops.len() == 2
                && fixture_stops[0].0 == 0x1000
                && fixture_stops[1].0 == 0x10000,
            "{order:?} fixture stop positions are {fixture_stops:?}"
        );
        ensure!(
            (
                fixture_stops[0].1.red,
                fixture_stops[0].1.green,
                fixture_stops[0].1.blue,
                fixture_stops[0].1.alpha,
            ) == (0xeded, 0xebeb, 0xe9e9, 0xFFFF)
                && (
                    fixture_stops[1].1.red,
                    fixture_stops[1].1.green,
                    fixture_stops[1].1.blue,
                    fixture_stops[1].1.alpha,
                ) == (0xf6f6, 0xf5f5, 0xf4f4, 0xFFFF),
            "{order:?} fixture stop colors are {fixture_stops:?}"
        );
        let vertical = client.xid(7);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            vertical,
            fixture_p1,
            fixture_p2,
            &fixture_stops,
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            vertical,
            matrix(ONE, ONE, -165 * HALF, -53 * ONE),
        );
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                vertical,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_PAD,
                }],
            ),
        );
        ensure!(!client.has_pending(), "{order:?} vertical Pad answered");

        // The geometry independently gives (qx,qy)=(-43,-15.5) and t=1008/1024.
        let dy = i64::from(fixture_p2.1) - i64::from(fixture_p1.1);
        let qy = -31 * i64::from(HALF);
        let t_num = (qy - i64::from(fixture_p1.1)) * dy;
        let t_den = dy * dy;
        ensure!(
            t_num == 1008 * i64::from(ONE) * i64::from(ONE)
                && t_den == 1024 * i64::from(ONE) * i64::from(ONE),
            "{order:?} fixture geometry gave t={t_num}/{t_den}"
        );
        let registered = fixture_channels(&fixture_stops, 1008, 1024, true);
        ensure!(
            registered.0 == 0xf6cf,
            "{order:?} fixture registered red is {:#06x}",
            registered.0
        );
        let unregistered = fixture_channels(&fixture_stops, -656, 1024, true);
        ensure!(
            unregistered.0 == 0xeded,
            "{order:?} fixture unregistered red is {:#06x}",
            unregistered.0
        );
        draw_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            vertical,
            destination,
            39,
            36,
            rect_trap(120, 88, 122, 91),
        );
        let expected = argb(
            quantize(u32::from(registered.0)),
            quantize(u32::from(registered.1)),
            quantize(u32::from(registered.2)),
            0xFF,
        );
        let actual = pixel(&mut client, &mut server, pixmap, 120, 89);
        ensure!(
            actual == expected,
            "{order:?} registered vertical sample is {actual:#010x}, expected {expected:#010x}"
        );
        ensure!(
            actual != argb(quantize(u32::from(unregistered.0)), 0, 0, 0xFF),
            "{order:?} the vertical sample used the unregistered 0xeded path"
        );
    }
    Ok(())
}

/// TC-106 and AC-66: drawable transforms apply to sources and masks with
/// exact fixed-point mapping, source-clip suppression and repeat (AC-63).
pub fn drawable_transform__reflects_translates_and_clips_samples() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);
        let source = client.xid(1);
        let source_picture = client.xid(2);
        two_pixel_source(
            &mut client,
            &mut server,
            order,
            major,
            source,
            source_picture,
        );
        let destination = client.xid(3);
        let destination_picture = client.xid(4);
        create_pixmap(&mut client, &mut server, 24, destination, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            destination,
            destination_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        let composite = |client: &mut Client, server: &mut Server| {
            composite_src(
                client,
                server,
                order,
                major,
                source_picture,
                destination_picture,
                2,
                1,
            );
        };
        let expected_identity = [rgb(0xFF, 0, 0), rgb(0, 0xFF, 0)];
        let expected_reflected = [rgb(0, 0xFF, 0), rgb(0xFF, 0, 0)];

        composite(&mut client, &mut server);
        ensure!(
            read_pair(&mut client, &mut server, destination)? == expected_identity,
            "{order:?} identity source transform changed pixels"
        );

        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            source_picture,
            matrix(-ONE, ONE, 2 * ONE, 0),
        );
        composite(&mut client, &mut server);
        ensure!(
            read_pair(&mut client, &mut server, destination)? == expected_reflected,
            "{order:?} sx=-1,tx=2 did not reflect the source"
        );

        // A second Picture of the same drawable starts at identity.
        let second_picture = client.xid(5);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            source,
            second_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        composite_src(
            &mut client,
            &mut server,
            order,
            major,
            second_picture,
            destination_picture,
            2,
            1,
        );
        ensure!(
            read_pair(&mut client, &mut server, destination)? == expected_identity,
            "{order:?} a second Picture inherited the first transform"
        );

        // Explicit identity sets it back.
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            source_picture,
            matrix(ONE, ONE, 0, 0),
        );
        composite(&mut client, &mut server);
        ensure!(
            read_pair(&mut client, &mut server, destination)? == expected_identity,
            "{order:?} explicit identity did not reset the transform"
        );

        // Reusing a retired Picture ID starts at identity.
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            source_picture,
            matrix(-ONE, ONE, 2 * ONE, 0),
        );
        client.send_and_pump(
            &mut server,
            &render::free_picture(order, major, source_picture),
        );
        assert!(!client.has_pending(), "{order:?} FreePicture answered");
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            source,
            source_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        composite(&mut client, &mut server);
        ensure!(
            read_pair(&mut client, &mut server, destination)? == expected_identity,
            "{order:?} a reused Picture ID inherited the old transform"
        );

        // Fractional translation with Repeat=None then Normal.
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            source_picture,
            matrix(ONE, ONE, HALF, 0),
        );
        composite(&mut client, &mut server);
        ensure!(
            read_pair(&mut client, &mut server, destination)? == [rgb(0, 0xFF, 0), rgb(0, 0, 0)],
            "{order:?} tx=0.5 with Repeat=None gave {:?}",
            read_pair(&mut client, &mut server, destination)?
        );
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                source_picture,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_NORMAL,
                }],
            ),
        );
        ensure!(!client.has_pending(), "{order:?} Repeat=Normal answered");
        composite(&mut client, &mut server);
        ensure!(
            read_pair(&mut client, &mut server, destination)? == [rgb(0, 0xFF, 0), rgb(0xFF, 0, 0)],
            "{order:?} tx=0.5 with Repeat=Normal did not tile"
        );

        // Extreme raw translations must not wrap or clamp.
        for translation in [i32::MIN, i32::MAX] {
            set_transform(
                &mut client,
                &mut server,
                order,
                major,
                source_picture,
                matrix(ONE, ONE, translation, 0),
            );
            composite(&mut client, &mut server);
            ensure!(
                read_pair(&mut client, &mut server, destination)? == expected_identity,
                "{order:?} raw tx={translation} wrapped the mapped coordinate"
            );
        }

        // Source clip applies at the selected index before repeat; a clipped
        // sample suppresses the destination write.
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            source_picture,
            matrix(ONE, ONE, HALF, 0),
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(
                order,
                major,
                source_picture,
                0,
                0,
                &[(1, 0, 1, 1)],
            ),
        );
        ensure!(!client.has_pending(), "{order:?} source clip answered");
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            blue(),
            &[(0, 0, 2, 1)],
        );
        composite(&mut client, &mut server);
        ensure!(
            read_pair(&mut client, &mut server, destination)? == [rgb(0, 0xFF, 0), rgb(0, 0, 0xFF)],
            "{order:?} a clipped repeated sample overwrote the sentinel"
        );

        // Destination transform does not move destination coordinates.
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                source_picture,
                render::CP_CLIP_MASK,
                &[render::Attribute {
                    bit: render::CP_CLIP_MASK,
                    value: 0,
                }],
            ),
        );
        ensure!(!client.has_pending(), "{order:?} clip removal answered");
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            source_picture,
            matrix(ONE, ONE, 0, 0),
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            destination_picture,
            matrix(-ONE, ONE, 2 * ONE, 0),
        );
        composite(&mut client, &mut server);
        ensure!(
            read_pair(&mut client, &mut server, destination)? == expected_identity,
            "{order:?} a destination transform moved destination coordinates"
        );

        // A reflected A8 mask [0,255] under Over on blue gives [red, blue].
        let mask = client.xid(6);
        let mask_picture = client.xid(7);
        create_pixmap(&mut client, &mut server, 8, mask, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            mask,
            mask_picture,
            render::FORMAT_A8,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            mask_picture,
            white(),
            &[(1, 0, 1, 1)],
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            mask_picture,
            matrix(-ONE, ONE, 2 * ONE, 0),
        );
        let solid = client.xid(8);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, solid, red()),
        );
        ensure!(!client.has_pending(), "{order:?} CreateSolidFill answered");
        let dest32 = client.xid(9);
        let dest32_picture = client.xid(10);
        create_pixmap(&mut client, &mut server, 32, dest32, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            dest32,
            dest32_picture,
            render::FORMAT_ARGB32,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            dest32_picture,
            blue(),
            &[(0, 0, 2, 1)],
        );
        client.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_OVER,
                solid,
                mask_picture,
                dest32_picture,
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
        ensure!(!client.has_pending(), "{order:?} masked Over answered");
        ensure!(
            pixel(&mut client, &mut server, dest32, 0, 0) == argb(0xFF, 0, 0, 0xFF)
                && pixel(&mut client, &mut server, dest32, 1, 0) == argb(0, 0, 0xFF, 0xFF),
            "{order:?} reflected A8 mask did not give [red, blue]"
        );
    }
    Ok(())
}

/// TC-344 drawable subcase: the bounded transform moves the centered sample
/// point once, `bilinear` blends the four centered taps with clip and repeat
/// applied per tap, and the same rule filters an A8 mask (C-67, C-69, C-204).
pub fn drawable_bilinear__samples_four_centered_taps() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);

        let source = client.xid(1);
        let source_picture = client.xid(2);
        create_pixmap(&mut client, &mut server, 24, source, 3, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            source,
            source_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            source_picture,
            red(),
            &[(0, 0, 1, 1)],
        );
        fill(
            &mut client,
            &mut server,
            major,
            source_picture,
            green(),
            &[(1, 0, 1, 1)],
        );
        fill(
            &mut client,
            &mut server,
            major,
            source_picture,
            blue(),
            &[(2, 0, 1, 1)],
        );

        let destination = client.xid(3);
        let destination_picture = client.xid(4);
        create_pixmap(&mut client, &mut server, 24, destination, 1, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            destination,
            destination_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        let composite =
            |client: &mut Client, server: &mut Server, op: u8, src: u32, mask: u32, dst: u32| {
                client.send_and_pump(
                    server,
                    &render::composite(order, major, op, src, mask, dst, 0, 0, 0, 0, 0, 0, 1, 1),
                );
                assert!(
                    !client.has_pending(),
                    "{order:?} Composite answered with output"
                );
            };
        let expect = |client: &mut Client,
                      server: &mut Server,
                      expected: u32,
                      context: &str|
         -> Result<(), String> {
            let actual = pixel(client, server, destination, 0, 0);
            ensure!(
                actual == expected,
                "{order:?} {context} gave {actual:#010x}"
            );
            Ok(())
        };
        let set_filter = |client: &mut Client, server: &mut Server, picture: u32, name: &[u8]| {
            client.send_and_pump(
                server,
                &set_filter_request(order, major, picture, name, &[]),
            );
            assert!(
                !client.has_pending(),
                "{order:?} SetPictureFilter({name:?}) answered with output"
            );
        };

        // Identity registration and default `nearest` select the center (0,0).
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            green(),
            &[(0, 0, 1, 1)],
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
        );
        expect(&mut client, &mut server, rgb(0xFF, 0, 0), "default nearest")?;
        // `bilinear` with identity keeps the (0,0) tap weight at one.
        set_filter(&mut client, &mut server, source_picture, b"bilinear");
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            blue(),
            &[(0, 0, 1, 1)],
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(0xFF, 0, 0),
            "bilinear at identity",
        )?;

        // tx=0.5 moves the transformed sample point to (1.0,0.5).
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            source_picture,
            matrix(ONE, ONE, HALF, 0),
        );
        set_filter(&mut client, &mut server, source_picture, b"nearest");
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(0, 0xFF, 0),
            "tx=0.5 nearest selects (1,0)",
        )?;
        set_filter(&mut client, &mut server, source_picture, b"bilinear");
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(quantize(0x8000), quantize(0x8000), 0),
            "tx=0.5 bilinear blends (0,0) and (1,0)",
        )?;

        // tx=2.5 moves the sample point to (3.0,0.5): taps (2,0) and (3,0).
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            source_picture,
            matrix(ONE, ONE, 5 * HALF, 0),
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(0, 0, quantize(0x8000)),
            "tx=2.5 bilinear with Repeat=None",
        )?;
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                source_picture,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_NORMAL,
                }],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} source Repeat=Normal answered"
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(quantize(0x8000), 0, quantize(0x8000)),
            "tx=2.5 bilinear with Repeat=Normal wraps tap (3,0)",
        )?;
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                source_picture,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_NONE,
                }],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} source Repeat=None answered"
        );

        // A source clip that excludes tap (1,0) suppresses the whole write.
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            source_picture,
            matrix(ONE, ONE, HALF, 0),
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(
                order,
                major,
                source_picture,
                0,
                0,
                &[(0, 0, 1, 1)],
            ),
        );
        ensure!(!client.has_pending(), "{order:?} source clip answered");
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            green(),
            &[(0, 0, 1, 1)],
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            source_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(0, 0xFF, 0),
            "a clipped bilinear tap suppresses the write",
        )?;

        // A window source treats Repeat=Normal as None.
        let window = client.xid(9);
        let window_picture = client.xid(10);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                3,
                1,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        ensure!(!client.has_pending(), "{order:?} CreateWindow answered");
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        ensure!(!client.has_pending(), "{order:?} MapWindow answered");
        for (index, value) in [0x00FF_0000u32, 0x0000_FF00, 0x0000_00FF]
            .into_iter()
            .enumerate()
        {
            let gc = client.xid(16 + index as u32);
            client.send_and_pump(
                &mut server,
                &core_wire::create_gc(order, gc, window, core_wire::GC_FOREGROUND, &[value]),
            );
            ensure!(!client.has_pending(), "{order:?} window GC answered");
            client.send_and_pump(
                &mut server,
                &core_wire::poly_fill_rectangles(order, window, gc, &[(index as i16, 0, 1, 1)]),
            );
            ensure!(!client.has_pending(), "{order:?} window fill answered");
        }
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            window,
            window_picture,
            render::FORMAT_XRGB24,
            render::CP_REPEAT,
            &[render::Attribute {
                bit: render::CP_REPEAT,
                value: render::REPEAT_NORMAL,
            }],
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            window_picture,
            matrix(ONE, ONE, 5 * HALF, 0),
        );
        set_filter(&mut client, &mut server, window_picture, b"bilinear");
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            green(),
            &[(0, 0, 1, 1)],
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            window_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(0, 0, quantize(0x8000)),
            "a window source does not tile under Repeat=Normal",
        )?;

        // Mask sampling uses the same four-tap rule and filter state.
        let mask_source = client.xid(30);
        let mask_source_picture = client.xid(31);
        create_pixmap(&mut client, &mut server, 24, mask_source, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            mask_source,
            mask_source_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            mask_source_picture,
            red(),
            &[(0, 0, 2, 1)],
        );
        let mask = client.xid(32);
        let mask_picture = client.xid(33);
        create_pixmap(&mut client, &mut server, 8, mask, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            mask,
            mask_picture,
            render::FORMAT_A8,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            mask_picture,
            Color {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(0, 0, 1, 1)],
        );
        fill(
            &mut client,
            &mut server,
            major,
            mask_picture,
            Color {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0x8080,
            },
            &[(1, 0, 1, 1)],
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            mask_picture,
            matrix(ONE, ONE, HALF, 0),
        );
        for (filter, expected) in [(b"nearest".as_slice(), 128u8), (b"bilinear", 192)] {
            set_filter(&mut client, &mut server, mask_picture, filter);
            fill(
                &mut client,
                &mut server,
                major,
                destination_picture,
                black(),
                &[(0, 0, 1, 1)],
            );
            composite(
                &mut client,
                &mut server,
                render::OP_OVER,
                mask_source_picture,
                mask_picture,
                destination_picture,
            );
            expect(
                &mut client,
                &mut server,
                rgb(expected, 0, 0),
                "mask sampling",
            )?;
        }

        // Nonzero vertical weights on both rows; dropping the bottom row
        // would leave blue at zero.
        let four = client.xid(40);
        let four_picture = client.xid(41);
        create_pixmap(&mut client, &mut server, 24, four, 2, 2);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            four,
            four_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            four_picture,
            red(),
            &[(0, 0, 1, 1)],
        );
        fill(
            &mut client,
            &mut server,
            major,
            four_picture,
            green(),
            &[(1, 0, 1, 1)],
        );
        fill(
            &mut client,
            &mut server,
            major,
            four_picture,
            blue(),
            &[(0, 1, 1, 1)],
        );
        fill(
            &mut client,
            &mut server,
            major,
            four_picture,
            white(),
            &[(1, 1, 1, 1)],
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            four_picture,
            matrix(ONE, ONE, HALF, HALF),
        );
        set_filter(&mut client, &mut server, four_picture, b"bilinear");
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            green(),
            &[(0, 0, 1, 1)],
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            four_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(128, 128, 128),
            "four-tap bilinear blends both rows and columns",
        )?;
        // A clip that excludes a non-primary tap suppresses the write even
        // when tap (1,1) survives.
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(order, major, four_picture, 0, 0, &[(1, 1, 1, 1)]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the non-primary clip answered"
        );
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            green(),
            &[(0, 0, 1, 1)],
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            four_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(0, 0xFF, 0),
            "a clip excluding a non-primary bilinear tap suppresses the write",
        )?;

        // The four-tap sum reaches the destination code in one rounding: a
        // red tap at code 1 weighted by 32898/65536 under an A8 mask of code
        // 254 rounds to 1, where rounding the 16-bit sample first gives 0.
        let single = client.xid(42);
        let single_picture = client.xid(43);
        create_pixmap(&mut client, &mut server, 24, single, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            single,
            single_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            single_picture,
            black(),
            &[(0, 0, 1, 1)],
        );
        fill(
            &mut client,
            &mut server,
            major,
            single_picture,
            opaque(0x0101, 0, 0),
            &[(1, 0, 1, 1)],
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            single_picture,
            matrix(ONE, ONE, 32898, 0),
        );
        set_filter(&mut client, &mut server, single_picture, b"bilinear");
        let rounding_mask = client.xid(44);
        let rounding_mask_picture = client.xid(45);
        create_pixmap(&mut client, &mut server, 8, rounding_mask, 2, 2);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            rounding_mask,
            rounding_mask_picture,
            render::FORMAT_A8,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            rounding_mask_picture,
            Color {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 65278,
            },
            &[(0, 0, 2, 2)],
        );
        set_filter(&mut client, &mut server, rounding_mask_picture, b"bilinear");
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            black(),
            &[(0, 0, 1, 1)],
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            single_picture,
            rounding_mask_picture,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(1, 0, 0),
            "the bilinear sum rounds once into the destination code",
        )?;
    }
    Ok(())
}

/// TC-344 drawable subcase: a bilinear tap is clipped at its original source
/// coordinate before Repeat; wrapping cannot move it into the clip
/// (C-65–C-69).
pub fn drawable_bilinear__clips_the_original_tap() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);
        let destination = client.xid(1);
        let destination_picture = client.xid(2);
        create_pixmap(&mut client, &mut server, 24, destination, 1, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            destination,
            destination_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        let composite =
            |client: &mut Client, server: &mut Server, op: u8, src: u32, mask: u32, dst: u32| {
                client.send_and_pump(
                    server,
                    &render::composite(order, major, op, src, mask, dst, 0, 0, 0, 0, 0, 0, 1, 1),
                );
                assert!(!client.has_pending(), "{order:?} Composite answered");
            };
        let expect = |client: &mut Client,
                      server: &mut Server,
                      expected: u32,
                      context: &str|
         -> Result<(), String> {
            let actual = pixel(client, server, destination, 0, 0);
            ensure!(
                actual == expected,
                "{order:?} {context} gave {actual:#010x}"
            );
            Ok(())
        };
        // Clip is evaluated at the original tap coordinates before Repeat:
        // tap x=2 is outside the clip but would wrap to x=0 inside it.
        let wrap_source = client.xid(50);
        let wrap_picture = client.xid(51);
        create_pixmap(&mut client, &mut server, 24, wrap_source, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            wrap_source,
            wrap_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            wrap_picture,
            red(),
            &[(0, 0, 1, 1)],
        );
        fill(
            &mut client,
            &mut server,
            major,
            wrap_picture,
            green(),
            &[(1, 0, 1, 1)],
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            wrap_picture,
            matrix(ONE, ONE, 3 * HALF, 0),
        );
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                wrap_picture,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_NORMAL,
                }],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the wrap source Repeat=Normal answered"
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(order, major, wrap_picture, 0, 0, &[(0, 0, 2, 1)]),
        );
        ensure!(!client.has_pending(), "{order:?} the wrap clip answered");
        client.send_and_pump(
            &mut server,
            &set_filter_request(order, major, wrap_picture, b"bilinear", &[]),
        );
        assert!(!client.has_pending(), "{order:?} the wrap filter answered");
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            blue(),
            &[(0, 0, 1, 1)],
        );
        composite(
            &mut client,
            &mut server,
            render::OP_SRC,
            wrap_picture,
            0,
            destination_picture,
        );
        expect(
            &mut client,
            &mut server,
            rgb(0, 0, 0xFF),
            "a wrapped tap outside the original source clip suppresses the write",
        )?;
    }
    Ok(())
}

/// TC-346: gradient filters, ChangePicture masks and the same-Picture request
/// order (AC-69).
pub fn gradient_filters_and_attributes__follow_the_gradient_matrix() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, base) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);
        let pixmap = client.xid(1);
        let drawable = client.xid(2);
        create_pixmap(&mut client, &mut server, 32, pixmap, 4, 4);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            drawable,
            render::FORMAT_ARGB32,
            0,
            &[],
        );
        let solid = client.xid(3);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, solid, red()),
        );
        ensure!(!client.has_pending(), "{order:?} solid answered");
        let gradient = client.xid(4);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            // Outside the stop interval at destination pixel (0,0): the
            // probe distinguishes Pad (opaque black) from None (transparent).
            (3 * HALF, 0),
            (5 * HALF, 0),
            &[(0, black()), (ONE, white())],
        );

        // Filter matrix.
        for (picture, name, values, expected) in [
            (drawable, b"nearest".as_slice(), vec![], 0u8),
            (drawable, b"bilinear".as_slice(), vec![], 0),
            (drawable, b"linear".as_slice(), vec![], ERROR_BAD_MATCH),
            (drawable, b"nearest".as_slice(), vec![1], ERROR_BAD_MATCH),
            (gradient, b"nearest".as_slice(), vec![], 0),
            (gradient, b"bilinear".as_slice(), vec![], 0),
            (gradient, b"linear".as_slice(), vec![], ERROR_BAD_MATCH),
            (gradient, b"bilinear".as_slice(), vec![1], ERROR_BAD_MATCH),
            (solid, b"nearest".as_slice(), vec![], ERROR_BAD_MATCH),
            (solid, b"bilinear".as_slice(), vec![], ERROR_BAD_MATCH),
        ] {
            let request = set_filter_request(order, major, picture, name, &values);
            if expected == 0 {
                client.send_and_pump(&mut server, &request);
                ensure!(
                    !client.has_pending(),
                    "{order:?} SetPictureFilter({name:?}) on {picture:#x} answered"
                );
            } else {
                let error = expect_error(&mut client, &mut server, &request);
                ensure!(
                    error.code == expected,
                    "{order:?} SetPictureFilter({name:?}) answered {}",
                    error.code
                );
            }
        }

        // Gradient ChangePicture matrix.
        let mask_cases: [(u32, Vec<(u32, u32)>, u8); 8] = [
            (0, vec![], 0),
            (
                render::CP_REPEAT,
                vec![(render::CP_REPEAT, render::REPEAT_NONE)],
                0,
            ),
            (
                render::CP_REPEAT,
                vec![(render::CP_REPEAT, render::REPEAT_PAD)],
                0,
            ),
            (
                render::CP_REPEAT,
                vec![(render::CP_REPEAT, render::REPEAT_NORMAL)],
                ERROR_BAD_MATCH,
            ),
            (
                render::CP_REPEAT,
                vec![(render::CP_REPEAT, render::REPEAT_REFLECT)],
                ERROR_BAD_MATCH,
            ),
            (
                render::CP_CLIP_MASK,
                vec![(render::CP_CLIP_MASK, 0)],
                ERROR_BAD_MATCH,
            ),
            (
                render::CP_REPEAT | render::CP_CLIP_MASK,
                vec![(render::CP_REPEAT, 0), (render::CP_CLIP_MASK, 0)],
                ERROR_BAD_MATCH,
            ),
            (1 << 13, vec![], ERROR_BAD_VALUE),
        ];
        for (mask, values, expected) in mask_cases {
            let attributes: Vec<render::Attribute> = values
                .iter()
                .map(|(bit, value)| render::Attribute {
                    bit: *bit,
                    value: *value,
                })
                .collect();
            let request = render::change_picture(order, major, gradient, mask, &attributes);
            if expected == 0 {
                client.send_and_pump(&mut server, &request);
                ensure!(
                    !client.has_pending(),
                    "{order:?} gradient ChangePicture mask {mask:#x} answered"
                );
            } else {
                let error = expect_error(&mut client, &mut server, &request);
                ensure!(
                    error.code == expected,
                    "{order:?} gradient ChangePicture mask {mask:#x} answered {}",
                    error.code
                );
                probe_gradient_pad(
                    &mut client,
                    &mut server,
                    order,
                    major,
                    gradient,
                    drawable,
                    pixmap,
                    argb(0, 0, 0, 0xFF),
                    &format!("after rejected ChangePicture mask {mask:#x}"),
                );
            }
        }
        // Unknown bit combined with Repeat is still BadValue.
        let combined = render::change_picture(
            order,
            major,
            gradient,
            render::CP_REPEAT | (1 << 13),
            &[render::Attribute {
                bit: render::CP_REPEAT,
                value: render::REPEAT_NONE,
            }],
        );
        let error = expect_error(&mut client, &mut server, &combined);
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} Repeat plus unknown bit answered {}",
            error.code
        );
        probe_gradient_pad(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            drawable,
            pixmap,
            argb(0, 0, 0, 0xFF),
            "after Repeat plus unknown bit",
        );

        // A rejected Normal repeat preserves the earlier Pad attribute.
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                gradient,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_PAD,
                }],
            ),
        );
        ensure!(!client.has_pending(), "{order:?} gradient Pad answered");
        probe_gradient_pad(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            drawable,
            pixmap,
            argb(0, 0, 0, 0xFF),
            "after Repeat=Pad",
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &render::change_picture(
                order,
                major,
                gradient,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_NORMAL,
                }],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} Normal repeat answered {}",
            error.code
        );
        probe_gradient_pad(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            drawable,
            pixmap,
            argb(0, 0, 0, 0xFF),
            "after rejected Normal repeat",
        );
        // Same-Picture order 34 -> 28 -> 30 bilinear -> 5 Pad -> 10 traps.
        let ordered = client.xid(5);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            ordered,
            (0, 0),
            (2 * ONE, 0),
            &[(0, black()), (ONE, white())],
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            ordered,
            matrix(ONE, ONE, HALF, HALF),
        );
        client.send_and_pump(
            &mut server,
            &set_filter_request(order, major, ordered, b"bilinear", &[]),
        );
        ensure!(!client.has_pending(), "{order:?} ordered bilinear answered");
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                ordered,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_PAD,
                }],
            ),
        );
        ensure!(!client.has_pending(), "{order:?} ordered Pad answered");
        draw_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            ordered,
            drawable,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        let bilinear_red = quantize(0x8000);
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0)
                == argb(bilinear_red, bilinear_red, bilinear_red, 0xFF),
            "{order:?} ordered gradient draw is {:#010x}",
            pixel(&mut client, &mut server, pixmap, 0, 0)
        );

        // Foreign and absent pictures still return the Picture error.
        let mut foreign = Client::connect(&mut server, order);
        let foreign_gradient = foreign.xid(9);
        negotiate(&mut foreign, &mut server, order, major, 11);
        create_gradient(
            &mut foreign,
            &mut server,
            order,
            major,
            foreign_gradient,
            (0, 0),
            (ONE, 0),
            &[(0, black()), (ONE, white())],
        );
        let absent = client.xid(91);
        for (request, expected) in [
            (
                set_filter_request(order, major, absent, b"nearest", &[]),
                base + 1,
            ),
            (
                set_filter_request(order, major, foreign_gradient, b"nearest", &[]),
                base + 1,
            ),
            (
                render::change_picture(
                    order,
                    major,
                    absent,
                    render::CP_REPEAT,
                    &[render::Attribute {
                        bit: render::CP_REPEAT,
                        value: 0,
                    }],
                ),
                base + 1,
            ),
            (
                render::change_picture(
                    order,
                    major,
                    foreign_gradient,
                    render::CP_REPEAT,
                    &[render::Attribute {
                        bit: render::CP_REPEAT,
                        value: 0,
                    }],
                ),
                base + 1,
            ),
        ] {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == expected,
                "{order:?} absent/foreign gradient request answered {}",
                error.code
            );
        }
    }
    Ok(())
}

fn set_filter_request(
    order: Order,
    major: u8,
    picture: u32,
    name: &[u8],
    values: &[u32],
) -> Vec<u8> {
    let name_pad = (4 - name.len() % 4) % 4;
    let units = 3 + (name.len() + name_pad) as u16 / 4 + values.len() as u16;
    let mut raw = Raw::new()
        .u8(major)
        .u8(30)
        .u16(order, units)
        .u32(order, picture)
        .u16(order, name.len() as u16)
        .pad(2)
        .raw(name)
        .pad(name_pad);
    for value in values {
        raw = raw.u32(order, *value);
    }
    raw.done()
}

/// TC-347: gradient and transform errors preserve resources, attributes,
/// pixels and damage, and free IDs can be reused (AC-72, C-64, C-66, C-209).
pub fn gradient_errors__preserve_state_and_allow_reuse() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE);
        let (mut client, major, base) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);
        let pixmap = client.xid(1);
        let destination = client.xid(2);
        create_pixmap(&mut client, &mut server, 32, pixmap, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            destination,
            render::FORMAT_ARGB32,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            destination,
            blue(),
            &[(0, 0, 2, 1)],
        );
        let monitor = client.xid(70);
        let damage_event = damage_monitor(&mut server, &mut client, order, pixmap, monitor);
        let gradient = client.xid(3);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            (0, 0),
            (2 * ONE, 0),
            &[(0, black()), (ONE, white())],
        );
        let solid = client.xid(4);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, solid, red()),
        );
        ensure!(!client.has_pending(), "{order:?} solid answered");

        // Singular and out-of-subset transforms on the gradient Picture.
        for (matrix, expected) in [
            (matrix(0, 0, 0, 0), ERROR_BAD_VALUE),
            (matrix(2 * ONE, ONE, 0, 0), ERROR_BAD_REQUEST),
        ] {
            let error = expect_error(
                &mut client,
                &mut server,
                &render::set_picture_transform(order, major, gradient, matrix),
            );
            ensure!(
                error.code == expected,
                "{order:?} gradient transform rejection answered {}",
                error.code
            );
        }
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} gradient transform rejections reported damage"
        );
        // A live caller-owned set keeps the gradient-role rule, not set
        // resolution, as the first failure for 32-bit glyph composition.
        let glyphset = client.xid(72);
        client.send_and_pump(
            &mut server,
            &glyph_wire::create_glyph_set(order, major, glyphset, render::FORMAT_A8),
        );
        ensure!(!client.has_pending(), "{order:?} CreateGlyphSet answered");

        let before =
            crate::render_protocol::image(&mut client, &mut server, pixmap, 0, 0, 2, 1, u32::MAX);
        // Forbidden gradient roles.
        // ADR-019 admits the no-mask gradient source; every other gradient
        // role stays forbidden.
        let forbidden: [(&str, Vec<u8>); 9] = [
            (
                "Composite mask",
                render::composite(
                    order,
                    major,
                    render::OP_SRC,
                    solid,
                    gradient,
                    destination,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    1,
                ),
            ),
            (
                "Composite destination",
                render::composite(
                    order,
                    major,
                    render::OP_SRC,
                    solid,
                    0,
                    gradient,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    2,
                    1,
                ),
            ),
            (
                "FillRectangles destination",
                render::fill_rectangles(
                    order,
                    major,
                    render::OP_SRC,
                    gradient,
                    red(),
                    &[(0, 0, 1, 1)],
                ),
            ),
            (
                "Trapezoids destination",
                render::trapezoids(
                    order,
                    major,
                    render::OP_SRC,
                    solid,
                    gradient,
                    0,
                    0,
                    0,
                    &[rect_trap(0, 0, 1, 1)],
                ),
            ),
            (
                "SetPictureClipRectangles",
                render::set_picture_clip_rectangles(order, major, gradient, 0, 0, &[(0, 0, 1, 1)]),
            ),
            (
                "CompositeGlyphs8 source",
                glyph_wire::composite_glyphs(
                    order,
                    major,
                    23,
                    render::OP_OVER,
                    gradient,
                    destination,
                    0,
                    0,
                    0,
                    0,
                    &[],
                ),
            ),
            (
                "CompositeGlyphs16 destination",
                glyph_wire::composite_glyphs(
                    order,
                    major,
                    24,
                    render::OP_OVER,
                    solid,
                    gradient,
                    0,
                    0,
                    0,
                    0,
                    &[],
                ),
            ),
            (
                "CompositeGlyphs32 source",
                glyph_wire::composite_glyphs(
                    order,
                    major,
                    25,
                    render::OP_OVER,
                    gradient,
                    destination,
                    0,
                    glyphset,
                    0,
                    0,
                    &[],
                ),
            ),
            (
                "CompositeGlyphs32 destination",
                glyph_wire::composite_glyphs(
                    order,
                    major,
                    25,
                    render::OP_OVER,
                    solid,
                    gradient,
                    0,
                    glyphset,
                    0,
                    0,
                    &[],
                ),
            ),
        ];
        for (name, request) in forbidden {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == ERROR_BAD_MATCH,
                "{order:?} {name} answered {}",
                error.code
            );
        }
        // CreateCursor source gradient is also BadMatch.
        let cursor = client.xid(71);
        let cursor_request = Raw::new()
            .u8(major)
            .u8(27)
            .u16(order, 4)
            .u32(order, cursor)
            .u32(order, gradient)
            .u16(order, 0)
            .u16(order, 0)
            .done();
        let error = expect_error(&mut client, &mut server, &cursor_request);
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} CreateCursor from gradient answered {}",
            error.code
        );

        let after =
            crate::render_protocol::image(&mut client, &mut server, pixmap, 0, 0, 2, 1, u32::MAX);
        ensure!(
            before.data == after.data,
            "{order:?} rejected gradient roles changed destination pixels"
        );
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} rejected gradient roles reported damage"
        );

        // The gradient still draws with its defaults after all rejections, and
        // the monitor sees that committed write.
        send_gradient_trap(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            destination,
            0,
            0,
            rect_trap(0, 0, 1, 1),
        );
        let written = drain_damage(&mut client, damage_event);
        ensure!(
            written
                .iter()
                .any(|event| event.drawable == pixmap && event.damage == monitor),
            "{order:?} a valid gradient draw after rejections reported no damage: {written:?}"
        );
        let default_channel = quantize(interpolate_straight(0, 0xFFFF, 1, 4));
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0)
                == argb(default_channel, default_channel, default_channel, 0xFF),
            "{order:?} gradient attributes changed after rejected requests"
        );

        // Freeing the gradient and reusing its ID starts at protocol defaults.
        client.send_and_pump(&mut server, &render::free_picture(order, major, gradient));
        ensure!(!client.has_pending(), "{order:?} FreePicture answered");
        let error = expect_error(
            &mut client,
            &mut server,
            &set_filter_request(order, major, gradient, b"nearest", &[]),
        );
        ensure!(
            error.code == base + 1,
            "{order:?} a freed gradient answered {}",
            error.code
        );
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            (0, 0),
            (ONE, 0),
            &[(0, black()), (ONE, white())],
        );
        let reply = client.roundtrip(&mut server, &render::query_version(order, major, 0, 11));
        ensure!(
            render::parse_version(order, &reply).minor == 11,
            "{order:?} the connection did not answer after gradient errors"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ADR-019: the gradient `Composite` source. Expectations below are derived from
// C-64/C-67/C-69 with exact rational arithmetic, never from the renderer.
// ---------------------------------------------------------------------------

/// Floor a raw 16.16 coordinate to its pixel index, without wrapping.
fn sample_index(value: i128) -> i64 {
    i64::try_from(value.div_euclid(65_536)).expect("sample index fits i64")
}

/// Premultiplied 16-bit sample at the center of virtual pixel `(i, j)`, under
/// `Repeat` (C-69).
fn gradient_tap(
    stops: &[(i32, Color)],
    p1: (i32, i32),
    p2: (i32, i32),
    i: i64,
    j: i64,
    pad: bool,
) -> [i128; 4] {
    let qx = i128::from(i) * 65_536 + 32_768;
    let qy = i128::from(j) * 65_536 + 32_768;
    let dx = i128::from(p2.0) - i128::from(p1.0);
    let dy = i128::from(p2.1) - i128::from(p1.1);
    let denominator = dx * dx + dy * dy;
    let parameter = ((qx - i128::from(p1.0)) * dx + (qy - i128::from(p1.1)) * dy) * 65_536;
    let first = i128::from(stops[0].0);
    let last = i128::from(stops[1].0);
    let clamped = if parameter < first * denominator {
        if !pad {
            return [0; 4];
        }
        first * denominator
    } else if parameter > last * denominator {
        if !pad {
            return [0; 4];
        }
        last * denominator
    } else {
        parameter
    };
    let span_num = clamped - first * denominator;
    let span_den = (last - first) * denominator;
    let interpolate = |low: u16, high: u16| -> i128 {
        (i128::from(low) * (span_den - span_num) + i128::from(high) * span_num + span_den / 2)
            / span_den
    };
    let alpha = interpolate(stops[0].1.alpha, stops[1].1.alpha);
    let premultiply = |channel: i128| (channel * alpha + 32_767) / 65_535;
    [
        premultiply(interpolate(stops[0].1.red, stops[1].1.red)),
        premultiply(interpolate(stops[0].1.green, stops[1].1.green)),
        premultiply(interpolate(stops[0].1.blue, stops[1].1.blue)),
        alpha,
    ]
}

/// One destination pixel of an admitted gradient `Composite`: C-67 rectangle
/// registration, the C-65 transform once, then the C-69 tap rule.
#[allow(clippy::too_many_arguments)]
fn gradient_composite_sample(
    stops: &[(i32, Color)],
    p1: (i32, i32),
    p2: (i32, i32),
    picture: [i32; 9],
    src: (i16, i16),
    dst: (i16, i16),
    ix: i32,
    iy: i32,
    bilinear: bool,
    pad: bool,
) -> [i128; 4] {
    let ux = (i128::from(src.0) + i128::from(ix) - i128::from(dst.0)) * 65_536 + 32_768;
    let uy = (i128::from(src.1) + i128::from(iy) - i128::from(dst.1)) * 65_536 + 32_768;
    // C-65 stores the matrix in 16.16: the admitted scale is `±65536` for `±1`.
    let x = i128::from(picture[0]) / 65_536 * ux + i128::from(picture[2]);
    let y = i128::from(picture[4]) / 65_536 * uy + i128::from(picture[5]);
    if !bilinear {
        return gradient_tap(stops, p1, p2, sample_index(x), sample_index(y), pad);
    }
    let u = x - 32_768;
    let v = y - 32_768;
    let i = sample_index(u);
    let j = sample_index(v);
    let fx = u - i128::from(i) * 65_536;
    let fy = v - i128::from(j) * 65_536;
    let taps = [
        (
            gradient_tap(stops, p1, p2, i, j, pad),
            (65_536 - fx) * (65_536 - fy),
        ),
        (
            gradient_tap(stops, p1, p2, i + 1, j, pad),
            fx * (65_536 - fy),
        ),
        (
            gradient_tap(stops, p1, p2, i, j + 1, pad),
            (65_536 - fx) * fy,
        ),
        (gradient_tap(stops, p1, p2, i + 1, j + 1, pad), fx * fy),
    ];
    let weight_denominator = 65_536i128 * 65_536;
    let channel = |slot: usize| -> i128 {
        let sum: i128 = taps.iter().map(|(tap, weight)| tap[slot] * weight).sum();
        (sum + weight_denominator / 2) / weight_denominator
    };
    [channel(0), channel(1), channel(2), channel(3)]
}

/// The XRGB24 code of `Src` or `Over` for a premultiplied 16-bit sample on an
/// opaque sentinel, rounded once to the destination code (C-67).
fn gradient_composite_code(sample: [i128; 4], op: u8, background: [u8; 3]) -> u32 {
    let denominator = 65_535i128.pow(3);
    let mut code = [0u32; 3];
    for (slot, channel) in sample[..3].iter().enumerate() {
        let destination = i128::from(background[slot]) * 257;
        // The composed channel is scaled to `65535^3`: `Src` keeps the
        // premultiplied source at full destination scale, `Over` adds the
        // destination scaled by one minus the source alpha.
        let composed = if op == render::OP_SRC {
            channel * 65_535 * 65_535
        } else {
            (channel * 65_535 + destination * (65_535 - sample[3])) * 65_535
        };
        code[slot] = u32::try_from((composed * 255 + denominator / 2) / denominator)
            .expect("in-range code")
            .min(255);
    }
    (code[0] << 16) | (code[1] << 8) | code[2]
}

/// TC-348 / AC-66: a no-mask gradient source registers at the absolute
/// destination pixel, applies the transform once and follows the filter and
/// `Repeat` tap rules in both byte orders (C-64, C-67, C-69, C-204; ADR-019).
pub fn gradient_composite__samples_rectangle_registration_and_clip() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);
        let stops = [(0, red()), (ONE, blue())];
        let sentinel = [0u8, 0xFF, 0u8];
        let green_code = rgb(0, 0xFF, 0);

        // Vertical registration: endpoints (0,0.5)-(0,2.5), src (2,1), dst
        // (4,3), a 1x2 rectangle and transform (1,-1,0,3.5).
        let pixmap = client.xid(1);
        let destination = client.xid(2);
        create_pixmap(&mut client, &mut server, 24, pixmap, 5, 5);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            destination,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        let vertical = client.xid(3);
        let vertical_p1 = (0, HALF);
        let vertical_p2 = (0, 5 * HALF);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            vertical,
            vertical_p1,
            vertical_p2,
            &stops,
        );
        let vertical_matrix = matrix(ONE, -ONE, 0, 7 * HALF);
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            vertical,
            vertical_matrix,
        );
        let vertical_src = (2i16, 1i16);
        let vertical_dst = (4i16, 3i16);
        for bilinear in [false, true] {
            let filter: &[u8] = if bilinear { b"bilinear" } else { b"nearest" };
            client.send_and_pump(
                &mut server,
                &set_filter_request(order, major, vertical, filter, &[]),
            );
            ensure!(!client.has_pending(), "{order:?} gradient filter answered");
            // TC-348's table for pixels (4,3) then (4,4); the source is opaque,
            // so `Src` and `Over` agree.
            let table = if bilinear {
                [rgb(64, 0, 191), rgb(191, 0, 64)]
            } else {
                [rgb(0, 0, 255), rgb(128, 0, 128)]
            };
            for pad in [false, true] {
                client.send_and_pump(
                    &mut server,
                    &render::change_picture(
                        order,
                        major,
                        vertical,
                        render::CP_REPEAT,
                        &[render::Attribute {
                            bit: render::CP_REPEAT,
                            value: if pad {
                                render::REPEAT_PAD
                            } else {
                                render::REPEAT_NONE
                            },
                        }],
                    ),
                );
                ensure!(!client.has_pending(), "{order:?} Repeat answered");
                for op in [render::OP_SRC, render::OP_OVER] {
                    let oracle: Vec<u32> = (0..2)
                        .map(|row| {
                            gradient_composite_code(
                                gradient_composite_sample(
                                    &stops,
                                    vertical_p1,
                                    vertical_p2,
                                    vertical_matrix,
                                    vertical_src,
                                    vertical_dst,
                                    4,
                                    3 + row,
                                    bilinear,
                                    pad,
                                ),
                                op,
                                sentinel,
                            )
                        })
                        .collect();
                    ensure!(
                        oracle == table,
                        "{order:?} the vertical oracle disagrees with TC-348: {oracle:?}"
                    );
                    fill(
                        &mut client,
                        &mut server,
                        major,
                        destination,
                        green(),
                        &[(0, 0, 5, 5)],
                    );
                    client.send_and_pump(
                        &mut server,
                        &render::composite(
                            order,
                            major,
                            op,
                            vertical,
                            0,
                            destination,
                            vertical_src.0,
                            vertical_src.1,
                            0,
                            0,
                            vertical_dst.0,
                            vertical_dst.1,
                            1,
                            2,
                        ),
                    );
                    ensure!(
                        !client.has_pending(),
                        "{order:?} gradient Composite answered"
                    );
                    for row in 0..2 {
                        let actual = pixel(&mut client, &mut server, pixmap, 4, (3 + row) as u16);
                        ensure!(
                            actual == table[row as usize],
                            "{order:?} vertical {bilinear}/{pad}/{op} row {row} read {actual:#010x}"
                        );
                    }
                    ensure!(
                        pixel(&mut client, &mut server, pixmap, 0, 0) == green_code,
                        "{order:?} a gradient Composite wrote outside its rectangle"
                    );
                }
            }
        }

        // The same bilinear / None / Src trial with a destination Picture clip
        // that keeps only pixel (4,4).
        client.send_and_pump(
            &mut server,
            &set_filter_request(order, major, vertical, b"bilinear", &[]),
        );
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                vertical,
                render::CP_REPEAT,
                &[render::Attribute {
                    bit: render::CP_REPEAT,
                    value: render::REPEAT_NONE,
                }],
            ),
        );
        // The clip also limits the flood fill, so repaint before installing it.
        fill(
            &mut client,
            &mut server,
            major,
            destination,
            green(),
            &[(0, 0, 5, 5)],
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(order, major, destination, 0, 0, &[(4, 4, 1, 1)]),
        );
        ensure!(!client.has_pending(), "{order:?} destination clip answered");
        client.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_SRC,
                vertical,
                0,
                destination,
                vertical_src.0,
                vertical_src.1,
                0,
                0,
                vertical_dst.0,
                vertical_dst.1,
                1,
                2,
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} clipped gradient Composite answered"
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 4, 3) == green_code,
            "{order:?} the destination clip did not keep pixel (4,3)"
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 4, 4) == rgb(191, 0, 64),
            "{order:?} the clipped pixel read {:#010x}",
            pixel(&mut client, &mut server, pixmap, 4, 4)
        );
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                destination,
                render::CP_CLIP_MASK,
                &[render::Attribute {
                    bit: render::CP_CLIP_MASK,
                    value: 0,
                }],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} removing the clip answered"
        );

        // Vertical stop boundary: the same endpoints, a 5x1 sentinel, src
        // (2,0), dst (4,0), a 1x1 rectangle and transform (1,1,0,-0.5).
        let boundary_pixmap = client.xid(4);
        let boundary = client.xid(5);
        create_pixmap(&mut client, &mut server, 24, boundary_pixmap, 5, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            boundary_pixmap,
            boundary,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        let boundary_gradient = client.xid(6);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            boundary_gradient,
            vertical_p1,
            vertical_p2,
            &stops,
        );
        let boundary_matrix = matrix(ONE, ONE, 0, -HALF);
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            boundary_gradient,
            boundary_matrix,
        );
        for bilinear in [false, true] {
            let filter: &[u8] = if bilinear { b"bilinear" } else { b"nearest" };
            client.send_and_pump(
                &mut server,
                &set_filter_request(order, major, boundary_gradient, filter, &[]),
            );
            for pad in [false, true] {
                client.send_and_pump(
                    &mut server,
                    &render::change_picture(
                        order,
                        major,
                        boundary_gradient,
                        render::CP_REPEAT,
                        &[render::Attribute {
                            bit: render::CP_REPEAT,
                            value: if pad {
                                render::REPEAT_PAD
                            } else {
                                render::REPEAT_NONE
                            },
                        }],
                    ),
                );
                // TC-348's boundary table; `Over` differs only when the tap
                // outside the stops stays transparent.
                let table = match (bilinear, pad) {
                    (true, false) => [rgb(128, 0, 0), rgb(128, 127, 0)],
                    _ => [rgb(255, 0, 0), rgb(255, 0, 0)],
                };
                for (op, expected) in [(render::OP_SRC, table[0]), (render::OP_OVER, table[1])] {
                    let oracle = gradient_composite_code(
                        gradient_composite_sample(
                            &stops,
                            vertical_p1,
                            vertical_p2,
                            boundary_matrix,
                            (2, 0),
                            (4, 0),
                            4,
                            0,
                            bilinear,
                            pad,
                        ),
                        op,
                        sentinel,
                    );
                    ensure!(
                        oracle == expected,
                        "{order:?} the boundary oracle disagrees with TC-348: {oracle:#010x}"
                    );
                    fill(
                        &mut client,
                        &mut server,
                        major,
                        boundary,
                        green(),
                        &[(0, 0, 5, 1)],
                    );
                    client.send_and_pump(
                        &mut server,
                        &render::composite(
                            order,
                            major,
                            op,
                            boundary_gradient,
                            0,
                            boundary,
                            2,
                            0,
                            0,
                            0,
                            4,
                            0,
                            1,
                            1,
                        ),
                    );
                    ensure!(
                        !client.has_pending(),
                        "{order:?} boundary Composite answered"
                    );
                    let actual = pixel(&mut client, &mut server, boundary_pixmap, 4, 0);
                    ensure!(
                        actual == expected,
                        "{order:?} boundary {bilinear}/{pad}/{op} read {actual:#010x}"
                    );
                }
            }
        }

        // Horizontal registration: endpoints (0.5,0.5)-(2.5,0.5), a 5x1
        // sentinel, src (0,0), dst (2,0), a 3x1 rectangle, transform
        // (1,1,0.5,0) and Repeat=None.
        let horizontal_pixmap = client.xid(7);
        let horizontal = client.xid(8);
        create_pixmap(&mut client, &mut server, 24, horizontal_pixmap, 5, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            horizontal_pixmap,
            horizontal,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        let horizontal_gradient = client.xid(9);
        let horizontal_p1 = (HALF, HALF);
        let horizontal_p2 = (5 * HALF, HALF);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            horizontal_gradient,
            horizontal_p1,
            horizontal_p2,
            &stops,
        );
        let horizontal_matrix = matrix(ONE, ONE, HALF, 0);
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            horizontal_gradient,
            horizontal_matrix,
        );
        for bilinear in [false, true] {
            let filter: &[u8] = if bilinear { b"bilinear" } else { b"nearest" };
            client.send_and_pump(
                &mut server,
                &set_filter_request(order, major, horizontal_gradient, filter, &[]),
            );
            let table = if bilinear {
                [rgb(191, 0, 64), rgb(64, 0, 191), rgb(0, 0, 128)]
            } else {
                [rgb(128, 0, 128), rgb(0, 0, 255), rgb(0, 0, 0)]
            };
            let oracle: Vec<u32> = (0..3)
                .map(|column| {
                    gradient_composite_code(
                        gradient_composite_sample(
                            &stops,
                            horizontal_p1,
                            horizontal_p2,
                            horizontal_matrix,
                            (0, 0),
                            (2, 0),
                            2 + column,
                            0,
                            bilinear,
                            false,
                        ),
                        render::OP_SRC,
                        sentinel,
                    )
                })
                .collect();
            ensure!(
                oracle == table,
                "{order:?} the horizontal oracle disagrees with TC-348: {oracle:?}"
            );
            fill(
                &mut client,
                &mut server,
                major,
                horizontal,
                green(),
                &[(0, 0, 5, 1)],
            );
            client.send_and_pump(
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_SRC,
                    horizontal_gradient,
                    0,
                    horizontal,
                    0,
                    0,
                    0,
                    0,
                    2,
                    0,
                    3,
                    1,
                ),
            );
            ensure!(
                !client.has_pending(),
                "{order:?} horizontal Composite answered"
            );
            for column in 0..3 {
                let actual = pixel(
                    &mut client,
                    &mut server,
                    horizontal_pixmap,
                    2 + column as u16,
                    0,
                );
                ensure!(
                    actual == table[column as usize],
                    "{order:?} horizontal {bilinear} column {column} read {actual:#010x}"
                );
            }
            ensure!(
                pixel(&mut client, &mut server, horizontal_pixmap, 0, 0) == green_code,
                "{order:?} a horizontal gradient Composite wrote outside its rectangle"
            );
        }
    }
    Ok(())
}

/// TC-349 / AC-72: the admitted gradient `Composite` form rejects every other
/// role, mask and operator in C-70's order, without writes or damage, and
/// accepted draws stay available on the same connection (C-64, C-66, C-70,
/// C-71; ADR-019).
pub fn gradient_composite__rejects_forbidden_forms_in_order() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with_extensions(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE);
        let (mut client, major, base) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major, 11);
        let stops = [(0, red()), (ONE, blue())];
        let accepted = [rgb(0, 0, 255), rgb(128, 0, 128)];
        // The unclipped vertical registration fixture of TC-348.
        let pixmap = client.xid(1);
        let destination = client.xid(2);
        create_pixmap(&mut client, &mut server, 24, pixmap, 5, 5);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            destination,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        let gradient = client.xid(3);
        let p1 = (0, HALF);
        let p2 = (0, 5 * HALF);
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            p1,
            p2,
            &stops,
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            matrix(ONE, -ONE, 0, 7 * HALF),
        );
        let monitor = client.xid(4);
        let damage_event = damage_monitor(&mut server, &mut client, order, pixmap, monitor);
        let solid = client.xid(5);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, solid, red()),
        );
        ensure!(!client.has_pending(), "{order:?} solid fill answered");
        let a1_pixmap = client.xid(6);
        let a1 = client.xid(7);
        create_pixmap(&mut client, &mut server, 1, a1_pixmap, 1, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            a1_pixmap,
            a1,
            render::FORMAT_A1,
            0,
            &[],
        );
        let a8_pixmap = client.xid(8);
        let a8 = client.xid(9);
        create_pixmap(&mut client, &mut server, 8, a8_pixmap, 1, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            a8_pixmap,
            a8,
            render::FORMAT_A8,
            0,
            &[],
        );
        // A live mask Picture owned by another connection is `Picture`.
        let mut foreign_client = Client::connect(&mut server, order);
        let (foreign_major, _, _) =
            extension_identity(&mut foreign_client, &mut server, order, b"RENDER")
                .expect("RENDER is discoverable on the second connection");
        negotiate(&mut foreign_client, &mut server, order, foreign_major, 11);
        let foreign_pixmap = foreign_client.xid(1);
        let foreign_mask = foreign_client.xid(2);
        create_pixmap(&mut foreign_client, &mut server, 8, foreign_pixmap, 1, 1);
        pixmap_picture(
            &mut foreign_client,
            &mut server,
            foreign_major,
            foreign_pixmap,
            foreign_mask,
            render::FORMAT_A8,
            0,
            &[],
        );
        let absent = client.xid(60);

        // The accepted form first, so every rejection has state to preserve.
        expect_gradient_composite_accepted(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            destination,
            pixmap,
            damage_event,
        )?;

        let request = |op: u8, src: u32, mask: u32, dst: u32| {
            render::composite(order, major, op, src, mask, dst, 2, 1, 0, 0, 4, 3, 1, 2)
        };
        let cases = [
            (
                "live A1 mask",
                request(render::OP_SRC, gradient, a1, destination),
                ERROR_BAD_MATCH,
                a1,
            ),
            (
                "live A8 mask",
                request(render::OP_SRC, gradient, a8, destination),
                ERROR_BAD_MATCH,
                a8,
            ),
            (
                "live A8 mask with OutReverse",
                request(render::OP_OUT_REVERSE, gradient, a8, destination),
                ERROR_BAD_MATCH,
                a8,
            ),
            (
                "live A8 mask with Add",
                request(render::OP_ADD, gradient, a8, destination),
                ERROR_BAD_MATCH,
                a8,
            ),
            (
                "gradient mask",
                request(render::OP_SRC, solid, gradient, destination),
                ERROR_BAD_MATCH,
                gradient,
            ),
            (
                "gradient destination",
                request(render::OP_SRC, solid, 0, gradient),
                ERROR_BAD_MATCH,
                gradient,
            ),
            (
                "Clear",
                request(render::OP_CLEAR, gradient, 0, destination),
                ERROR_BAD_MATCH,
                u32::from(render::OP_CLEAR),
            ),
            (
                "Saturate",
                request(render::OP_SATURATE, gradient, 0, destination),
                ERROR_BAD_MATCH,
                u32::from(render::OP_SATURATE),
            ),
            (
                "OutReverse",
                request(render::OP_OUT_REVERSE, gradient, 0, destination),
                ERROR_BAD_IMPLEMENTATION,
                u32::from(render::OP_OUT_REVERSE),
            ),
            (
                "Add",
                request(render::OP_ADD, gradient, 0, destination),
                ERROR_BAD_IMPLEMENTATION,
                u32::from(render::OP_ADD),
            ),
            (
                "In",
                request(render::OP_IN, gradient, 0, destination),
                ERROR_BAD_IMPLEMENTATION,
                u32::from(render::OP_IN),
            ),
            (
                "undefined operator",
                request(255, gradient, 0, destination),
                base + 2,
                255,
            ),
            (
                "absent mask",
                request(render::OP_SRC, gradient, absent, destination),
                base + 1,
                absent,
            ),
            (
                "foreign mask",
                request(render::OP_SRC, gradient, foreign_mask, destination),
                base + 1,
                foreign_mask,
            ),
        ];
        for (name, bytes, code, bad_value) in cases {
            expect_gradient_composite_rejection(
                &mut client,
                &mut server,
                order,
                name,
                &bytes,
                code,
                bad_value,
                damage_event,
                pixmap,
                accepted,
            )?;
            expect_gradient_composite_accepted(
                &mut client,
                &mut server,
                order,
                major,
                gradient,
                destination,
                pixmap,
                damage_event,
            )?;
        }

        // A complete but short frame is `BadLength` before operand checks.
        let short = Raw::new()
            .u8(major)
            .u8(8)
            .u16(order, 8)
            .u8(render::OP_SRC)
            .pad(3)
            .u32(order, absent)
            .u32(order, 0)
            .u32(order, destination)
            .i16(order, 2)
            .i16(order, 1)
            .i16(order, 0)
            .i16(order, 0)
            .i16(order, 4)
            .i16(order, 3)
            .done();
        let error = expect_error(&mut client, &mut server, &short);
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} a short frame answered {}/{}",
            error.code,
            error.bad_value
        );
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} a short frame reported damage"
        );

        // A freed gradient source is `Picture` with its XID; recreating it with
        // the same XID restores the accepted draw.
        client.send_and_pump(&mut server, &render::free_picture(order, major, gradient));
        ensure!(!client.has_pending(), "{order:?} FreePicture answered");
        let error = expect_error(
            &mut client,
            &mut server,
            &request(render::OP_SRC, gradient, 0, destination),
        );
        ensure!(
            error.code == base + 1 && error.bad_value == gradient,
            "{order:?} a freed gradient source answered {}/{}",
            error.code,
            error.bad_value
        );
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} a freed gradient source reported damage"
        );
        create_gradient(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            p1,
            p2,
            &stops,
        );
        set_transform(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            matrix(ONE, -ONE, 0, 7 * HALF),
        );
        expect_gradient_composite_accepted(
            &mut client,
            &mut server,
            order,
            major,
            gradient,
            destination,
            pixmap,
            damage_event,
        )?;

        // A zero extent and a fully clipped region are void no-ops.
        for (width, height) in [(0u16, 2u16), (1, 0)] {
            client.send_and_pump(
                &mut server,
                &render::composite(
                    order,
                    major,
                    render::OP_SRC,
                    gradient,
                    0,
                    destination,
                    2,
                    1,
                    0,
                    0,
                    4,
                    3,
                    width,
                    height,
                ),
            );
            ensure!(
                !client.has_pending(),
                "{order:?} a {width}x{height} gradient Composite answered with output"
            );
        }
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} a void rectangle reported damage"
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(order, major, destination, 0, 0, &[]),
        );
        client.send_and_pump(
            &mut server,
            &request(render::OP_SRC, gradient, 0, destination),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} a fully clipped gradient Composite answered with output"
        );
        ensure!(
            drain_damage(&mut client, damage_event).is_empty(),
            "{order:?} a fully clipped draw reported damage"
        );
        ensure!(
            [
                pixel(&mut client, &mut server, pixmap, 4, 3),
                pixel(&mut client, &mut server, pixmap, 4, 4),
            ] == accepted,
            "{order:?} a fully clipped draw changed the pixels"
        );
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                destination,
                render::CP_CLIP_MASK,
                &[render::Attribute {
                    bit: render::CP_CLIP_MASK,
                    value: 0,
                }],
            ),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} removing the clip answered"
        );

        // Damage evidence on a mapped XRGB24 window: a rejection creates none,
        // the accepted draw reports C-71 damage.
        let window = client.xid(10);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                5,
                5,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        let window_picture = client.xid(11);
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
        let window_monitor = client.xid(12);
        // A viewable window starts with its interior reported as damage (C-79),
        // so this monitor is non-empty as soon as it is created.
        let (xfixes_major, _, _) =
            extension_identity(&mut client, &mut server, order, b"XFIXES").expect("XFIXES");
        let (damage_major, window_damage, _) =
            extension_identity(&mut client, &mut server, order, b"DAMAGE").expect("DAMAGE");
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::query_version(order, xfixes_major, 0, 2, 0),
        );
        client.roundtrip(
            &mut server,
            &xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        client.send_and_pump(
            &mut server,
            &xfixes_damage_wire::damage_create(order, damage_major, window_monitor, window, 0),
        );
        let _ = drain_damage(&mut client, window_damage);
        fill(
            &mut client,
            &mut server,
            major,
            window_picture,
            green(),
            &[(0, 0, 5, 5)],
        );
        let _ = drain_damage(&mut client, window_damage);
        let error = expect_error(
            &mut client,
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_ADD,
                gradient,
                0,
                window_picture,
                2,
                1,
                0,
                0,
                4,
                3,
                1,
                2,
            ),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} a window rejection answered {}",
            error.code
        );
        ensure!(
            drain_damage(&mut client, window_damage).is_empty(),
            "{order:?} a rejected window draw reported damage"
        );
        client.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_SRC,
                gradient,
                0,
                window_picture,
                2,
                1,
                0,
                0,
                4,
                3,
                1,
                2,
            ),
        );
        let written = drain_damage(&mut client, window_damage);
        ensure!(
            written
                .iter()
                .any(|event| event.drawable == window && event.damage == window_monitor),
            "{order:?} an accepted window draw reported no damage: {written:?}"
        );
    }
    Ok(())
}

/// The accepted TC-349 form: a no-mask gradient `Src` writes the fixture
/// pixels and reports C-71 damage.
#[allow(clippy::too_many_arguments)]
fn expect_gradient_composite_accepted(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    gradient: u32,
    destination: u32,
    pixmap: u32,
    damage_event: u8,
) -> Result<(), String> {
    client.send_and_pump(
        server,
        &render::composite(
            order,
            major,
            render::OP_SRC,
            gradient,
            0,
            destination,
            2,
            1,
            0,
            0,
            4,
            3,
            1,
            2,
        ),
    );
    // The committed draw queues its DAMAGE event, so drain before reading.
    ensure!(
        !drain_damage(client, damage_event).is_empty(),
        "{order:?} an accepted gradient Composite reported no damage"
    );
    let actual = [
        pixel(client, server, pixmap, 4, 3),
        pixel(client, server, pixmap, 4, 4),
    ];
    ensure!(
        actual == [rgb(0, 0, 255), rgb(128, 0, 128)],
        "{order:?} an accepted gradient Composite read {actual:?}"
    );
    Ok(())
}

/// One TC-349 rejection: the ordered error, unchanged pixels, no damage.
#[allow(clippy::too_many_arguments)]
fn expect_gradient_composite_rejection(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    name: &str,
    request: &[u8],
    code: u8,
    bad_value: u32,
    _damage_event: u8,
    pixmap: u32,
    pixels: [u32; 2],
) -> Result<(), String> {
    let error = expect_error(client, server, request);
    ensure!(
        error.code == code && error.bad_value == bad_value,
        "{order:?} {name} answered {}/{}",
        error.code,
        error.bad_value
    );
    ensure!(
        !client.has_pending(),
        "{order:?} {name} left an unexpected packet"
    );
    let actual = [
        pixel(client, server, pixmap, 4, 3),
        pixel(client, server, pixmap, 4, 4),
    ];
    ensure!(
        actual == pixels,
        "{order:?} {name} changed the pixels to {actual:?}"
    );
    Ok(())
}
