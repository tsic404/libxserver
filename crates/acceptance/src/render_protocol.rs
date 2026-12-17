//! RENDER 0.11 protocol, picture lifecycle, compositing and trapezoids
//! (AC-60 - AC-72).

use xserver_core::profile::{select, select_with_linked, ProfileError, ENABLED_RENDER};
use xserver_core::Server;

use crate::core_wire::{self, Image};
use crate::ensure;
use crate::render_wire::{self as render, Color, Trap};
use crate::session::{
    expect_error, extension_identity, list_extensions_request, server_with_extensions, Client,
};
use crate::wirebytes::Order;

const ERROR_BAD_MATCH: u8 = 8;
const ERROR_BAD_DRAWABLE: u8 = 9;
const ERROR_BAD_ALLOC: u8 = 11;
const ERROR_BAD_ID_CHOICE: u8 = 14;
const ERROR_BAD_LENGTH: u8 = 16;
const ERROR_BAD_IMPLEMENTATION: u8 = 17;
const ERROR_BAD_REQUEST: u8 = 1;
const ERROR_BAD_VALUE: u8 = 2;

pub(crate) fn render_server() -> Server {
    server_with_extensions(ENABLED_RENDER)
}

/// A RENDER profile with an explicit pixel-storage bound.
fn render_server_with_pixmap_limit(limit: usize) -> Server {
    let descriptors = select(ENABLED_RENDER).expect("RENDER selection");
    let mut registry = xserver_core::ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).expect("complete descriptor");
    }
    let mut config = xserver_core::ServerConfig::new(crate::session::COOKIE);
    config.registry = registry;
    config.limits.max_pixmap_bytes = limit;
    Server::new(config).expect("bounded RENDER profile starts")
}

pub(crate) fn attach(server: &mut Server, order: Order) -> (Client, u8, u8) {
    let mut client = Client::connect(server, order);
    let (major, _event, error) =
        extension_identity(&mut client, server, order, b"RENDER").expect("RENDER is discoverable");
    (client, major, error)
}

fn negotiate(client: &mut Client, server: &mut Server, order: Order, major: u8) {
    client.roundtrip(server, &render::query_version(order, major, 0, 11));
}

fn sync(client: &mut Client, server: &mut Server) {
    let _ = client.roundtrip(server, &core_wire::get_geometry(client.order, client.root));
}

pub(crate) fn pixmap_picture(
    client: &mut Client,
    server: &mut Server,
    major: u8,
    pixmap: u32,
    picture: u32,
    format: u32,
    mask: u32,
    attributes: &[render::Attribute],
) {
    client.send_and_pump(
        server,
        &render::create_picture(
            client.order,
            major,
            picture,
            pixmap,
            format,
            mask,
            attributes,
        ),
    );
    if client.has_pending() {
        let packet = client.packet();
        let error = crate::session::parse_error(client.order, &packet);
        panic!(
            "CreatePicture failed: code {} bad {}",
            error.code, error.bad_value
        );
    }
}

pub(crate) fn create_pixmap(
    client: &mut Client,
    server: &mut Server,
    depth: u8,
    pixmap: u32,
    w: u16,
    h: u16,
) {
    client.send_and_pump(
        server,
        &core_wire::create_pixmap(client.order, depth, pixmap, client.root, w, h),
    );
    if client.has_pending() {
        let packet = client.packet();
        let error = crate::session::parse_error(client.order, &packet);
        panic!("CreatePixmap failed: code {}", error.code);
    }
}

pub(crate) fn image(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    x: i16,
    y: i16,
    w: u16,
    h: u16,
    plane_mask: u32,
) -> Image {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(client.order, 2, drawable, x, y, w, h, plane_mask),
    );
    core_wire::parse_image(client.order, &reply)
}

pub(crate) fn pixel(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    x: u16,
    y: u16,
) -> u32 {
    let image = image(client, server, drawable, x as i16, y as i16, 1, 1, u32::MAX);
    render::zpixmap_pixel(&image, 1, 0, 0)
}

pub(crate) fn fill(
    client: &mut Client,
    server: &mut Server,
    major: u8,
    dst: u32,
    color: Color,
    rects: &[(i16, i16, u16, u16)],
) {
    client.send_and_pump(
        server,
        &render::fill_rectangles(client.order, major, render::OP_SRC, dst, color, rects),
    );
}

fn setup_screen(order: Order, setup: &[u8]) -> (u32, u32, u32, u32, u32, u8, Vec<u8>) {
    let vendor_len = order.u16(&setup[24..26]) as usize;
    let formats = setup[29] as usize;
    let formats_start = 40 + vendor_len.div_ceil(4) * 4;
    let screen = formats_start + formats * 8;
    (
        order.u32(&setup[screen..screen + 4]),
        order.u32(&setup[screen + 4..screen + 8]),
        order.u32(&setup[screen + 8..screen + 12]),
        order.u32(&setup[screen + 12..screen + 16]),
        order.u32(&setup[screen + 32..screen + 36]),
        setup[screen + 38],
        setup[screen + 40..].to_vec(),
    )
}

fn depth_list(order: Order, setup: &[u8]) -> Vec<u8> {
    let vendor_len = order.u16(&setup[24..26]) as usize;
    let formats = setup[29] as usize;
    let formats_start = 40 + vendor_len.div_ceil(4) * 4;
    let screen = formats_start + formats * 8;
    let count = setup[screen + 39] as usize;
    let mut cursor = screen + 40;
    let mut depths = Vec::new();
    for _ in 0..count {
        depths.push(setup[cursor]);
        let visuals = order.u16(&setup[cursor + 2..cursor + 4]) as usize;
        cursor += 8 + visuals * 24;
    }
    depths
}

/// The RENDER error base, discovered from a fresh connection so the caller's
/// pending output is untouched.
fn error_base(server: &mut Server, order: Order) -> u8 {
    let mut client = Client::connect(server, order);
    let (_, _, error) = extension_identity(&mut client, server, order, b"RENDER").unwrap();
    error
}

/// TC-100: every profile names the same root TrueColor layout and decodes
/// depth-24 read-back consistently (AC-60, C-60).
pub fn setup_pixel_layout_is_shared() -> Result<(), String> {
    fn draw_and_decode(
        order: Order,
        client: &mut Client,
        server: &mut Server,
    ) -> Result<(), String> {
        let pixmap = client.xid(1);
        let gc = client.xid(2);
        client.send_and_pump(
            server,
            &core_wire::create_pixmap(order, 24, pixmap, client.root, 1, 1),
        );
        client.send_and_pump(
            server,
            &core_wire::create_gc(order, gc, pixmap, core_wire::GC_FOREGROUND, &[0x003A_7BC5]),
        );
        client.send_and_pump(
            server,
            &core_wire::poly_fill_rectangles(order, pixmap, gc, &[(0, 0, 1, 1)]),
        );
        let reply = client.roundtrip(
            server,
            &core_wire::get_image(order, 2, pixmap, 0, 0, 1, 1, u32::MAX),
        );
        let image = core_wire::parse_image(order, &reply);
        let pixel = render::zpixmap_pixel(&image, 1, 0, 0);
        ensure!(
            pixel == 0x003A_7BC5,
            "{order:?} depth-24 read-back is {pixel:#010x}"
        );
        let decoded = [
            (((pixel >> 16) & 0xFF) * 257) as u16,
            (((pixel >> 8) & 0xFF) * 257) as u16,
            ((pixel & 0xFF) * 257) as u16,
        ];
        ensure!(
            decoded == [0x3A3A, 0x7B7B, 0xC5C5],
            "{order:?} decoded channels are {decoded:04x?}"
        );
        Ok(())
    }

    for order in [Order::Le, Order::Be] {
        let mut plain = crate::session::default_server();
        let mut plain_client = Client::connect(&mut plain, order);
        let mut render = render_server();
        let mut render_client = Client::connect(&mut render, order);
        let plain_screen = setup_screen(order, &plain_client.setup);
        let render_screen = setup_screen(order, &render_client.setup);
        ensure!(
            plain_screen.0 == render_screen.0
                && plain_screen.1 == render_screen.1
                && plain_screen.2 == render_screen.2
                && plain_screen.3 == render_screen.3
                && plain_screen.4 == render_screen.4
                && plain_screen.5 == render_screen.5,
            "{order:?} setup screen identity differs between profiles"
        );
        ensure!(
            plain_screen.0 == 0x25
                && plain_screen.1 == 0x20
                && plain_screen.2 == 0x00FF_FFFF
                && plain_screen.3 == 0
                && plain_screen.4 == 0x21
                && plain_screen.5 == 24,
            "{order:?} setup does not name the C-60 root/colormap/visual"
        );
        let depths_plain = depth_list(order, &plain_client.setup);
        let depths_render = depth_list(order, &render_client.setup);
        ensure!(
            depths_plain.first() == depths_render.first()
                && depths_plain.iter().any(|entry| entry == &24)
                && depths_render.iter().any(|entry| entry == &24),
            "{order:?} depth lists differ between profiles"
        );
        ensure!(
            depths_plain == [24, 1, 4, 8, 32],
            "{order:?} core-only depths are {depths_plain:?}"
        );
        ensure!(
            depths_render == [24, 1, 4, 8, 32],
            "{order:?} RENDER depths are {depths_render:?}"
        );
        // Both profiles decode the same TrueColor depth-24 pixels.
        draw_and_decode(order, &mut plain_client, &mut plain)?;
        draw_and_decode(order, &mut render_client, &mut render)?;
    }
    Ok(())
}

