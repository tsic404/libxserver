//! RENDER glyph sets, composition and their error table
//! (C-62, C-70, C-208–C-210; AC-211, AC-212, AC-214, AC-215).

use xserver_core::profile::{ENABLED_RENDER, ENABLED_XFIXES_DAMAGE};
use xserver_core::{ExtensionRegistry, Server};

use crate::core_wire;
use crate::ensure;
use crate::glyph_wire::{self as glyph, Element, Metrics, Upload};
use crate::render_wire::{self as render, Color};
use crate::session::{
    expect_error, extension_identity, query_extension_request, server_with_extensions, Client,
    ErrorPacket,
};
use crate::wirebytes::{Order, Raw};

const ERROR_BAD_REQUEST: u8 = 1;
const ERROR_BAD_MATCH: u8 = 8;
const ERROR_BAD_ALLOC: u8 = 11;
const ERROR_BAD_ID_CHOICE: u8 = 14;
const ERROR_BAD_LENGTH: u8 = 16;
const ERROR_BAD_IMPLEMENTATION: u8 = 17;

const PICT_FORMAT_OFFSET: u8 = 0;
const PICTURE_OFFSET: u8 = 1;
const PICT_OP_OFFSET: u8 = 2;
const GLYPH_SET_OFFSET: u8 = 3;
const GLYPH_OFFSET: u8 = 4;

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

const RED: Color = Color {
    red: 0xFFFF,
    green: 0,
    blue: 0,
    alpha: 0xFFFF,
};
const BLACK: Color = Color {
    red: 0,
    green: 0,
    blue: 0,
    alpha: 0xFFFF,
};

fn glyph_server() -> Server {
    server_with_extensions(ENABLED_RENDER)
}

/// A RENDER profile with an explicit pixel-storage bound.
fn glyph_server_with_limit(limit: usize) -> Server {
    let descriptors = xserver_core::profile::select(ENABLED_RENDER).expect("RENDER selection");
    let mut registry = xserver_core::ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).expect("complete descriptor");
    }
    let mut config = xserver_core::ServerConfig::new(crate::session::COOKIE);
    config.registry = registry;
    config.limits.max_pixmap_bytes = limit;
    Server::new(config).expect("bounded RENDER profile starts")
}

/// The RENDER profile behind the embedded host drive loop, so a window write
/// still reaches a live host frame (C-71). DAMAGE rides along so a rejected
/// draw can be checked for X damage reports too.
fn glyph_server_framed() -> Server {
    let descriptors = xserver_core::profile::select(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE)
        .expect("RENDER and DAMAGE selection");
    let mut registry = xserver_core::ExtensionRegistry::new();
    for descriptor in descriptors {
        registry.register(descriptor).expect("complete descriptor");
    }
    let mut config = xserver_core::ServerConfig::new(crate::session::COOKIE);
    config.registry = registry;
    config.embedded = true;
    config.limits.frame_credit = 8;
    config.limits.max_leases = 16;
    Server::new(config).expect("framed RENDER profile starts")
}

struct Rig {
    client: Client,
    major: u8,
    error_base: u8,
}

impl Rig {
    fn new(server: &mut Server, order: Order) -> Self {
        let mut client = Client::connect(server, order);
        let (major, _event, error_base) =
            extension_identity(&mut client, server, order, b"RENDER").expect("RENDER");
        Self {
            client,
            major,
            error_base,
        }
    }

    fn negotiate(&mut self, server: &mut Server, minor: u32) {
        let order = self.client.order;
        let reply = self
            .client
            .roundtrip(server, &render::query_version(order, self.major, 0, minor));
        assert_eq!(reply[0], 1, "{order:?} QueryVersion reply");
        // The server must agree on exactly the requested 0.x, not merely
        // answer: a wrong version would still admit the same requests.
        let major = order.u32(&reply[8..12]);
        let agreed = order.u32(&reply[12..16]);
        assert_eq!(
            (major, agreed),
            (0, minor),
            "{order:?} negotiated {major}.{agreed} instead of 0.{minor}"
        );
    }

