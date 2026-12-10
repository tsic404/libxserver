//! GTK4 `GSK_RENDERER=cairo` software presentation (C-211, AC-213).
//!
//! GSK's Cairo backend paints ordinary software pixels and uploads them with
//! packed `PutImage` requests, so the presentation path is the profile and the
//! host frame it drives. The realized-renderer observation on a live desktop
//! stays the UAT step; this checks the same profile and pixels headlessly.

use xserver_core::profile::{
    ENABLED_RANDR, ENABLED_RENDER, ENABLED_XFIXES_DAMAGE, ENABLED_XI2, ENABLED_XKB,
};
use xserver_core::{ExtensionRegistry, HostEvent, Server, ServerConfig};

use crate::core_wire;
use crate::ensure;
use crate::session::{query_extension_request, Client, COOKIE};
use crate::wirebytes::{Order, Raw};

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

/// The SCN-14 GTK4 profile: `render,xfixes_damage,xkb,randr,xi2` without the
/// shared-memory extension (C-211, C-32).
fn gtk4_server() -> Server {
    let selection =
        ENABLED_RENDER | ENABLED_XFIXES_DAMAGE | ENABLED_XKB | ENABLED_RANDR | ENABLED_XI2;
    let descriptors = xserver_core::profile::select(selection).expect("the GTK4 selection");
    let mut registry = ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).expect("complete descriptor");
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.embedded = true;
    config.limits.frame_credit = 8;
    config.limits.max_leases = 16;
    Server::new(config).expect("GTK4 profile starts")
}

/// `ConfigureWindow` with `CWWidth|CWHeight`.
fn resize(order: Order, window: u32, width: u16, height: u16) -> Vec<u8> {
    Raw::new()
        .u8(12)
        .u8(0)
        .u16(order, 5)
        .u32(order, window)
        .u16(order, 0b1100)
        .pad(2)
        .u32(order, u32::from(width))
        .u32(order, u32::from(height))
        .done()
}

/// A deterministic asymmetric pattern so a row or column swap is visible.
fn pattern(width: u16, height: u16, phase: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..u32::from(height) {
        for x in 0..u32::from(width) {
            let value = (((phase + x) & 0xFF) << 16)
                | (((phase + 47 + y) & 0xFF) << 8)
                | ((phase + 13 + x * 5 + y * 3) & 0xFF);
            pixels.extend_from_slice(&value.to_le_bytes());
        }
    }
    pixels
}

/// Whole rows of a packed pattern.
fn band(pixels: &[u8], width: u16, first_row: u16, rows: u16) -> &[u8] {
    let stride = usize::from(width) * 4;
    &pixels[usize::from(first_row) * stride..usize::from(first_row + rows) * stride]
}

fn image(
    client: &mut Client,
    server: &mut Server,
    window: u32,
    width: u16,
    height: u16,
) -> Vec<u8> {
    let order = client.order;
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(order, 2, window, 0, 0, width, height, u32::MAX),
    );
    core_wire::parse_image(order, &reply).data
}

/// Drain queued host events, returning the last live frame.
fn last_frame(server: &mut Server) -> Option<(xserver_core::SurfaceId, u32, u32, Vec<u8>)> {
    let mut frame = None;
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame {
            surface,
            token,
            width,
            height,
            ..
        } = event
        {
            // `pop_event` moves the buffer into the lease, so read it there.
            let pixels = server
                .frame_pixels(token.0)
                .map(<[u8]>::to_vec)
                .unwrap_or_default();
            frame = Some((surface, width, height, pixels));
            let _ = server.finish_frame(token.0);
        }
    }
    frame
}

fn drain(server: &mut Server) {
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame { token, .. } = event {
            let _ = server.finish_frame(token.0);
        }
    }
}