/// TC-101: masks 0-7 advertise exactly the selected names; RENDER reports a
/// major and error base but no event base (AC-61, C-62).
pub fn discovery_reports_only_selected_names() -> Result<(), String> {
    let expected: &[(u32, &[&str])] = &[
        (0, &[]),
        (1, &["XC-MISC"]),
        (2, &["SHAPE"]),
        (3, &["SHAPE", "XC-MISC"]),
        (4, &["RENDER"]),
        (5, &["RENDER", "XC-MISC"]),
        (6, &["RENDER", "SHAPE"]),
        (7, &["RENDER", "SHAPE", "XC-MISC"]),
    ];
    for (mask, names) in expected {
        let selected = select(*mask).map_err(|error| format!("mask {mask}: {error:?}"))?;
        let mut found: Vec<String> = selected.iter().map(|item| item.name.clone()).collect();
        found.sort();
        ensure!(
            found
                == names
                    .iter()
                    .map(|name| name.to_string())
                    .collect::<Vec<_>>(),
            "mask {mask} names are {found:?}"
        );
        for order in [Order::Le, Order::Be] {
            let mut server = server_with_extensions(*mask);
            let mut client = Client::connect(&mut server, order);
            let reply = client.roundtrip(&mut server, &list_extensions_request(order));
            let mut offset = 32;
            let mut listed = Vec::new();
            for _ in 0..reply[1] {
                let len = reply[offset] as usize;
                listed.push(
                    String::from_utf8_lossy(&reply[offset + 1..offset + 1 + len]).into_owned(),
                );
                offset += 1 + len;
            }
            ensure!(
                listed
                    == names
                        .iter()
                        .map(|name| name.to_string())
                        .collect::<Vec<_>>(),
                "mask {mask} {order:?} ListExtensions is {listed:?}"
            );
        }
    }
    for order in [Order::Le, Order::Be] {
        for mask in [4u32, 5, 6, 7] {
            let mut server = server_with_extensions(mask);
            let mut client = Client::connect(&mut server, order);
            let (major, event, error) =
                extension_identity(&mut client, &mut server, order, b"RENDER")
                    .expect("RENDER present");
            ensure!(
                (128..=255).contains(&major) && event == 0 && error >= 128,
                "{order:?} RENDER identity major {major} event {event} error {error}"
            );
            let version =
                client.roundtrip(&mut server, &render::query_version(order, major, 0, 11));
            let version = render::parse_version(order, &version);
            ensure!(
                version
                    == render::Version {
                        major: 0,
                        minor: 11
                    },
                "{order:?} RENDER version {version:?}"
            );
        }
    }
    Ok(())
}

/// TC-102: an unlinked or unknown selection is refused before service
/// (AC-61, C-32, C-33).
pub fn unavailable_or_unknown_selection_is_rejected() -> Result<(), String> {
    ensure!(
        matches!(
            select_with_linked(ENABLED_RENDER, 0),
            Err(ProfileError::Unavailable("RENDER"))
        ),
        "unlinked RENDER selection was accepted"
    );
    ensure!(
        matches!(select(0x10), Err(ProfileError::Unavailable("Present"))),
        "the Present bit without its XFIXES/DAMAGE dependency was accepted"
    );
    Ok(())
}

/// TC-103: both byte orders decode the same format table and visual mapping
/// (AC-62, C-63).
pub fn picture_formats_match_the_contract() -> Result<(), String> {
    let mut first_ids = Vec::new();
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        let reply = client.roundtrip(&mut server, &render::query_pict_formats(order, major));
        let formats = render::parse_pict_formats(order, &reply);
        ensure!(
            formats.formats.len() == 4
                && formats.screens.len() == 1
                && formats.subpixels == vec![0],
            "{order:?} PictFormats counts are wrong"
        );
        let screen = &formats.screens[0];
        ensure!(
            screen.fallback == render::FORMAT_ARGB32 && screen.depths.len() == 4,
            "{order:?} screen fallback/depths are wrong"
        );
        let depth_map: Vec<u8> = screen.depths.iter().map(|(depth, _)| *depth).collect();
        ensure!(
            depth_map == vec![1, 8, 24, 32],
            "{order:?} screen depths are {depth_map:?}"
        );
        ensure!(
            screen.depths[2].1 == vec![(0x21, render::FORMAT_XRGB24)],
            "{order:?} root visual mapping is wrong"
        );
        for (depth, visuals) in &screen.depths {
            if *depth != 24 {
                ensure!(visuals.is_empty(), "{order:?} depth {depth} has visuals");
            }
        }
        let ids: Vec<u32> = formats.formats.iter().map(|format| format.id).collect();
        if first_ids.is_empty() {
            first_ids = ids.clone();
        } else {
            ensure!(first_ids == ids, "{order:?} format IDs are not stable");
        }
        let xrgb = formats
            .formats
            .iter()
            .find(|format| format.id == render::FORMAT_XRGB24)
            .unwrap();
        ensure!(
            xrgb.depth == 24
                && xrgb.kind == 1
                && xrgb.direct.red_shift == 16
                && xrgb.direct.red_mask == 0xFF
                && xrgb.direct.green_shift == 8
                && xrgb.direct.green_mask == 0xFF
                && xrgb.direct.blue_shift == 0
                && xrgb.direct.blue_mask == 0xFF
                && xrgb.direct.alpha_mask == 0
                && xrgb.colormap == 0,
            "{order:?} XRGB24 format differs from C-63"
        );
        let argb = formats
            .formats
            .iter()
            .find(|format| format.id == render::FORMAT_ARGB32)
            .unwrap();
        ensure!(
            argb.depth == 32 && argb.direct.alpha_shift == 24 && argb.direct.alpha_mask == 0xFF,
            "{order:?} ARGB32 format differs from C-63"
        );
        let a8 = formats
            .formats
            .iter()
            .find(|format| format.id == render::FORMAT_A8)
            .unwrap();
        ensure!(
            a8.depth == 8 && a8.direct.alpha_shift == 0 && a8.direct.alpha_mask == 0xFF,
            "{order:?} A8 format differs from C-63"
        );
        let a1 = formats
            .formats
            .iter()
            .find(|format| format.id == render::FORMAT_A1)
            .unwrap();
        ensure!(
            a1.depth == 1 && a1.direct.alpha_shift == 0 && a1.direct.alpha_mask == 1,
            "{order:?} A1 format differs from C-63"
        );
        // A second client rediscovers the same IDs on the same instance.
        let mut second = Client::connect(&mut server, order);
        let second_reply = second.roundtrip(&mut server, &render::query_pict_formats(order, major));
        let second_formats = render::parse_pict_formats(order, &second_reply);
        let second_ids: Vec<u32> = second_formats.formats.iter().map(|f| f.id).collect();
        ensure!(
            ids == second_ids,
            "{order:?} a second client saw different format IDs: {ids:?} vs {second_ids:?}"
        );
    }
    Ok(())
}

/// TC-104: depth-8/32 pixmaps exist in every profile, report geometry and
/// clear pixels, and with RENDER bind A8/ARGB32 pictures whose fills read back
/// through masked and unmasked `ZPixmap` (AC-62, C-61).
pub fn render_depths_create_and_read_back() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, error_base) = attach(&mut server, order);
        let pixmap8 = client.xid(1);
        let picture8 = client.xid(2);
        let pixmap32 = client.xid(3);
        let picture32 = client.xid(4);
        create_pixmap(&mut client, &mut server, 8, pixmap8, 5, 3);
        let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, pixmap8));
        let geometry = core_wire::parse_geometry(order, &reply);
        ensure!(
            geometry.depth == 8 && geometry.width == 5 && geometry.height == 3,
            "{order:?} depth-8 geometry is {geometry:?}"
        );
        let clear = image(&mut client, &mut server, pixmap8, 0, 0, 5, 3, u32::MAX);
        ensure!(
            clear.depth == 8 && clear.visual == 0 && clear.data.iter().all(|byte| *byte == 0),
            "{order:?} depth-8 pixmap did not start clear"
        );
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap8,
            picture8,
            render::FORMAT_A8,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture8,
            Color {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0x8080,
            },
            &[(0, 0, 5, 3)],
        );
        let written = image(&mut client, &mut server, pixmap8, 0, 0, 5, 3, u32::MAX);
        for y in 0..3 {
            for x in 0..5 {
                ensure!(
                    render::zpixmap_byte(&written, 5, x, y) == 128,
                    "{order:?} A8 Src fill pixel ({x},{y}) is {}",
                    render::zpixmap_byte(&written, 5, x, y)
                );
            }
        }
        // Row padding beyond the odd width stays zero.
        ensure!(
            written.data[5] == 0 && written.data[13] == 0,
            "{order:?} depth-8 row padding is not zero"
        );
        // The plane mask applies within the drawable depth.
        let masked = image(&mut client, &mut server, pixmap8, 0, 0, 1, 1, 0x0F);
        ensure!(
            render::zpixmap_byte(&masked, 1, 0, 0) == 0,
            "{order:?} depth-8 plane mask was not applied"
        );

        create_pixmap(&mut client, &mut server, 32, pixmap32, 5, 3);
        let clear32 = image(&mut client, &mut server, pixmap32, 0, 0, 5, 3, u32::MAX);
        ensure!(
            clear32.depth == 32
                && clear32.visual == 0
                && clear32.data.iter().all(|byte| *byte == 0),
            "{order:?} depth-32 pixmap did not start clear"
        );
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap32,
            picture32,
            render::FORMAT_ARGB32,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture32,
            Color {
                red: 0x1234,
                green: 0x5678,
                blue: 0x9ABC,
                alpha: 0xDEF0,
            },
            &[(0, 0, 5, 3)],
        );
        let pixel = pixel(&mut client, &mut server, pixmap32, 1, 1);
        ensure!(
            render::argb(pixel) == (0x12, 0x56, 0x9A, 0xDE),
            "{order:?} ARGB32 Src fill wrote {pixel:#010x} ({:?})",
            render::argb(pixel)
        );
        let written32 = image(&mut client, &mut server, pixmap32, 0, 0, 5, 3, u32::MAX);
        for y in 0..3 {
            for x in 0..5 {
                ensure!(
                    render::zpixmap_pixel(&written32, 5, x, y) == 0xDE12_569A,
                    "{order:?} ARGB32 pixel ({x},{y}) is {:#010x}",
                    render::zpixmap_pixel(&written32, 5, x, y)
                );
            }
        }
        let masked32 = image(&mut client, &mut server, pixmap32, 0, 0, 5, 3, 0x00FF_0000);
        for y in 0..3 {
            for x in 0..5 {
                ensure!(
                    render::zpixmap_pixel(&masked32, 5, x, y) == 0x0012_0000,
                    "{order:?} masked ARGB32 pixel ({x},{y}) is {:#010x}",
                    render::zpixmap_pixel(&masked32, 5, x, y)
                );
            }
        }
        // A1 destinations address depth-1 bitmap storage.
        let bitmap = client.xid(5);
        let bitmap_picture = client.xid(6);
        create_pixmap(&mut client, &mut server, 1, bitmap, 4, 2);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            bitmap,
            bitmap_picture,
            render::FORMAT_A1,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            bitmap_picture,
            Color {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(1, 0, 1, 1)],
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 0, bitmap, 0, 0, 4, 2, 1),
        );
        let bitmap_image = core_wire::parse_image(order, &reply);
        ensure!(
            bitmap_image.depth == 1
                && core_wire::bitmap_bit(&bitmap_image.data, 4, 1, 0)
                && !core_wire::bitmap_bit(&bitmap_image.data, 4, 0, 0),
            "{order:?} A1 destination did not set only the filled bit"
        );
        let _ = error_base;
        // Without RENDER the depths still create and report geometry; only
        // Picture binding needs the extension.
        let mut core = crate::session::default_server();
        let mut core_client = Client::connect(&mut core, order);
        let core_pixmap = core_client.xid(1);
        core_client.send_and_pump(
            &mut core,
            &core_wire::create_pixmap(order, 8, core_pixmap, core_client.root, 2, 2),
        );
        let reply = core_client.roundtrip(&mut core, &core_wire::get_geometry(order, core_pixmap));
        let geometry = core_wire::parse_geometry(order, &reply);
        ensure!(
            geometry.depth == 8 && geometry.width == 2 && geometry.height == 2,
            "{order:?} core-only depth-8 geometry is {geometry:?}"
        );
    }
    // Depth-8 pixels are stored as `u32`, so the budget charges four bytes
    // per pixel: on a 64-byte bound the 4x4 request fits and the 8x8 one does
    // not.
    for order in [Order::Le, Order::Be] {
        let root_bytes = 640usize * 480 * 4;
        let mut small_server = render_server_with_pixmap_limit(root_bytes + 64);
        let (mut small_client, _major, _) = attach(&mut small_server, order);
        small_client.send_and_pump(
            &mut small_server,
            &core_wire::create_pixmap(order, 8, small_client.xid(1), small_client.root, 4, 4),
        );
        ensure!(
            !small_client.has_pending(),
            "{order:?} a 4x4 depth-8 pixmap did not fit its 64-byte charge"
        );
        let mut large_server = render_server_with_pixmap_limit(root_bytes + 64);
        let (mut large_client, _major, _) = attach(&mut large_server, order);
        let large = large_client.xid(1);
        let root = large_client.root;
        let request = core_wire::create_pixmap(order, 8, large, root, 8, 8);
        large_client.send_and_pump(&mut large_server, &request);
        ensure!(
            large_client.has_pending(),
            "{order:?} depth-8 storage under-charged the budget"
        );
        let packet = large_client.packet();
        let error = crate::session::parse_error(order, &packet);
        ensure!(
            error.code == ERROR_BAD_ALLOC,
            "{order:?} depth-8 over-budget error code {}",
            error.code
        );
    }
    Ok(())
}