    fn window(&mut self, server: &mut Server, width: u16, height: u16, xid: u32) -> u32 {
        let order = self.client.order;
        let window = self.client.xid(xid);
        self.client.send_and_pump(
            server,
            &core_wire::create_window(
                order,
                window,
                self.client.root,
                0,
                0,
                width,
                height,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes {
                    background_pixel: Some(0),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        self.client
            .send_and_pump(server, &core_wire::map_window(order, window));
        assert!(
            !self.client.has_pending(),
            "{order:?} window setup answered"
        );
        window
    }

    fn pixmap(&mut self, server: &mut Server, depth: u8, xid: u32, w: u16, h: u16) -> u32 {
        let order = self.client.order;
        let pixmap = self.client.xid(xid);
        self.client.send_and_pump(
            server,
            &core_wire::create_pixmap(order, depth, pixmap, self.client.root, w, h),
        );
        assert!(
            !self.client.has_pending(),
            "{order:?} pixmap setup answered"
        );
        pixmap
    }

    fn picture(&mut self, server: &mut Server, picture: u32, drawable: u32, format: u32) {
        let order = self.client.order;
        self.client.send_and_pump(
            server,
            &render::create_picture(order, self.major, picture, drawable, format, 0, &[]),
        );
        assert!(
            !self.client.has_pending(),
            "{order:?} CreatePicture answered"
        );
    }

    fn solid(&mut self, server: &mut Server, picture: u32, color: Color) {
        let order = self.client.order;
        self.client.send_and_pump(
            server,
            &render::create_solid_fill(order, self.major, picture, color),
        );
        assert!(
            !self.client.has_pending(),
            "{order:?} CreateSolidFill answered"
        );
    }

    fn create_set(&mut self, server: &mut Server, set: u32, format: u32) {
        let order = self.client.order;
        self.client.send_and_pump(
            server,
            &glyph::create_glyph_set(order, self.major, set, format),
        );
    }

    fn add(&mut self, server: &mut Server, set: u32, uploads: &[Upload<'_>]) {
        let order = self.client.order;
        self.client
            .send_and_pump(server, &glyph::add_glyphs(order, self.major, set, uploads));
    }

    fn draw(
        &mut self,
        server: &mut Server,
        set: u32,
        src: u32,
        dst: u32,
        mask: u32,
        elements: &[Element],
    ) {
        let order = self.client.order;
        self.client.send_and_pump(
            server,
            &glyph::composite_glyphs(
                order,
                self.major,
                23,
                glyph::OP_OVER,
                src,
                dst,
                mask,
                set,
                0,
                0,
                elements,
            ),
        );
    }

    fn pixel(&mut self, server: &mut Server, drawable: u32, x: i16, y: i16) -> u32 {
        let order = self.client.order;
        let reply = self.client.roundtrip_reply(
            server,
            &core_wire::get_image(order, 2, drawable, x, y, 1, 1, u32::MAX),
        );
        let image = core_wire::parse_image(order, &reply);
        render::zpixmap_pixel(&image, 1, 0, 0)
    }

    fn rgb(&mut self, server: &mut Server, drawable: u32, x: i16, y: i16) -> (u8, u8, u8) {
        render::rgb(self.pixel(server, drawable, x, y))
    }

    /// One expected rejection: the full envelope of the request actually
    /// sent, then a request that still answers on the same connection (C-6).
    fn error(&mut self, server: &mut Server, request: &[u8]) -> ErrorPacket {
        let error = expect_error(&mut self.client, server, request);
        assert_eq!(
            error.major, self.major,
            "error major {} is not the RENDER major {}",
            error.major, self.major
        );
        assert_eq!(
            u16::from(request[1]),
            error.minor,
            "error minor {} does not name the request's {}",
            error.minor,
            request[1]
        );
        self.recovered(server)
            .expect("the connection did not answer after a rejection");
        error
    }

    fn render_error(
        &mut self,
        server: &mut Server,
        request: &[u8],
        offset: u8,
        minor: u16,
    ) -> ErrorPacket {
        let error = self.error(server, request);
        assert_eq!(
            error.code,
            self.error_base + offset,
            "error base {} + offset {offset} (got code {})",
            self.error_base,
            error.code
        );
        assert_eq!(error.minor, minor, "error minor");
        assert_eq!(error.major, self.major, "error major");
        error
    }
    /// The error a reply-less request already left on the connection.
    fn take_error(&mut self) -> ErrorPacket {
        let packet = self.client.packet();
        assert_eq!(
            packet[0], 0,
            "the rejection left an event instead of an error"
        );
        let error = crate::session::parse_error(self.client.order, &packet);
        assert_eq!(
            error.sequence,
            self.client.sequence(),
            "the error does not name the rejected request"
        );
        assert_eq!(error.major, self.major, "error major");
        error
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_with(
        &mut self,
        server: &mut Server,
        minor: u16,
        set: u32,
        src: u32,
        dst: u32,
        mask: u32,
        src_x: i16,
        src_y: i16,
        elements: &[Element],
    ) {
        let order = self.client.order;
        self.client.send_and_pump(
            server,
            &glyph::composite_glyphs(
                order,
                self.major,
                minor as u8,
                glyph::OP_OVER,
                src,
                dst,
                mask,
                set,
                src_x,
                src_y,
                elements,
            ),
        );
    }

    /// Create a GC and upload a depth-24 pattern into a pixmap.
    fn fill_pixmap(
        &mut self,
        server: &mut Server,
        pixmap: u32,
        gc: u32,
        width: u16,
        height: u16,
        pixels: &[u32],
    ) {
        let order = self.client.order;
        self.client
            .send_and_pump(server, &core_wire::create_gc(order, gc, pixmap, 0, &[]));
        let mut data = Vec::with_capacity(pixels.len() * 4);
        for pixel in pixels {
            data.extend_from_slice(&pixel.to_le_bytes());
        }
        self.client.send_and_pump(
            server,
            &core_wire::put_image(order, 2, pixmap, gc, width, height, 0, 0, 0, 24, &data),
        );
        assert!(
            !self.client.has_pending(),
            "{order:?} the pixmap upload answered"
        );
    }

    fn clip(&mut self, server: &mut Server, picture: u32, rects: &[(i16, i16, u16, u16)]) {
        let order = self.client.order;
        self.client.send_and_pump(
            server,
            &render::set_picture_clip_rectangles(order, self.major, picture, 0, 0, rects),
        );
        assert!(
            !self.client.has_pending(),
            "{order:?} SetPictureClipRectangles answered"
        );
    }

    fn image(&mut self, server: &mut Server, drawable: u32, width: u16, height: u16) -> Vec<u8> {
        let order = self.client.order;
        let reply = self.client.roundtrip_reply(
            server,
            &core_wire::get_image(order, 2, drawable, 0, 0, width, height, u32::MAX),
        );
        core_wire::parse_image(order, &reply).data
    }

    /// A valid request on the connection that just saw a rejection, chosen so
    /// it cannot change the RENDER negotiation under test.
    /// Drop every queued protocol event, including the ones a reply
    /// roundtrip buffered before its answer.
    fn drain(&mut self) {
        while self.client.has_pending() {
            let _ = self.client.next_event();
        }
    }

    fn recovered(&mut self, server: &mut Server) -> Result<(), String> {
        let order = self.client.order;
        let reply = self
            .client
            .roundtrip(server, &get_input_focus_request(order));
        ensure!(
            reply[0] == 1,
            "{order:?} the connection was unusable after a rejection"
        );
        Ok(())
    }

    /// The newest live frame's pixels and damage, with its lease returned.
    fn live_frame(
        &mut self,
        server: &mut Server,
    ) -> Option<(u32, u32, Vec<u8>, Vec<(i32, i32, u32, u32)>)> {
        let mut frame = None;
        while let Some(event) = server.pop_host_event() {
            if let xserver_core::HostEvent::Frame {
                token,
                width,
                height,
                damage,
                ..
            } = event
            {
                let pixels = server
                    .frame_pixels(token.0)
                    .map(<[u8]>::to_vec)
                    .unwrap_or_default();
                frame = Some((
                    width,
                    height,
                    pixels,
                    damage
                        .iter()
                        .map(|rect| (rect.x, rect.y, rect.width, rect.height))
                        .collect(),
                ));
                let _ = server.finish_frame(token.0);
            }
        }
        frame
    }

    /// Drain queued host events, keeping each live frame's damage rectangles.
    fn frames(&mut self, server: &mut Server) -> Vec<Vec<(i32, i32, u32, u32)>> {
        let mut frames = Vec::new();
        while let Some(event) = server.pop_host_event() {
            if let xserver_core::HostEvent::Frame { token, damage, .. } = event {
                frames.push(
                    damage
                        .iter()
                        .map(|rect| (rect.x, rect.y, rect.width, rect.height))
                        .collect(),
                );
                // Returning the lease frees the credit the next frame needs.
                let _ = server.finish_frame(token.0);
            }
        }
        frames
    }
}

/// TC-326 / AC-211: an A8 set uploads real coverage, replaces entries by ID,
/// frees a single glyph, and starts empty when its XID is reused.
pub fn glyph_sets__upload_draw_replace_and_retire() -> Result<(), String> {
    for order in ORDERS {
        let mut server = glyph_server();
        let mut rig = Rig::new(&mut server, order);
        rig.negotiate(&mut server, 11);
        let window = rig.window(&mut server, 10, 6, 1);
        let dst = rig.client.xid(10);
        rig.picture(&mut server, dst, window, render::FORMAT_XRGB24);
        let src = rig.client.xid(11);
        rig.solid(&mut server, src, RED);
        let set = rig.client.xid(12);
        rig.create_set(&mut server, set, glyph::FORMAT_A8);
        ensure!(
            !rig.client.has_pending(),
            "{order:?} CreateGlyphSet answered"
        );

        // Odd width, nonzero unused padding; metrics-only glyph keeps its
        // advance, and a second full glyph proves that advance moved the pen.
        let image = glyph::padded_image(3, 2, &[0xFF, 0x00, 0x40, 0x00, 0x80, 0xFF], 0xEE);
        let odd = Metrics {
            width: 3,
            height: 2,
            x: 0,
            y: 0,
            x_off: 4,
            y_off: 0,
        };
        let metrics_only = Metrics {
            width: 0,
            height: 0,
            x: 0,
            y: 0,
            x_off: 5,
            y_off: 0,
        };
        let dot = Metrics {
            width: 1,
            height: 1,
            x: 0,
            y: 0,
            x_off: 0,
            y_off: 0,
        };
        let dot_image = glyph::padded_image(1, 1, &[0xFF], 0);
        rig.add(
            &mut server,
            set,
            &[
                Upload {
                    id: 5,
                    metrics: odd,
                    image: &image,
                },
                Upload {
                    id: 7,
                    metrics: metrics_only,
                    image: &[],
                },
                Upload {
                    id: 9,
                    metrics: dot,
                    image: &dot_image,
                },
            ],
        );
        ensure!(!rig.client.has_pending(), "{order:?} AddGlyphs answered");

        rig.draw(
            &mut server,
            set,
            src,
            dst,
            0,
            &[Element::Glyphs8 {
                dx: 1,
                dy: 2,
                ids: vec![5, 9],
            }],
        );
        ensure!(
            rig.rgb(&mut server, window, 1, 2) == (255, 0, 0),
            "{order:?} opaque coverage did not draw"
        );
        ensure!(
            rig.rgb(&mut server, window, 2, 2) == (0, 0, 0),
            "{order:?} zero coverage drew"
        );
        ensure!(
            rig.rgb(&mut server, window, 3, 2) == (0x40, 0, 0),
            "{order:?} partial coverage is {:?}",
            rig.rgb(&mut server, window, 3, 2)
        );
        ensure!(
            rig.rgb(&mut server, window, 1, 3) == (0, 0, 0),
            "{order:?} row coverage 0 drew"
        );
        ensure!(
            rig.rgb(&mut server, window, 2, 3) == (0x80, 0, 0),
            "{order:?} row coverage 0x80 is {:?}",
            rig.rgb(&mut server, window, 2, 3)
        );
        ensure!(
            rig.rgb(&mut server, window, 3, 3) == (255, 0, 0),
            "{order:?} full row coverage did not draw"
        );
        // Unused padding never contributes coverage: the fourth column of the
        // odd-width row is untouched, and the advance put glyph 9 at x=5.
        ensure!(
            rig.rgb(&mut server, window, 4, 2) == (0, 0, 0)
                && rig.rgb(&mut server, window, 4, 3) == (0, 0, 0),
            "{order:?} a padding byte wrote coverage"
        );
        ensure!(
            rig.rgb(&mut server, window, 5, 2) == (255, 0, 0),
            "{order:?} the advanced pen did not place glyph 9"
        );

        // A metrics-only glyph carries no bitmap but still moves the pen, so
        // the next glyph lands at its advance and its own position stays bare.
        rig.draw(
            &mut server,
            set,
            src,
            dst,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 4,
                ids: vec![7, 9],
            }],
        );
        ensure!(
            rig.rgb(&mut server, window, 0, 4) == (0, 0, 0)
                && rig.rgb(&mut server, window, 4, 4) == (0, 0, 0),
            "{order:?} the zero-area glyph left coverage"
        );
        ensure!(
            rig.rgb(&mut server, window, 5, 4) == (255, 0, 0),
            "{order:?} the zero-area advance did not move the pen"
        );

        // Replace ID 5 with a one-pixel glyph: the old three-column coverage
        // must be gone, so a draw at x=7 leaves x=8 untouched.
        let replacement = glyph::padded_image(1, 1, &[0xFF], 0);
        rig.add(
            &mut server,
            set,
            &[Upload {
                id: 5,
                metrics: dot,
                image: &replacement,
            }],
        );
        ensure!(
            !rig.client.has_pending(),
            "{order:?} replacing AddGlyphs answered"
        );
        rig.draw(
            &mut server,
            set,
            src,
            dst,
            0,
            &[Element::Glyphs8 {
                dx: 7,
                dy: 1,
                ids: vec![5],
            }],
        );
        ensure!(
            rig.rgb(&mut server, window, 7, 1) == (255, 0, 0),
            "{order:?} the replacement glyph did not draw"
        );
        ensure!(
            rig.rgb(&mut server, window, 8, 1) == (0, 0, 0),
            "{order:?} the replaced glyph kept drawing"
        );

        // Freeing one glyph leaves the others usable.
        rig.client.send_and_pump(
            &mut server,
            &glyph::free_glyphs(order, rig.major, set, &[5]),
        );
        ensure!(!rig.client.has_pending(), "{order:?} FreeGlyphs answered");
        rig.draw(
            &mut server,
            set,
            src,
            dst,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 5,
                ids: vec![9],
            }],
        );
        ensure!(
            rig.rgb(&mut server, window, 0, 5) == (255, 0, 0),
            "{order:?} a surviving glyph stopped drawing"
        );
        let request = glyph::composite_glyphs(
            order,
            rig.major,
            23,
            glyph::OP_OVER,
            src,
            dst,
            0,
            set,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 6,
                dy: 5,
                ids: vec![5],
            }],
        );
        rig.render_error(&mut server, &request, GLYPH_OFFSET, 23);
        ensure!(
            rig.rgb(&mut server, window, 6, 5) == (0, 0, 0),
            "{order:?} a removed glyph drew"
        );

        // A freed set is gone; reusing its XID starts empty.
        rig.client
            .send_and_pump(&mut server, &glyph::free_glyph_set(order, rig.major, set));
        ensure!(!rig.client.has_pending(), "{order:?} FreeGlyphSet answered");
        let request = glyph::composite_glyphs(
            order,
            rig.major,
            23,
            glyph::OP_OVER,
            src,
            dst,
            0,
            set,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 0,
                ids: vec![9],
            }],
        );
        rig.render_error(&mut server, &request, GLYPH_SET_OFFSET, 23);
        rig.create_set(&mut server, set, glyph::FORMAT_A8);
        ensure!(
            !rig.client.has_pending(),
            "{order:?} the reused XID answered"
        );
        let request = glyph::composite_glyphs(
            order,
            rig.major,
            23,
            glyph::OP_OVER,
            src,
            dst,
            0,
            set,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 0,
                ids: vec![9],
            }],
        );
        rig.render_error(&mut server, &request, GLYPH_OFFSET, 23);
    }
    Ok(())
}

