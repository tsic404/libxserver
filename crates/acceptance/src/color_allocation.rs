//! Default-map color allocation (C-187-C-189, AC-195, AC-196).
//!
//! Requests and replies are built and decoded from fixed X11 offsets; the
//! acceptance code never calls the library's own codecs.

use xserver_core::{ENABLED_XKB, ENABLED_XTEST};

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{self, Client, ErrorPacket};
use crate::wirebytes::{Order, Raw};

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

const ERROR_REQUEST: u8 = 1;
const ERROR_VALUE: u8 = 2;
const ERROR_COLORMAP: u8 = 12;
const ERROR_IMPLEMENTATION: u8 = 17;
const ERROR_NAME: u8 = 15;
const ERROR_LENGTH: u8 = 16;

const ROOT_VISUAL: u32 = 0x21;

/// `AllocColor` (84): fixed 16-byte request with the colormap and RGB.
pub fn alloc_color(order: Order, cmap: u32, red: u16, green: u16, blue: u16) -> Vec<u8> {
    Raw::new()
        .u8(84)
        .u8(0)
        .u16(order, 4)
        .u32(order, cmap)
        .u16(order, red)
        .u16(order, green)
        .u16(order, blue)
        .u16(order, 0)
        .done()
}

/// A complete `AllocColor` frame whose declared size is not four units.
fn alloc_color_of(order: Order, units: u16) -> Vec<u8> {
    Raw::new()
        .u8(84)
        .u8(0)
        .u16(order, units)
        .pad(units as usize * 4 - 4)
        .done()
}

/// `AllocNamedColor` (85): 12-byte prefix with a padded name.
pub fn alloc_named_color(order: Order, cmap: u32, name: &[u8]) -> Vec<u8> {
    let pad = (4 - name.len() % 4) % 4;
    let units = (12 + name.len() + pad) / 4;
    Raw::new()
        .u8(85)
        .u8(0)
        .u16(order, units as u16)
        .u32(order, cmap)
        .u16(order, name.len() as u16)
        .u16(order, 0)
        .raw(name)
        .pad(pad)
        .done()
}

/// A complete `AllocNamedColor` frame whose `name_len` does not describe the
/// padded frame.
fn alloc_named_color_mismatch(order: Order, cmap: u32) -> Vec<u8> {
    Raw::new()
        .u8(85)
        .u8(0)
        .u16(order, 4)
        .u32(order, cmap)
        .u16(order, 8)
        .u16(order, 0)
        .raw(b"red\0")
        .done()
}

fn alloc_color_cells(order: Order, cmap: u32) -> Vec<u8> {
    Raw::new()
        .u8(86)
        .u8(0)
        .u16(order, 3)
        .u32(order, cmap)
        .u16(order, 1)
        .u16(order, 1)
        .done()
}

fn install_colormap(order: Order, cmap: u32) -> Vec<u8> {
    Raw::new()
        .u8(81)
        .u8(0)
        .u16(order, 2)
        .u32(order, cmap)
        .done()
}

fn store_colors(order: Order, cmap: u32, pixel: u32) -> Vec<u8> {
    Raw::new()
        .u8(89)
        .u8(0)
        .u16(order, 5)
        .u32(order, cmap)
        .u32(order, pixel)
        .u16(order, 0x1111)
        .u16(order, 0x2222)
        .u16(order, 0x3333)
        .pad(2)
        .done()
}

pub struct ColorReply {
    pub pixel: u32,
    pub red: u16,
    pub green: u16,
    pub blue: u16,
}

pub struct NamedColorReply {
    pub pixel: u32,
    pub exact: ColorReply,
    pub visual: ColorReply,
}

fn check_reply_shape(
    reply: &[u8],
    order: Order,
    padding_start: usize,
    context: &str,
) -> Result<(), String> {
    ensure!(reply[0] == 1, "{context}: reply type {}", reply[0]);
    ensure!(reply.len() == 32, "{context}: reply {} bytes", reply.len());
    ensure!(reply[1] == 0, "{context}: reply data byte {}", reply[1]);
    ensure!(
        order.u32(&reply[4..8]) == 0,
        "{context}: reply length {}",
        order.u32(&reply[4..8])
    );
    ensure!(
        reply[padding_start..].iter().all(|byte| *byte == 0),
        "{context}: reply padding is not zero"
    );
    Ok(())
}