/// TC-105: version replies cap at 0.11 comparing major then minor (AC-63).
pub fn version_replies_cap_at_0_11() -> Result<(), String> {
    let cases = [
        ((0, 10), (0, 10)),
        ((0, 11), (0, 11)),
        ((0, 12), (0, 11)),
        ((1, 0), (0, 11)),
    ];
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        for (request, expected) in cases {
            let reply = client.roundtrip(
                &mut server,
                &render::query_version(order, major, request.0, request.1),
            );
            let version = render::parse_version(order, &reply);
            ensure!(
                version.major == expected.0 && version.minor == expected.1,
                "{order:?} request {request:?} replied {version:?}"
            );
        }
    }
    Ok(())
}

/// TC-106: out-of-set minors and partial records are recoverable (AC-63).
pub fn out_of_set_requests_are_recoverable() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        // A well-framed Triangles (11) is outside the declared set.
        let triangles = crate::wirebytes::Raw::new()
            .u8(major)
            .u8(11)
            .u16(order, 1)
            .done();
        let error = expect_error(&mut client, &mut server, &triangles);
        ensure!(
            error.code == ERROR_BAD_REQUEST && error.major == major && error.minor == 11,
            "{order:?} Triangles error {}/{}/{}",
            error.code,
            error.major,
            error.minor
        );
        let triangles_sequence = error.sequence;
        let unknown = crate::wirebytes::Raw::new()
            .u8(major)
            .u8(200)
            .u16(order, 1)
            .done();
        let error = expect_error(&mut client, &mut server, &unknown);
        ensure!(
            error.code == ERROR_BAD_REQUEST
                && error.minor == 200
                && error.sequence == triangles_sequence.wrapping_add(1),
            "{order:?} unknown minor error {}/{} sequence {}",
            error.code,
            error.minor,
            error.sequence
        );
        // Five stacked units are not a whole trapezoid record.
        let partial = crate::wirebytes::Raw::new()
            .u8(major)
            .u8(10)
            .u16(order, 11)
            .u8(render::OP_OVER)
            .pad(3)
            .u32(order, 0)
            .u32(order, 0)
            .u32(order, 0)
            .i16(order, 0)
            .i16(order, 0)
            .pad(20)
            .done();
        let error = expect_error(&mut client, &mut server, &partial);
        ensure!(
            error.code == ERROR_BAD_LENGTH
                && error.minor == 10
                && error.sequence == triangles_sequence.wrapping_add(2),
            "{order:?} partial trapezoid error {}/{} sequence {}",
            error.code,
            error.minor,
            error.sequence
        );
        let reply = client.roundtrip(&mut server, &render::query_version(order, major, 0, 11));
        let version = render::parse_version(order, &reply);
        ensure!(
            version
                == render::Version {
                    major: 0,
                    minor: 11
                },
            "{order:?} session did not recover after errors"
        );
        ensure!(
            order.u16(&reply[2..4]) == triangles_sequence.wrapping_add(3),
            "{order:?} recovery reply sequence {}",
            order.u16(&reply[2..4])
        );
    }
    Ok(())
}

/// TC-107: pictures are owner-scoped and outlive their pixmap ID (AC-64).
pub fn picture_ids_follow_owner_and_pixmap_lifetime() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut a, major, _) = attach(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let pixmap = a.xid(1);
        let picture_a = a.xid(2);
        let picture_b = b.xid(2);
        let scratch = b.xid(3);
        let scratch_picture = b.xid(4);
        negotiate(&mut b, &mut server, order, major);
        create_pixmap(&mut a, &mut server, 24, pixmap, 2, 2);
        create_pixmap(&mut b, &mut server, 24, scratch, 1, 1);
        pixmap_picture(
            &mut a,
            &mut server,
            major,
            pixmap,
            picture_a,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        pixmap_picture(
            &mut b,
            &mut server,
            major,
            pixmap,
            picture_b,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        pixmap_picture(
            &mut b,
            &mut server,
            major,
            scratch,
            scratch_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut a,
            &mut server,
            major,
            picture_a,
            Color {
                red: 0x1111,
                green: 0,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(0, 0, 2, 2)],
        );
        // B may not name A's picture.
        let error = expect_error(
            &mut b,
            &mut server,
            &render::fill_rectangles(
                order,
                major,
                render::OP_SRC,
                picture_a,
                Color::default(),
                &[(0, 0, 1, 1)],
            ),
        );
        ensure!(
            error.code == error_base(&mut server, order) + 1,
            "{order:?} foreign picture error code {}",
            error.code
        );
        // Free the pixmap ID and reuse it: both pictures keep the old pixels.
        a.send_and_pump(&mut server, &core_wire::free_pixmap(order, pixmap));
        create_pixmap(&mut a, &mut server, 24, pixmap, 2, 2);
        b.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_SRC,
                picture_b,
                0,
                scratch_picture,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                1,
            ),
        );
        let retained = pixel(&mut b, &mut server, scratch, 0, 0);
        ensure!(
            retained == 0x0011_0000,
            "{order:?} retained pixels changed: {retained:#010x}"
        );
        // Freeing A's picture makes its ID unavailable to anyone.
        a.send_and_pump(&mut server, &render::free_picture(order, major, picture_a));
        let error = expect_error(
            &mut b,
            &mut server,
            &render::fill_rectangles(
                order,
                major,
                render::OP_SRC,
                picture_a,
                Color::default(),
                &[(0, 0, 1, 1)],
            ),
        );
        ensure!(
            error.code == error_base(&mut server, order) + 1,
            "{order:?} freed picture error code {}",
            error.code
        );
        let reused = a.xid(5);
        pixmap_picture(
            &mut a,
            &mut server,
            major,
            pixmap,
            reused,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        // A drawable owner disconnecting keeps pixels for another owner's
        // picture.
        let shared = a.xid(6);
        let shared_picture = b.xid(7);
        create_pixmap(&mut a, &mut server, 24, shared, 1, 1);
        pixmap_picture(
            &mut b,
            &mut server,
            major,
            shared,
            shared_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut b,
            &mut server,
            major,
            shared_picture,
            Color {
                red: 0,
                green: 0x3333,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(0, 0, 1, 1)],
        );
        drop(a);
        b.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_SRC,
                shared_picture,
                0,
                scratch_picture,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                1,
            ),
        );
        let surviving = pixel(&mut b, &mut server, scratch, 0, 0);
        ensure!(
            surviving == 0x0000_3300,
            "{order:?} drawable-owner disconnect lost retained pixels: {surviving:#010x}"
        );
        drop(b);
    }
    // Disconnecting the picture owner returns the retained-pixel budget: the
    // same bound refuses a new pixmap before the disconnect and admits it
    // after.
    for order in [Order::Le, Order::Be] {
        let root_bytes = 640usize * 480 * 4;
        let mut server = render_server_with_pixmap_limit(root_bytes + 64);
        let (mut a, major, _) = attach(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let pixmap = a.xid(1);
        let picture_b = b.xid(2);
        create_pixmap(&mut a, &mut server, 24, pixmap, 4, 4);
        pixmap_picture(
            &mut b,
            &mut server,
            major,
            pixmap,
            picture_b,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        // Freeing the pixmap keeps its pixels charged for B's picture.
        a.send_and_pump(&mut server, &core_wire::free_pixmap(order, pixmap));
        let replacement = a.xid(3);
        let root = a.root;
        let request = core_wire::create_pixmap(order, 24, replacement, root, 4, 4);
        let error = expect_error(&mut a, &mut server, &request);
        ensure!(
            error.code == ERROR_BAD_ALLOC,
            "{order:?} retained pixels did not hold the budget: {}",
            error.code
        );
        drop(b);
        sync(&mut a, &mut server);
        a.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, replacement, root, 4, 4),
        );
        let reply = a.roundtrip(&mut server, &core_wire::get_geometry(order, replacement));
        let geometry = core_wire::parse_geometry(order, &reply);
        ensure!(
            geometry.depth == 24 && geometry.width == 4 && geometry.height == 4,
            "{order:?} replacement pixmap is {geometry:?} after credit return"
        );
    }
    Ok(())
}

