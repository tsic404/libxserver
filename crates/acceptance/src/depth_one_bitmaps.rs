//! Depth-1 pixmaps, bitmap read-back, and depth-1 solid fills
//! (C-36, C-37, C-46; AC-32, AC-33, AC-44).
//!
//! Every expected wire field is derived from the locked protocol and the
//! design's explicit `XYBitmap` rule, never from libxserver's codecs.

use xserver_core::Server;

use crate::core_wire::{self, bitmap_bit, ArcSpec, Geometry};
use crate::ensure;
use crate::session::{default_server, expect_error, parse_error, Client};
use crate::wirebytes::Order;

const ERROR_BAD_IMPLEMENTATION: u8 = 17;
const ERROR_BAD_MATCH: u8 = 8;
const ERROR_BAD_VALUE: u8 = 2;

struct SetupView {
    formats: Vec<(u8, u8, u8)>,
    depths: Vec<(u8, u16)>,
    root_depth: u8,
}

fn parse_setup(client: &Client) -> SetupView {
    let order = client.order;
    let bytes = &client.setup;
    let vendor_len = order.u16(&bytes[24..26]) as usize;
    let format_count = bytes[29] as usize;
    let formats_start = 40 + vendor_len.div_ceil(4) * 4;
    let mut formats = Vec::with_capacity(format_count);
    for index in 0..format_count {
        let offset = formats_start + index * 8;
        formats.push((bytes[offset], bytes[offset + 1], bytes[offset + 2]));
    }
    let screens_start = formats_start + format_count * 8;
    let root_depth = bytes[screens_start + 38];
    let depth_count = bytes[screens_start + 39] as usize;
    let mut offset = screens_start + 40;
    let mut depths = Vec::with_capacity(depth_count);
    for _ in 0..depth_count {
        let depth = bytes[offset];
        let visuals = order.u16(&bytes[offset + 2..offset + 4]);
        depths.push((depth, visuals));
        offset += 8 + visuals as usize * 24;
    }
    SetupView {
        formats,
        depths,
        root_depth,
    }
}

/// TC-54: depth 1 is offered in setup without SHAPE, and `CreatePixmap`
/// accepts it (AC-32).
pub fn depth_one_pixmaps_are_available_core_only() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let view = parse_setup(&client);
        ensure!(
            view.formats.contains(&(24, 32, 32)),
            "{order:?} lost the depth-24 pixmap format: {:?}",
            view.formats
        );
        ensure!(
            view.formats.contains(&(1, 1, 32)),
            "{order:?} depth-1 format is not 1/1/32: {:?}",
            view.formats
        );
        ensure!(
            view.root_depth == 24,
            "{order:?} root depth changed to {}",
            view.root_depth
        );
        ensure!(
            view.depths.contains(&(24, 1)) && view.depths.contains(&(1, 0)),
            "{order:?} depths are {:?}, want depth 24 with one visual and depth 1 with none",
            view.depths
        );

        let pixmap = client.xid(1);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, pixmap, client.root, 16, 8),
        );
        let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, pixmap));
        let geometry: Geometry = core_wire::parse_geometry(order, &reply);
        ensure!(
            geometry.depth == 1
                && geometry.width == 16
                && geometry.height == 8
                && geometry.border_width == 0,
            "{order:?} depth-1 geometry is {geometry:?}"
        );
    }
    Ok(())
}

fn expected_bit(x: u16, y: u16) -> bool {
    (y == 0 && (1..11).contains(&x)) || (y == 1 && (5..25).contains(&x))
}

fn read_bitmap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    pixmap: u32,
    width: u16,
    height: u16,
    plane_mask: u32,
) -> Vec<u8> {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(order, 0, pixmap, 0, 0, width, height, plane_mask),
    );
    let image = core_wire::parse_image(order, &reply);
    assert_eq!(image.depth, 1, "XYBitmap reply depth");
    assert_eq!(image.visual, 0, "XYBitmap reply visual");
    image.data
}