/// TC-326 / AC-211: at the storage bound a refused upload creates nothing,
/// and a retired owner returns exactly its own charge to a second connection.
pub fn glyph_credit__owner_disconnect_releases_only_its_sets() -> Result<(), String> {
    for order in ORDERS {
        // The root already charges 640x480 pixels; leave 4096 bytes of glyph
        // headroom, less than two 32x32 entries.
        let limit = 640 * 480 * 4 + 4096;
        let mut server = glyph_server_with_limit(limit);
        let mut first = Rig::new(&mut server, order);
        first.negotiate(&mut server, 11);
        let mut second = Rig::new(&mut server, order);
        second.negotiate(&mut server, 11);
        let first_set = first.client.xid(20);
        let second_set = second.client.xid(20);
        first.create_set(&mut server, first_set, glyph::FORMAT_A8);
        second.create_set(&mut server, second_set, glyph::FORMAT_A8);
        ensure!(
            !first.client.has_pending() && !second.client.has_pending(),
            "{order:?} glyph set creation answered"
        );
        let wide = Metrics {
            width: 32,
            height: 32,
            x: 0,
            y: 0,
            x_off: 0,
            y_off: 0,
        };
        let wide_image = glyph::padded_image(32, 32, &[0xFF; 1024], 0);
        // The second owner holds a small entry worth 16 bytes.
        let small = Metrics {
            width: 2,
            height: 2,
            x: 0,
            y: 0,
            x_off: 0,
            y_off: 0,
        };
        let small_image = glyph::padded_image(2, 2, &[0xFF; 4], 0);
        let small_id = 1;
        second.add(
            &mut server,
            second_set,
            &[Upload {
                id: small_id,
                metrics: small,
                image: &small_image,
            }],
        );
        if second.client.has_pending() {
            let error = second.take_error();
            return Err(format!(
                "{order:?} the small entry answered code {} minor {} value {:#x}",
                error.code, error.minor, error.bad_value
            ));
        }
        // Three 32x32 entries fill the headroom to 3124 of 4096 bytes.
        for id in 0..3u32 {
            first.add(
                &mut server,
                first_set,
                &[Upload {
                    id,
                    metrics: wide,
                    image: &wide_image,
                }],
            );
            if first.client.has_pending() {
                let error = first.take_error();
                return Err(format!(
                    "{order:?} entry {id} below the bound answered code {} minor {}",
                    error.code, error.minor
                ));
            }
        }
        // The fourth 32x32 entry needs 1036 more than the 972 left.
        let refused = first.error(
            &mut server,
            &glyph::add_glyphs(
                order,
                first.major,
                first_set,
                &[Upload {
                    id: 3,
                    metrics: wide,
                    image: &wide_image,
                }],
            ),
        );
        ensure!(
            refused.code == ERROR_BAD_ALLOC,
            "{order:?} the exhausted upload answered {}",
            refused.code
        );
        // Nothing was created by the refusal, and the accepted entries stay.
        let missing = first.error(
            &mut server,
            &glyph::free_glyphs(order, first.major, first_set, &[3]),
        );
        ensure!(
            missing.code == ERROR_BAD_MATCH,
            "{order:?} the refused entry exists (error {})",
            missing.code
        );
        first.client.send_and_pump(
            &mut server,
            &glyph::free_glyphs(order, first.major, first_set, &[0, 1, 2]),
        );
        ensure!(
            !first.client.has_pending(),
            "{order:?} an accepted entry disappeared"
        );
        // Re-upload the three so the second owner is starved again.
        for id in 0..3u32 {
            first.add(
                &mut server,
                first_set,
                &[Upload {
                    id,
                    metrics: wide,
                    image: &wide_image,
                }],
            );
        }
        let starved = second.error(
            &mut server,
            &glyph::add_glyphs(
                order,
                second.major,
                second_set,
                &[Upload {
                    id: 2,
                    metrics: wide,
                    image: &wide_image,
                }],
            ),
        );
        ensure!(
            starved.code == ERROR_BAD_ALLOC,
            "{order:?} the second owner was not starved (error {})",
            starved.code
        );
        // Disconnecting the first owner returns its charge only.
        drop(first);
        server.run_until_idle();
        second.add(
            &mut server,
            second_set,
            &[Upload {
                id: 2,
                metrics: wide,
                image: &wide_image,
            }],
        );
        ensure!(
            !second.client.has_pending(),
            "{order:?} the released credit did not return"
        );
        // The second owner's own entry survived the first owner's retirement.
        second.client.send_and_pump(
            &mut server,
            &glyph::free_glyphs(order, second.major, second_set, &[small_id]),
        );
        ensure!(
            !second.client.has_pending(),
            "{order:?} the second owner's entry was disturbed"
        );
    }
    Ok(())
}

/// XFIXES `SetCursorName` with its `CARD16` byte count and byte padding.
fn xfixes_set_cursor_name(order: Order, major: u8, cursor: u32, name: &[u8]) -> Vec<u8> {
    let pad = (4 - name.len() % 4) % 4;
    let units = (12 + name.len() + pad) / 4;
    Raw::new()
        .u8(major)
        .u8(23)
        .u16(order, units as u16)
        .u32(order, cursor)
        .u16(order, name.len() as u16)
        .pad(2)
        .raw(name)
        .pad(pad)
        .done()
}

/// TC-327 / AC-210, AC-211: every glyph minor needs prior negotiation, and
/// `FreeGlyphs` alone also needs 0.3.
pub fn glyph_minors__follow_negotiation_and_report_bad_request() -> Result<(), String> {
    for order in ORDERS {
        let mut server = glyph_server();
        let mut rig = Rig::new(&mut server, order);
        let set = rig.client.xid(60);
        let src = rig.client.xid(61);
        let dst = rig.client.xid(62);
        let dot = Metrics {
            width: 1,
            height: 1,
            ..Metrics::default()
        };
        let dot_image = glyph::padded_image(1, 1, &[0xFF], 0);
        let upload = [Upload {
            id: 1,
            metrics: dot,
            image: &dot_image,
        }];
        let unnegotiated = [
            (
                17u16,
                glyph::create_glyph_set(order, rig.major, set, glyph::FORMAT_A8),
            ),
            (19, glyph::free_glyph_set(order, rig.major, set)),
            (20, glyph::add_glyphs(order, rig.major, set, &upload)),
            (22, glyph::free_glyphs(order, rig.major, set, &[1])),
            (
                23,
                glyph::composite_glyphs(
                    order,
                    rig.major,
                    23,
                    glyph::OP_OVER,
                    src,
                    dst,
                    0,
                    set,
                    0,
                    0,
                    &[],
                ),
            ),
            (
                24,
                glyph::composite_glyphs(
                    order,
                    rig.major,
                    24,
                    glyph::OP_OVER,
                    src,
                    dst,
                    0,
                    set,
                    0,
                    0,
                    &[],
                ),
            ),
        ];
        for (minor, request) in unnegotiated {
            let error = rig.error(&mut server, &request);
            ensure!(
                error.code == ERROR_BAD_REQUEST && error.minor == minor && error.major == rig.major,
                "{order:?} minor {minor} before negotiation answered code {} minor {}",
                error.code,
                error.minor
            );
        }

        // 0.0 admits every glyph request except `FreeGlyphs`: requiring an
        // earlier negotiation would show here.
        rig.negotiate(&mut server, 0);
        let window = rig.window(&mut server, 6, 4, 63);
        rig.picture(&mut server, dst, window, render::FORMAT_XRGB24);
        rig.solid(&mut server, src, RED);
        rig.create_set(&mut server, set, glyph::FORMAT_A8);
        rig.add(&mut server, set, &upload);
        ensure!(
            !rig.client.has_pending(),
            "{order:?} the 0.0 upload was refused"
        );
        rig.draw(
            &mut server,
            set,
            src,
            dst,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 0,
                ids: vec![1],
            }],
        );
        let painted = rig.rgb(&mut server, window, 0, 0);
        ensure!(
            painted == (255, 0, 0),
            "{order:?} the 0.0 draw left {painted:?}"
        );
        rig.client
            .send_and_pump(&mut server, &glyph::free_glyph_set(order, rig.major, set));
        ensure!(
            !rig.client.has_pending(),
            "{order:?} FreeGlyphSet at 0.0 answered"
        );

        // `CompositeGlyphs16` carries IDs above 255 at the same 0.0 version.
        let wide_set = rig.client.xid(64);
        rig.create_set(&mut server, wide_set, glyph::FORMAT_A8);
        rig.add(
            &mut server,
            wide_set,
            &[Upload {
                id: 300,
                metrics: dot,
                image: &dot_image,
            }],
        );
        ensure!(
            !rig.client.has_pending(),
            "{order:?} the 16-bit upload was refused"
        );
        rig.draw_with(
            &mut server,
            24,
            wide_set,
            src,
            dst,
            0,
            0,
            0,
            &[Element::Glyphs16 {
                dx: 0,
                dy: 2,
                ids: vec![300],
            }],
        );
        let painted = rig.rgb(&mut server, window, 0, 2);
        ensure!(
            painted == (255, 0, 0),
            "{order:?} the 0.0 16-bit draw left {painted:?}"
        );

        // `FreeGlyphs` needs 0.3: refused at 0.0 and still at 0.2, with the
        // glyph untouched, then admitted at 0.3.
        let refused = rig.error(
            &mut server,
            &glyph::free_glyphs(order, rig.major, wide_set, &[300]),
        );
        ensure!(
            refused.code == ERROR_BAD_REQUEST && refused.minor == 22,
            "{order:?} FreeGlyphs at 0.0 answered code {} minor {}",
            refused.code,
            refused.minor
        );
        rig.negotiate(&mut server, 2);
        let refused = rig.error(
            &mut server,
            &glyph::free_glyphs(order, rig.major, wide_set, &[300]),
        );
        ensure!(
            refused.code == ERROR_BAD_REQUEST && refused.minor == 22,
            "{order:?} FreeGlyphs at 0.2 answered code {} minor {}",
            refused.code,
            refused.minor
        );
        rig.draw_with(
            &mut server,
            24,
            wide_set,
            src,
            dst,
            0,
            0,
            0,
            &[Element::Glyphs16 {
                dx: 0,
                dy: 3,
                ids: vec![300],
            }],
        );
        let kept = rig.rgb(&mut server, window, 0, 3);
        ensure!(
            kept == (255, 0, 0),
            "{order:?} the refused FreeGlyphs removed the glyph: {kept:?}"
        );
        rig.negotiate(&mut server, 3);
        rig.client.send_and_pump(
            &mut server,
            &glyph::free_glyphs(order, rig.major, wide_set, &[300]),
        );
        ensure!(
            !rig.client.has_pending(),
            "{order:?} FreeGlyphs at 0.3 answered"
        );
        let request = glyph::composite_glyphs(
            order,
            rig.major,
            24,
            glyph::OP_OVER,
            src,
            dst,
            0,
            wide_set,
            0,
            0,
            &[Element::Glyphs16 {
                dx: 0,
                dy: 3,
                ids: vec![300],
            }],
        );
        rig.render_error(&mut server, &request, GLYPH_OFFSET, 24);

        // Well-framed excluded glyph minors stay outside the request set.
        for (minor, body) in [
            (18u16, vec![0u8; 8]),
            (21, vec![0u8; 8]),
            (25, vec![0u8; 24]),
        ] {
            let request = glyph::frame(order, rig.major, minor as u8, &body);
            let error = rig.error(&mut server, &request);
            ensure!(
                error.code == ERROR_BAD_REQUEST && error.minor == minor,
                "{order:?} excluded minor {minor} answered code {} minor {}",
                error.code,
                error.minor
            );
        }
    }

    for order in ORDERS {
        combined_profile__serves_both_minor_23_requests(order)?;
    }
    incomplete_render_sets__are_refused()?;
    Ok(())
}