/// TC-108: creation IDs follow the connection allocation; window destruction
/// retires pictures (AC-64).
pub fn picture_creation_ids_follow_the_allocation() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut a, major, _) = attach(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let window = a.xid(1);
        let picture_a = a.xid(2);
        let picture_b = b.xid(2);
        a.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                a.root,
                -1,
                -1,
                4,
                4,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        // A foreign allocation.
        let error = expect_error(
            &mut a,
            &mut server,
            &render::create_picture(
                order,
                major,
                picture_b,
                window,
                render::FORMAT_XRGB24,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_ID_CHOICE,
            "{order:?} foreign allocation error code {}",
            error.code
        );
        // A live XID.
        let error = expect_error(
            &mut a,
            &mut server,
            &render::create_picture(order, major, window, window, render::FORMAT_XRGB24, 0, &[]),
        );
        ensure!(
            error.code == ERROR_BAD_ID_CHOICE,
            "{order:?} live XID error code {}",
            error.code
        );
        pixmap_picture(
            &mut a,
            &mut server,
            major,
            window,
            picture_a,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        pixmap_picture(
            &mut b,
            &mut server,
            major,
            window,
            picture_b,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        a.send_and_pump(&mut server, &core_wire::destroy_window(order, window));
        let base = error_base(&mut server, order);
        for (client, picture) in [(&mut a, picture_a), (&mut b, picture_b)] {
            let error = expect_error(
                client,
                &mut server,
                &render::free_picture(order, major, picture),
            );
            ensure!(
                error.code == base + 1,
                "{order:?} destroyed window picture error {}",
                error.code
            );
        }
    }
    Ok(())
}

/// TC-109: picture clips limit writes in both the original and moved union
/// and can be removed (AC-65).
pub fn picture_clips_restrict_writes() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        let pixmap = client.xid(1);
        let picture = client.xid(2);
        let other = client.xid(3);
        create_pixmap(&mut client, &mut server, 24, pixmap, 6, 6);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        create_pixmap(&mut client, &mut server, 24, other, 1, 1);
        let blue = Color {
            red: 0,
            green: 0,
            blue: 0xFFFF,
            alpha: 0xFFFF,
        };
        let red = Color {
            red: 0xFFFF,
            green: 0,
            blue: 0,
            alpha: 0xFFFF,
        };
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            blue,
            &[(0, 0, 6, 6)],
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(
                order,
                major,
                picture,
                1,
                1,
                &[(0, 0, 2, 2), (2, 2, 2, 2)],
            ),
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            red,
            &[(0, 0, 6, 6)],
        );
        for (x, y, expected) in [
            (1, 1, 0x00FF_0000),
            (2, 2, 0x00FF_0000),
            (4, 4, 0x00FF_0000),
            (0, 0, 0x0000_00FF),
            (5, 0, 0x0000_00FF),
        ] {
            let pixel = pixel(&mut client, &mut server, pixmap, x, y);
            ensure!(
                pixel == expected,
                "{order:?} clip pixel ({x},{y}) is {pixel:#010x}"
            );
        }
        // Moving the origin moves the union.
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                picture,
                render::CP_CLIP_XORIGIN | render::CP_CLIP_YORIGIN,
                &[
                    render::Attribute {
                        bit: render::CP_CLIP_XORIGIN,
                        value: 3,
                    },
                    render::Attribute {
                        bit: render::CP_CLIP_YORIGIN,
                        value: 3,
                    },
                ],
            ),
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            red,
            &[(0, 0, 6, 6)],
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 3, 3) == 0x00FF_0000
                && pixel(&mut client, &mut server, pixmap, 1, 1) == 0x00FF_0000,
            "{order:?} moved clip writes are wrong"
        );
        // An empty list clips everything.
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(order, major, picture, 0, 0, &[]),
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            blue,
            &[(0, 0, 6, 6)],
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 1, 1) == 0x00FF_0000,
            "{order:?} empty clip wrote pixels"
        );
        // ClipMask=None removes the clip.
        client.send_and_pump(
            &mut server,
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
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            blue,
            &[(0, 0, 6, 6)],
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 1, 1) == 0x0000_00FF,
            "{order:?} ClipMask=None did not restore drawing"
        );
        // Overlapping clip rectangles form one union: a single request
        // composites the overlap exactly once.
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(
                order,
                major,
                picture,
                0,
                0,
                &[(0, 0, 3, 3), (1, 1, 3, 3)],
            ),
        );
        client.send_and_pump(
            &mut server,
            &render::fill_rectangles(
                order,
                major,
                render::OP_OVER,
                picture,
                Color {
                    red: 0x8080,
                    green: 0,
                    blue: 0,
                    alpha: 0x8080,
                },
                &[(0, 0, 4, 4)],
            ),
        );
        let overlap = pixel(&mut client, &mut server, pixmap, 1, 1);
        let single = pixel(&mut client, &mut server, pixmap, 0, 0);
        ensure!(
            render::rgb(overlap) == (128, 0, 127),
            "{order:?} overlapping clip composed more than once: {:?}",
            render::rgb(overlap)
        );
        ensure!(
            overlap == single,
            "{order:?} union overlap differs from a single clip member"
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 4, 4) == 0x0000_00FF,
            "{order:?} write escaped the clip union"
        );
    }
    Ok(())
}

/// TC-110: a Normal-repeat source tiles inside the destination clip and
/// writes nothing outside it (AC-65).
pub fn clipped_source_tiles_with_normal_repeat() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major);
        let source = client.xid(1);
        let source_picture = client.xid(2);
        let destination = client.xid(3);
        let destination_picture = client.xid(4);
        create_pixmap(&mut client, &mut server, 24, source, 1, 1);
        create_pixmap(&mut client, &mut server, 24, destination, 4, 4);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            source,
            source_picture,
            render::FORMAT_XRGB24,
            render::CP_REPEAT,
            &[render::Attribute {
                bit: render::CP_REPEAT,
                value: render::REPEAT_NORMAL,
            }],
        );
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
        let green = Color {
            red: 0,
            green: 0xFFFF,
            blue: 0,
            alpha: 0xFFFF,
        };
        fill(
            &mut client,
            &mut server,
            major,
            source_picture,
            green,
            &[(0, 0, 1, 1)],
        );
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 4, 4)],
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(
                order,
                major,
                destination_picture,
                0,
                0,
                &[(0, 0, 2, 2)],
            ),
        );
        client.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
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
                4,
                4,
            ),
        );
        for (x, y) in [(0, 0), (1, 1)] {
            ensure!(
                pixel(&mut client, &mut server, destination, x, y) == 0x0000_FF00,
                "{order:?} tiled sample ({x},{y}) is wrong"
            );
        }
        for (x, y) in [(2, 0), (0, 2), (3, 3)] {
            ensure!(
                pixel(&mut client, &mut server, destination, x, y) == 0x0000_00FF,
                "{order:?} destination outside its clip was written at ({x},{y})"
            );
        }
        // A source clip limits reads before Normal repeat: only the clipped
        // source coordinate is readable.
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                destination_picture,
                render::CP_CLIP_MASK,
                &[render::Attribute {
                    bit: render::CP_CLIP_MASK,
                    value: 0,
                }],
            ),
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
        client.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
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
                4,
                4,
            ),
        );
        ensure!(
            pixel(&mut client, &mut server, destination, 0, 0) == 0x0000_FF00,
            "{order:?} clipped source lost its readable sample"
        );
        ensure!(
            pixel(&mut client, &mut server, destination, 1, 1) == 0x0000_FF00,
            "{order:?} a source-clipped sample overwrote its destination pixel"
        );
    }
    Ok(())
}

/// TC-111: premultiplied masked Over matches C-67 (AC-66).
pub fn masked_over_uses_premultiplied_channels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major);
        let destination = client.xid(1);
        let destination_picture = client.xid(2);
        let solid = client.xid(3);
        let mask = client.xid(4);
        let mask_picture = client.xid(5);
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
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 1, 1)],
        );
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(
                order,
                major,
                solid,
                Color {
                    red: 0x8080,
                    green: 0,
                    blue: 0,
                    alpha: 0x8080,
                },
            ),
        );
        client.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_OVER,
                solid,
                0,
                destination_picture,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                1,
            ),
        );
        let unmasked = pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            render::rgb(unmasked) == (128, 0, 127),
            "{order:?} unmasked Over is {:?}",
            render::rgb(unmasked)
        );
        // Reset to blue, then apply the same color through an A8 mask code 128.
        fill(
            &mut client,
            &mut server,
            major,
            destination_picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 1, 1)],
        );
        create_pixmap(&mut client, &mut server, 8, mask, 1, 1);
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
                alpha: 0x8080,
            },
            &[(0, 0, 1, 1)],
        );
        client.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_OVER,
                solid,
                mask_picture,
                destination_picture,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                1,
            ),
        );
        let masked = pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            render::rgb(masked) == (64, 0, 191),
            "{order:?} masked Over is {:?}",
            render::rgb(masked)
        );
    }
    Ok(())
}

/// TC-112: Src samples before the request and writes transparent pixels as
/// black (AC-66).
pub fn src_reads_pre_request_pixels_and_writes_black_past_bounds() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major);
        let pixmap = client.xid(1);
        let picture = client.xid(2);
        create_pixmap(&mut client, &mut server, 24, pixmap, 2, 2);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        // Distinct pixels through FillRectangles(Src).
        let colors = [0x0011_2233u32, 0x0044_5566, 0x0077_8899, 0x00AA_BBCC];
        for (index, (x, y)) in [(0, 0), (1, 0), (0, 1), (1, 1)].iter().enumerate() {
            let value = colors[index];
            fill(
                &mut client,
                &mut server,
                major,
                picture,
                Color {
                    red: (((value >> 16) & 0xFF) * 257) as u16,
                    green: (((value >> 8) & 0xFF) * 257) as u16,
                    blue: ((value & 0xFF) * 257) as u16,
                    alpha: 0xFFFF,
                },
                &[(*x, *y, 1, 1)],
            );
        }
        // Shifted by (1,1): dst(0,0)=src(1,1), dst(1,1)=outside → black.
        client.send_and_pump(
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_SRC,
                picture,
                0,
                picture,
                1,
                1,
                0,
                0,
                0,
                0,
                2,
                2,
            ),
        );
        let origin = pixel(&mut client, &mut server, pixmap, 0, 0);
        let corner = pixel(&mut client, &mut server, pixmap, 1, 1);
        ensure!(
            origin == 0x00AA_BBCC,
            "{order:?} aliased Src did not read pre-request pixels: {origin:#010x}"
        );
        ensure!(
            corner == 0x0000_0000,
            "{order:?} source past bounds did not write black: {corner:#010x}"
        );
    }
    Ok(())
}