/// TC-55: painted depth-1 bits read back in bitmap order with zero padding,
/// and plane-mask bit 0 decides whether a fill lands (AC-33).
pub fn bitmap_readback_keeps_bits_and_padding() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let pixmap = client.xid(1);
        let gc = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, pixmap, client.root, 35, 2),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                gc,
                pixmap,
                core_wire::GC_FUNCTION | core_wire::GC_FOREGROUND | core_wire::GC_BACKGROUND,
                &[3, 1, 0],
            ),
        );
        let rectangles = [(1, 0, 10, 1), (5, 1, 20, 1)];
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, pixmap, gc, &rectangles),
        );
        let data = read_bitmap(&mut client, &mut server, order, pixmap, 35, 2, 0xFFFF_FFFF);
        let stride = 8usize;
        ensure!(
            data.len() == stride * 2,
            "{order:?} bitmap read is {} bytes for 35x2",
            data.len()
        );
        for y in 0..2u16 {
            for x in 0..35u16 {
                ensure!(
                    bitmap_bit(&data, 35, x, y) == expected_bit(x, y),
                    "{order:?} bit ({x},{y}) disagrees"
                );
            }
            for byte in &data[y as usize * stride + 5..(y as usize + 1) * stride] {
                ensure!(
                    *byte == 0,
                    "{order:?} row {y} padding past bit 32 is {byte:#04x}"
                );
            }
            // Width 35 leaves bits 35-39 of the last used byte as padding.
            ensure!(
                data[y as usize * stride + 4] & 0b1111_1000 == 0,
                "{order:?} row {y} padding bits 35-39 are set"
            );
        }

        // A high-bit-only plane mask preserves every depth-1 pixel.
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(
                order,
                gc,
                core_wire::GC_FOREGROUND | core_wire::GC_PLANE_MASK,
                &[0, 0xFFFF_FFFE],
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, pixmap, gc, &rectangles),
        );
        let preserved = read_bitmap(&mut client, &mut server, order, pixmap, 35, 2, 0xFFFF_FFFF);
        ensure!(
            preserved == data,
            "{order:?} a plane mask without bit 0 changed depth-1 pixels"
        );

        // Enabling plane-mask bit 0 applies the copy function with foreground 0.
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc, core_wire::GC_PLANE_MASK, &[0xFFFF_FFFF]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, pixmap, gc, &rectangles),
        );
        let cleared = read_bitmap(&mut client, &mut server, order, pixmap, 35, 2, 0xFFFF_FFFF);
        ensure!(
            cleared.iter().all(|byte| *byte == 0),
            "{order:?} foreground 0 with bit 0 set did not clear the bitmap"
        );
    }
    Ok(())
}

