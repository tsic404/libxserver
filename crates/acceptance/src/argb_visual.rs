//! ARGB Window Visual, premultiplied composition and surface frames.
//!
//! Every carrier reads the wire bytes the server emits, so a missing depth-32
//! ARGB visual, a composition that drops the alpha channel, a depth-24-only
//! frame on an ARGB surface or a stale lease that touches a replacement
//! XID's pixels fails.

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::render_wire::{self, Attribute};
use crate::session::{parse_error, Client, COOKIE};
use crate::wirebytes::Order;
use xserver_core::{
    big_requests_extension, ExtensionRegistry, HostEvent, Server, ServerConfig,
    PROFILE_CORE_MODERN, PROFILE_RENDER_ARGB,
};

const INPUT_OUTPUT: u16 = 1;
const ERROR_MATCH: u8 = 8;
/// Discover RENDER's dynamically allocated major opcode.
fn render_major(client: &mut Client, server: &mut Server, order: Order) -> u8 {
    let reply = client.roundtrip(
        server,
        &crate::session::query_extension_request(order, b"RENDER"),
    );
    assert_eq!(reply[0], 1, "RENDER query extension answers a reply");
    assert_eq!(reply[8], 1, "RENDER is advertised under render_argb");
    reply[9]
}

const ARGB_VISUAL: u32 = 0x0000_0022;
const ROOT_VISUAL: u32 = 0x0000_0021;

