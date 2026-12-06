//! Core `QueryBestSize` (97) behavior (C-155, C-156, AC-157-AC-159).
//!
//! Requests and replies are assembled and decoded from fixed byte offsets;
//! the tests never call the library's own codecs.

use xserver_core::{profile, ExtensionRegistry, Server, ServerConfig, ENABLED_SHAPE};

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{parse_error, query_extension_request, Client, COOKIE};
use crate::wirebytes::{Order, Raw};

const SCREEN_WIDTH: u16 = 1024;
const SCREEN_HEIGHT: u16 = 768;

const LARGEST_CURSOR: u8 = 0;
const FASTEST_TILE: u8 = 1;
const FASTEST_STIPPLE: u8 = 2;

/// `QueryBestSize` (97): class byte, drawable, then two CARD16 dimensions.
pub fn request(order: Order, class: u8, drawable: u32, width: u16, height: u16) -> Vec<u8> {
    Raw::new()
        .u8(97)
        .u8(class)
        .u16(order, 3)
        .u32(order, drawable)
        .u16(order, width)
        .u16(order, height)
        .done()
}

/// A complete frame whose declared size is not the 12 bytes this request
/// needs; the caller picks the declared unit count.
fn malformed(order: Order, units: u16, body: &[u8]) -> Vec<u8> {
    Raw::new().u8(97).u8(0).u16(order, units).raw(body).done()
}