/// TC-56: full-ellipse arcs fill depth-1 bits under Xor, and a depth-24 GC is
/// rejected without changing the bitmap (AC-33).
pub fn arc_fills_respect_function_depth_and_plane_mask() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let pixmap = client.xid(1);
        let gc = client.xid(2);
        let window_gc = client.xid(3);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, pixmap, client.root, 16, 16),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                gc,
                pixmap,
                core_wire::GC_FUNCTION | core_wire::GC_FOREGROUND | core_wire::GC_BACKGROUND,
                &[6, 1, 0],
            ),
        );
        let ellipse = [ArcSpec {
            x: 0,
            y: 0,
            width: 16,
            height: 16,
            angle1: 0,
            angle2: 360 * 64,
        }];
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_arcs(order, pixmap, gc, &ellipse),
        );
        let data = read_bitmap(&mut client, &mut server, order, pixmap, 16, 16, 0xFFFF_FFFF);
        ensure!(
            bitmap_bit(&data, 16, 8, 8),
            "{order:?} ellipse center is clear"
        );
        for (x, y) in [(0u16, 0u16), (15, 0), (0, 15), (15, 15)] {
            ensure!(
                !bitmap_bit(&data, 16, x, y),
                "{order:?} ellipse corner ({x},{y}) is set"
            );
        }

        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc, core_wire::GC_PLANE_MASK, &[0xFFFF_FFFE]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_arcs(order, pixmap, gc, &ellipse),
        );
        let masked = read_bitmap(&mut client, &mut server, order, pixmap, 16, 16, 0xFFFF_FFFF);
        ensure!(
            bitmap_bit(&masked, 16, 8, 8),
            "{order:?} plane mask without bit 0 changed the arc result"
        );

        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc, core_wire::GC_PLANE_MASK, &[0xFFFF_FFFF]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_arcs(order, pixmap, gc, &ellipse),
        );
        let cleared = read_bitmap(&mut client, &mut server, order, pixmap, 16, 16, 0xFFFF_FFFF);
        ensure!(
            !bitmap_bit(&cleared, 16, 8, 8),
            "{order:?} Xor with plane-mask bit 0 did not clear the center"
        );

        // A GC made on a depth-24 drawable cannot paint the bitmap.
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, window_gc, client.root, 0, &[]),
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::poly_fill_arcs(order, pixmap, window_gc, &ellipse),
        );
        ensure!(
            error.code == ERROR_BAD_MATCH,
            "{order:?} depth mismatch returned error code {}",
            error.code
        );
        let unchanged = read_bitmap(&mut client, &mut server, order, pixmap, 16, 16, 0xFFFF_FFFF);
        ensure!(
            unchanged == cleared,
            "{order:?} rejected depth-24 arc changed bitmap bits"
        );

        // The same `PolyFillArc` capability applies to a depth-24 pixmap.
        let color_pixmap = client.xid(4);
        let color_gc = client.xid(5);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, color_pixmap, client.root, 16, 16),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                color_gc,
                color_pixmap,
                core_wire::GC_FOREGROUND,
                &[0x00FF_0000],
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_arcs(order, color_pixmap, color_gc, &ellipse),
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 2, color_pixmap, 0, 0, 16, 16, 0xFFFF_FFFF),
        );
        let image = core_wire::parse_image(order, &reply);
        let center = (8 * 16 + 8) * 4;
        ensure!(
            image.data[center..center + 3] == [0x00, 0x00, 0xFF],
            "{order:?} depth-24 arc center is {:?}",
            &image.data[center..center + 4]
        );
        ensure!(
            image.data[0..3] == [0x00, 0x00, 0x00],
            "{order:?} depth-24 arc corner is {:?}",
            &image.data[0..4]
        );
    }
    Ok(())
}

/// TC-71: `GetImage` formats distinguish drawable depth, and a clear
/// plane-mask bit 0 zeroes an `XYBitmap` read (AC-44).
pub fn image_formats_distinguish_drawable_depths() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let bitmap = client.xid(1);
        let bitmap_gc = client.xid(2);
        let pixmap = client.xid(3);
        let pixmap_gc = client.xid(4);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, bitmap, client.root, 8, 4),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, bitmap_gc, bitmap, core_wire::GC_FOREGROUND, &[1]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, bitmap, bitmap_gc, &[(0, 0, 8, 4)]),
        );
        let padded = read_bitmap(&mut client, &mut server, order, bitmap, 8, 4, 0xFFFF_FFFF);
        ensure!(
            padded.iter().any(|byte| *byte != 0),
            "{order:?} painted bitmap reads empty"
        );
        let cleared = read_bitmap(&mut client, &mut server, order, bitmap, 8, 4, 0);
        ensure!(
            cleared.len() == padded.len(),
            "{order:?} clear-mask read changed the padded size"
        );
        ensure!(
            cleared.iter().all(|byte| *byte == 0),
            "{order:?} clear plane-mask bit 0 did not zero the bitmap read"
        );

        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 1, bitmap, 0, 0, 8, 4, 0xFFFF_FFFF),
        );
        let error = parse_error(order, &reply);
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} XYPixmap at depth 1 returned {}",
            error.code
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 2, bitmap, 0, 0, 8, 4, 0xFFFF_FFFF),
        );
        let error = parse_error(order, &reply);
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} ZPixmap at depth 1 returned {}",
            error.code
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 3, bitmap, 0, 0, 8, 4, 0xFFFF_FFFF),
        );
        let error = parse_error(order, &reply);
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} unknown format at depth 1 returned {}",
            error.code
        );

        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, pixmap, client.root, 8, 4),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                pixmap_gc,
                pixmap,
                core_wire::GC_FOREGROUND,
                &[0x00FF_8040],
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, pixmap, pixmap_gc, &[(0, 0, 8, 4)]),
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 2, pixmap, 0, 0, 8, 4, 0xFFFF_FFFF),
        );
        let image = core_wire::parse_image(order, &reply);
        ensure!(
            image.depth == 24 && image.data.len() == 8 * 4 * 4,
            "{order:?} ZPixmap depth-24 shape is {}/{}",
            image.depth,
            image.data.len()
        );
        ensure!(
            image.data[0..4] == [0x40, 0x80, 0xFF, 0x00],
            "{order:?} ZPixmap pixel bytes are {:?}",
            &image.data[0..4]
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 0, pixmap, 0, 0, 8, 4, 0xFFFF_FFFF),
        );
        let error = parse_error(order, &reply);
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} XYBitmap at depth 24 returned {}",
            error.code
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 1, pixmap, 0, 0, 8, 4, 0xFFFF_FFFF),
        );
        let error = parse_error(order, &reply);
        ensure!(
            error.code == ERROR_BAD_IMPLEMENTATION,
            "{order:?} XYPixmap at depth 24 returned {}",
            error.code
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::get_image(order, 7, pixmap, 0, 0, 8, 4, 0xFFFF_FFFF),
        );
        let error = parse_error(order, &reply);
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} unknown format at depth 24 returned {}",
            error.code
        );

        // The same connection remains usable for a valid read.
        let again = read_bitmap(&mut client, &mut server, order, bitmap, 8, 4, 0xFFFF_FFFF);
        ensure!(again == padded, "{order:?} repeated read differs");
    }
    Ok(())
}