/// TC-113: overlapping FillRectangles compose once per covering rectangle
/// (AC-67).
pub fn overlapping_fill_rectangles_compose_in_order() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        let pixmap = client.xid(1);
        let picture = client.xid(2);
        create_pixmap(&mut client, &mut server, 24, pixmap, 4, 4);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 4, 4)],
        );
        client.send_and_pump(
            &mut server,
            &render::fill_rectangles(
                order,
                major,
                render::OP_OVER,
                picture,
                Color {
                    red: 0x8080,
                    green: 0,
                    blue: 0,
                    alpha: 0x8080,
                },
                &[(0, 0, 3, 3), (1, 1, 3, 3)],
            ),
        );
        for (x, y, expected) in [
            (3, 0, (0, 0, 255)),
            (0, 0, (128, 0, 127)),
            (1, 1, (192, 0, 63)),
        ] {
            let pixel = pixel(&mut client, &mut server, pixmap, x, y);
            ensure!(
                render::rgb(pixel) == expected,
                "{order:?} FillRectangles pixel ({x},{y}) is {:?}",
                render::rgb(pixel)
            );
        }
    }
    Ok(())
}

/// Build a trapezoid with the demo geometry: top `2`, bottom `9`, a vertical
/// left edge at `2 + 33/64` and a right edge from `(12, 2)` to `(10, 9)`.
fn demo_trap(top: f64, bottom: f64, left: f64, right_top: f64, right_bottom: f64) -> Trap {
    let fixed = |value: f64| (value * 65536.0) as i32;
    Trap {
        top: fixed(top),
        bottom: fixed(bottom),
        left: (fixed(left), fixed(top), fixed(left), fixed(bottom)),
        right: (
            fixed(right_top),
            fixed(top),
            fixed(right_bottom),
            fixed(bottom),
        ),
    }
}

/// TC-114: trapezoids align to the floored first trap origin, honour
/// coverage and clip negative coordinates (AC-68).
pub fn trapezoid_coverage_matches_the_contract() -> Result<(), String> {
    let fixed = |value: f64| (value * 65536.0) as i32;
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        let pixmap = client.xid(1);
        let picture = client.xid(2);
        let source = client.xid(3);
        let source_picture = client.xid(4);
        let solid = client.xid(5);
        create_pixmap(&mut client, &mut server, 24, pixmap, 10, 10);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 10, 10)],
        );
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(
                order,
                major,
                solid,
                Color {
                    red: 0xFFFF,
                    green: 0,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ),
        );
        // The demo geometry checks the A8 coverage value.
        let trap = demo_trap(2.0, 9.0, 2.0 + 33.0 / 64.0, 12.0, 10.0);
        client.send_and_pump(
            &mut server,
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
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 0, 4)) == (0, 0, 255),
            "{order:?} outside trapezoid is not blue"
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 2, 4)) == (120, 0, 135),
            "{order:?} edge pixel is {:?}",
            render::rgb(pixel(&mut client, &mut server, pixmap, 2, 4))
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 4, 4)) == (255, 0, 0),
            "{order:?} interior pixel is not red"
        );
        // A nonuniform source shows the global alignment: the union bounds
        // start left of the first trap's floored origin.
        create_pixmap(&mut client, &mut server, 24, source, 8, 8);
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
        for y in 0..8i16 {
            for x in 0..8i16 {
                fill(
                    &mut client,
                    &mut server,
                    major,
                    source_picture,
                    Color {
                        red: (x as u16 * 16) * 257,
                        green: (y as u16 * 16) * 257,
                        blue: 0x80 * 257,
                        alpha: 0xFFFF,
                    },
                    &[(x, y, 1, 1)],
                );
            }
        }
        let mut sloped = Trap {
            top: fixed(2.25),
            bottom: fixed(6.75),
            left: (fixed(1.5), fixed(2.25), fixed(3.0), fixed(6.75)),
            right: (fixed(6.5), fixed(2.25), fixed(5.0), fixed(6.75)),
        };
        let translated = Trap {
            top: fixed(3.0),
            bottom: fixed(5.0),
            left: (fixed(0.25), fixed(3.0), fixed(0.75), fixed(5.0)),
            right: (fixed(3.0), fixed(3.0), fixed(2.5), fixed(5.0)),
        };
        let pattern_dst = client.xid(6);
        let pattern_picture = client.xid(7);
        create_pixmap(&mut client, &mut server, 24, pattern_dst, 10, 10);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pattern_dst,
            pattern_picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            pattern_picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 10, 10)],
        );
        // src=(0,0) names the first trap's floored origin (1,2).
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_SRC,
                source_picture,
                pattern_picture,
                render::FORMAT_A8,
                0,
                0,
                &[sloped, translated],
            ),
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pattern_dst, 3, 4)) == (32, 32, 128),
            "{order:?} sloped trap sampled the wrong source pixel: {:?}",
            render::rgb(pixel(&mut client, &mut server, pattern_dst, 3, 4))
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pattern_dst, 1, 4)) == (0, 32, 128),
            "{order:?} trap left of the origin sampled the wrong source pixel: {:?}",
            render::rgb(pixel(&mut client, &mut server, pattern_dst, 1, 4))
        );
        // Reversed side endpoints draw the same pixels.
        let mut reversed = sloped;
        reversed.left = (sloped.left.2, sloped.left.3, sloped.left.0, sloped.left.1);
        reversed.right = (
            sloped.right.2,
            sloped.right.3,
            sloped.right.0,
            sloped.right.1,
        );
        let forward_dst = client.xid(8);
        let forward_picture = client.xid(9);
        let reversed_dst = client.xid(10);
        let reversed_picture = client.xid(11);
        for (dst, dst_picture) in [
            (forward_dst, forward_picture),
            (reversed_dst, reversed_picture),
        ] {
            create_pixmap(&mut client, &mut server, 24, dst, 10, 10);
            pixmap_picture(
                &mut client,
                &mut server,
                major,
                dst,
                dst_picture,
                render::FORMAT_XRGB24,
                0,
                &[],
            );
            fill(
                &mut client,
                &mut server,
                major,
                dst_picture,
                Color {
                    red: 0,
                    green: 0,
                    blue: 0xFFFF,
                    alpha: 0xFFFF,
                },
                &[(0, 0, 10, 10)],
            );
        }
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_SRC,
                source_picture,
                forward_picture,
                render::FORMAT_A8,
                0,
                0,
                &[sloped],
            ),
        );
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_SRC,
                source_picture,
                reversed_picture,
                render::FORMAT_A8,
                0,
                0,
                &[reversed],
            ),
        );
        let forward = image(
            &mut client,
            &mut server,
            forward_dst,
            0,
            0,
            10,
            10,
            u32::MAX,
        );
        let reversed = image(
            &mut client,
            &mut server,
            reversed_dst,
            0,
            0,
            10,
            10,
            u32::MAX,
        );
        ensure!(
            forward.data == reversed.data,
            "{order:?} reversed side endpoints changed the pixels"
        );
        // Empty traps do not draw.
        let empty = Trap {
            top: 6 << 16,
            bottom: 6 << 16,
            left: (0, 0, 0, 0),
            right: (0, 0, 0, 0),
        };
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_OVER,
                solid,
                picture,
                render::FORMAT_A8,
                0,
                0,
                &[empty],
            ),
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 2, 4) == 0x0078_0087,
            "{order:?} empty trap changed pixels"
        );
        // Distinct top/bottom with coincident sides is a zero-area trap and
        // must not draw either; check a pixel inside its y-range.
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 10, 10)],
        );
        let coincident = Trap {
            top: 1 << 16,
            bottom: 3 << 16,
            left: (2 << 16, 1 << 16, 2 << 16, 3 << 16),
            right: (2 << 16, 1 << 16, 2 << 16, 3 << 16),
        };
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_OVER,
                solid,
                picture,
                render::FORMAT_A8,
                0,
                0,
                &[coincident],
            ),
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 2, 2)) == (0, 0, 255),
            "{order:?} zero-area trap changed pixels"
        );
        // Negative coordinates are clipped by the destination bounds: the
        // trap starts left of x=0 (left ≈ -1.48, right 6..8), so the visible
        // strip including x=0 is drawn and pixels past its right or above its
        // top stay untouched.
        let mut negative = trap;
        negative.left.0 -= 4 << 16;
        negative.left.2 -= 4 << 16;
        negative.right.0 -= 4 << 16;
        negative.right.2 -= 4 << 16;
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_OVER,
                solid,
                picture,
                render::FORMAT_A8,
                0,
                0,
                &[negative],
            ),
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 0, 4)) == (255, 0, 0),
            "{order:?} negative-coordinate trap did not draw across x=0"
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 4, 4)) == (255, 0, 0),
            "{order:?} negative-coordinate trap did not draw inside its bounds"
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 9, 4)) == (0, 0, 255),
            "{order:?} negative-coordinate trap drew past its right bound"
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 1, 1)) == (0, 0, 255),
            "{order:?} negative-coordinate trap did not clip above its top"
        );
    }
    Ok(())
}