/// The `AllocColor` reply layout: red@8, green@10, blue@12, pad@14 and
/// pixel@16 (`xproto.xml`).
pub fn parse_alloc_color(order: Order, reply: &[u8]) -> ColorReply {
    ColorReply {
        pixel: order.u32(&reply[16..20]),
        red: order.u16(&reply[8..10]),
        green: order.u16(&reply[10..12]),
        blue: order.u16(&reply[12..14]),
    }
}

/// The `AllocNamedColor` reply layout: pixel@8, exact RGB@12, visual RGB@18.
pub fn parse_alloc_named_color(order: Order, reply: &[u8]) -> NamedColorReply {
    NamedColorReply {
        pixel: order.u32(&reply[8..12]),
        exact: ColorReply {
            pixel: order.u32(&reply[8..12]),
            red: order.u16(&reply[12..14]),
            green: order.u16(&reply[14..16]),
            blue: order.u16(&reply[16..18]),
        },
        visual: ColorReply {
            pixel: order.u32(&reply[8..12]),
            red: order.u16(&reply[18..20]),
            green: order.u16(&reply[20..22]),
            blue: order.u16(&reply[22..24]),
        },
    }
}

fn expect_error(
    client: &mut Client,
    server: &mut xserver_core::Server,
    request: &[u8],
    code: u8,
    bad_value: Option<u32>,
    context: &str,
) -> Result<ErrorPacket, String> {
    let order = client.order;
    let packet = client.roundtrip_reply(server, request);
    let error = session::parse_error(order, &packet);
    ensure!(
        error.code == code,
        "{context}: error code {}, expected {code}",
        error.code
    );
    if let Some(expected) = bad_value {
        ensure!(
            error.bad_value == expected,
            "{context}: error value {:#x}, expected {expected:#x}",
            error.bad_value
        );
    }
    ensure!(!client.has_pending(), "{context}: error emitted an event");
    Ok(error)
}