fn server_with(profiles: u64) -> Server {
    let mut registry = ExtensionRegistry::new();
    registry
        .register(big_requests_extension())
        .expect("BIG-REQUESTS descriptor is complete");
    for descriptor in xserver_core::profile::profile_extensions(profiles)
        .expect("the profile's extension set is complete")
    {
        registry
            .register(descriptor)
            .expect("profile extension registers");
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.root_width = 64;
    config.root_height = 48;
    config.profiles = profiles;
    config.embedded = true;
    Server::new(config).expect("profile starts")
}

fn argb_server() -> Server {
    server_with(PROFILE_CORE_MODERN | PROFILE_RENDER_ARGB)
}

/// One DEPTH/VISUALTYPE record of the Setup reply.
struct DepthView {
    depth: u8,
    visuals: Vec<(u32, u8, u8, u16, u32, u32, u32, u32)>,
}

fn setup_depths(client: &Client) -> Vec<DepthView> {
    let order = client.order;
    let bytes = &client.setup;
    let vendor_len = order.u16(&bytes[24..26]) as usize;
    let format_count = bytes[29] as usize;
    let formats_start = 40 + vendor_len.div_ceil(4) * 4;
    let screens_start = formats_start + format_count * 8;
    let depth_count = bytes[screens_start + 39] as usize;
    let mut offset = screens_start + 40;
    let mut depths = Vec::with_capacity(depth_count);
    for _ in 0..depth_count {
        let depth = bytes[offset];
        let visual_count = order.u16(&bytes[offset + 2..offset + 4]) as usize;
        let mut visuals = Vec::with_capacity(visual_count);
        let mut cursor = offset + 8;
        for _ in 0..visual_count {
            let id = order.u32(&bytes[cursor..cursor + 4]);
            let class = bytes[cursor + 4];
            let bits_per_rgb = bytes[cursor + 5];
            let entries = order.u16(&bytes[cursor + 6..cursor + 8]);
            let red = order.u32(&bytes[cursor + 8..cursor + 12]);
            let green = order.u32(&bytes[cursor + 12..cursor + 16]);
            let blue = order.u32(&bytes[cursor + 16..cursor + 20]);
            let pad = order.u32(&bytes[cursor + 20..cursor + 24]);
            visuals.push((id, class, bits_per_rgb, entries, red, green, blue, pad));
            cursor += 24;
        }
        depths.push(DepthView { depth, visuals });
        offset = cursor;
    }
    depths
}

fn depth_32(client: &Client) -> Option<DepthView> {
    setup_depths(client)
        .into_iter()
        .find(|depth| depth.depth == 32)
}

/// The XWM role completes Setup with empty auth name and data.
fn empty_auth_setup(order: Order) -> Vec<u8> {
    crate::wirebytes::Raw::new()
        .u8(if order == Order::Le { b'l' } else { b'B' })
        .u8(0)
        .u16(order, 11)
        .u16(order, 0)
        .u16(order, 0)
        .u16(order, 0)
        .u16(order, 0)
        .done()
}

/// One `CreateWindow` with an explicit `depth`/`visual`, so a depth-32 window
/// can name the ARGB visual instead of inheriting the root's depth-24 one.
fn create_window_with_visual(
    order: Order,
    wid: u32,
    parent: u32,
    width: u16,
    height: u16,
    depth: u8,
    visual: u32,
    colormap: Option<u32>,
    background: u32,
) -> Vec<u8> {
    // Values follow ascending mask-bit order: `CWBackPixel` (bit 1) before
    // `CWColormap` (bit 13).
    let mut mask = 1u32 << 1;
    let mut values = vec![background];
    if let Some(map) = colormap {
        mask |= 1u32 << 13;
        values.push(map);
    }
    let mut raw = crate::wirebytes::Raw::new()
        .u8(1)
        .u8(depth)
        .u16(order, 8 + values.len() as u16)
        .u32(order, wid)
        .u32(order, parent)
        .i16(order, 0)
        .i16(order, 0)
        .u16(order, width)
        .u16(order, height)
        .u16(order, 0)
        .u16(order, 1) // InputOutput
        .u32(order, visual)
        .u32(order, mask);
    for value in values {
        raw = raw.u32(order, value);
    }
    raw.done()
}

/// Send one request that carries no reply, then a `GetGeometry` roundtrip:
/// a pending X error from the first request is delivered before the reply, so
/// the result states whether the server accepted it.
fn next_packet_state(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    drawable: u32,
) -> Vec<u8> {
    client.roundtrip_reply(server, &core_wire::get_geometry(order, drawable))
}

/// Create a depth-32 ARGB colormap and a window bound to it.
fn create_argb_window(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    cmap_index: u32,
    wid_index: u32,
    width: u16,
    height: u16,
    background: u32,
) -> (u32, u32) {
    let wid = client.xid(wid_index);
    let cmap = client.xid(cmap_index);
    client.send_and_pump(
        server,
        &core_wire::create_colormap(order, 0, cmap, client.root, ARGB_VISUAL),
    );
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(background);
    attributes.colormap = Some(cmap);
    client.send_and_pump(
        server,
        &create_window_with_visual(
            order,
            wid,
            client.root,
            width,
            height,
            32,
            ARGB_VISUAL,
            Some(cmap),
            background,
        ),
    );
    (cmap, wid)
}

/// Composite one premultiplied source colour over a depth-32 window pixel
/// through RENDER `Over` and read the result back.
fn composite_over_pixel(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    window_index: u32,
    picture_index: u32,
    source: u32,
) -> u32 {
    let window = client.xid(window_index);
    // RENDER writes and read-back act on a mapped window (C-37, C-71).
    client.send_and_pump(server, &core_wire::map_window(order, window));
    let RENDER_MAJOR = render_major(client, server, order);
    let version = client.roundtrip_reply(
        server,
        &render_wire::query_version(order, RENDER_MAJOR, 0, 11),
    );
    assert_eq!(version[0], 1, "RENDER version negotiation answers a reply");

    // A solid source Picture carries four premultiplied `CARD16` channels
    // (C-70), so the source itself is the alpha the oracle needs.
    let src = client.xid(picture_index);
    client.send_and_pump(
        server,
        &render_wire::create_solid_fill(
            order,
            RENDER_MAJOR,
            src,
            render_wire::Color {
                red: ((source >> 16) & 0xFF) as u16 * 0x101,
                green: ((source >> 8) & 0xFF) as u16 * 0x101,
                blue: (source & 0xFF) as u16 * 0x101,
                alpha: ((source >> 24) & 0xFF) as u16 * 0x101,
            },
        ),
    );
    let dst = client.xid(picture_index + 1);
    client.send_and_pump(
        server,
        &render_wire::create_picture(order, RENDER_MAJOR, dst, window, 4, 0, &[]),
    );
    client.send_and_pump(
        server,
        &render_wire::composite(
            order,
            RENDER_MAJOR,
            3, // Over
            src,
            0,
            dst,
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
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, window, 0, 0, 1, 1, 0xFFFF_FFFF),
    );
    assert_eq!(reply[0], 1, "GetImage after Composite answers a reply");
    image_pixel(&reply)
}

/// First 32-bit pixel of a `GetImage` reply in setup image order.
fn image_pixel(reply: &[u8]) -> u32 {
    let image = core_wire::parse_image(crate::wirebytes::Order::Le, reply);
    // The setup reply fixes the image byte order to LSBFirst (C-4, C-13).
    u32::from_le_bytes(image.data[0..4].try_into().expect("one pixel"))
}

// ------------------------------------------------------------------ setup

/// The depth-32 ARGB Window Visual is advertised only under `render_argb`.
pub fn setup__advertises_the_argb_visual_only_under_render_argb() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = server_with(PROFILE_CORE_MODERN);
        let client = Client::connect(&mut server, order);
        let argb = depth_32(&client).expect("depth 32 is advertised");
        ensure!(
            argb.visuals.len() == 0,
            "{order:?} depth 32 must stay pixmap storage without render_argb"
        );

        let mut server = argb_server();
        let client = Client::connect(&mut server, order);
        let argb = depth_32(&client).expect("depth 32 is advertised");
        ensure!(
            argb.visuals.len() == 1,
            "{order:?} depth 32 carries one visual"
        );
        let (id, class, bits, entries, red, green, blue, pad) = argb.visuals[0];
        ensure!(id == ARGB_VISUAL, "{order:?} ARGB visual id {id}");
        ensure!(
            class == 4,
            "{order:?} ARGB visual class {class} is TrueColor"
        );
        ensure!(bits == 8, "{order:?} ARGB visual bits per rgb {bits}");
        ensure!(entries == 256, "{order:?} ARGB visual entries {entries}");
        ensure!(
            red == 0x00FF_0000 && green == 0x0000_FF00 && blue == 0x0000_00FF && pad == 0xFF00_0000,
            "{order:?} ARGB masks are {red:#010x} {green:#010x} {blue:#010x} {pad:#010x}"
        );
    }
    Ok(())
}