/// TC-115: overlapping identical traps saturate an explicit A8 mask but
/// composite twice when the mask format is None (AC-68).
pub fn overlapping_traps_saturate_an_explicit_mask() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        let pixmap = client.xid(1);
        let picture = client.xid(2);
        let solid = client.xid(3);
        create_pixmap(&mut client, &mut server, 24, pixmap, 4, 4);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 4, 4)],
        );
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(
                order,
                major,
                solid,
                Color {
                    red: 0x8080,
                    green: 0,
                    blue: 0,
                    alpha: 0x8080,
                },
            ),
        );
        // A wide trap covers every sample of pixel (1,1).
        let trap = demo_trap(1.0, 3.0, 1.0, 3.0, 3.0);
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_OVER,
                solid,
                picture,
                render::FORMAT_A8,
                0,
                0,
                &[trap, trap],
            ),
        );
        let saturated = pixel(&mut client, &mut server, pixmap, 1, 1);
        ensure!(
            render::rgb(saturated) == (128, 0, 127),
            "{order:?} saturated A8 overlap is {:?}",
            render::rgb(saturated)
        );
        // An explicit A1 mask also saturates: both traps cover the pixel
        // centre, so the union composites once.
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 4, 4)],
        );
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_OVER,
                solid,
                picture,
                render::FORMAT_A1,
                0,
                0,
                &[trap, trap],
            ),
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 1, 1)) == (128, 0, 127),
            "{order:?} explicit A1 overlap is not a single saturated composite"
        );
        // Reset, then compare with per-trap composites (mask format None).
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 4, 4)],
        );
        // A solid has no attributes; a drawable ARGB32 source carries the
        // premultiplied alpha used by the per-trap composites.
        let source = client.xid(4);
        let source_picture = client.xid(5);
        create_pixmap(&mut client, &mut server, 32, source, 1, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            source,
            source_picture,
            render::FORMAT_ARGB32,
            render::CP_POLY_EDGE,
            &[render::Attribute {
                bit: render::CP_POLY_EDGE,
                value: 1,
            }],
        );
        for (poly_edge, label) in [(1u32, "Smooth"), (0u32, "Sharp")] {
            if poly_edge == 0 {
                client.send_and_pump(
                    &mut server,
                    &render::change_picture(
                        order,
                        major,
                        source_picture,
                        render::CP_POLY_EDGE,
                        &[render::Attribute {
                            bit: render::CP_POLY_EDGE,
                            value: 0,
                        }],
                    ),
                );
            }
            fill(
                &mut client,
                &mut server,
                major,
                source_picture,
                Color {
                    red: 0x8080,
                    green: 0,
                    blue: 0,
                    alpha: 0x8080,
                },
                &[(0, 0, 1, 1)],
            );
            fill(
                &mut client,
                &mut server,
                major,
                picture,
                Color {
                    red: 0,
                    green: 0,
                    blue: 0xFFFF,
                    alpha: 0xFFFF,
                },
                &[(0, 0, 4, 4)],
            );
            client.send_and_pump(
                &mut server,
                &render::trapezoids(
                    order,
                    major,
                    render::OP_OVER,
                    source_picture,
                    picture,
                    0,
                    0,
                    0,
                    &[trap, trap],
                ),
            );
            let twice = pixel(&mut client, &mut server, pixmap, 1, 1);
            ensure!(
                render::rgb(twice) == (192, 0, 63),
                "{order:?} {label} per-trap composite is {:?}",
                render::rgb(twice)
            );
        }
        // A1 coverage edges are fully on or off: a pixel outside the trap
        // keeps the blue destination.
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 4, 4)],
        );
        client.send_and_pump(
            &mut server,
            &render::change_picture(
                order,
                major,
                source_picture,
                render::CP_POLY_EDGE,
                &[render::Attribute {
                    bit: render::CP_POLY_EDGE,
                    value: 0,
                }],
            ),
        );
        fill(
            &mut client,
            &mut server,
            major,
            source_picture,
            Color {
                red: 0x8080,
                green: 0,
                blue: 0,
                alpha: 0x8080,
            },
            &[(0, 0, 1, 1)],
        );
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_OVER,
                source_picture,
                picture,
                0,
                0,
                0,
                &[trap],
            ),
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 1, 1)) == (128, 0, 127),
            "{order:?} A1 on-edge sample is not fully covered"
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 0, 0)) == (0, 0, 255),
            "{order:?} A1 off-edge sample was written"
        );
        // A partially covered pixel is fully on when its centre is inside,
        // and fully off when the centre is outside (Sharp).
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 4, 4)],
        );
        let half = Trap {
            top: 0,
            bottom: 2 << 16,
            left: (0, 0, 0, 2 << 16),
            right: ((0.75 * 65536.0) as i32, 0, (0.75 * 65536.0) as i32, 2 << 16),
        };
        client.send_and_pump(
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_OVER,
                source_picture,
                picture,
                0,
                0,
                0,
                &[half],
            ),
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 0, 0)) == (128, 0, 127),
            "{order:?} Sharp partial pixel with an inside centre is not fully on"
        );
        ensure!(
            render::rgb(pixel(&mut client, &mut server, pixmap, 1, 0)) == (0, 0, 255),
            "{order:?} Sharp partial pixel with an outside centre was written"
        );
    }
    Ok(())
}

/// TC-116: invalid picture attributes and trapezoid sides preserve state
/// (AC-69).
pub fn invalid_attributes_and_traps_preserve_state() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        let pixmap = client.xid(1);
        let picture = client.xid(2);
        create_pixmap(&mut client, &mut server, 24, pixmap, 2, 2);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        // A clip that must survive every rejected edit.
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(order, major, picture, 0, 0, &[(0, 0, 1, 1)]),
        );
        let fresh = client.xid(20);
        let mut previous: Option<u16> = None;
        let implementation_values = [
            (render::CP_REPEAT, render::REPEAT_PAD),
            (render::CP_REPEAT, render::REPEAT_REFLECT),
            (render::CP_ALPHA_MAP, picture),
            (render::CP_CLIP_MASK, pixmap),
            (render::CP_SUBWINDOW_MODE, 1),
            (render::CP_DITHER, 1),
            (render::CP_COMPONENT_ALPHA, 1),
            (render::CP_ALPHA_XORIGIN, 1),
            (render::CP_ALPHA_YORIGIN, 1),
        ];
        // Both creation and change classify the same unsupported values as
        // BadImplementation, in request order.
        for (mask, value) in implementation_values {
            let error = expect_error(
                &mut client,
                &mut server,
                &render::create_picture(
                    order,
                    major,
                    fresh,
                    pixmap,
                    render::FORMAT_XRGB24,
                    mask,
                    &[render::Attribute { bit: mask, value }],
                ),
            );
            ensure!(
                error.code == ERROR_BAD_IMPLEMENTATION,
                "{order:?} CreatePicture {mask:#x}={value} error {}",
                error.code
            );
            if let Some(previous) = previous {
                ensure!(
                    error.sequence == previous.wrapping_add(1),
                    "{order:?} CreatePicture sequence {} after {previous}",
                    error.sequence
                );
            }
            previous = Some(error.sequence);
            let error = expect_error(
                &mut client,
                &mut server,
                &render::change_picture(
                    order,
                    major,
                    picture,
                    mask,
                    &[render::Attribute { bit: mask, value }],
                ),
            );
            ensure!(
                error.code == ERROR_BAD_IMPLEMENTATION,
                "{order:?} ChangePicture {mask:#x}={value} error {}",
                error.code
            );
            if let Some(previous) = previous {
                ensure!(
                    error.sequence == previous.wrapping_add(1),
                    "{order:?} ChangePicture sequence {} after {previous}",
                    error.sequence
                );
            }
            previous = Some(error.sequence);
        }
        // Unknown bits and invalid enums are BadValue.
        let error = expect_error(
            &mut client,
            &mut server,
            &render::create_picture(
                order,
                major,
                fresh,
                pixmap,
                render::FORMAT_XRGB24,
                1 << 20,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE && error.sequence == previous.unwrap().wrapping_add(1),
            "{order:?} unknown attribute bit error {}/{}",
            error.code,
            error.sequence
        );
        previous = Some(error.sequence);
        for (bit, value) in [
            (render::CP_CLIP_XORIGIN, 0x0001_0000u32),
            (render::CP_POLY_MODE, 2),
            (render::CP_POLY_EDGE, 2),
        ] {
            let error = expect_error(
                &mut client,
                &mut server,
                &render::change_picture(
                    order,
                    major,
                    picture,
                    bit,
                    &[render::Attribute { bit, value }],
                ),
            );
            ensure!(
                error.code == ERROR_BAD_VALUE
                    && error.sequence == previous.unwrap().wrapping_add(1),
                "{order:?} value {value} for {bit:#x} error {}/{}",
                error.code,
                error.sequence
            );
            previous = Some(error.sequence);
        }
        // The clip survived: a full fill touches only its rectangle.
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0xFFFF,
                green: 0,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(0, 0, 2, 2)],
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == 0x00FF_0000
                && pixel(&mut client, &mut server, pixmap, 1, 1) == 0,
            "{order:?} rejected edits changed the picture clip"
        );
        // Horizontal left, horizontal right and crossed sides are BadValue
        // and write nothing.
        let solid = client.xid(3);
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(
                order,
                major,
                solid,
                Color {
                    red: 0,
                    green: 0xFFFF,
                    blue: 0,
                    alpha: 0xFFFF,
                },
            ),
        );
        let horizontal_left = Trap {
            top: 0,
            bottom: 2 << 16,
            left: (0, 1 << 16, 2 << 16, 1 << 16),
            right: (2 << 16, 0, 2 << 16, 2 << 16),
        };
        let horizontal_right = Trap {
            top: 0,
            bottom: 2 << 16,
            left: (0, 0, 0, 2 << 16),
            right: (0, 1 << 16, 2 << 16, 1 << 16),
        };
        let crossed = Trap {
            top: 0,
            bottom: 2 << 16,
            left: (2 << 16, 0, 2 << 16, 2 << 16),
            right: (0, 0, 0, 2 << 16),
        };
        // The clip fill, its two GetImage read-backs and CreateSolidFill
        // follow the last rejected edit.
        let mut expected = previous.unwrap().wrapping_add(5);
        for trap in [horizontal_left, horizontal_right, crossed] {
            let error = expect_error(
                &mut client,
                &mut server,
                &render::trapezoids(
                    order,
                    major,
                    render::OP_OVER,
                    solid,
                    picture,
                    render::FORMAT_A8,
                    0,
                    0,
                    &[demo_trap(0.0, 2.0, 0.0, 2.0, 2.0), trap],
                ),
            );
            ensure!(
                error.code == ERROR_BAD_VALUE && error.sequence == expected,
                "{order:?} invalid trap error {}/{} expected {expected}",
                error.code,
                error.sequence
            );
            expected = expected.wrapping_add(1);
        }
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == 0x00FF_0000
                && pixel(&mut client, &mut server, pixmap, 1, 1) == 0,
            "{order:?} rejected traps changed pixels"
        );
        // Removing the clip restores unrestricted drawing.
        client.send_and_pump(
            &mut server,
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
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0xFFFF,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(0, 0, 2, 2)],
        );
        ensure!(
            pixel(&mut client, &mut server, pixmap, 1, 1) == 0x0000_FF00,
            "{order:?} ClipMask=None did not restore drawing"
        );
    }
    Ok(())
}