/// AC-162 / TC-267: a depth-1 `XYPixmap` upload uses its declared size, and a
/// payload that does not match the padded shape leaves the pixmap unchanged.
pub fn planar_upload_uses_declared_size_and_rejects_mismatched_payload() -> Result<(), String> {
    const SIZE: u16 = 48;
    const STRIDE: usize = 8;

    fn pattern(x: u16, y: u16) -> bool {
        match (x, y) {
            (0, 0) => true,
            (1, 0) => false,
            (46, 47) => false,
            (47, 47) => true,
            _ => (u32::from(x) * 3 + u32::from(y) * 5) % 11 < 4,
        }
    }

    for order in [Order::Le, Order::Be] {
        ensure!(
            pattern(0, 0) && !pattern(1, 0) && !pattern(46, SIZE - 1) && pattern(47, SIZE - 1),
            "{order:?} upload pattern is not asymmetrical in both probe rows"
        );
        let mut uploaded = vec![0u8; STRIDE * SIZE as usize];
        for y in 0..SIZE {
            for x in 0..SIZE {
                if pattern(x, y) {
                    uploaded[y as usize * STRIDE + x as usize / 8] |= 1 << (x as usize % 8);
                }
            }
            // Nonzero row padding must not reach the stored bitmap (C-51).
            uploaded[y as usize * STRIDE + 6] = 0xFF;
            uploaded[y as usize * STRIDE + 7] = 0xFF;
        }

        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let pixmap = client.xid(1);
        let gc = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, pixmap, client.root, SIZE, SIZE),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, pixmap, 0, &[]),
        );

        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 1, pixmap, gc, SIZE, SIZE, 0, 0, 0, 1, &uploaded),
        );
        let pixels = read_bitmap(
            &mut client,
            &mut server,
            order,
            pixmap,
            SIZE,
            SIZE,
            0xFFFF_FFFF,
        );
        for y in 0..SIZE {
            for x in 0..SIZE {
                ensure!(
                    bitmap_bit(&pixels, SIZE, x, y) == pattern(x, y),
                    "{order:?} uploaded pixel ({x},{y}) read back as {}",
                    bitmap_bit(&pixels, SIZE, x, y)
                );
            }
        }
        for (row, bytes) in pixels.chunks_exact(STRIDE).enumerate() {
            ensure!(
                bytes[6] == 0 && bytes[7] == 0,
                "{order:?} read-back row {row} kept input padding {bytes:?}"
            );
        }

        // The frozen 48x32 payload is shorter than this 48x48 padded shape.
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::put_image(
                order,
                1,
                pixmap,
                gc,
                SIZE,
                SIZE,
                0,
                0,
                0,
                1,
                &uploaded[..256],
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_LENGTH && error.major == 72,
            "{order:?} 48x48 upload with a 48x32 payload answered major {} code {}",
            error.major,
            error.code
        );
        let after_short = read_bitmap(
            &mut client,
            &mut server,
            order,
            pixmap,
            SIZE,
            SIZE,
            0xFFFF_FFFF,
        );
        ensure!(
            after_short == pixels,
            "{order:?} rejected short payload changed the pixmap"
        );

        // A payload longer than the padded shape is equally inconsistent with
        // the declared size and must not write any pixel.
        let mut oversized = uploaded.clone();
        oversized.extend_from_slice(&[0xFF; 8]);
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 1, pixmap, gc, SIZE, SIZE, 0, 0, 0, 1, &oversized),
        );
        // The queued result for the rejected upload precedes this read-back
        // reply; reading it first keeps the stream aligned.
        client.send_and_pump(
            &mut server,
            &core_wire::get_image(order, 0, pixmap, 0, 0, SIZE, SIZE, 0xFFFF_FFFF),
        );
        let first = client.packet();
        ensure!(
            first[0] == 0,
            "{order:?} oversized payload was accepted instead of returning BadLength"
        );
        let error = parse_error(order, &first);
        ensure!(
            error.code == core_wire::ERROR_LENGTH && error.major == 72,
            "{order:?} 48x48 upload with a 392-byte payload answered major {} code {}",
            error.major,
            error.code
        );
        let after_long = core_wire::parse_image(order, &client.packet());
        ensure!(
            after_long.depth == 1 && after_long.visual == 0 && after_long.data == pixels,
            "{order:?} rejected oversized payload changed the pixmap"
        );

        // Repeating C-51's 48x32 upload still works in the larger drawable.
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 1, pixmap, gc, SIZE, 32, 0, 0, 0, 1, &uploaded[..256]),
        );
        let after_repeat = read_bitmap(
            &mut client,
            &mut server,
            order,
            pixmap,
            SIZE,
            SIZE,
            0xFFFF_FFFF,
        );
        ensure!(
            after_repeat == pixels,
            "{order:?} repeated 48x32 upload changed the read-back"
        );

        for (dst_x, dst_y) in [(1i16, 0i16), (-1, 0)] {
            let error = expect_error(
                &mut client,
                &mut server,
                &core_wire::put_image(
                    order, 1, pixmap, gc, SIZE, SIZE, dst_x, dst_y, 0, 1, &uploaded,
                ),
            );
            ensure!(
                error.code == ERROR_BAD_IMPLEMENTATION && error.major == 72,
                "{order:?} out-of-bounds upload at ({dst_x},{dst_y}) answered major {} code {}",
                error.major,
                error.code
            );
            let after_reject = read_bitmap(
                &mut client,
                &mut server,
                order,
                pixmap,
                SIZE,
                SIZE,
                0xFFFF_FFFF,
            );
            ensure!(
                after_reject == pixels,
                "{order:?} rejected out-of-bounds upload at ({dst_x},{dst_y}) changed the pixmap"
            );
        }
    }
    Ok(())
}