/// TC-306 / AC-195: numeric rounding and the fixed name table return the same
/// pixel and RGB values on every connection and profile.
pub fn default_map_colors__return_deterministic_truecolor_pixels() -> Result<(), String> {
    for (label, enabled) in [
        ("core-only", 0u32),
        ("xkb+xtest", ENABLED_XKB | ENABLED_XTEST),
    ] {
        for order in ORDERS {
            let mut server = session::server_with_extensions(enabled);
            let mut client = Client::connect(&mut server, order);
            let map = client.default_colormap;
            let context = format!("{label} {order:?}");

            // Numeric components round to the nearest eight-bit channel.
            let reply = client.roundtrip(
                &mut server,
                &alloc_color(order, map, 0x0080, 0x0081, 0xffff),
            );
            check_reply_shape(&reply, order, 20, &format!("{context} numeric"))?;
            let color = parse_alloc_color(order, &reply);
            ensure!(
                color.pixel == 0x0000_01ff
                    && color.red == 0
                    && color.green == 0x0101
                    && color.blue == 0xffff,
                "{context}: numeric color pixel {:#x} rgb {}/{}/{}",
                color.pixel,
                color.red,
                color.green,
                color.blue
            );

            for (red, green, blue, pixel) in [
                (0u16, 0u16, 0u16, 0x0000_0000u32),
                (0xffff, 0xffff, 0xffff, 0x00ff_ffff),
            ] {
                let reply =
                    client.roundtrip(&mut server, &alloc_color(order, map, red, green, blue));
                check_reply_shape(&reply, order, 20, &format!("{context} endpoints"))?;
                let color = parse_alloc_color(order, &reply);
                ensure!(
                    color.pixel == pixel
                        && color.red == red
                        && color.green == green
                        && color.blue == blue,
                    "{context}: endpoint {red}/{green}/{blue} returned {:#x} {}/{}/{}",
                    color.pixel,
                    color.red,
                    color.green,
                    color.blue
                );
            }

            // Named endpoints also cover table lines with leading spaces.
            for (name, pixel, channel) in [
                (b"black".as_slice(), 0x0000_0000u32, 0u16),
                (b"white", 0x00ff_ffff, 0xffff),
            ] {
                let reply = client.roundtrip(&mut server, &alloc_named_color(order, map, name));
                check_reply_shape(&reply, order, 24, &format!("{context} named endpoint"))?;
                let color = parse_alloc_named_color(order, &reply);
                ensure!(
                    color.pixel == pixel
                        && (color.exact.red, color.exact.green, color.exact.blue)
                            == (channel, channel, channel)
                        && (color.visual.red, color.visual.green, color.visual.blue)
                            == (channel, channel, channel),
                    "{context}: named endpoint {name:?} returned {:#x}",
                    color.pixel
                );
            }

            // The fixed name table folds ASCII case only and keeps spaces.
            let mut named = NamedColorReply {
                pixel: 0,
                exact: ColorReply {
                    pixel: 0,
                    red: 0,
                    green: 0,
                    blue: 0,
                },
                visual: ColorReply {
                    pixel: 0,
                    red: 0,
                    green: 0,
                    blue: 0,
                },
            };
            for name in [b"LightSteelBlue".as_slice(), b"LiGhT sTeEl bLuE"] {
                let reply = client.roundtrip(&mut server, &alloc_named_color(order, map, name));
                check_reply_shape(&reply, order, 24, &format!("{context} named"))?;
                named = parse_alloc_named_color(order, &reply);
                ensure!(
                    named.pixel == 0x00b0_c4de
                        && (named.exact.red, named.exact.green, named.exact.blue)
                            == (0xb0b0, 0xc4c4, 0xdede)
                        && (named.visual.red, named.visual.green, named.visual.blue)
                            == (0xb0b0, 0xc4c4, 0xdede),
                    "{context}: named color {:?} returned {:#x}",
                    name,
                    named.pixel
                );
            }
            ensure!(
                !client.has_pending(),
                "{context}: allocation emitted an event"
            );

            // A second connection returns the same values.
            let mut second = Client::connect(&mut server, order);
            let second_map = second.default_colormap;
            let reply = second.roundtrip(
                &mut server,
                &alloc_named_color(order, second_map, b"LightSteelBlue"),
            );
            check_reply_shape(&reply, order, 24, &format!("{context} second connection"))?;
            let again = parse_alloc_named_color(order, &reply);
            ensure!(
                again.pixel == named.pixel
                    && (again.exact.red, again.exact.green, again.exact.blue)
                        == (named.exact.red, named.exact.green, named.exact.blue),
                "{context}: second connection disagreed"
            );

            // A returned pixel draws and reads back unchanged.
            let window = client.xid(0x0900);
            client.send_and_pump(
                &mut server,
                &core_wire::create_window(
                    order,
                    window,
                    client.root,
                    0,
                    0,
                    8,
                    8,
                    0,
                    core_wire::INPUT_OUTPUT,
                    &WindowAttributes::default(),
                ),
            );
            client.send_and_pump(&mut server, &core_wire::map_window(order, window));
            let gc = client.xid(0x0901);
            client.send_and_pump(
                &mut server,
                &core_wire::create_gc(order, gc, window, core_wire::GC_FOREGROUND, &[named.pixel]),
            );
            client.send_and_pump(
                &mut server,
                &core_wire::poly_fill_rectangles(order, window, gc, &[(0, 0, 8, 8)]),
            );
            let reply = client.roundtrip(
                &mut server,
                &core_wire::get_image(order, 2, window, 0, 0, 1, 1, 0x00ff_ffff),
            );
            ensure!(
                reply[0] == 1,
                "{context}: GetImage failed with code {}",
                reply[1]
            );
            let image = core_wire::parse_image(order, &reply);
            ensure!(image.data.len() >= 4, "{context}: no pixel read back");
            let drawn =
                u32::from_le_bytes([image.data[0], image.data[1], image.data[2], image.data[3]])
                    & 0x00ff_ffff;
            ensure!(
                drawn == named.pixel,
                "{context}: drew {drawn:#x}, allocated {:#x}",
                named.pixel
            );
        }
    }
    Ok(())
}