/// TC-117: picture credit and the raster bound fail with BadAlloc without
/// losing the refused ID (AC-72).
pub fn picture_credit_and_raster_limit_are_recoverable() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major);
        let pixmap = client.xid(1);
        create_pixmap(&mut client, &mut server, 24, pixmap, 1, 1);
        let refused = client.xid(64 * 1024 - 1);
        let mut created = 0;
        loop {
            let picture = client.xid(2 + created as u32);
            client.send_and_pump(
                &mut server,
                &render::create_picture(
                    order,
                    major,
                    picture,
                    pixmap,
                    render::FORMAT_XRGB24,
                    0,
                    &[],
                ),
            );
            if client.has_pending() {
                let packet = client.packet();
                let error = crate::session::parse_error(order, &packet);
                ensure!(
                    error.code == ERROR_BAD_ALLOC,
                    "{order:?} exhausted picture credit code {}",
                    error.code
                );
                break;
            }
            created += 1;
        }
        ensure!(created > 0, "{order:?} no picture ever created");
        // Free one picture and reuse the refused XID.
        client.send_and_pump(
            &mut server,
            &render::free_picture(order, major, client.xid(2)),
        );
        client.send_and_pump(
            &mut server,
            &render::create_picture(order, major, refused, pixmap, render::FORMAT_XRGB24, 0, &[]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} refused picture ID was not reusable"
        );
        // Work over the raster limit is BadAlloc and changes nothing.
        // Default pixel budget is 64 MiB, so 4096 x 4098 overflows it.
        let width = 4096u16;
        let height = 4098u16;
        let error = expect_error(
            &mut client,
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_SRC,
                refused,
                0,
                refused,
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
        ensure!(
            error.code == ERROR_BAD_ALLOC,
            "{order:?} raster limit error {}",
            error.code
        );
    }
    Ok(())
}

/// TC-120: operand failures are classified and the session continues
/// (AC-72).
pub fn operand_failures_are_classified() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major);
        let pixmap = client.xid(1);
        let picture = client.xid(2);
        let input_only = client.xid(3);
        let missing = client.xid(4);
        let solid = client.xid(5);
        create_pixmap(&mut client, &mut server, 24, pixmap, 2, 2);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            major,
            picture,
            Color {
                red: 0,
                green: 0,
                blue: 0xFFFF,
                alpha: 0xFFFF,
            },
            &[(0, 0, 2, 2)],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                input_only,
                client.root,
                -1,
                -1,
                2,
                2,
                0,
                core_wire::INPUT_ONLY,
                &core_wire::WindowAttributes::default(),
            ),
        );
        client.send_and_pump(
            &mut server,
            &render::create_solid_fill(order, major, solid, Color::default()),
        );
        let base = error_base(&mut server, order);
        let fresh = client.xid(20);
        let cases: Vec<(&str, Vec<u8>, u8)> = vec![
            (
                "missing drawable",
                render::create_picture(order, major, fresh, missing, render::FORMAT_XRGB24, 0, &[]),
                ERROR_BAD_DRAWABLE,
            ),
            (
                "InputOnly drawable",
                render::create_picture(
                    order,
                    major,
                    fresh,
                    input_only,
                    render::FORMAT_XRGB24,
                    0,
                    &[],
                ),
                ERROR_BAD_MATCH,
            ),
            (
                "unknown format",
                render::create_picture(order, major, fresh, pixmap, 99, 0, &[]),
                base,
            ),
            (
                "format mismatch",
                render::create_picture(order, major, fresh, pixmap, render::FORMAT_ARGB32, 0, &[]),
                ERROR_BAD_MATCH,
            ),
            (
                "undefined operator",
                render::composite(order, major, 200, 0, 0, picture, 0, 0, 0, 0, 0, 0, 1, 1),
                base + 2,
            ),
            (
                "unsupported operator",
                render::composite(
                    order,
                    major,
                    render::OP_IN,
                    0,
                    0,
                    picture,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    1,
                    1,
                ),
                ERROR_BAD_IMPLEMENTATION,
            ),
            (
                "solid target",
                render::fill_rectangles(
                    order,
                    major,
                    render::OP_SRC,
                    solid,
                    Color::default(),
                    &[(0, 0, 1, 1)],
                ),
                ERROR_BAD_MATCH,
            ),
            (
                "unsupported mask format",
                render::trapezoids(
                    order,
                    major,
                    render::OP_SRC,
                    picture,
                    picture,
                    render::FORMAT_XRGB24,
                    0,
                    0,
                    &[demo_trap(0.0, 1.0, 0.0, 1.0, 1.0)],
                ),
                ERROR_BAD_IMPLEMENTATION,
            ),
            (
                "unknown mask format",
                render::trapezoids(
                    order,
                    major,
                    render::OP_SRC,
                    picture,
                    picture,
                    99,
                    0,
                    0,
                    &[demo_trap(0.0, 1.0, 0.0, 1.0, 1.0)],
                ),
                base,
            ),
        ];
        let mut previous: Option<u16> = None;
        for (label, request, expected) in cases {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == expected && error.major == major,
                "{order:?} {label} error {}/{}",
                error.code,
                error.major
            );
            if let Some(previous) = previous {
                ensure!(
                    error.sequence == previous.wrapping_add(1),
                    "{order:?} {label} sequence {} after {previous}",
                    error.sequence
                );
            }
            previous = Some(error.sequence);
        }
        // Failed requests changed no pixels.
        ensure!(
            pixel(&mut client, &mut server, pixmap, 0, 0) == 0x0000_00FF
                && pixel(&mut client, &mut server, pixmap, 1, 1) == 0x0000_00FF,
            "{order:?} a rejected operand changed the destination"
        );
        // The refused creation XID is still free and usable.
        let refused = previous.expect("at least one error");
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            fresh,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        ensure!(
            !client.has_pending(),
            "{order:?} refused XID was not reusable"
        );
        client.send_and_pump(&mut server, &render::free_picture(order, major, fresh));
        let reply = client.roundtrip(&mut server, &render::query_version(order, major, 0, 11));
        ensure!(
            render::parse_version(order, &reply)
                == render::Version {
                    major: 0,
                    minor: 11
                },
            "{order:?} session did not recover"
        );
        // Two GetImage read-backs, CreatePicture, FreePicture and
        // QueryVersion follow the last error.
        ensure!(
            order.u16(&reply[2..4]) == refused.wrapping_add(5),
            "{order:?} recovery reply sequence {}",
            order.u16(&reply[2..4])
        );
    }
    Ok(())
}