/// C-158 / AC-162 / TC-267: an accepted depth-1 `XYPixmap` upload writes at its
/// declared in-bounds destination offset instead of the drawable origin.
pub fn planar_upload_honours_nonzero_in_bounds_offset() -> Result<(), String> {
    const PIXMAP: u16 = 48;
    const WIDTH: u16 = 40;
    const HEIGHT: u16 = 40;
    const DST_X: i16 = 4;
    const DST_Y: i16 = 4;
    const STRIDE: usize = 8;

    fn pattern(x: u16, y: u16) -> bool {
        // The origin bit is clear while the pre-filled drawable bit is set, so
        // a write at (0,0) cannot satisfy the read-back either.
        match (x, y) {
            (0, 0) => false,
            (1, 0) => true,
            _ => (u32::from(x) * 7 + u32::from(y) * 3) % 13 < 5,
        }
    }

    for order in [Order::Le, Order::Be] {
        ensure!(
            !pattern(0, 0) && pattern(1, 0),
            "{order:?} offset pattern is not distinguishable at the origin"
        );
        ensure!(
            (0..HEIGHT).any(|y| (0..WIDTH).any(|x| pattern(x, y)))
                && (0..HEIGHT).any(|y| (0..WIDTH).any(|x| !pattern(x, y))),
            "{order:?} offset pattern does not contain both bit values"
        );
        let mut uploaded = vec![0u8; STRIDE * HEIGHT as usize];
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                if pattern(x, y) {
                    uploaded[y as usize * STRIDE + x as usize / 8] |= 1 << (x as usize % 8);
                }
            }
        }

        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let pixmap = client.xid(1);
        let gc = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, pixmap, client.root, PIXMAP, PIXMAP),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, pixmap, core_wire::GC_FOREGROUND, &[1]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, pixmap, gc, &[(0, 0, PIXMAP, PIXMAP)]),
        );
        let before = read_bitmap(
            &mut client,
            &mut server,
            order,
            pixmap,
            PIXMAP,
            PIXMAP,
            0xFFFF_FFFF,
        );
        ensure!(
            (0..PIXMAP).all(|y| (0..PIXMAP).all(|x| bitmap_bit(&before, PIXMAP, x, y))),
            "{order:?} pre-fill did not set every pixel"
        );

        client.send_and_pump(
            &mut server,
            &core_wire::put_image(
                order, 1, pixmap, gc, WIDTH, HEIGHT, DST_X, DST_Y, 0, 1, &uploaded,
            ),
        );
        let after = read_bitmap(
            &mut client,
            &mut server,
            order,
            pixmap,
            PIXMAP,
            PIXMAP,
            0xFFFF_FFFF,
        );
        for y in 0..PIXMAP {
            for x in 0..PIXMAP {
                let inside = x >= DST_X as u16
                    && x < DST_X as u16 + WIDTH
                    && y >= DST_Y as u16
                    && y < DST_Y as u16 + HEIGHT;
                let expected = if inside {
                    pattern(x - DST_X as u16, y - DST_Y as u16)
                } else {
                    true
                };
                ensure!(
                    bitmap_bit(&after, PIXMAP, x, y) == expected,
                    "{order:?} pixel ({x},{y}) reads {} after an upload at ({DST_X},{DST_Y})",
                    bitmap_bit(&after, PIXMAP, x, y)
                );
            }
        }
    }
    Ok(())
}