/// TC-327: one `render,xfixes_damage` instance discovers exactly its names
/// and serves both minor 23 requests; dropping `render` hides RENDER.
fn combined_profile__serves_both_minor_23_requests(order: Order) -> Result<(), String> {
    let mut server = server_with_extensions(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE);
    let mut client = Client::connect(&mut server, order);
    // The selected names appear in bytewise order, exactly.
    let names = list_extensions(&mut client, &mut server, order)?;
    ensure!(
        names == vec!["DAMAGE", "RENDER", "XFIXES"],
        "{order:?} the combined profile lists {names:?}"
    );
    // An unselected name is absent with zero opcode, event and error bases.
    for name in [b"SHAPE".as_slice(), b"MIT-SHM", b"DRI3"] {
        let reply = client.roundtrip(&mut server, &query_extension_request(order, name));
        ensure!(
            reply[0] == 1 && reply[8] == 0 && reply[9] == 0 && reply[10] == 0 && reply[11] == 0,
            "{order:?} the combined profile offered {}",
            String::from_utf8_lossy(name)
        );
    }

    // RENDER 23 composes glyphs on this instance.
    let (render_major, _event, _error) =
        extension_identity(&mut client, &mut server, order, b"RENDER").expect("RENDER");
    let reply = client.roundtrip(
        &mut server,
        &render::query_version(order, render_major, 0, 11),
    );
    ensure!(reply[0] == 1, "{order:?} RENDER was not negotiable");
    let window = client.xid(1);
    let dst = client.xid(2);
    let src = client.xid(3);
    let set = client.xid(4);
    client.send_and_pump(
        &mut server,
        &core_wire::create_window(
            order,
            window,
            client.root,
            0,
            0,
            4,
            2,
            0,
            core_wire::INPUT_OUTPUT,
            &core_wire::WindowAttributes::default(),
        ),
    );
    client.send_and_pump(&mut server, &core_wire::map_window(order, window));
    client.send_and_pump(
        &mut server,
        &render::create_picture(
            order,
            render_major,
            dst,
            window,
            render::FORMAT_XRGB24,
            0,
            &[],
        ),
    );
    client.send_and_pump(
        &mut server,
        &render::create_solid_fill(order, render_major, src, RED),
    );
    client.send_and_pump(
        &mut server,
        &glyph::create_glyph_set(order, render_major, set, glyph::FORMAT_A8),
    );
    let dot = Metrics {
        width: 1,
        height: 1,
        ..Metrics::default()
    };
    let dot_image = glyph::padded_image(1, 1, &[0xFF], 0);
    client.send_and_pump(
        &mut server,
        &glyph::add_glyphs(
            order,
            render_major,
            set,
            &[Upload {
                id: 1,
                metrics: dot,
                image: &dot_image,
            }],
        ),
    );
    client.send_and_pump(
        &mut server,
        &glyph::composite_glyphs(
            order,
            render_major,
            23,
            glyph::OP_OVER,
            src,
            dst,
            0,
            set,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 1,
                dy: 1,
                ids: vec![1],
            }],
        ),
    );
    ensure!(
        !client.has_pending(),
        "{order:?} the combined profile refused a glyph draw"
    );
    let pixel = client.roundtrip(
        &mut server,
        &core_wire::get_image(order, 2, window, 1, 1, 1, 1, u32::MAX),
    );
    let pixel = render::zpixmap_pixel(&core_wire::parse_image(order, &pixel), 1, 0, 0);
    ensure!(
        render::rgb(pixel) == (255, 0, 0),
        "{order:?} the combined profile drew {:?}",
        render::rgb(pixel)
    );

    // XFIXES 23 names a live cursor on the same instance.
    let (xfixes_major, _event, _error) =
        extension_identity(&mut client, &mut server, order, b"XFIXES").expect("XFIXES");
    let reply = client.roundtrip(
        &mut server,
        &crate::xfixes_damage_wire::query_version(order, xfixes_major, 0, 2, 0),
    );
    ensure!(
        reply[0] == 1 && order.u32(&reply[8..12]) == 2,
        "{order:?} XFIXES did not offer 2.0"
    );
    let cursor = client.xid(5);
    let font = client.xid(6);
    client.send_and_pump(
        &mut server,
        &crate::core_fonts::open_font(order, font, b"fixed"),
    );
    client.send_and_pump(
        &mut server,
        &crate::core_fonts::create_glyph_cursor(order, cursor, font, 0, 'X' as u16, 0),
    );
    let name = b"g13-combined-cursor";
    client.send_and_pump(
        &mut server,
        &xfixes_set_cursor_name(order, xfixes_major, cursor, name),
    );
    ensure!(
        !client.has_pending(),
        "{order:?} the combined profile refused SetCursorName"
    );
    let atom = core_wire::parse_intern_atom_reply(
        order,
        &client.roundtrip(&mut server, &core_wire::intern_atom_flag(order, 1, name)),
    );
    ensure!(
        atom != 0,
        "{order:?} the combined profile did not name the cursor"
    );

    // Without `render` the glyph requests have no instance, and the list is
    // exactly the paired profile.
    let mut server = server_with_extensions(ENABLED_XFIXES_DAMAGE);
    let mut client = Client::connect(&mut server, order);
    let names = list_extensions(&mut client, &mut server, order)?;
    ensure!(
        names == vec!["DAMAGE", "XFIXES"],
        "{order:?} the paired profile lists {names:?}"
    );
    let reply = client.roundtrip(&mut server, &query_extension_request(order, b"RENDER"));
    ensure!(
        reply[0] == 1 && reply[8] == 0 && reply[9] == 0 && reply[10] == 0 && reply[11] == 0,
        "{order:?} RENDER was discoverable without its selection"
    );
    Ok(())
}

/// TC-327: a RENDER set missing one glyph handler is incomplete, so the
/// selection produces no instance (C-33).
fn incomplete_render_sets__are_refused() -> Result<(), String> {
    for minor in [17u8, 19, 20, 22, 23, 24] {
        // Start from the product selection, drop one glyph handler and take
        // the same creation path the ABI uses: registry then instance.
        let mut descriptors = xserver_core::profile::select(ENABLED_RENDER)
            .map_err(|error| format!("RENDER selection failed: {error:?}"))?;
        let render = descriptors
            .iter_mut()
            .find(|descriptor| descriptor.name == "RENDER")
            .ok_or_else(|| "the RENDER selection has no descriptor".to_string())?;
        render.request_minors.retain(|declared| *declared != minor);
        ensure!(
            !render.is_complete(),
            "minor {minor}: the stripped RENDER set still claims completeness"
        );
        let mut registry = ExtensionRegistry::new();
        let mut rejection = None;
        for descriptor in descriptors {
            if let Err(error) = registry.register(descriptor) {
                rejection = Some(error.to_string());
                break;
            }
        }
        let rejection = match rejection {
            Some(rejection) => rejection,
            None => {
                let mut config = xserver_core::ServerConfig::new(crate::session::COOKIE);
                config.registry = registry;
                match Server::new(config) {
                    Ok(_) => {
                        return Err(format!(
                            "minor {minor}: an instance was created from an incomplete RENDER set"
                        ))
                    }
                    Err(error) => error.to_string(),
                }
            }
        };
        ensure!(
            rejection.contains("RENDER")
                && (rejection.contains("handler") || rejection.contains("incomplete")),
            "minor {minor}: the creation path does not name the missing handler: {rejection}"
        );
    }
    Ok(())
}