/// TC-307 / AC-196: every rejection keeps the session and the default map
/// reads unchanged, and the excluded color operations stay unsupported.
pub fn rejected_color_requests__preserve_the_session() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let map = client.default_colormap;
        let root = client.root;
        let context = format!("{order:?}");

        // Framing is checked before the map or name.
        expect_error(
            &mut client,
            &mut server,
            &alloc_color_of(order, 3),
            ERROR_LENGTH,
            None,
            &format!("{context} AllocColor with three units"),
        )?;
        expect_error(
            &mut client,
            &mut server,
            &alloc_named_color_mismatch(order, map),
            ERROR_LENGTH,
            None,
            &format!("{context} name count mismatch"),
        )?;

        // A wrong-type XID is BadColor; a live C-149 map is BadImplementation.
        expect_error(
            &mut client,
            &mut server,
            &alloc_color(order, root, 1, 2, 3),
            ERROR_COLORMAP,
            Some(root),
            &format!("{context} AllocColor on a window"),
        )?;
        let live_map = client.xid(0x0910);
        client.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, live_map, root, ROOT_VISUAL),
        );
        ensure!(
            !client.has_pending(),
            "{context}: CreateColormap replied or emitted an event"
        );
        expect_error(
            &mut client,
            &mut server,
            &alloc_color(order, live_map, 1, 2, 3),
            ERROR_IMPLEMENTATION,
            Some(live_map),
            &format!("{context} AllocColor on a client map"),
        )?;
        expect_error(
            &mut client,
            &mut server,
            &alloc_named_color(order, live_map, b"red"),
            ERROR_IMPLEMENTATION,
            Some(live_map),
            &format!("{context} AllocNamedColor on a client map"),
        )?;

        // Empty and unlisted names are BadName on the default map.
        for name in [b"".as_slice(), b"not a color"] {
            expect_error(
                &mut client,
                &mut server,
                &alloc_named_color(order, map, name),
                ERROR_NAME,
                None,
                &format!("{context} name {name:?}"),
            )?;
        }

        // The same connection still allocates, and the allocated pixel is not
        // readable through the C-52 default map.
        let reply = client.roundtrip(
            &mut server,
            &alloc_named_color(order, map, b"LightSteelBlue"),
        );
        check_reply_shape(&reply, order, 24, &format!("{context} retry"))?;
        let allocated = parse_alloc_named_color(order, &reply);
        ensure!(
            allocated.pixel == 0x00b0_c4de,
            "{context}: retry returned {:#x}",
            allocated.pixel
        );
        expect_error(
            &mut client,
            &mut server,
            &core_wire::query_colors(order, map, &[allocated.pixel]),
            ERROR_VALUE,
            Some(allocated.pixel),
            &format!("{context} QueryColors for an allocated pixel"),
        )?;

        // C-52 and C-150 reads and the window colormap attribute stay put.
        let reply = client.roundtrip(
            &mut server,
            &core_wire::query_colors(order, map, &[client.black_pixel, client.white_pixel]),
        );
        let colors = core_wire::parse_query_colors_reply(order, &reply);
        ensure!(
            colors.len() == 2
                && (colors[0].red, colors[0].green, colors[0].blue) == (0, 0, 0)
                && (colors[1].red, colors[1].green, colors[1].blue) == (0xffff, 0xffff, 0xffff),
            "{context}: default map reads changed: {colors:?}"
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::query_colors(order, live_map, &[0x0012_3456]),
        );
        let colors = core_wire::parse_query_colors_reply(order, &reply);
        ensure!(
            (colors[0].red, colors[0].green, colors[0].blue) == (0x1212, 0x3434, 0x5656),
            "{context}: client map reads changed: {colors:?}"
        );
        let attributes =
            client.roundtrip(&mut server, &core_wire::get_window_attributes(order, root));
        let attributes = core_wire::parse_window_attributes(order, &attributes);
        ensure!(
            attributes.colormap == map,
            "{context}: root colormap changed to {:#x}",
            attributes.colormap
        );

        // Cell allocation, color writes and map installation stay out.
        for (label, request) in [
            ("AllocColorCells", alloc_color_cells(order, map)),
            ("StoreColors", store_colors(order, map, 0x0012_3456)),
            ("InstallColormap", install_colormap(order, map)),
        ] {
            expect_error(
                &mut client,
                &mut server,
                &request,
                ERROR_REQUEST,
                None,
                &format!("{context} {label}"),
            )?;
        }
    }
    Ok(())
}