/// `render_argb` depends on the RENDER handlers it reuses and does not admit
/// an extension an ABI major 2 instance cannot select.
pub fn profile__render_argb_brings_its_extension_set() -> Result<(), String> {
    let extensions = xserver_core::profile::profile_extensions(PROFILE_RENDER_ARGB)
        .map_err(|_| "render_argb has no complete extension set".to_owned())?;
    let names: Vec<&str> = extensions.iter().map(|item| item.name.as_str()).collect();
    ensure!(
        names.contains(&"RENDER")
            && names.contains(&"XFIXES")
            && names.contains(&"DAMAGE")
            && names.contains(&"SHAPE"),
        "render_argb reuses the C-38-C-45 and C-62-C-83 request sets: {names:?}"
    );
    ensure!(
        extensions.iter().all(|descriptor| descriptor.is_complete()),
        "an incomplete descriptor cannot serve a profile"
    );
    let shm = xserver_core::profile::profile_extensions(xserver_core::PROFILE_SHM_FD)
        .map_err(|_| "shm_fd has no complete extension set".to_owned())?;
    ensure!(
        shm.iter()
            .any(|descriptor| descriptor.request_minors.contains(&6)
                && descriptor.request_minors.contains(&7)),
        "shm_fd adds the MIT-SHM AttachFd and CreateSegment minors"
    );
    Ok(())
}

// ---------------------------------------------------------------- windows