/// The exact ordered extension names `ListExtensions` reports (C-9, C-33).
fn list_extensions(
    client: &mut Client,
    server: &mut Server,
    order: Order,
) -> Result<Vec<String>, String> {
    let reply = client.roundtrip_reply(server, &crate::session::list_extensions_request(order));
    if reply[0] != 1 {
        return Err(format!("{order:?} ListExtensions was refused"));
    }
    // This server reports `names_len` at byte 1 and the names from byte 32.
    let count = reply[1] as usize;
    let mut names = Vec::with_capacity(count);
    let mut offset = 32usize;
    for _ in 0..count {
        if offset >= reply.len() {
            return Err(format!("{order:?} ListExtensions was truncated"));
        }
        let length = reply[offset] as usize;
        let start = offset + 1;
        let end = start + length;
        if end > reply.len() {
            return Err(format!("{order:?} a ListExtensions name overran the reply"));
        }
        names.push(String::from_utf8_lossy(&reply[start..end]).into_owned());
        // The names are packed as consecutive `STR`; only the whole list is
        // padded to four bytes.
        offset += 1 + length;
    }
    Ok(names)
}

/// Core `GetInputFocus` (43): a valid request that leaves RENDER untouched.
fn get_input_focus_request(order: Order) -> Vec<u8> {
    Raw::new().u8(43).u8(0).u16(order, 1).done()
}

/// Whether a damage list covers one destination pixel.
fn damage_covers(damage: &[(i32, i32, u32, u32)], x: i32, y: i32) -> bool {
    damage.iter().any(|rect| {
        x >= rect.0 && x < rect.0 + rect.2 as i32 && y >= rect.1 && y < rect.1 + rect.3 as i32
    })
}