/// TC-330 / AC-213: the Cairo profile presents packed depth-24 uploads on a
/// live window, and a resize repaints a new surface.
pub fn gtk4_cairo_path__presents_packed_uploads() -> Result<(), String> {
    for order in ORDERS {
        let mut server = gtk4_server();
        let mut client = Client::connect(&mut server, order);
        // The selected profile offers exactly its names.
        for name in [
            b"RENDER".as_slice(),
            b"XFIXES",
            b"DAMAGE",
            b"XKEYBOARD",
            b"RANDR",
            b"XInputExtension",
        ] {
            let reply = client.roundtrip(&mut server, &query_extension_request(order, name));
            ensure!(
                reply[0] == 1 && reply[8] == 1,
                "{order:?} the GTK4 profile dropped {}",
                String::from_utf8_lossy(name)
            );
        }
        // Software rendering needs no GPU or shared-memory extension: the
        // discovery misses are ordinary replies, not X errors.
        for name in [b"DRI3".as_slice(), b"GLX", b"MIT-SHM", b"XFree86-DRI"] {
            let reply = client.roundtrip(&mut server, &query_extension_request(order, name));
            ensure!(
                reply[0] == 1 && reply[8] == 0,
                "{order:?} {} was offered on the Cairo profile",
                String::from_utf8_lossy(name)
            );
            ensure!(
                !client.has_pending(),
                "{order:?} {} discovery raised an X error",
                String::from_utf8_lossy(name)
            );
        }

        let window = client.xid(1);
        let gc = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                5,
                3,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes::default(),
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, window, 0, &[]),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, window));
        ensure!(!client.has_pending(), "{order:?} the window setup answered");
        drain(&mut server);

        // Two legal packed requests cover the asymmetric 5x3 pattern.
        let first = pattern(5, 3, 0x11);
        for (row, rows) in [(0u16, 1u16), (1, 2)] {
            client.send_and_pump(
                &mut server,
                &core_wire::put_image(
                    order,
                    2,
                    window,
                    gc,
                    5,
                    rows,
                    0,
                    row as i16,
                    0,
                    24,
                    band(&first, 5, row, rows),
                ),
            );
            ensure!(
                !client.has_pending(),
                "{order:?} the row band at {row} answered"
            );
        }
        let readback = image(&mut client, &mut server, window, 5, 3);
        ensure!(
            readback == first,
            "{order:?} the packed upload read back differently"
        );
        let (surface, width, height, pixels) = last_frame(&mut server)
            .ok_or_else(|| format!("{order:?} the upload published no frame"))?;
        ensure!(
            width == 5 && height == 3,
            "{order:?} the live frame is {width}x{height}"
        );
        ensure!(
            pixels == first,
            "{order:?} the live frame does not show the uploaded pixels"
        );

        // A resize repaints a new surface; the old frame cannot prove it.
        client.send_and_pump(&mut server, &resize(order, window, 7, 4));
        let geometry = client.roundtrip(&mut server, &core_wire::get_geometry(order, window));
        let geometry = core_wire::parse_geometry(order, &geometry);
        ensure!(
            geometry.width == 7 && geometry.height == 4,
            "{order:?} the resized window is {}x{}",
            geometry.width,
            geometry.height
        );
        let second = pattern(7, 4, 0x40);
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, window, gc, 7, 4, 0, 0, 0, 24, &second),
        );
        ensure!(!client.has_pending(), "{order:?} the repaint answered");
        let readback = image(&mut client, &mut server, window, 7, 4);
        ensure!(
            readback == second,
            "{order:?} the repaint read back differently"
        );
        let (resized_surface, width, height, pixels) = last_frame(&mut server)
            .ok_or_else(|| format!("{order:?} the repaint published no frame"))?;
        ensure!(
            resized_surface == surface,
            "{order:?} the repaint moved to another surface"
        );
        ensure!(
            width == 7 && height == 4,
            "{order:?} the frame kept the retired surface {width}x{height}"
        );
        ensure!(
            pixels == second,
            "{order:?} the live frame does not show the repainted pixels"
        );
    }
    Ok(())
}