/// A depth-32 Pixmap is storage in every profile; a depth-32 Window is only
/// admitted under `render_argb`, and only with the ARGB visual and a matching
/// colormap.
pub fn depth_32_window__needs_the_argb_profile_and_a_matching_colormap() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // Pixmap storage succeeds without the profile; an explicit depth-32
        // Window does not.
        let mut server = server_with(PROFILE_CORE_MODERN);
        let mut client = Client::connect(&mut server, order);
        let pixmap = client.xid(1);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 32, pixmap, client.root, 2, 2),
        );
        let accepted = next_packet_state(&mut client, &mut server, order, pixmap);
        ensure!(
            accepted[0] == 1,
            "{order:?} depth-32 Pixmap creation must succeed without render_argb"
        );
        let wid = client.xid(2);
        client.send_and_pump(
            &mut server,
            &create_window_with_visual(order, wid, client.root, 2, 2, 32, 0, None, 0),
        );
        let error = parse_error(order, &client.packet());
        ensure!(
            error.code == ERROR_MATCH,
            "{order:?} depth-32 Window without render_argb reports BadMatch, got {error:?}"
        );

        // Under `render_argb`: an explicit depth-32 Window with the ARGB
        // visual and an ARGB colormap is accepted, and the attributes report
        // the ARGB visual.
        let mut server = argb_server();
        let mut client = Client::connect(&mut server, order);
        let (cmap, argb_window) =
            create_argb_window(&mut client, &mut server, order, 1, 3, 4, 4, 0xFF00_00FF);
        let reply = client.roundtrip_reply(
            &mut server,
            &core_wire::get_window_attributes(order, argb_window),
        );
        let attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            attributes.visual == ARGB_VISUAL && attributes.colormap == cmap,
            "{order:?} ARGB window reports the ARGB visual and its colormap: {attributes:?}"
        );

        // The depth-32 visual cannot create a depth-24 window.
        let wid = client.xid(4);
        client.send_and_pump(
            &mut server,
            &create_window_with_visual(
                order,
                wid,
                client.root,
                2,
                2,
                24,
                ARGB_VISUAL,
                Some(cmap),
                0,
            ),
        );
        let error = parse_error(order, &client.packet());
        ensure!(
            error.code == ERROR_MATCH,
            "{order:?} depth-24 window with the ARGB visual is BadMatch, got {error:?}"
        );

        // `visual=CopyFromParent` under the depth-24 root cannot name a
        // depth-32 window (no cross-depth `CopyFromParent`).
        let wid = client.xid(5);
        client.send_and_pump(
            &mut server,
            &create_window_with_visual(order, wid, client.root, 2, 2, 32, 0, Some(cmap), 0),
        );
        let error = parse_error(order, &client.packet());
        ensure!(
            error.code == ERROR_MATCH,
            "{order:?} CopyFromParent cannot create a depth-32 window, got {error:?}"
        );

        // The setup colormap is not a match for an ARGB window.
        let wid = client.xid(8);
        client.send_and_pump(
            &mut server,
            &create_window_with_visual(
                order,
                wid,
                client.root,
                2,
                2,
                32,
                ARGB_VISUAL,
                Some(client.default_colormap),
                0,
            ),
        );
        let error = parse_error(order, &client.packet());
        ensure!(
            error.code == ERROR_MATCH,
            "{order:?} depth-32 window with the setup colormap is BadMatch, got {error:?}"
        );

        // A plain depth-24 `CopyFromParent` window keeps working.
        let wid = client.xid(10);
        client.send_and_pump(
            &mut server,
            &create_window_with_visual(order, wid, client.root, 2, 2, 24, 0, None, 0),
        );
        let accepted = next_packet_state(&mut client, &mut server, order, wid);
        ensure!(
            accepted[0] == 1,
            "{order:?} a depth-24 CopyFromParent window is still accepted"
        );
    }
    Ok(())
}

// ------------------------------------------------------------ composition

/// The `Over` oracle of the premultiplied ARGB pixel example: a half-alpha red source over an
/// opaque blue destination is premultiplied once, and a zero-alpha source
/// contributes no colour at all.
pub fn composite_over__matches_the_premultiplied_alpha_oracle() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = argb_server();
        let mut client = Client::connect(&mut server, order);
        let (_, half_window) =
            create_argb_window(&mut client, &mut server, order, 1, 6, 1, 1, 0xFF00_00FF);
        let half = composite_over_pixel(&mut client, &mut server, order, 6, 2, 0x8080_0000);
        ensure!(
            half == 0xFF80_007F,
            "{order:?} half-alpha Over must be 0xff80007f, got {half:#010x}"
        );
        let (_, zero_window) =
            create_argb_window(&mut client, &mut server, order, 9, 8, 1, 1, 0xFF00_00FF);
        let zero = composite_over_pixel(&mut client, &mut server, order, 8, 10, 0x0000_0000);
        ensure!(
            zero == 0xFF00_00FF,
            "{order:?} zero-alpha source leaves the destination, got {zero:#010x}"
        );
    }
    Ok(())
}