/// TC-328 / AC-212: pen placement, signed bearings and advances, source
/// alignment, both mask modes and clipping against independent pixels.
pub fn glyph_composition__aligns_the_pen_and_clips() -> Result<(), String> {
    for order in ORDERS {
        let mut server = glyph_server_framed();
        let mut rig = Rig::new(&mut server, order);
        rig.negotiate(&mut server, 11);
        let window = rig.window(&mut server, 10, 5, 70);
        let dst = rig.client.xid(71);
        rig.picture(&mut server, dst, window, render::FORMAT_XRGB24);
        // An asymmetric source: the red channel names its sample column.
        let src_pixmap = rig.client.xid(72);
        let gc = rig.client.xid(73);
        rig.pixmap(&mut server, 24, src_pixmap, 4, 2);
        rig.fill_pixmap(
            &mut server,
            src_pixmap,
            gc,
            4,
            2,
            &[
                0x000A_0000,
                0x0014_0000,
                0x001E_0000,
                0x0028_0000,
                0x0032_0000,
                0x003C_0000,
                0x0046_0000,
                0x0050_0000,
            ],
        );
        let src = rig.client.xid(74);
        rig.picture(&mut server, src, src_pixmap, render::FORMAT_XRGB24);
        let solid = rig.client.xid(75);
        rig.solid(&mut server, solid, RED);
        let set = rig.client.xid(76);
        rig.create_set(&mut server, set, glyph::FORMAT_A8);

        let pixel = Metrics {
            width: 1,
            height: 1,
            ..Metrics::default()
        };
        let right_of_pen = Metrics {
            width: 1,
            height: 1,
            x: -1,
            ..Metrics::default()
        };
        let moves_back = Metrics {
            width: 1,
            height: 1,
            x_off: -2,
            y_off: 1,
            ..Metrics::default()
        };
        let block = Metrics {
            width: 2,
            height: 2,
            ..Metrics::default()
        };
        let opaque = glyph::padded_image(1, 1, &[0xFF], 0);
        let faint = glyph::padded_image(1, 1, &[0x80], 0);
        let covered = glyph::padded_image(2, 2, &[0xFF; 4], 0);
        // A 2x2 glyph covered only at its first pixel: the second pixel is
        // inside the glyph rectangle with zero coverage (C-209).
        let sparse = glyph::padded_image(2, 2, &[0xFF, 0x00, 0x00, 0x00], 0);
        rig.add(
            &mut server,
            set,
            &[
                Upload {
                    id: 1,
                    metrics: pixel,
                    image: &opaque,
                },
                Upload {
                    id: 2,
                    metrics: pixel,
                    image: &opaque,
                },
                Upload {
                    id: 3,
                    metrics: right_of_pen,
                    image: &opaque,
                },
                Upload {
                    id: 4,
                    metrics: moves_back,
                    image: &opaque,
                },
                Upload {
                    id: 5,
                    metrics: pixel,
                    image: &faint,
                },
                Upload {
                    id: 6,
                    metrics: block,
                    image: &covered,
                },
                Upload {
                    id: 7,
                    metrics: block,
                    image: &sparse,
                },
            ],
        );
        ensure!(
            !rig.client.has_pending(),
            "{order:?} the composition upload was refused"
        );

        // Start from a quiet host queue so the draw's own frame is what the
        // damage assertions read.
        rig.frames(&mut server);

        // The source starts at `src-x` and keeps that alignment through the
        // second element's deltas.
        rig.draw_with(
            &mut server,
            23,
            set,
            src,
            dst,
            0,
            1,
            0,
            &[
                Element::Glyphs8 {
                    dx: 2,
                    dy: 1,
                    ids: vec![1],
                },
                Element::Glyphs8 {
                    dx: 1,
                    dy: 0,
                    ids: vec![2],
                },
            ],
        );
        let first = rig.rgb(&mut server, window, 2, 1);
        ensure!(
            first == (20, 0, 0),
            "{order:?} the first element sampled {first:?}"
        );
        let second = rig.rgb(&mut server, window, 3, 1);
        ensure!(
            second == (30, 0, 0),
            "{order:?} the second element sampled {second:?}"
        );
        // The live frame must carry the same pixels as the X read-back, not
        // merely damage metadata (C-71, C-209).
        let (frame_width, frame_height, frame_pixels, damage) = rig
            .live_frame(&mut server)
            .ok_or_else(|| format!("{order:?} the draw published no frame"))?;
        ensure!(
            frame_width == 10 && frame_height == 5,
            "{order:?} the live frame is {frame_width}x{frame_height}"
        );
        let readback = rig.image(&mut server, window, 10, 5);
        ensure!(
            frame_pixels == readback,
            "{order:?} the live frame differs from the X read-back"
        );
        ensure!(
            damage_covers(&damage, 2, 1) && damage_covers(&damage, 3, 1),
            "{order:?} frame damage {damage:?} misses a written pixel"
        );
        let untouched = rig.rgb(&mut server, window, 0, 0);
        ensure!(
            untouched == (0, 0, 0),
            "{order:?} an untouched pixel is {untouched:?}"
        );

        // A negative bearing draws right of the pen.
        rig.draw_with(
            &mut server,
            23,
            set,
            src,
            dst,
            0,
            1,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 3,
                ids: vec![3],
            }],
        );
        let bearing = rig.rgb(&mut server, window, 1, 3);
        ensure!(
            bearing == (30, 0, 0),
            "{order:?} the negative bearing drew {bearing:?}"
        );
        let pen = rig.rgb(&mut server, window, 0, 3);
        ensure!(pen == (0, 0, 0), "{order:?} the pen pixel is {pen:?}");

        // A negative x advance moves the pen left onto a visible sample, so
        // reversing or dropping it changes a named pixel.
        rig.draw_with(
            &mut server,
            23,
            set,
            src,
            dst,
            0,
            2,
            0,
            &[Element::Glyphs8 {
                dx: 6,
                dy: 1,
                ids: vec![4, 1],
            }],
        );
        let advanced = rig.rgb(&mut server, window, 6, 1);
        ensure!(
            advanced == (30, 0, 0),
            "{order:?} the advancing glyph drew {advanced:?}"
        );
        let landed = rig.rgb(&mut server, window, 4, 2);
        ensure!(
            landed == (50, 0, 0),
            "{order:?} the negative advance landed on {landed:?}"
        );
        let pushed = rig.rgb(&mut server, window, 8, 2);
        ensure!(
            pushed == (0, 0, 0),
            "{order:?} a positive advance moved the pen"
        );

        // `CompositeGlyphs16` draws an ID above 255 in the same case.
        let wide = Metrics {
            width: 1,
            height: 1,
            ..Metrics::default()
        };
        rig.add(
            &mut server,
            set,
            &[Upload {
                id: 300,
                metrics: wide,
                image: &opaque,
            }],
        );
        rig.draw_with(
            &mut server,
            24,
            set,
            solid,
            dst,
            0,
            0,
            0,
            &[Element::Glyphs16 {
                dx: 9,
                dy: 1,
                ids: vec![300],
            }],
        );
        let wide_drawn = rig.rgb(&mut server, window, 9, 1);
        ensure!(
            wide_drawn == (255, 0, 0),
            "{order:?} the 16-bit draw left {wide_drawn:?}"
        );

        // Two overlapping half-alpha glyphs: `None` composites each in list
        // order, the advertised A8 mask saturates the coverage and composites
        // once.
        rig.draw_with(
            &mut server,
            23,
            set,
            solid,
            dst,
            0,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 5,
                dy: 3,
                ids: vec![5, 5],
            }],
        );
        let sequential = rig.rgb(&mut server, window, 5, 3);
        ensure!(
            sequential == (192, 0, 0),
            "{order:?} the sequential overlap is {sequential:?}"
        );
        rig.draw_with(
            &mut server,
            23,
            set,
            solid,
            dst,
            render::FORMAT_A8,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 7,
                dy: 3,
                ids: vec![5, 5],
            }],
        );
        let saturated = rig.rgb(&mut server, window, 7, 3);
        ensure!(
            saturated == (255, 0, 0),
            "{order:?} the saturated overlap is {saturated:?}"
        );

        // An aliased source returns pre-request pixels: the second glyph
        // samples the pixel the first one wrote in this same request (C-67).
        let alias_window = rig.client.xid(78);
        let alias_gc = rig.client.xid(79);
        rig.window(&mut server, 6, 2, 78);
        rig.fill_pixmap(
            &mut server,
            alias_window,
            alias_gc,
            2,
            1,
            &[0x00FF_0000, 0x0000_00FF],
        );
        let alias_dst = rig.client.xid(80);
        let alias_src = rig.client.xid(81);
        rig.picture(&mut server, alias_dst, alias_window, render::FORMAT_XRGB24);
        rig.picture(&mut server, alias_src, alias_window, render::FORMAT_XRGB24);
        rig.draw_with(
            &mut server,
            23,
            set,
            alias_src,
            alias_dst,
            0,
            0,
            0,
            &[
                Element::Glyphs8 {
                    dx: 1,
                    dy: 0,
                    ids: vec![1],
                },
                Element::Glyphs8 {
                    dx: 1,
                    dy: 0,
                    ids: vec![1],
                },
            ],
        );
        let written = rig.rgb(&mut server, alias_window, 1, 0);
        ensure!(
            written == (255, 0, 0),
            "{order:?} the aliased first glyph drew {written:?}"
        );
        let sampled = rig.rgb(&mut server, alias_window, 2, 0);
        ensure!(
            sampled == (0, 0, 0xFF),
            "{order:?} the aliased second glyph sampled {sampled:?}"
        );

        // A placement far outside the drawable writes nothing, reports no
        // damage, and leaves the next placement aligned.
        let far = Metrics {
            width: 1,
            height: 1,
            y: -20_000,
            ..Metrics::default()
        };
        rig.add(
            &mut server,
            set,
            &[Upload {
                id: 200,
                metrics: far,
                image: &opaque,
            }],
        );
        ensure!(
            !rig.client.has_pending(),
            "{order:?} the distant glyph upload was refused"
        );
        let before = rig.image(&mut server, window, 10, 5);
        rig.frames(&mut server);
        rig.draw_with(
            &mut server,
            23,
            set,
            solid,
            dst,
            0,
            0,
            0,
            &[
                Element::Glyphs8 {
                    dx: 5,
                    dy: 2,
                    ids: vec![200],
                },
                Element::Glyphs8 {
                    dx: -5,
                    dy: -2,
                    ids: vec![1],
                },
            ],
        );
        let after = rig.image(&mut server, window, 10, 5);
        let changed: Vec<(usize, usize)> = (0..5usize)
            .flat_map(|y| (0..10usize).map(move |x| (x, y)))
            .filter(|(x, y)| {
                before[(y * 10 + x) * 4..(y * 10 + x) * 4 + 4]
                    != after[(y * 10 + x) * 4..(y * 10 + x) * 4 + 4]
            })
            .collect();
        ensure!(
            changed == vec![(0, 0)],
            "{order:?} the distant placement changed {changed:?}"
        );
        let damage = rig.frames(&mut server);
        let damage: Vec<(i32, i32, u32, u32)> = damage.into_iter().flatten().collect();
        ensure!(
            damage_covers(&damage, 0, 0) && !damage_covers(&damage, 5, 2),
            "{order:?} the distant placement reported damage {damage:?}"
        );

        // A one-pixel clip keeps a 2x2 glyph to that pixel.
        rig.clip(&mut server, dst, &[(3, 1, 1, 1)]);
        rig.draw_with(
            &mut server,
            23,
            set,
            src,
            dst,
            0,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 3,
                dy: 1,
                ids: vec![6],
            }],
        );
        let inside = rig.rgb(&mut server, window, 3, 1);
        ensure!(
            inside == (10, 0, 0),
            "{order:?} the clipped glyph drew {inside:?}"
        );
        let beside = rig.rgb(&mut server, window, 4, 1);
        let below = rig.rgb(&mut server, window, 3, 2);
        ensure!(
            beside == (0, 0, 0) && below == (0, 0, 0),
            "{order:?} the clip leaked {beside:?} {below:?}"
        );

        // An X DAMAGE monitor proves the fully clipped source reports nothing
        // on either mask mode while the partial clip still reports.
        let (damage_major, damage_event, _error) =
            crate::session::extension_identity(&mut rig.client, &mut server, order, b"DAMAGE")
                .ok_or_else(|| format!("{order:?} DAMAGE was not discovered"))?;
        rig.client.roundtrip(
            &mut server,
            &crate::xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let monitor = rig.client.xid(82);
        rig.client.send_and_pump(
            &mut server,
            &crate::xfixes_damage_wire::damage_create(order, damage_major, monitor, window, 0),
        );
        // A monitor created on an already-mapped window reports its visible
        // area once; drain that before the draws under test.
        rig.drain();

        // A source clip that excludes every sample writes nothing under
        // either mask mode; a partial source clip still writes inside.
        let clipped_src = rig.client.xid(77);
        rig.picture(&mut server, clipped_src, src_pixmap, render::FORMAT_XRGB24);
        rig.clip(&mut server, clipped_src, &[]);
        let before = rig.image(&mut server, window, 10, 5);
        rig.frames(&mut server);
        for mask in [0, render::FORMAT_A8] {
            rig.draw_with(
                &mut server,
                23,
                set,
                clipped_src,
                dst,
                mask,
                0,
                0,
                &[Element::Glyphs8 {
                    dx: 3,
                    dy: 1,
                    ids: vec![1],
                }],
            );
        }
        let after = rig.image(&mut server, window, 10, 5);
        ensure!(
            after == before,
            "{order:?} a fully source-clipped draw wrote pixels"
        );
        let reported = rig.frames(&mut server);
        ensure!(
            reported.is_empty(),
            "{order:?} a fully source-clipped draw reported damage {reported:?}"
        );
        ensure!(
            !rig.client.has_pending(),
            "{order:?} a fully source-clipped draw reported X DAMAGE"
        );
        // A zero-coverage pixel inside the glyph rectangle whose sample alone
        // passes the source clip still writes nothing: coverage, sample and
        // destination clip must coincide (C-209, C-79).
        rig.clip(&mut server, dst, &[(3, 1, 1, 1)]);
        for mask in [0, render::FORMAT_A8] {
            let before = rig.image(&mut server, window, 10, 5);
            // Only the zero-coverage pixel of the glyph rectangle samples a
            // non-transparent source pixel; the covered one is clipped out.
            rig.clip(&mut server, clipped_src, &[(1, 0, 1, 1)]);
            rig.draw_with(
                &mut server,
                23,
                set,
                clipped_src,
                dst,
                mask,
                0,
                0,
                &[Element::Glyphs8 {
                    dx: 3,
                    dy: 1,
                    ids: vec![7],
                }],
            );
            let after = rig.image(&mut server, window, 10, 5);
            ensure!(
                after == before,
                "{order:?} mask {mask:#x} wrote a pixel whose coverage is zero"
            );
            let reported = rig.frames(&mut server);
            ensure!(
                reported.is_empty(),
                "{order:?} mask {mask:#x} reported damage {reported:?}"
            );
            ensure!(
                !rig.client.has_pending(),
                "{order:?} mask {mask:#x} reported X DAMAGE"
            );
            // The same fixture writes and reports once the covered pixel's
            // sample passes the source clip.
            rig.clip(&mut server, clipped_src, &[(0, 0, 1, 1)]);
            rig.draw_with(
                &mut server,
                23,
                set,
                clipped_src,
                dst,
                mask,
                0,
                0,
                &[Element::Glyphs8 {
                    dx: 3,
                    dy: 1,
                    ids: vec![7],
                }],
            );
            let painted = rig.rgb(&mut server, window, 3, 1);
            ensure!(
                painted == (10, 0, 0),
                "{order:?} mask {mask:#x} the covered pixel drew {painted:?}"
            );
            ensure!(
                rig.client.has_pending(),
                "{order:?} mask {mask:#x} the covered pixel reported no X DAMAGE"
            );
            let event = rig.client.next_event();
            ensure!(
                event[0] == damage_event,
                "{order:?} mask {mask:#x} reported type {} not {damage_event}",
                event[0]
            );
        }

        rig.clip(&mut server, clipped_src, &[(1, 0, 1, 2)]);
        rig.draw_with(
            &mut server,
            23,
            set,
            clipped_src,
            dst,
            0,
            1,
            0,
            &[Element::Glyphs8 {
                dx: 3,
                dy: 1,
                ids: vec![1],
            }],
        );
        let partial = rig.rgb(&mut server, window, 3, 1);
        ensure!(
            partial == (20, 0, 0),
            "{order:?} the partially clipped source drew {partial:?}"
        );
        // The positive control: the same monitor reports the partial draw.
        ensure!(
            rig.client.has_pending(),
            "{order:?} the partially clipped draw reported no X DAMAGE"
        );
        let event = rig.client.next_event();
        ensure!(
            event[0] == damage_event,
            "{order:?} the damage event is type {} not {damage_event}",
            event[0]
        );

        // An empty element stream and a fully clipped destination draw change
        // neither pixels nor damage.
        let before = rig.image(&mut server, window, 10, 5);
        rig.frames(&mut server);
        rig.clip(&mut server, dst, &[]);
        rig.draw_with(
            &mut server,
            23,
            set,
            src,
            dst,
            0,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 0,
                ids: vec![1, 2, 6],
            }],
        );
        rig.draw_with(&mut server, 23, set, src, dst, 0, 0, 0, &[]);
        ensure!(
            !rig.client.has_pending(),
            "{order:?} a clipped draw answered"
        );
        let after = rig.image(&mut server, window, 10, 5);
        ensure!(
            after == before,
            "{order:?} a fully clipped draw changed pixels"
        );
        let reported = rig.frames(&mut server);
        ensure!(
            reported.is_empty(),
            "{order:?} a fully clipped draw reported damage {reported:?}"
        );

        // An unmapped destination accepts the same request but writes and
        // reports nothing, under either mask; mapping restores both (C-71).
        let hidden = rig.client.xid(84);
        rig.client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                hidden,
                rig.client.root,
                0,
                0,
                4,
                4,
                0,
                core_wire::INPUT_OUTPUT,
                &core_wire::WindowAttributes {
                    background_pixel: Some(0),
                    ..core_wire::WindowAttributes::default()
                },
            ),
        );
        let hidden_dst = rig.client.xid(85);
        rig.picture(&mut server, hidden_dst, hidden, render::FORMAT_XRGB24);
        let hidden_monitor = rig.client.xid(86);
        rig.client.send_and_pump(
            &mut server,
            &crate::xfixes_damage_wire::damage_create(
                order,
                damage_major,
                hidden_monitor,
                hidden,
                0,
            ),
        );
        rig.client
            .send_and_pump(&mut server, &core_wire::map_window(order, hidden));
        rig.client
            .send_and_pump(&mut server, &core_wire::unmap_window(order, hidden));
        rig.drain();
        rig.frames(&mut server);
        for mask in [0, render::FORMAT_A8] {
            rig.draw_with(
                &mut server,
                23,
                set,
                solid,
                hidden_dst,
                mask,
                0,
                0,
                &[Element::Glyphs8 {
                    dx: 0,
                    dy: 0,
                    ids: vec![1],
                }],
            );
        }
        let reported = rig.frames(&mut server);
        ensure!(
            reported.is_empty(),
            "{order:?} an invisible destination reported a frame {reported:?}"
        );
        ensure!(
            !rig.client.has_pending(),
            "{order:?} an invisible destination reported X DAMAGE"
        );
        rig.client
            .send_and_pump(&mut server, &core_wire::map_window(order, hidden));
        rig.drain();
        rig.frames(&mut server);
        for mask in [0, render::FORMAT_A8] {
            rig.draw_with(
                &mut server,
                23,
                set,
                solid,
                hidden_dst,
                mask,
                0,
                0,
                &[Element::Glyphs8 {
                    dx: 0,
                    dy: 0,
                    ids: vec![1],
                }],
            );
            let painted = rig.rgb(&mut server, hidden, 0, 0);
            ensure!(
                painted == (255, 0, 0),
                "{order:?} mask {mask:#x} wrote nothing after mapping: {painted:?}"
            );
            ensure!(
                rig.client.has_pending(),
                "{order:?} mask {mask:#x} reported no X DAMAGE after mapping"
            );
            let event = rig.client.next_event();
            ensure!(
                event[0] == damage_event,
                "{order:?} mask {mask:#x} reported type {} not {damage_event}",
                event[0]
            );
        }
    }
    Ok(())
}