/// A server whose setup advertises a 1024x768 screen with the selection's
/// complete implementations registered.
fn screen_server(enabled: u32) -> Result<Server, String> {
    let descriptors =
        profile::select(enabled).map_err(|error| format!("select profile: {error:?}"))?;
    let mut registry = ExtensionRegistry::new();
    for descriptor in descriptors {
        registry
            .register(descriptor)
            .map_err(|error| format!("register descriptor: {error}"))?;
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.root_width = SCREEN_WIDTH;
    config.root_height = SCREEN_HEIGHT;
    Server::new(config).map_err(|error| format!("start server: {error}"))
}

/// One client plus the request sequence its next request will carry, so every
/// reply and error can be checked against the wire order.
struct Wire {
    client: Client,
    next_sequence: u16,
}

impl Wire {
    fn connect(server: &mut Server, order: Order) -> Result<Self, String> {
        let client = Client::open(server, order, COOKIE)?;
        Ok(Self {
            client,
            next_sequence: 1,
        })
    }

    fn order(&self) -> Order {
        self.client.order
    }

    fn send(&mut self, server: &mut Server, request: &[u8]) {
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.client.send_and_pump(server, request);
    }

    /// Send one request and return its single reply or error, checking the
    /// envelope sequence against the connection's request order.
    fn exchange(&mut self, server: &mut Server, request: &[u8]) -> Vec<u8> {
        let expected = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        let packet = self.client.roundtrip_reply(server, request);
        let sequence = self.client.order.u16(&packet[2..4]);
        assert_eq!(sequence, expected, "envelope sequence");
        packet
    }

    /// A successful `QueryBestSize`, checked for one 32-byte reply with zero
    /// extra length and zero padding, then the requested result.
    fn expect_best_size(
        &mut self,
        server: &mut Server,
        drawable: u32,
        class: u8,
        width: u16,
        height: u16,
        expected: (u16, u16),
        context: &str,
    ) -> Result<(), String> {
        let packet = self.exchange(
            server,
            &request(self.order(), class, drawable, width, height),
        );
        ensure!(
            packet[0] == 1,
            "{context}: QueryBestSize class {class} failed with type {} code {} major {}",
            packet[0],
            packet[1],
            packet.get(10).copied().unwrap_or(0)
        );
        ensure!(
            packet.len() == 32,
            "{context}: reply length {}",
            packet.len()
        );
        ensure!(packet[1] == 0, "{context}: reply data byte {}", packet[1]);
        ensure!(
            self.order().u32(&packet[4..8]) == 0,
            "{context}: reply extra length {}",
            self.order().u32(&packet[4..8])
        );
        ensure!(
            packet[12..32].iter().all(|byte| *byte == 0),
            "{context}: reply padding is not zero"
        );
        let reported = (
            self.order().u16(&packet[8..10]),
            self.order().u16(&packet[10..12]),
        );
        ensure!(
            reported == expected,
            "{context}: QueryBestSize class {class} on {drawable:#x} returned {}x{}, expected {}x{}",
            reported.0,
            reported.1,
            expected.0,
            expected.1
        );
        ensure!(
            !self.client.has_pending(),
            "{context}: query produced more than one packet"
        );
        Ok(())
    }

    /// An error with major 97, minor zero and this request's sequence.
    fn expect_error(
        &mut self,
        server: &mut Server,
        request: &[u8],
        code: u8,
        bad_value: Option<u32>,
        context: &str,
    ) -> Result<(), String> {
        let packet = self.exchange(server, request);
        let error = parse_error(self.order(), &packet);
        ensure!(
            error.code == code,
            "{context}: error code {}, expected {code}",
            error.code
        );
        ensure!(
            error.major == 97 && error.minor == 0,
            "{context}: error major {} minor {}",
            error.major,
            error.minor
        );
        if let Some(expected) = bad_value {
            ensure!(
                error.bad_value == expected,
                "{context}: error value {:#x}, expected {expected:#x}",
                error.bad_value
            );
        }
        Ok(())
    }

    fn geometry(
        &mut self,
        server: &mut Server,
        drawable: u32,
    ) -> Result<core_wire::Geometry, String> {
        let order = self.order();
        let reply = self.exchange(server, &core_wire::get_geometry(order, drawable));
        ensure!(
            reply[0] == 1,
            "GetGeometry on {drawable:#x} failed with code {}",
            reply[1]
        );
        Ok(core_wire::parse_geometry(order, &reply))
    }

    /// One depth-24 pixel through the advertised little-endian image format.
    fn pixel(&mut self, server: &mut Server, drawable: u32) -> Result<u32, String> {
        let order = self.order();
        let reply = self.exchange(
            server,
            &core_wire::get_image(order, 2, drawable, 0, 0, 1, 1, 0x00FF_FFFF),
        );
        ensure!(
            reply[0] == 1,
            "GetImage on {drawable:#x} failed with code {}",
            reply[1]
        );
        let image = core_wire::parse_image(order, &reply);
        ensure!(image.data.len() >= 4, "GetImage returned no pixel");
        Ok(
            u32::from_le_bytes([image.data[0], image.data[1], image.data[2], image.data[3]])
                & 0x00FF_FFFF,
        )
    }
}

/// TC-261 / AC-157: all profiles and both wire orders report the software
/// screen's cursor size and echo tile and stipple sizes unchanged.
pub fn reports_screen_and_requested_sizes() -> Result<(), String> {
    let cases = [
        ("v1 core-only", 0),
        ("v2 mask zero", 0),
        ("shape", ENABLED_SHAPE),
    ];
    for (name, enabled) in cases {
        for order in [Order::Le, Order::Be] {
            let mut server = screen_server(enabled)?;
            let mut wire = Wire::connect(&mut server, order)?;
            ensure!(
                wire.client.width == SCREEN_WIDTH && wire.client.height == SCREEN_HEIGHT,
                "{name} {order:?}: setup screen {}x{}",
                wire.client.width,
                wire.client.height
            );
            let root = wire.client.root;

            // Prove the selection is the one the case names before trusting
            // that the same reply came from that profile.
            let extension = wire.exchange(&mut server, &query_extension_request(order, b"SHAPE"));
            let advertised = extension[8] == 1;
            ensure!(
                advertised == (enabled & ENABLED_SHAPE != 0),
                "{name} {order:?}: SHAPE present {advertised}"
            );

            // LargestCursor caps each axis at the screen, not the drawable.
            wire.expect_best_size(
                &mut server,
                root,
                LARGEST_CURSOR,
                65535,
                65535,
                (SCREEN_WIDTH, SCREEN_HEIGHT),
                &format!("{name} {order:?} root largest"),
            )?;

            let pixmap = wire.client.xid(1);
            wire.send(
                &mut server,
                &core_wire::create_pixmap(order, 24, pixmap, root, 8, 8),
            );
            let input_only = wire.client.xid(2);
            wire.send(
                &mut server,
                &core_wire::create_window(
                    order,
                    input_only,
                    root,
                    0,
                    0,
                    8,
                    8,
                    0,
                    core_wire::INPUT_ONLY,
                    &WindowAttributes::default(),
                ),
            );

            for (drawable, label) in [(pixmap, "pixmap"), (input_only, "input-only window")] {
                wire.expect_best_size(
                    &mut server,
                    drawable,
                    LARGEST_CURSOR,
                    513,
                    1025,
                    (513, SCREEN_HEIGHT),
                    &format!("{name} {order:?} {label} largest"),
                )?;
            }

            for (class, label) in [(FASTEST_TILE, "tile"), (FASTEST_STIPPLE, "stipple")] {
                for (drawable, surface) in [(root, "root"), (pixmap, "pixmap")] {
                    wire.expect_best_size(
                        &mut server,
                        drawable,
                        class,
                        513,
                        1025,
                        (513, 1025),
                        &format!("{name} {order:?} {surface} {label}"),
                    )?;
                }
            }

            // A zero axis stays zero for every class (C-155).
            for class in [LARGEST_CURSOR, FASTEST_TILE, FASTEST_STIPPLE] {
                for input in [(0u16, 257u16), (513, 0)] {
                    wire.expect_best_size(
                        &mut server,
                        root,
                        class,
                        input.0,
                        input.1,
                        input,
                        &format!("{name} {order:?} root class {class} zero axis"),
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// TC-262 / AC-158: malformed frames, unknown classes and non-drawables report
/// their own error, and the next root query still finds the expected size.
pub fn rejects_invalid_requests_without_losing_alignment() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = screen_server(0)?;
        let mut wire = Wire::connect(&mut server, order)?;
        let root = wire.client.root;

        // Complete nonzero frames of 8 and 16 bytes declare the wrong size.
        let short = malformed(order, 2, &Raw::new().u32(order, root).done());
        wire.expect_error(
            &mut server,
            &short,
            core_wire::ERROR_LENGTH,
            None,
            "8-byte frame",
        )?;
        wire.expect_best_size(
            &mut server,
            root,
            LARGEST_CURSOR,
            65535,
            65535,
            (SCREEN_WIDTH, SCREEN_HEIGHT),
            "after 8-byte frame",
        )?;

        let long = malformed(
            order,
            4,
            &Raw::new()
                .u32(order, root)
                .u32(order, 0)
                .u32(order, 0)
                .done(),
        );
        wire.expect_error(
            &mut server,
            &long,
            core_wire::ERROR_LENGTH,
            None,
            "16-byte frame",
        )?;
        wire.expect_best_size(
            &mut server,
            root,
            LARGEST_CURSOR,
            65535,
            65535,
            (SCREEN_WIDTH, SCREEN_HEIGHT),
            "after 16-byte frame",
        )?;

        // An undefined class is reported before the XID is considered.
        let missing = 0x00FF_FF00;
        wire.expect_error(
            &mut server,
            &request(order, 3, missing, 513, 1025),
            core_wire::ERROR_VALUE,
            Some(3),
            "undefined class",
        )?;
        wire.expect_best_size(
            &mut server,
            root,
            LARGEST_CURSOR,
            65535,
            65535,
            (SCREEN_WIDTH, SCREEN_HEIGHT),
            "after undefined class",
        )?;

        // Valid classes reject a missing XID and a live non-drawable XID.
        wire.expect_error(
            &mut server,
            &request(order, FASTEST_TILE, missing, 513, 1025),
            core_wire::ERROR_DRAWABLE,
            Some(missing),
            "missing drawable",
        )?;
        wire.expect_best_size(
            &mut server,
            root,
            LARGEST_CURSOR,
            65535,
            65535,
            (SCREEN_WIDTH, SCREEN_HEIGHT),
            "after missing drawable",
        )?;

        let gc = wire.client.xid(3);
        wire.send(&mut server, &core_wire::create_gc(order, gc, root, 0, &[]));
        wire.expect_error(
            &mut server,
            &request(order, FASTEST_STIPPLE, gc, 513, 1025),
            core_wire::ERROR_DRAWABLE,
            Some(gc),
            "non-drawable XID",
        )?;
        wire.expect_best_size(
            &mut server,
            root,
            LARGEST_CURSOR,
            65535,
            65535,
            (SCREEN_WIDTH, SCREEN_HEIGHT),
            "after non-drawable XID",
        )?;

        // InputOnly has no render backing, so only the cursor query accepts it.
        let input_only = wire.client.xid(4);
        wire.send(
            &mut server,
            &core_wire::create_window(
                order,
                input_only,
                root,
                0,
                0,
                8,
                8,
                0,
                core_wire::INPUT_ONLY,
                &WindowAttributes::default(),
            ),
        );
        for (class, label) in [(FASTEST_TILE, "tile"), (FASTEST_STIPPLE, "stipple")] {
            wire.expect_error(
                &mut server,
                &request(order, class, input_only, 513, 1025),
                core_wire::ERROR_MATCH,
                None,
                &format!("input-only {label}"),
            )?;
            wire.expect_best_size(
                &mut server,
                root,
                LARGEST_CURSOR,
                65535,
                65535,
                (SCREEN_WIDTH, SCREEN_HEIGHT),
                &format!("after input-only {label}"),
            )?;
        }
        wire.expect_best_size(
            &mut server,
            input_only,
            LARGEST_CURSOR,
            513,
            1025,
            (513, SCREEN_HEIGHT),
            "input-only largest",
        )?;
    }
    Ok(())
}

/// TC-263 / AC-159: valid queries and the rejections change no geometry,
/// pixels or event queues.
pub fn changes_no_drawable_or_event() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = screen_server(0)?;
        let mut wire = Wire::connect(&mut server, order)?;
        let root = wire.client.root;

        let window = wire.client.xid(1);
        wire.send(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                root,
                10,
                20,
                200,
                120,
                1,
                core_wire::INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        wire.send(&mut server, &core_wire::map_window(order, window));

        let pixmap = wire.client.xid(2);
        wire.send(
            &mut server,
            &core_wire::create_pixmap(order, 24, pixmap, root, 32, 16),
        );
        let gc = wire.client.xid(3);
        wire.send(
            &mut server,
            &core_wire::create_gc(order, gc, pixmap, core_wire::GC_FOREGROUND, &[0x00AA_BBCC]),
        );
        wire.send(
            &mut server,
            &core_wire::poly_fill_rectangles(order, pixmap, gc, &[(0, 0, 32, 16)]),
        );

        let input_only = wire.client.xid(4);
        wire.send(
            &mut server,
            &core_wire::create_window(
                order,
                input_only,
                root,
                0,
                0,
                8,
                8,
                0,
                core_wire::INPUT_ONLY,
                &WindowAttributes::default(),
            ),
        );

        ensure!(
            !wire.client.has_pending(),
            "{order:?}: events were pending before the queries"
        );
        ensure!(
            server.peek_host_event().is_none(),
            "{order:?}: host events were pending before the queries"
        );

        let geometry = wire.geometry(&mut server, window)?;
        let pixel = wire.pixel(&mut server, pixmap)?;
        ensure!(
            pixel == 0x00AA_BBCC,
            "{order:?}: prefilled pixel is {pixel:#x}"
        );

        // All three valid classes, on a mapped window and a pixmap.
        wire.expect_best_size(
            &mut server,
            window,
            LARGEST_CURSOR,
            513,
            1025,
            (513, SCREEN_HEIGHT),
            "side-effect largest",
        )?;
        wire.expect_best_size(
            &mut server,
            window,
            FASTEST_TILE,
            513,
            1025,
            (513, 1025),
            "side-effect tile",
        )?;
        wire.expect_best_size(
            &mut server,
            pixmap,
            FASTEST_STIPPLE,
            513,
            1025,
            (513, 1025),
            "side-effect stipple",
        )?;

        ensure!(
            !wire.client.has_pending(),
            "{order:?}: queries queued an X event"
        );
        ensure!(
            server.peek_host_event().is_none(),
            "{order:?}: queries queued a host event"
        );
        ensure!(
            wire.geometry(&mut server, window)? == geometry,
            "{order:?}: queries changed window geometry"
        );
        ensure!(
            wire.pixel(&mut server, pixmap)? == pixel,
            "{order:?}: queries changed pixmap pixels"
        );

        // Repeat every rejection class; none may touch state or events.
        let missing = 0x00FF_FF00;
        let short = malformed(order, 2, &Raw::new().u32(order, root).done());
        wire.expect_error(
            &mut server,
            &short,
            core_wire::ERROR_LENGTH,
            None,
            "side effect 8-byte",
        )?;
        let long = malformed(
            order,
            4,
            &Raw::new()
                .u32(order, root)
                .u32(order, 0)
                .u32(order, 0)
                .done(),
        );
        wire.expect_error(
            &mut server,
            &long,
            core_wire::ERROR_LENGTH,
            None,
            "side effect 16-byte",
        )?;
        wire.expect_error(
            &mut server,
            &request(order, 3, missing, 513, 1025),
            core_wire::ERROR_VALUE,
            Some(3),
            "side effect undefined class",
        )?;
        wire.expect_error(
            &mut server,
            &request(order, FASTEST_TILE, missing, 513, 1025),
            core_wire::ERROR_DRAWABLE,
            Some(missing),
            "side effect missing drawable",
        )?;
        wire.expect_error(
            &mut server,
            &request(order, FASTEST_STIPPLE, gc, 513, 1025),
            core_wire::ERROR_DRAWABLE,
            Some(gc),
            "side effect non-drawable",
        )?;
        for (class, label) in [(FASTEST_TILE, "tile"), (FASTEST_STIPPLE, "stipple")] {
            wire.expect_error(
                &mut server,
                &request(order, class, input_only, 513, 1025),
                core_wire::ERROR_MATCH,
                None,
                &format!("side effect input-only {label}"),
            )?;
        }

        ensure!(
            !wire.client.has_pending(),
            "{order:?}: rejections queued an X event"
        );
        ensure!(
            server.peek_host_event().is_none(),
            "{order:?}: rejections queued a host event"
        );
        ensure!(
            wire.geometry(&mut server, window)? == geometry,
            "{order:?}: rejections changed window geometry"
        );
        ensure!(
            wire.pixel(&mut server, pixmap)? == pixel,
            "{order:?}: rejections changed pixmap pixels"
        );
    }
    Ok(())
}