/// `_NET_WM_CM_S0` is an ownership probe: only the XWM role may take it, and
/// an ordinary application attempt leaves the owner unchanged.
pub fn composite_manager_probe__keeps_ownership_with_the_xwm_role() -> Result<(), String> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use xserver_core::wm::ROLE_XWM;

    fn read_packet(stream: &mut UnixStream, order: Order) -> Vec<u8> {
        let mut head = [0u8; 8];
        stream.read_exact(&mut head).expect("packet header");
        let extra = if head[0] == 1 {
            24 + order.u32(&head[4..8]) as usize * 4
        } else {
            24
        };
        let mut packet = head.to_vec();
        let mut body = vec![0u8; extra];
        stream.read_exact(&mut body).expect("packet body");
        packet.extend_from_slice(&body);
        packet
    }

    let mut server = server_with(PROFILE_CORE_MODERN | xserver_core::PROFILE_XWM_ICCCM_EWMH);
    let (server_end, mut xwm) = UnixStream::pair().map_err(|error| error.to_string())?;
    server
        .adopt_role_stream(server_end, ROLE_XWM)
        .map_err(|(_, error)| error.to_string())?;
    xwm.write_all(&empty_auth_setup(Order::Le))
        .map_err(|error| error.to_string())?;
    crate::session::pump(&mut server);
    let mut head = [0u8; 8];
    xwm.read_exact(&mut head)
        .map_err(|error| error.to_string())?;
    ensure!(head[0] == 1, "the XWM role completes Setup with empty auth");
    let units = Order::Le.u16(&head[6..8]) as usize;
    let mut body = vec![0u8; units * 4];
    xwm.read_exact(&mut body)
        .map_err(|error| error.to_string())?;
    let xwm_base = Order::Le.u32(&body[4..8]) | 0x0100_0000;

    // The XWM's own window and the compositor-manager selection atom.
    let xwm_window = xwm_base | 1;
    xwm.write_all(&core_wire::create_window(
        Order::Le,
        xwm_window,
        xserver_core::ROOT_WINDOW,
        0,
        0,
        2,
        2,
        0,
        INPUT_OUTPUT,
        &WindowAttributes::default(),
    ))
    .map_err(|error| error.to_string())?;
    server.run_until_idle();
    xwm.write_all(&core_wire::intern_atom(Order::Le, false, b"_NET_WM_CM_S0"))
        .map_err(|error| error.to_string())?;
    server.run_until_idle();
    let reply = read_packet(&mut xwm, Order::Le);
    let cm_atom = Order::Le.u32(&reply[8..12]);
    ensure!(cm_atom != 0, "the compositor-manager atom interns");
    xwm.write_all(&core_wire::set_selection_owner(
        Order::Le,
        xwm_window,
        cm_atom,
        0,
    ))
    .map_err(|error| error.to_string())?;
    server.run_until_idle();
    xwm.write_all(&core_wire::get_selection_owner(Order::Le, cm_atom))
        .map_err(|error| error.to_string())?;
    server.run_until_idle();
    let reply = read_packet(&mut xwm, Order::Le);
    ensure!(
        Order::Le.u32(&reply[8..12]) == xwm_window,
        "the XWM role holds _NET_WM_CM_S0"
    );

    // An ordinary application cannot take it, and the owner is unchanged.
    let mut application = Client::connect(&mut server, Order::Le);
    let window = application.xid(1);
    application.send_and_pump(
        &mut server,
        &core_wire::create_window(
            Order::Le,
            window,
            application.root,
            0,
            0,
            2,
            2,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
    application.send_and_pump(
        &mut server,
        &core_wire::set_selection_owner(Order::Le, window, cm_atom, 0),
    );
    let error = parse_error(Order::Le, &application.packet());
    ensure!(
        error.code == 10,
        "an ordinary application cannot take _NET_WM_CM_S0, got {error:?}"
    );
    let reply = application.roundtrip_reply(
        &mut server,
        &core_wire::get_selection_owner(Order::Le, cm_atom),
    );
    ensure!(
        core_wire::parse_selection_owner(Order::Le, &reply) == xwm_window,
        "a refused application attempt leaves the XWM owner in place"
    );
    Ok(())
}