/// Review follow-up: an outsized `CreatePixmap` is rejected by the budget
/// preflight before either storage form is allocated (C-25).
pub fn oversized_pixmap_requests_fail_before_allocating() -> Result<(), String> {
    const ERROR_BAD_ALLOC: u8 = 11;
    for order in [Order::Le, Order::Be] {
        let mut config = xserver_core::ServerConfig::new(crate::session::COOKIE);
        config.root_width = 1;
        config.root_height = 1;
        // The budget includes the root storage; leave exactly one 32x32
        // depth-24 pixmap of room after it.
        config.limits.max_pixmap_bytes = 4 + 32 * 32 * 4;
        let mut server = xserver_core::Server::new(config).map_err(|error| error.to_string())?;
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        for (index, depth) in [24u8, 1u8].into_iter().enumerate() {
            let pixmap = client.xid(10 + index as u32);
            let error = expect_error(
                &mut client,
                &mut server,
                &core_wire::create_pixmap(order, depth, pixmap, root, 65535, 65535),
            );
            ensure!(
                error.code == ERROR_BAD_ALLOC,
                "{order:?} depth {depth} oversized pixmap returned {}",
                error.code
            );
            ensure!(
                error.major == 53 && error.sequence != 0,
                "{order:?} oversized pixmap error envelope is wrong"
            );
        }
        // The same connection still accepts a request inside the budget.
        let pixmap = client.xid(20);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, pixmap, root, 32, 32),
        );
        let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, pixmap));
        let geometry = core_wire::parse_geometry(order, &reply);
        ensure!(
            geometry.depth == 24 && geometry.width == 32 && geometry.height == 32,
            "{order:?} request after BadAlloc failed: {geometry:?}"
        );
    }
    Ok(())
}