/// TC-118: RENDER writes on a shaped, mapped window appear in a later host
/// frame without bypassing SHAPE, and leases keep their bytes (AC-70).
pub fn render_writes_appear_in_frames() -> Result<(), String> {
    use xserver_core::profile::ENABLED_SHAPE;
    use xserver_core::{ExtensionRegistry, HostEvent, ServerConfig};

    for order in [Order::Le, Order::Be] {
        let descriptors = select(ENABLED_RENDER | ENABLED_SHAPE).unwrap();
        let mut registry = ExtensionRegistry::new();
        for descriptor in descriptors {
            registry.register(descriptor).unwrap();
        }
        let mut config = ServerConfig::new(crate::session::COOKIE);
        config.registry = registry;
        config.embedded = true;
        config.limits.frame_credit = 8;
        config.limits.max_leases = 16;
        let mut server = Server::new(config).unwrap();
        let mut client = Client::connect(&mut server, order);
        let (render_major, _, _) =
            extension_identity(&mut client, &mut server, order, b"RENDER").expect("RENDER");
        let (shape_major, _, _) =
            extension_identity(&mut client, &mut server, order, b"SHAPE").expect("SHAPE");
        let window = client.xid(1);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                20,
                20,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        client.send_and_pump(
            &mut server,
            &crate::shape_wire::rectangles(
                order,
                shape_major,
                crate::shape_wire::OP_SET,
                crate::shape_wire::KIND_BOUNDING,
                crate::shape_wire::ORDERING_UNSORTED,
                window,
                0,
                0,
                &[crate::shape_wire::rect(0, 0, 10, 20)],
            ),
        );
        let mut surface = None;
        let mut held_tokens = Vec::new();
        while let Some(event) = server.pop_host_event() {
            if let HostEvent::Frame {
                surface: id,
                token,
                width,
                height,
                ..
            } = event
            {
                surface = Some((id, width, height));
                held_tokens.push(token.0);
            }
        }
        let Some((surface_id, width, height)) = surface else {
            return Err(format!("{order:?} mapped window produced no frame"));
        };
        let held_bytes = held_tokens
            .iter()
            .filter_map(|token| server.frame_pixels(*token).map(|pixels| pixels.to_vec()))
            .next()
            .ok_or_else(|| format!("{order:?} held lease lost its pixels"))?;
        let picture = client.xid(2);
        pixmap_picture(
            &mut client,
            &mut server,
            render_major,
            window,
            picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        fill(
            &mut client,
            &mut server,
            render_major,
            picture,
            Color {
                red: 0xFFFF,
                green: 0,
                blue: 0,
                alpha: 0xFFFF,
            },
            &[(0, 0, 20, 20)],
        );
        // In-clip X11 read-back.
        let inside = pixel(&mut client, &mut server, window, 5, 5);
        ensure!(
            render::rgb(inside) == (255, 0, 0),
            "{order:?} in-clip GetImage is {:?}",
            render::rgb(inside)
        );
        let outside = image(&mut client, &mut server, window, 15, 5, 1, 1, u32::MAX);
        ensure!(
            render::rgb(render::zpixmap_pixel(&outside, 1, 0, 0)) == (0, 0, 0),
            "{order:?} out-of-clip GetImage changed"
        );
        let mut frame = None;
        let mut damage = Vec::new();
        while let Some(event) = server.pop_host_event() {
            if let HostEvent::Frame {
                surface: id,
                token,
                damage: frame_damage,
                ..
            } = event
            {
                ensure!(
                    id == surface_id,
                    "{order:?} RENDER draw moved the surface identity"
                );
                frame = Some(token.0);
                damage = frame_damage;
            }
        }
        let Some(token) = frame else {
            return Err(format!("{order:?} RENDER draw produced no frame"));
        };
        let pixels = server
            .frame_pixels(token)
            .ok_or_else(|| format!("{order:?} new lease lost its pixels"))?
            .to_vec();
        let frame_width = width;
        let sample = |x: u32, y: u32| -> [u8; 3] {
            let offset = ((y * frame_width + x) * 4) as usize;
            [pixels[offset + 2], pixels[offset + 1], pixels[offset]]
        };
        ensure!(
            sample(5, 5) == [255, 0, 0],
            "{order:?} frame in-clip pixel is {:?}",
            sample(5, 5)
        );
        ensure!(
            sample(15, 5) == [0, 0, 0],
            "{order:?} frame out-of-clip pixel is {:?}",
            sample(15, 5)
        );
        ensure!(
            damage.iter().any(|rect| {
                5 >= rect.x
                    && 5 >= rect.y
                    && 5 < rect.x + rect.width as i32
                    && 5 < rect.y + rect.height as i32
            }),
            "{order:?} damage does not cover the changed pixel"
        );
        ensure!(
            !damage.iter().any(|rect| {
                15 >= rect.x
                    && 5 >= rect.y
                    && 15 < rect.x + rect.width as i32
                    && 5 < rect.y + rect.height as i32
            }),
            "{order:?} damage covers a clipped-out pixel"
        );
        // The earlier held lease bytes are untouched by the later frame.
        ensure!(
            held_bytes.len() == width as usize * height as usize * 4,
            "{order:?} held lease length changed"
        );
        ensure!(
            held_bytes.iter().all(|byte| *byte == 0),
            "{order:?} the frame held across the draw changed"
        );
        held_tokens.push(token);
        for token in held_tokens {
            ensure!(
                server.finish_frame(token) == xserver_core::Status::Ok,
                "{order:?} lease {token} was not returnable"
            );
        }
    }
    Ok(())
}

/// TC-279: `Composite(Saturate)` scales the masked premultiplied source by
/// `min(1, (1 - Ad) / As)`, keeps the destination when `As=0`, leaves an
/// opaque destination unchanged and honours the picture clip (AC-172, C-169).
pub fn saturate_scales_the_source_by_destination_alpha() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major);
        let destination = client.xid(1);
        let destination_picture = client.xid(2);
        let source = client.xid(3);
        let source_picture = client.xid(4);
        let mask = client.xid(5);
        let mask_picture = client.xid(6);
        create_pixmap(&mut client, &mut server, 32, destination, 2, 2);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            destination,
            destination_picture,
            render::FORMAT_ARGB32,
            0,
            &[],
        );
        create_pixmap(&mut client, &mut server, 32, source, 2, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            source,
            source_picture,
            render::FORMAT_ARGB32,
            0,
            &[],
        );
        create_pixmap(&mut client, &mut server, 8, mask, 1, 1);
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
        let destination_color = |red: u16, green: u16, blue: u16, alpha: u16| Color {
            red,
            green,
            blue,
            alpha,
        };
        let saturate = |client: &mut Client,
                        server: &mut Server,
                        src: u32,
                        mask: u32,
                        dst: u32,
                        width: u16,
                        height: u16| {
            client.send_and_pump(
                server,
                &render::composite(
                    client.order,
                    major,
                    render::OP_SATURATE,
                    src,
                    mask,
                    dst,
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
        };
        let paint = |client: &mut Client,
                     server: &mut Server,
                     picture: u32,
                     color: Color,
                     rects: &[(i16, i16, u16, u16)]| {
            fill(client, server, major, picture, color, rects)
        };

        // Half-covered destination: `As=0x4000`, `Ad=0x8000` leaves
        // `(1-Ad)/As` at one, so the masked source adds directly.
        paint(
            &mut client,
            &mut server,
            destination_picture,
            destination_color(0, 0, 0x4000, 0x4000),
            &[(0, 0, 1, 1)],
        );
        paint(
            &mut client,
            &mut server,
            source_picture,
            destination_color(0x4000, 0, 0, 0x4000),
            &[(0, 0, 1, 1)],
        );
        saturate(
            &mut client,
            &mut server,
            source_picture,
            0,
            destination_picture,
            1,
            1,
        );
        let added = pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            render::argb(added) == (64, 0, 64, 128),
            "{order:?} Saturate with scale one wrote {:?}",
            render::argb(added)
        );

        // A destination covering more than the source leaves room for the
        // full source: `Ad=0xC000` against a full source at mask 0x80 halves
        // it to `(1-Ad)/As`.
        paint(
            &mut client,
            &mut server,
            destination_picture,
            destination_color(0, 0, 0xC000, 0xC000),
            &[(0, 0, 1, 1)],
        );
        paint(
            &mut client,
            &mut server,
            source_picture,
            destination_color(0xFFFF, 0, 0, 0xFFFF),
            &[(0, 0, 1, 1)],
        );
        paint(
            &mut client,
            &mut server,
            mask_picture,
            destination_color(0, 0, 0, 0x8080),
            &[(0, 0, 1, 1)],
        );
        saturate(
            &mut client,
            &mut server,
            source_picture,
            mask_picture,
            destination_picture,
            1,
            1,
        );
        let scaled = pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            render::argb(scaled) == (64, 0, 191, 255),
            "{order:?} Saturate with a clipped scale wrote {:?}",
            render::argb(scaled)
        );

        // An opaque destination stays untouched by the source.
        paint(
            &mut client,
            &mut server,
            destination_picture,
            destination_color(0x1234, 0x5678, 0x9ABC, 0xFFFF),
            &[(0, 0, 1, 1)],
        );
        paint(
            &mut client,
            &mut server,
            source_picture,
            destination_color(0x4000, 0, 0, 0x4000),
            &[(0, 0, 1, 1)],
        );
        saturate(
            &mut client,
            &mut server,
            source_picture,
            0,
            destination_picture,
            1,
            1,
        );
        let opaque = pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            render::argb(opaque) == (0x12, 0x56, 0x9A, 0xFF),
            "{order:?} Saturate changed an opaque destination to {:?}",
            render::argb(opaque)
        );

        // A transparent source sample makes `As` zero even under a full
        // mask, which keeps the destination instead of adding anything.
        paint(
            &mut client,
            &mut server,
            destination_picture,
            destination_color(0, 0, 0x4000, 0x4000),
            &[(0, 0, 1, 1)],
        );
        paint(
            &mut client,
            &mut server,
            source_picture,
            destination_color(0x4000, 0, 0, 0),
            &[(0, 0, 1, 1)],
        );
        saturate(
            &mut client,
            &mut server,
            source_picture,
            0,
            destination_picture,
            1,
            1,
        );
        let kept = pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            render::argb(kept) == (0, 0, 64, 64),
            "{order:?} Saturate with zero source alpha wrote {:?}",
            render::argb(kept)
        );

        // A partial mask scales the source channels even when the destination
        // leaves room for all of it: `As=0x8080` halves a full source.
        paint(
            &mut client,
            &mut server,
            destination_picture,
            destination_color(0, 0, 0, 0),
            &[(0, 0, 1, 1)],
        );
        paint(
            &mut client,
            &mut server,
            source_picture,
            destination_color(0xFFFF, 0, 0, 0xFFFF),
            &[(0, 0, 1, 1)],
        );
        paint(
            &mut client,
            &mut server,
            mask_picture,
            destination_color(0, 0, 0, 0x8080),
            &[(0, 0, 1, 1)],
        );
        saturate(
            &mut client,
            &mut server,
            source_picture,
            mask_picture,
            destination_picture,
            1,
            1,
        );
        let masked_source = pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            render::argb(masked_source) == (128, 0, 0, 128),
            "{order:?} Saturate ignored the mask on the source: {:?}",
            render::argb(masked_source)
        );

        // `(1 - Ad) / As` is exactly one half here, so the red code lands on
        // `.5` and the single rounding must take the tie up (C-67).
        paint(
            &mut client,
            &mut server,
            destination_picture,
            destination_color(0, 0, 0, 0xFEFE),
            &[(0, 0, 1, 1)],
        );
        paint(
            &mut client,
            &mut server,
            source_picture,
            destination_color(0x0101, 0, 0, 0x0202),
            &[(0, 0, 1, 1)],
        );
        saturate(
            &mut client,
            &mut server,
            source_picture,
            0,
            destination_picture,
            1,
            1,
        );
        let tie = pixel(&mut client, &mut server, destination, 0, 0);
        ensure!(
            render::argb(tie) == (1, 0, 0, 255),
            "{order:?} Saturate did not round the half-way code up: {:?}",
            render::argb(tie)
        );

        // The picture clip still limits the write, and the skipped pixel
        // keeps its pre-request value.
        paint(
            &mut client,
            &mut server,
            source_picture,
            destination_color(0x4000, 0, 0, 0x4000),
            &[(0, 0, 2, 1)],
        );
        paint(
            &mut client,
            &mut server,
            destination_picture,
            destination_color(0, 0, 0x4000, 0x4000),
            &[(0, 0, 2, 1)],
        );
        client.send_and_pump(
            &mut server,
            &render::set_picture_clip_rectangles(
                order,
                major,
                destination_picture,
                0,
                0,
                &[(0, 0, 1, 1)],
            ),
        );
        saturate(
            &mut client,
            &mut server,
            source_picture,
            0,
            destination_picture,
            2,
            1,
        );
        let clipped = image(&mut client, &mut server, destination, 0, 0, 2, 1, u32::MAX);
        ensure!(
            render::zpixmap_pixel(&clipped, 2, 0, 0) == 0x8040_0040,
            "{order:?} clipped Saturate pixel is {:#010x}",
            render::zpixmap_pixel(&clipped, 2, 0, 0)
        );
        ensure!(
            render::zpixmap_pixel(&clipped, 2, 1, 0) == 0x4000_0040,
            "{order:?} Saturate wrote past the clip: {:#010x}",
            render::zpixmap_pixel(&clipped, 2, 1, 0)
        );
    }
    Ok(())
}

/// TC-279: `Saturate` stays `BadImplementation` in `FillRectangles`, while
/// `Composite` still rejects other unsupported operators (AC-172, C-70).
pub fn saturate_stays_out_of_fill_rectangles() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = render_server();
        let (mut client, major, _) = attach(&mut server, order);
        negotiate(&mut client, &mut server, order, major);
        let pixmap = client.xid(1);
        let picture = client.xid(2);
        create_pixmap(&mut client, &mut server, 24, pixmap, 1, 1);
        pixmap_picture(
            &mut client,
            &mut server,
            major,
            pixmap,
            picture,
            render::FORMAT_XRGB24,
            0,
            &[],
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &render::fill_rectangles(
                order,
                major,
                render::OP_SATURATE,
                picture,
                Color::default(),
                &[(0, 0, 1, 1)],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} FillRectangles Saturate error {}",
            error.code
        );
        ensure!(
            error.bad_value == u32::from(render::OP_SATURATE),
            "{order:?} FillRectangles Saturate bad value {}",
            error.bad_value
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &render::trapezoids(
                order,
                major,
                render::OP_SATURATE,
                picture,
                picture,
                0,
                0,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} Trapezoids Saturate error {}",
            error.code
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &render::composite(
                order,
                major,
                render::OP_IN,
                picture,
                0,
                picture,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                1,
            ),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} Composite Add error {}",
            error.code
        );
    }
    Ok(())
}