/// TC-329 / AC-212: the A8 accumulation work is reserved before the first
/// write, separately from the scratch mask.
pub fn glyph_work_budget__refuses_before_the_first_write() -> Result<(), String> {
    for order in ORDERS {
        let descriptors = xserver_core::profile::select(ENABLED_RENDER | ENABLED_XFIXES_DAMAGE)
            .expect("RENDER and DAMAGE selection");
        let mut registry = ExtensionRegistry::new();
        for descriptor in descriptors {
            registry.register(descriptor).expect("complete descriptor");
        }
        let mut config = xserver_core::ServerConfig::new(crate::session::COOKIE);
        config.registry = registry;
        config.embedded = true;
        config.root_width = 8;
        config.root_height = 8;
        config.limits.frame_credit = 8;
        config.limits.max_leases = 16;
        config.limits.max_pixmap_bytes = 4096;
        let mut server = Server::new(config).expect("bounded framed profile starts");
        let mut rig = Rig::new(&mut server, order);
        rig.negotiate(&mut server, 11);
        let window = rig.window(&mut server, 8, 8, 90);
        let dst = rig.client.xid(91);
        rig.picture(&mut server, dst, window, render::FORMAT_XRGB24);
        let src = rig.client.xid(92);
        rig.solid(&mut server, src, RED);
        let set = rig.client.xid(93);
        rig.create_set(&mut server, set, glyph::FORMAT_A8);
        let block = Metrics {
            width: 4,
            height: 4,
            ..Metrics::default()
        };
        let covered = glyph::padded_image(4, 4, &[0xFF; 16], 0);
        rig.add(
            &mut server,
            set,
            &[Upload {
                id: 1,
                metrics: block,
                image: &covered,
            }],
        );
        ensure!(
            !rig.client.has_pending(),
            "{order:?} the 4x4 upload was refused"
        );
        // A DAMAGE monitor proves a refusal neither writes nor reports.
        let (damage_major, damage_event, _error) =
            crate::session::extension_identity(&mut rig.client, &mut server, order, b"DAMAGE")
                .ok_or_else(|| format!("{order:?} DAMAGE was not discovered"))?;
        rig.client.roundtrip(
            &mut server,
            &crate::xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let monitor = rig.client.xid(94);
        rig.client.send_and_pump(
            &mut server,
            &crate::xfixes_damage_wire::damage_create(order, damage_major, monitor, window, 0),
        );
        rig.drain();
        rig.frames(&mut server);

        // Overlapping copies keep the scratch at 4x4 while the accumulated
        // work or the planned samples plus coverage exceed the bound.
        for (mask, copies, label) in [
            (render::FORMAT_A8, 100u8, "A8 work"),
            (0, 25u8, "None samples plus coverage"),
            (0, 3u8, "None live arrays"),
        ] {
            let before = rig.image(&mut server, window, 8, 8);
            let heavy = glyph::composite_glyphs(
                order,
                rig.major,
                23,
                glyph::OP_OVER,
                src,
                dst,
                mask,
                set,
                0,
                0,
                &[Element::Glyphs8 {
                    dx: 0,
                    dy: 0,
                    ids: vec![1u8; copies as usize],
                }],
            );
            rig.client.send_and_pump(&mut server, &heavy);
            ensure!(
                rig.client.has_pending(),
                "{order:?} the {label} draw was not refused"
            );
            let error = rig.take_error();
            ensure!(
                error.code == ERROR_BAD_ALLOC && error.minor == 23,
                "{order:?} the {label} draw answered code {} minor {}",
                error.code,
                error.minor
            );
            let after = rig.image(&mut server, window, 8, 8);
            ensure!(
                after == before,
                "{order:?} the refused {label} draw wrote pixels"
            );
            let reported = rig.frames(&mut server);
            ensure!(
                reported.is_empty(),
                "{order:?} the refused {label} draw reported host damage {reported:?}"
            );
            ensure!(
                !rig.client.has_pending(),
                "{order:?} the refused {label} draw reported X DAMAGE"
            );
            rig.recovered(&mut server)?;
        }

        // Within the bound the same requests paint and report.
        for (mask, copies, label) in [(render::FORMAT_A8, 20u8, "A8"), (0, 2u8, "None")] {
            rig.draw_with(
                &mut server,
                23,
                set,
                src,
                dst,
                mask,
                0,
                0,
                &[Element::Glyphs8 {
                    dx: 0,
                    dy: 0,
                    ids: vec![1u8; copies as usize],
                }],
            );
            let painted = rig.rgb(&mut server, window, 0, 0);
            ensure!(
                painted == (255, 0, 0),
                "{order:?} the within-bound {label} retry drew {painted:?}"
            );
            let event = rig.client.next_event();
            ensure!(
                event[0] == damage_event,
                "{order:?} the within-bound {label} retry reported type {}",
                event[0]
            );
        }
    }
    Ok(())
}

/// TC-329 / AC-212: every C-210 rejection is classified and leaves pixels,
/// glyph entries and damage untouched.
pub fn glyph_errors__classify_without_state_change() -> Result<(), String> {
    for order in ORDERS {
        let mut server = glyph_server_framed();
        let mut rig = Rig::new(&mut server, order);
        rig.negotiate(&mut server, 11);
        let major = rig.major;
        let error_base = rig.error_base;
        let set_code = error_base + GLYPH_SET_OFFSET;
        let window = rig.window(&mut server, 6, 4, 80);
        let dst = rig.client.xid(81);
        rig.picture(&mut server, dst, window, render::FORMAT_XRGB24);
        let src = rig.client.xid(82);
        rig.solid(&mut server, src, RED);
        let solid_dst = rig.client.xid(83);
        rig.solid(&mut server, solid_dst, BLACK);
        let set = rig.client.xid(84);
        rig.create_set(&mut server, set, glyph::FORMAT_A8);
        let dot = Metrics {
            width: 1,
            height: 1,
            ..Metrics::default()
        };
        let opaque = glyph::padded_image(1, 1, &[0xFF], 0);
        rig.add(
            &mut server,
            set,
            &[Upload {
                id: 1,
                metrics: dot,
                image: &opaque,
            }],
        );
        ensure!(
            !rig.client.has_pending(),
            "{order:?} the setup request was refused"
        );
        // A DAMAGE monitor proves a rejection never reports while a successful
        // draw does (C-6, C-79).
        let (damage_major, damage_event, _error) =
            crate::session::extension_identity(&mut rig.client, &mut server, order, b"DAMAGE")
                .ok_or_else(|| format!("{order:?} DAMAGE was not discovered"))?;
        rig.client.roundtrip(
            &mut server,
            &crate::xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let monitor = rig.client.xid(88);
        rig.client.send_and_pump(
            &mut server,
            &crate::xfixes_damage_wire::damage_create(order, damage_major, monitor, window, 0),
        );
        rig.drain();

        // An unknown format is a `PictFormat`; a known non-A8 one is excluded.
        let fresh = rig.client.xid(85);
        let error = rig.render_error(
            &mut server,
            &glyph::create_glyph_set(order, major, fresh, 0x7FFF),
            PICT_FORMAT_OFFSET,
            17,
        );
        ensure!(
            error.bad_value == 0x7FFF,
            "{order:?} the unknown format is {:#x}",
            error.bad_value
        );
        let error = rig.error(
            &mut server,
            &glyph::create_glyph_set(order, major, fresh, glyph::FORMAT_XRGB24),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} a known non-A8 format answered {}",
            error.code
        );
        // An XID already in use is not a new set.
        let error = rig.error(
            &mut server,
            &glyph::create_glyph_set(order, major, window, glyph::FORMAT_A8),
        );
        ensure!(
            error.code == ERROR_BAD_ID_CHOICE && error.bad_value == window,
            "{order:?} the reused XID answered code {} value {:#x}",
            error.code,
            error.bad_value
        );

        // An undefined final glyph rejects the whole stream: the defined
        // first glyph must not be written.
        rig.frames(&mut server);
        let before = rig.image(&mut server, window, 6, 4);
        let error = rig.render_error(
            &mut server,
            &glyph::composite_glyphs(
                order,
                major,
                23,
                glyph::OP_OVER,
                src,
                dst,
                0,
                set,
                0,
                0,
                &[Element::Glyphs8 {
                    dx: 0,
                    dy: 0,
                    ids: vec![1, 200],
                }],
            ),
            GLYPH_OFFSET,
            23,
        );
        ensure!(
            error.bad_value == 200,
            "{order:?} the undefined glyph is {}",
            error.bad_value
        );
        let after = rig.image(&mut server, window, 6, 4);
        ensure!(after == before, "{order:?} a rejected draw wrote pixels");
        let reported = rig.frames(&mut server);
        ensure!(
            reported.is_empty(),
            "{order:?} a rejected draw reported damage {reported:?}"
        );

        // A truncated upload that would replace the live entry is refused and
        // the entry keeps drawing its old bitmap.
        let wide = Metrics {
            width: 2,
            height: 2,
            ..Metrics::default()
        };
        let wide_image = glyph::padded_image(2, 2, &[0xFF; 4], 0);
        let replacement = glyph::add_glyphs(
            order,
            major,
            set,
            &[Upload {
                id: 1,
                metrics: wide,
                image: &wide_image,
            }],
        );
        let truncated = glyph::drop_units(order, &replacement, 1);
        let error = rig.error(&mut server, &truncated);
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} the truncated upload answered {}",
            error.code
        );
        rig.draw_with(
            &mut server,
            23,
            set,
            src,
            dst,
            0,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 0,
                ids: vec![1],
            }],
        );
        let kept = rig.rgb(&mut server, window, 0, 0);
        ensure!(
            kept == (255, 0, 0),
            "{order:?} the retained glyph drew {kept:?}"
        );
        let neighbour = rig.rgb(&mut server, window, 1, 0);
        ensure!(
            neighbour == (0, 0, 0),
            "{order:?} the refused replacement applied"
        );

        // A truncated glyph element stream is `BadLength` too.
        let stream = glyph::composite_glyphs(
            order,
            major,
            23,
            glyph::OP_OVER,
            src,
            dst,
            0,
            set,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 0,
                ids: vec![1],
            }],
        );
        let chopped = glyph::drop_units(order, &stream, 1);
        let error = rig.error(&mut server, &chopped);
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} the truncated element stream answered {}",
            error.code
        );

        // A solid destination is `BadMatch`; a missing picture is `Picture`.
        let error = rig.error(
            &mut server,
            &glyph::composite_glyphs(
                order,
                major,
                23,
                glyph::OP_OVER,
                src,
                solid_dst,
                0,
                set,
                0,
                0,
                &[Element::Glyphs8 {
                    dx: 0,
                    dy: 0,
                    ids: vec![1],
                }],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH && error.bad_value == solid_dst,
            "{order:?} the solid destination answered code {} value {:#x}",
            error.code,
            error.bad_value
        );
        let ghost = rig.client.xid(86);
        rig.render_error(
            &mut server,
            &glyph::composite_glyphs(
                order,
                major,
                23,
                glyph::OP_OVER,
                ghost,
                dst,
                0,
                set,
                0,
                0,
                &[],
            ),
            PICTURE_OFFSET,
            23,
        );
        rig.render_error(
            &mut server,
            &glyph::composite_glyphs(
                order,
                major,
                23,
                glyph::OP_OVER,
                src,
                ghost,
                0,
                set,
                0,
                0,
                &[],
            ),
            PICTURE_OFFSET,
            23,
        );

        // An undefined operator is `PictOp`; a defined but unsupported one and
        // a non-A8 mask format are excluded forms.
        let error = rig.render_error(
            &mut server,
            &glyph::composite_glyphs(order, major, 23, 99, src, dst, 0, set, 0, 0, &[]),
            PICT_OP_OFFSET,
            23,
        );
        ensure!(
            error.bad_value == 99,
            "{order:?} the undefined operator is {}",
            error.bad_value
        );
        let error = rig.error(
            &mut server,
            &glyph::composite_glyphs(order, major, 23, glyph::OP_DST, src, dst, 0, set, 0, 0, &[]),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} a defined operator answered {}",
            error.code
        );
        let error = rig.error(
            &mut server,
            &glyph::composite_glyphs(
                order,
                major,
                23,
                glyph::OP_OVER,
                src,
                dst,
                render::FORMAT_XRGB24,
                set,
                0,
                0,
                &[],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} a non-A8 mask format answered {}",
            error.code
        );

        // A glyph-set switch names a set; an existing one is excluded, an
        // absent one is `GlyphSet`.
        // A full switch rejects the whole stream, including a valid glyph
        // that precedes it, and never changes the classification by target
        // (C-210). Each rejection is followed by a request that draws.
        // The draws above reported; start the switch cases on a quiet queue.
        rig.drain();
        let absent = rig.client.xid(87);
        for (target, (dx, dy)) in [(set, (5i16, 2i16)), (absent, (5, 3))] {
            let before = rig.image(&mut server, window, 6, 4);
            rig.frames(&mut server);
            let error = rig.error(
                &mut server,
                &glyph::composite_glyphs(
                    order,
                    major,
                    23,
                    glyph::OP_OVER,
                    src,
                    dst,
                    0,
                    set,
                    0,
                    0,
                    &[
                        Element::Glyphs8 {
                            dx,
                            dy,
                            ids: vec![1],
                        },
                        Element::Switch(target),
                    ],
                ),
            );
            ensure!(
                error.code == ERROR_BAD_IMPLEMENTATION && error.bad_value == target,
                "{order:?} the switch to {target:#x} answered code {} value {:#x}",
                error.code,
                error.bad_value
            );
            let after = rig.image(&mut server, window, 6, 4);
            ensure!(
                after == before,
                "{order:?} the switch to {target:#x} wrote its valid prefix"
            );
            let reported = rig.frames(&mut server);
            ensure!(
                reported.is_empty(),
                "{order:?} the switch to {target:#x} reported damage {reported:?}"
            );
            ensure!(
                !rig.client.has_pending(),
                "{order:?} the switch to {target:#x} reported X DAMAGE"
            );
            // A valid glyph without the switch still draws on this connection.
            rig.draw_with(
                &mut server,
                23,
                set,
                src,
                dst,
                0,
                0,
                0,
                &[Element::Glyphs8 {
                    dx,
                    dy,
                    ids: vec![1],
                }],
            );
            let painted = rig.rgb(&mut server, window, dx, dy);
            ensure!(
                painted == (255, 0, 0),
                "{order:?} the connection stopped drawing after the switch: {painted:?}"
            );
            // The accepted draw reports, so the monitor is live and the queue
            // is clean for the next rejection.
            ensure!(
                rig.client.has_pending(),
                "{order:?} the accepted draw after the switch reported no X DAMAGE"
            );
            let event = rig.client.next_event();
            ensure!(
                event[0] == damage_event,
                "{order:?} the accepted draw reported type {} not {damage_event}",
                event[0]
            );
        }

        // Another connection's set is unavailable to draws, uploads and
        // retirement.
        let mut other = Rig::new(&mut server, order);
        other.negotiate(&mut server, 11);
        let foreign = other.client.xid(20);
        other.create_set(&mut server, foreign, glyph::FORMAT_A8);
        ensure!(
            !other.client.has_pending(),
            "{order:?} the foreign set was refused"
        );
        rig.render_error(
            &mut server,
            &glyph::composite_glyphs(
                order,
                major,
                23,
                glyph::OP_OVER,
                src,
                dst,
                0,
                foreign,
                0,
                0,
                &[],
            ),
            GLYPH_SET_OFFSET,
            23,
        );
        let error = rig.error(
            &mut server,
            &glyph::add_glyphs(
                order,
                major,
                foreign,
                &[Upload {
                    id: 1,
                    metrics: dot,
                    image: &opaque,
                }],
            ),
        );
        ensure!(
            error.code == set_code && error.bad_value == foreign,
            "{order:?} the foreign upload answered code {} value {:#x}",
            error.code,
            error.bad_value
        );
        let error = rig.error(&mut server, &glyph::free_glyph_set(order, major, foreign));
        ensure!(
            error.code == set_code && error.bad_value == foreign,
            "{order:?} the foreign retirement answered code {} value {:#x}",
            error.code,
            error.bad_value
        );
        // `FreeGlyphs` validates the whole list: a valid first ID followed by
        // a missing one is `BadMatch` and removes nothing.
        other.add(
            &mut server,
            foreign,
            &[Upload {
                id: 1,
                metrics: dot,
                image: &opaque,
            }],
        );
        ensure!(
            !other.client.has_pending(),
            "{order:?} the foreign upload was refused"
        );
        let missing = other.error(
            &mut server,
            &glyph::free_glyphs(order, major, foreign, &[1, 7]),
        );
        ensure!(
            missing.code == ERROR_BAD_MATCH && missing.bad_value == 7,
            "{order:?} the missing glyph answered code {} value {}",
            missing.code,
            missing.bad_value
        );
        other.recovered(&mut server)?;
        // The valid first ID survived, so freezing it now succeeds.
        other.client.send_and_pump(
            &mut server,
            &glyph::free_glyphs(order, major, foreign, &[1]),
        );
        ensure!(
            !other.client.has_pending(),
            "{order:?} the valid first ID was removed"
        );
        // Every rejection above left the accepted glyph drawing.
        rig.draw_with(
            &mut server,
            23,
            set,
            src,
            dst,
            0,
            0,
            0,
            &[Element::Glyphs8 {
                dx: 0,
                dy: 3,
                ids: vec![1],
            }],
        );
        let survived = rig.rgb(&mut server, window, 0, 3);
        ensure!(
            survived == (255, 0, 0),
            "{order:?} the accepted glyph is {survived:?}"
        );
    }
    Ok(())
}
