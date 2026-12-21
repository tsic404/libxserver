//! Core GC subwindow mode and signed clip origins (C-147, C-214;
//! AC-216–AC-219, TC-334–TC-339).
//!
//! Every expected pixel is the visible pixel the frozen design names: the
//! topmost visible inferior's own value, not the parent's hidden pixel.

use xserver_core::Server;

use crate::core_wire::{self, WindowAttributes, INPUT_ONLY, INPUT_OUTPUT};
use crate::ensure;
use crate::render_wire;
use crate::session::{default_server, expect_error, Client};
use crate::wirebytes::{Order, Raw};

const GC_FUNCTION: u32 = 1 << 0;
const GC_PLANE_MASK: u32 = 1 << 1;
const GC_FOREGROUND: u32 = 1 << 2;
const GC_SUBWINDOW_MODE: u32 = 1 << 15;
const GC_CLIP_ORIGIN_X: u32 = 1 << 17;
const GC_CLIP_ORIGIN_Y: u32 = 1 << 18;
const GC_LINE_WIDTH: u32 = 1 << 4;
const GC_CAP_STYLE: u32 = 1 << 6;
const GC_FILL_STYLE: u32 = 1 << 8;
const GC_BACKGROUND: u32 = 1 << 3;
const GC_FONT: u32 = 1 << 14;
const GC_CLIP_MASK: u32 = 1 << 19;
const GC_GRAPHICS_EXPOSURES: u32 = 1 << 16;

const ERROR_BAD_VALUE: u8 = 2;
const ERROR_BAD_LENGTH: u8 = 16;

const GXCOPY: u32 = 3;
const GXXOR: u32 = 6;

fn window(
    client: &mut Client,
    server: &mut Server,
    xid: u32,
    parent: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    border: u16,
    background: u32,
) {
    client.send_and_pump(
        server,
        &core_wire::create_window(
            client.order,
            xid,
            parent,
            x,
            y,
            width,
            height,
            border,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(background),
                border_pixel: Some(background),
                ..WindowAttributes::default()
            },
        ),
    );
    client.send_and_pump(server, &core_wire::map_window(client.order, xid));
    sync(client, server, &format!("CreateWindow {xid:#x}"));
}

fn bitmap_plane(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    pixmap: u32,
    width: u16,
    height: u16,
) -> Vec<u8> {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(order, 0, pixmap, 0, 0, width, height, 1),
    );
    if reply[0] != 1 {
        let error = crate::session::parse_error(order, &reply);
        panic!("XYBitmap GetImage rejected with code {}", error.code);
    }
    let image = core_wire::parse_image(order, &reply);
    assert_eq!(image.depth, 1, "XYBitmap reply depth");
    assert_eq!(image.visual, 0, "XYBitmap reply visual");
    image.data
}

fn sync(client: &mut Client, server: &mut Server, label: &str) {
    let reply = client.roundtrip(server, &core_wire::get_geometry(client.order, client.root));
    if reply[0] != 1 {
        let error = crate::session::parse_error(client.order, &reply);
        panic!("{label} rejected with code {}", error.code);
    }
}

fn gc(
    client: &mut Client,
    server: &mut Server,
    xid: u32,
    drawable: u32,
    mask: u32,
    values: &[u32],
) {
    client.send_and_pump(
        server,
        &core_wire::create_gc(client.order, xid, drawable, mask, values),
    );
    sync(client, server, &format!("CreateGC mask {mask:#x}"));
}

fn fill_rect(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    gc: u32,
    rect: (i16, i16, u16, u16),
) {
    client.send_and_pump(
        server,
        &core_wire::poly_fill_rectangles(client.order, drawable, gc, &[rect]),
    );
}

fn set_clip(
    client: &mut Client,
    server: &mut Server,
    gc: u32,
    origin: (i16, i16),
    rects: &[(i16, i16, u16, u16)],
) {
    let mut raw = Raw::new()
        .u8(59)
        .u8(0)
        .u16(client.order, 3 + 2 * rects.len() as u16)
        .u32(client.order, gc)
        .i16(client.order, origin.0)
        .i16(client.order, origin.1);
    for (x, y, width, height) in rects {
        raw = raw
            .i16(client.order, *x)
            .i16(client.order, *y)
            .u16(client.order, *width)
            .u16(client.order, *height);
    }
    client.send_and_pump(server, &raw.done());
}

fn poly_line(order: Order, drawable: u32, gc: u32, points: &[(i16, i16)]) -> Vec<u8> {
    let mut raw = Raw::new()
        .u8(65)
        .u8(0)
        .u16(order, 3 + points.len() as u16)
        .u32(order, drawable)
        .u32(order, gc);
    for (x, y) in points {
        raw = raw.i16(order, *x).i16(order, *y);
    }
    raw.done()
}

fn pixel(client: &mut Client, server: &mut Server, drawable: u32, x: i16, y: i16) -> u32 {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(client.order, 2, drawable, x, y, 1, 1, u32::MAX),
    );
    if reply[0] != 1 {
        let error = crate::session::parse_error(client.order, &reply);
        panic!("GetImage rejected with code {}", error.code);
    }
    render_wire::zpixmap_pixel(&core_wire::parse_image(client.order, &reply), 1, 0, 0)
}

/// TC-334/TC-335: creation and change accept the mode and signed origins in
/// either order, while an undefined mode and a missing slot stay errors.
pub fn gc_admission__accepts_include_inferiors_and_signed_origins() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let target = client.xid(1);
        window(&mut client, &mut server, target, root, 0, 0, 4, 4, 0, 0);

        let combined = client.xid(2);
        gc(
            &mut client,
            &mut server,
            combined,
            target,
            GC_SUBWINDOW_MODE | GC_CLIP_ORIGIN_X | GC_CLIP_ORIGIN_Y,
            &[1, 0xC312_4460, 0xFFFF_8000],
        );
        ensure!(
            !client.has_pending(),
            "{order:?} CreateGC accepted mode and origins"
        );
        let mode_only = client.xid(3);
        gc(
            &mut client,
            &mut server,
            mode_only,
            target,
            GC_SUBWINDOW_MODE,
            &[1],
        );
        let origin_x = client.xid(4);
        gc(
            &mut client,
            &mut server,
            origin_x,
            target,
            GC_CLIP_ORIGIN_X,
            &[0xFFFF],
        );
        let origin_y = client.xid(5);
        gc(
            &mut client,
            &mut server,
            origin_y,
            target,
            GC_CLIP_ORIGIN_Y,
            &[0x7FFF],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(client.order, mode_only, GC_SUBWINDOW_MODE, &[0]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(client.order, mode_only, GC_SUBWINDOW_MODE, &[1]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} ChangeGC kept the changed fields"
        );

        // The same attributes are admitted on a drawable of the same depth,
        // and the mode slot's high bits are ignored (C-147).
        let pixmap = client.xid(0x10);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, pixmap, root, 4, 4),
        );
        let pixmap_gc = client.xid(0x11);
        gc(
            &mut client,
            &mut server,
            pixmap_gc,
            pixmap,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x31, 0x0001_0001],
        );
        fill_rect(&mut client, &mut server, pixmap, pixmap_gc, (0, 0, 4, 4));
        ensure!(
            pixel(&mut client, &mut server, pixmap, 3, 3) == 0x31,
            "{order:?} the same-depth GC did not draw on its own drawable"
        );

        // An undefined mode is `BadValue`; the rejected create leaves the XID
        // free and the rejected change leaves the old GC intact (C-11, C-12).
        let reused = client.xid(6);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                reused,
                target,
                GC_SUBWINDOW_MODE | GC_FOREGROUND,
                &[0x00FF_0000, 2],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} CreateGC mode 2 answered {}",
            error.code
        );
        gc(
            &mut client,
            &mut server,
            reused,
            target,
            GC_SUBWINDOW_MODE | GC_FOREGROUND,
            &[0x00FF_0000, 1],
        );
        ensure!(
            !client.has_pending(),
            "{order:?} the rejected create did not free its XID"
        );

        // The same attributes are admitted on a depth-1 drawable, where the
        // low plane-mask bit drives the pixel; no clip is installed, so the
        // signed origin stays inert (C-147, C-202).
        let bitmap = client.xid(0x70);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, bitmap, client.root, 8, 8),
        );
        let bitmap_gc = client.xid(0x71);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                bitmap_gc,
                bitmap,
                GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND | GC_CLIP_ORIGIN_X,
                &[GXCOPY, 1, 1, 1, 0xFFFF_FFFF],
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, bitmap, bitmap_gc, &[(0, 0, 8, 8)]),
        );
        // C-37: the depth-1 `XYBitmap` readback (format 0, plane-mask bit 0)
        // shows the real bits, so both modes are compared on the bitmap
        // itself rather than on the session staying alive.
        let bits = bitmap_plane(&mut client, &mut server, order, bitmap, 8, 8);
        ensure!(
            (0..8).all(|y| (0..8).all(|x| core_wire::bitmap_bit(&bits, 8, x, y))),
            "{order:?} the include-mode depth-1 fill left {bits:02x?}"
        );
        // The signed origin is inert without a clip, under either mode: an
        // equally sized `ClipByChildren` GC with a large negative origin
        // paints the same bits (C-147, C-202).
        let clear_bits = client.xid(0x75);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                clear_bits,
                bitmap,
                GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
                &[GXCOPY, 1, 0, 1],
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, bitmap, clear_bits, &[(0, 0, 8, 8)]),
        );
        let cleared = bitmap_plane(&mut client, &mut server, order, bitmap, 8, 8);
        ensure!(
            (0..8).all(|y| (0..8).all(|x| !core_wire::bitmap_bit(&cleared, 8, x, y))),
            "{order:?} the cleared bitmap still reads {cleared:02x?}"
        );
        let clip_children_gc = client.xid(0x76);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                clip_children_gc,
                bitmap,
                GC_SUBWINDOW_MODE
                    | GC_FUNCTION
                    | GC_PLANE_MASK
                    | GC_FOREGROUND
                    | GC_CLIP_ORIGIN_X
                    | GC_CLIP_ORIGIN_Y,
                &[GXCOPY, 1, 1, 0, 0xFFFF_FFF9, 0x0000_0007],
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, bitmap, clip_children_gc, &[(0, 0, 8, 8)]),
        );
        let bits = bitmap_plane(&mut client, &mut server, order, bitmap, 8, 8);
        ensure!(
            (0..8).all(|y| (0..8).all(|x| core_wire::bitmap_bit(&bits, 8, x, y))),
            "{order:?} the origin moved an unclipped depth-1 fill: {bits:02x?}"
        );
        // Plane-mask bit 0 is what decides the bit: with it cleared the same
        // fill changes nothing, so the readback above is not a constant.
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(
                order,
                clip_children_gc,
                GC_PLANE_MASK | GC_FOREGROUND,
                &[0xFFFF_FFFE, 0],
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_rectangles(order, bitmap, clip_children_gc, &[(0, 0, 8, 8)]),
        );
        let bits = bitmap_plane(&mut client, &mut server, order, bitmap, 8, 8);
        ensure!(
            (0..8).all(|y| (0..8).all(|x| core_wire::bitmap_bit(&bits, 8, x, y))),
            "{order:?} a cleared plane-mask bit 0 changed the depth-1 bitmap: {bits:02x?}"
        );

        // A rejected ChangeGC under an installed clip changes neither the
        // pixels nor the clip: the same connection keeps drawing inside it.
        let clipped_gc = client.xid(0x72);
        gc(
            &mut client,
            &mut server,
            clipped_gc,
            target,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00AB_0000],
        );
        set_clip(
            &mut client,
            &mut server,
            clipped_gc,
            (0, 0),
            &[(1, 1, 2, 2)],
        );
        // The rejected mask also carries a legal foreground and clip origin,
        // so a partial commit would change the colour or move the clip.
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(
                order,
                clipped_gc,
                GC_SUBWINDOW_MODE | GC_FOREGROUND | GC_CLIP_ORIGIN_X,
                &[0x00CD_0000, 2, 0x0000_0001],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} a bad mode under a clip answered {}",
            error.code
        );
        fill_rect(&mut client, &mut server, target, clipped_gc, (0, 0, 4, 4));
        ensure!(
            pixel(&mut client, &mut server, target, 1, 1) == 0x00AB_0000,
            "{order:?} the rejected mode change also committed {:#x}",
            pixel(&mut client, &mut server, target, 1, 1)
        );
        ensure!(
            pixel(&mut client, &mut server, target, 2, 1) == 0x00AB_0000,
            "{order:?} the rejected clip origin moved the installed clip"
        );
        ensure!(
            pixel(&mut client, &mut server, target, 0, 0) == 0,
            "{order:?} the rejected change widened the installed clip"
        );
        // A missing origin slot is also rejected without disturbing the clip
        // or the foreground it shares the mask with.
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(
                order,
                clipped_gc,
                GC_CLIP_ORIGIN_X | GC_FOREGROUND,
                &[0x00EF_0000],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} a missing slot under a clip answered {}",
            error.code
        );
        // Reinitialise the measured pixel first, so the redraw below proves a
        // write instead of reading a value left by the earlier fill.
        let wipe = client.xid(0x77);
        gc(
            &mut client,
            &mut server,
            wipe,
            target,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0],
        );
        fill_rect(&mut client, &mut server, target, wipe, (1, 1, 2, 2));
        ensure!(
            pixel(&mut client, &mut server, target, 1, 1) == 0,
            "{order:?} the reinitialising fill left {:#x}",
            pixel(&mut client, &mut server, target, 1, 1)
        );
        fill_rect(&mut client, &mut server, target, clipped_gc, (0, 0, 4, 4));
        ensure!(
            pixel(&mut client, &mut server, target, 1, 1) == 0x00AB_0000,
            "{order:?} the missing-slot rejection disturbed the clip or the foreground: {:#x}",
            pixel(&mut client, &mut server, target, 1, 1)
        );
        ensure!(
            pixel(&mut client, &mut server, target, 0, 0) == 0,
            "{order:?} the missing-slot rejection widened the clip"
        );

        // TC-335: one GC carries both `IncludeInferiors` and an installed
        // cross-child clip. A rejected change that also asks for a new mode
        // must leave the mode, the origin and the foreground alone: the fill
        // still reaches the child inside the clip, with the old colour.
        let mix_parent = client.xid(0x78);
        let mix_child = client.xid(0x79);
        window(&mut client, &mut server, mix_parent, root, 0, 6, 8, 4, 0, 0);
        window(
            &mut client,
            &mut server,
            mix_child,
            mix_parent,
            1,
            1,
            4,
            2,
            0,
            0,
        );
        let mix_gc = client.xid(0x7a);
        gc(
            &mut client,
            &mut server,
            mix_gc,
            mix_parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00C0_0000, 1],
        );
        set_clip(&mut client, &mut server, mix_gc, (0, 0), &[(1, 1, 2, 1)]);
        fill_rect(&mut client, &mut server, mix_parent, mix_gc, (0, 0, 8, 4));
        ensure!(
            pixel(&mut client, &mut server, mix_child, 0, 0) == 0x00C0_0000,
            "{order:?} the mixed GC did not reach the child through its clip"
        );
        ensure!(
            pixel(&mut client, &mut server, mix_child, 1, 0) == 0x00C0_0000,
            "{order:?} the mixed GC clip lost its second column"
        );
        ensure!(
            pixel(&mut client, &mut server, mix_parent, 4, 3) == 0,
            "{order:?} the mixed GC clip covered outside its shape"
        );
        // A rejected change asks for mode 2, a new foreground and a moved
        // origin in one mask.
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(
                order,
                mix_gc,
                GC_SUBWINDOW_MODE | GC_FOREGROUND | GC_CLIP_ORIGIN_X,
                &[0x00D0_0000, 2, 0x0000_0001],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} the mixed-GC change answered {}",
            error.code
        );
        // Repaint after reinitialising, so the assertion proves a write.
        let wipe = client.xid(0x7b);
        gc(
            &mut client,
            &mut server,
            wipe,
            mix_parent,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0],
        );
        fill_rect(&mut client, &mut server, mix_parent, wipe, (0, 0, 8, 4));
        fill_rect(&mut client, &mut server, mix_child, wipe, (0, 0, 4, 2));
        ensure!(
            pixel(&mut client, &mut server, mix_child, 0, 0) == 0,
            "{order:?} the wipe left the child pixel {:#x}",
            pixel(&mut client, &mut server, mix_child, 0, 0)
        );
        fill_rect(&mut client, &mut server, mix_parent, mix_gc, (0, 0, 8, 4));
        ensure!(
            pixel(&mut client, &mut server, mix_child, 0, 0) == 0x00C0_0000,
            "{order:?} the rejected change reset the include mode or the colour: {:#x}",
            pixel(&mut client, &mut server, mix_child, 0, 0)
        );
        ensure!(
            pixel(&mut client, &mut server, mix_child, 1, 0) == 0x00C0_0000
                && pixel(&mut client, &mut server, mix_parent, 4, 3) == 0,
            "{order:?} the rejected change moved the installed clip"
        );

        // A missing slot on the same GC is also rejected, and the mode it
        // shares the mask with must survive: the redraw from reinitialised
        // pixels still reaches the child inside the clip.
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(
                order,
                mix_gc,
                GC_CLIP_ORIGIN_X | GC_FOREGROUND,
                &[0x00D0_0000],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} the mixed-GC missing slot answered {}",
            error.code
        );
        fill_rect(&mut client, &mut server, mix_parent, wipe, (0, 0, 8, 4));
        fill_rect(&mut client, &mut server, mix_child, wipe, (0, 0, 4, 2));
        ensure!(
            pixel(&mut client, &mut server, mix_child, 0, 0) == 0,
            "{order:?} the wipe left {:#x}",
            pixel(&mut client, &mut server, mix_child, 0, 0)
        );
        fill_rect(&mut client, &mut server, mix_parent, mix_gc, (0, 0, 8, 4));
        // The clip covers the child's first two columns: both must be painted,
        // the third must not, and the parent column right of the clip must stay
        // clear. An origin shifted one column left would lose the second.
        ensure!(
            pixel(&mut client, &mut server, mix_child, 0, 0) == 0x00C0_0000,
            "{order:?} the missing-slot rejection reset the include mode: {:#x}",
            pixel(&mut client, &mut server, mix_child, 0, 0)
        );
        ensure!(
            pixel(&mut client, &mut server, mix_child, 1, 0) == 0x00C0_0000,
            "{order:?} the missing-slot rejection moved the installed clip"
        );
        ensure!(
            pixel(&mut client, &mut server, mix_child, 2, 0) == 0,
            "{order:?} the missing-slot rejection widened the clip to {:#x}",
            pixel(&mut client, &mut server, mix_child, 2, 0)
        );
        ensure!(
            pixel(&mut client, &mut server, mix_parent, 4, 3) == 0,
            "{order:?} the missing-slot rejection widened the clip"
        );

        // A rejected change keeps the previous mode and foreground: a fill
        // still reaches the child's visible pixels with the old colour.
        let parent = client.xid(7);
        let child = client.xid(8);
        window(&mut client, &mut server, parent, root, 0, 0, 6, 4, 0, 0);
        window(&mut client, &mut server, child, parent, 1, 1, 2, 2, 0, 0);
        ensure!(
            !client.has_pending(),
            "{order:?} the test windows were created"
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(
                order,
                reused,
                GC_SUBWINDOW_MODE | GC_FOREGROUND,
                &[0x0000_00FF, 2],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} ChangeGC mode 2 answered {}",
            error.code
        );
        fill_rect(&mut client, &mut server, parent, reused, (0, 0, 6, 4));
        ensure!(
            pixel(&mut client, &mut server, child, 0, 0) == 0x00FF_0000,
            "{order:?} the rejected change altered the GC"
        );

        // C-193 admits the calculator's two-pixel projecting pair on a
        // depth-24 solid GC; `ChangeGC` adds none of those writes.
        let line_gc = client.xid(9);
        gc(
            &mut client,
            &mut server,
            line_gc,
            target,
            GC_FUNCTION | GC_LINE_WIDTH | GC_CAP_STYLE | GC_FILL_STYLE,
            &[GXCOPY, 2, 3, 0],
        );
        let wide = client.xid(10);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::create_gc(order, wide, target, GC_LINE_WIDTH | GC_CAP_STYLE, &[3, 3]),
        );
        ensure!(
            error.code == 17,
            "{order:?} an out-of-subset line width answered {}",
            error.code
        );
        // Naming the line fields with zeros is an explicit `NotLast` cap, not
        // the default thin line, so every other definition form stays refused
        // (C-147, C-193).
        for (label, request) in [
            (
                "zero pair",
                core_wire::create_gc(
                    order,
                    client.xid(0x12),
                    target,
                    GC_LINE_WIDTH | GC_CAP_STYLE,
                    &[0, 0],
                ),
            ),
            (
                "zero cap",
                core_wire::create_gc(order, client.xid(0x12), target, GC_CAP_STYLE, &[0]),
            ),
            (
                "width only",
                core_wire::create_gc(order, client.xid(0x12), target, GC_LINE_WIDTH, &[2]),
            ),
        ] {
            let error = expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == 17,
                "{order:?} the {label} line form answered {}",
                error.code
            );
        }
        // An undefined cap is `BadValue` even when its width is omitted, so
        // the lone enum is classified before the pair is required.
        let lone_cap = client.xid(0x13);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::create_gc(order, lone_cap, target, GC_CAP_STYLE, &[4]),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} a lone undefined cap answered {}",
            error.code
        );
        // Each line value is a LISTofVALUE word: the low 16 bits carry the
        // width and the low byte the cap, so unused high bits must not change
        // the classification (C-147).
        let noisy = client.xid(0x14);
        gc(
            &mut client,
            &mut server,
            noisy,
            target,
            GC_LINE_WIDTH | GC_CAP_STYLE,
            &[0x0002_0002, 0x0000_0003],
        );
        ensure!(
            !client.has_pending(),
            "{order:?} high slot bits rejected the legal pair"
        );
        let noisy_zero = client.xid(0x15);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                noisy_zero,
                target,
                GC_LINE_WIDTH | GC_CAP_STYLE,
                &[0xFFFF_0000, 0x00FF_0000],
            ),
        );
        ensure!(
            error.code == 17,
            "{order:?} high slot bits hid the explicit zero pair ({})",
            error.code
        );
        let noisy_cap = client.xid(0x16);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::create_gc(order, noisy_cap, target, GC_CAP_STYLE, &[0x0000_0004]),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} an undefined low cap with high bits answered {}",
            error.code
        );
        // The other frozen pixmap depths accept the same mode and draw.
        for depth in [4u8, 8, 32] {
            let pixmap = client.xid(0x20 + u32::from(depth));
            client.send_and_pump(
                &mut server,
                &core_wire::create_pixmap(order, depth, pixmap, client.root, 4, 4),
            );
            let depth_gc = client.xid(0x40 + u32::from(depth));
            gc(
                &mut client,
                &mut server,
                depth_gc,
                pixmap,
                GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
                &[GXCOPY, u32::MAX, 1, 1],
            );
            fill_rect(&mut client, &mut server, pixmap, depth_gc, (0, 0, 4, 4));
            let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, pixmap));
            ensure!(
                reply[0] == 1,
                "{order:?} the depth-{depth} fill or read failed"
            );
            // The fill is compared on the pixels, not on the session reply.
            let image = client.roundtrip(
                &mut server,
                &core_wire::get_image(order, 2, pixmap, 0, 0, 4, 4, u32::MAX),
            );
            ensure!(
                image[0] == 1,
                "{order:?} the depth-{depth} readback answered code {}",
                image[1]
            );
            let parsed = core_wire::parse_image(order, &image);
            let bytes = match parsed.depth {
                0..=8 => 1usize,
                9..=16 => 2,
                _ => 4,
            };
            for y in 0..4usize {
                for x in 0..4usize {
                    let at = (y * 4 + x) * bytes;
                    let value = match bytes {
                        1 => u32::from(parsed.data[at]),
                        2 => u32::from(u16::from_le_bytes([parsed.data[at], parsed.data[at + 1]])),
                        _ => u32::from_le_bytes([
                            parsed.data[at],
                            parsed.data[at + 1],
                            parsed.data[at + 2],
                            parsed.data[at + 3],
                        ]),
                    };
                    ensure!(
                        value == 1,
                        "{order:?} the depth-{depth} pixel ({x},{y}) is {value:#x}"
                    );
                }
            }
        }
        let bad_cap = client.xid(11);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                bad_cap,
                target,
                GC_LINE_WIDTH | GC_CAP_STYLE,
                &[2, 4],
            ),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE,
            "{order:?} an undefined cap answered {}",
            error.code
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, line_gc, GC_LINE_WIDTH, &[2]),
        );
        ensure!(
            error.code == 17,
            "{order:?} ChangeGC accepted a line width: {}",
            error.code
        );

        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::change_gc(order, reused, GC_CLIP_ORIGIN_X, &[]),
        );
        ensure!(
            error.code == ERROR_BAD_LENGTH,
            "{order:?} a missing origin slot answered {}",
            error.code
        );
    }
    Ok(())
}

/// TC-336: each admitted drawing form reads and writes the visible inferior
/// pixel, including a descendant's border band, with the raster function
/// applied once.
pub fn drawing__include_inferiors_uses_visible_descendant_pixels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // SHAPE and DAMAGE are observed on the same commit, so the profile
        // carries both extensions.
        let mut server = crate::session::server_with_extensions_embedded(
            xserver_core::ENABLED_SHAPE | xserver_core::ENABLED_XFIXES_DAMAGE,
            false,
        );
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let parent = client.xid(1);
        let child = client.xid(2);
        let grandchild = client.xid(3);
        window(
            &mut client,
            &mut server,
            parent,
            root,
            0,
            0,
            12,
            6,
            0,
            0x10_1010,
        );
        window(
            &mut client,
            &mut server,
            child,
            parent,
            3,
            1,
            6,
            4,
            1,
            0x20_2020,
        );
        window(
            &mut client,
            &mut server,
            grandchild,
            child,
            1,
            1,
            2,
            2,
            0,
            0x30_3030,
        );

        let include = client.xid(4);
        gc(
            &mut client,
            &mut server,
            include,
            parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00AA_0000, 1],
        );
        fill_rect(&mut client, &mut server, parent, include, (0, 0, 12, 6));
        ensure!(
            pixel(&mut client, &mut server, parent, 0, 0) == 0x00AA_0000,
            "{order:?} the parent's own pixel was not painted"
        );
        ensure!(
            pixel(&mut client, &mut server, grandchild, 0, 0) == 0x00AA_0000,
            "{order:?} the grandchild pixel was not painted"
        );
        ensure!(
            pixel(&mut client, &mut server, child, 0, 0) == 0x00AA_0000,
            "{order:?} the child interior was not painted"
        );
        // The child's border band sits at parent coordinate (3, 1).
        ensure!(
            pixel(&mut client, &mut server, parent, 3, 1) == 0x00AA_0000,
            "{order:?} the child border band was not painted"
        );

        // Reset each window's own pixels, then XOR a partial plane mask: the
        // destination read must be the inferior's current pixel and the
        // raster function must apply once.
        let reset = client.xid(5);
        gc(
            &mut client,
            &mut server,
            reset,
            parent,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x0010_1010],
        );
        fill_rect(&mut client, &mut server, parent, reset, (0, 0, 12, 6));
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, reset, GC_FOREGROUND, &[0x0020_2020]),
        );
        fill_rect(&mut client, &mut server, child, reset, (0, 0, 6, 4));
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, reset, GC_FOREGROUND, &[0x0030_3030]),
        );
        fill_rect(&mut client, &mut server, grandchild, reset, (0, 0, 2, 2));

        let xor = client.xid(6);
        gc(
            &mut client,
            &mut server,
            xor,
            parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXXOR, 0x00FF_0000, 0x00FF_0000, 1],
        );
        fill_rect(&mut client, &mut server, parent, xor, (0, 0, 12, 6));
        ensure!(
            pixel(&mut client, &mut server, child, 0, 0) == 0x00DF_2020,
            "{order:?} XOR did not use the child pixel"
        );
        ensure!(
            pixel(&mut client, &mut server, grandchild, 0, 0) == 0x00CF_3030,
            "{order:?} XOR did not use the grandchild pixel"
        );
        ensure!(
            pixel(&mut client, &mut server, parent, 0, 0) == 0x00EF_1010,
            "{order:?} XOR did not use the parent pixel"
        );

        // The default mode clips the children out again (C-147, C-214).
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(
                order,
                xor,
                GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
                &[GXCOPY, u32::MAX, 0x0012_3456, 0],
            ),
        );
        fill_rect(&mut client, &mut server, parent, xor, (0, 0, 12, 6));
        ensure!(
            pixel(&mut client, &mut server, child, 0, 0) == 0x00DF_2020,
            "{order:?} ClipByChildren wrote the child"
        );
        let actual = pixel(&mut client, &mut server, parent, 0, 0);
        ensure!(
            actual == 0x0012_3456,
            "{order:?} ClipByChildren parent pixel {actual:#x}"
        );

        // Every admitted form reaches one visible-inferior map, so each form
        // is observed independently on both sides of a child boundary
        // (C-214, TC-336). `PolyRectangle` and the SHM upload path are outside
        // this subset and stay uncovered here.
        let boundary = client.xid(0x40);
        let boundary_child = client.xid(0x41);
        window(
            &mut client,
            &mut server,
            boundary,
            root,
            0,
            0,
            12,
            6,
            0,
            0x0010_1010,
        );
        // The child interior starts at parent (3, 1).
        window(
            &mut client,
            &mut server,
            boundary_child,
            boundary,
            3,
            1,
            6,
            4,
            0,
            0x0020_2020,
        );
        let form = client.xid(0x42);
        gc(
            &mut client,
            &mut server,
            form,
            boundary,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00AA_0000, 1],
        );

        // A thin line crosses the boundary; both sides keep their own value.
        client.send_and_pump(
            &mut server,
            &poly_line(order, boundary, form, &[(0, 2), (11, 2)]),
        );
        ensure!(
            pixel(&mut client, &mut server, boundary, 1, 2) == 0x00AA_0000,
            "{order:?} the thin line missed the parent's own pixel"
        );
        ensure!(
            pixel(&mut client, &mut server, boundary_child, 0, 1) == 0x00AA_0000,
            "{order:?} the thin line missed the child pixel"
        );

        // FillPoly covers the child interior along its y=1 edge.
        client.send_and_pump(
            &mut server,
            &core_wire::fill_poly(order, boundary, form, 1, 0, &[(1, 1), (10, 1), (1, 5)]),
        );
        ensure!(
            pixel(&mut client, &mut server, boundary_child, 1, 0) == 0x00AA_0000,
            "{order:?} the polygon missed the child pixel"
        );
        ensure!(
            pixel(&mut client, &mut server, boundary, 11, 5) == 0x0010_1010,
            "{order:?} the polygon wrote outside its shape"
        );

        // FillArc: a full circle centred on parent (5, 3).
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_arcs(
                order,
                boundary,
                form,
                &[core_wire::ArcSpec {
                    x: 1,
                    y: 0,
                    width: 8,
                    height: 6,
                    angle1: 0,
                    angle2: 23040,
                }],
            ),
        );
        ensure!(
            pixel(&mut client, &mut server, boundary_child, 2, 2) == 0x00AA_0000,
            "{order:?} the arc missed the child pixel"
        );

        // A packed `PutImage` straddles the child's right edge at parent
        // (8, 0); (8, 1) is the child's own pixel.
        client.send_and_pump(
            &mut server,
            &core_wire::put_image(order, 2, boundary, form, 2, 2, 8, 0, 0, 24, &[0xCC; 16]),
        );
        ensure!(
            pixel(&mut client, &mut server, boundary, 8, 0) == 0x00CC_CCCC,
            "{order:?} the packed upload missed the parent's own pixel"
        );
        ensure!(
            pixel(&mut client, &mut server, boundary_child, 5, 0) == 0x00CC_CCCC,
            "{order:?} the packed upload missed the child pixel at parent (8, 1)"
        );

        // ImageText with a background plane crosses the boundary: pixels of
        // the background colour can only come from the inferior route.
        let text_font = client.xid(0x43);
        client.send_and_pump(
            &mut server,
            &crate::core_fonts::open_font(
                order,
                text_font,
                b"-misc-fixed-medium-r-semicondensed--13-120-75-75-c-60-iso8859-1",
            ),
        );
        let text = client.xid(0x44);
        gc(
            &mut client,
            &mut server,
            text,
            boundary,
            GC_SUBWINDOW_MODE
                | GC_FUNCTION
                | GC_PLANE_MASK
                | GC_FOREGROUND
                | GC_BACKGROUND
                | GC_FONT,
            &[GXCOPY, u32::MAX, 0x00EE_0000, 0x00DD_0000, text_font, 1],
        );
        client.send_and_pump(
            &mut server,
            &crate::core_fonts::image_text8(order, boundary, text, 2, 3, b"AB"),
        );
        let mut background_pixels = 0;
        for y in 0..4i16 {
            for x in 0..6i16 {
                if pixel(&mut client, &mut server, boundary_child, x, y) == 0x00DD_0000 {
                    background_pixels += 1;
                }
            }
        }
        ensure!(
            background_pixels > 0,
            "{order:?} the image-text background did not reach the child"
        );
        // The ink is its own colour and its own pixels: a background-only test
        // passes even if every glyph were background-coloured or misplaced.
        let mut ink_pixels = 0;
        for y in 0..4i16 {
            for x in 0..6i16 {
                if pixel(&mut client, &mut server, boundary_child, x, y) == 0x00EE_0000 {
                    ink_pixels += 1;
                }
            }
        }
        ensure!(
            ink_pixels > 0,
            "{order:?} the image-text ink did not reach the child ({ink_pixels} pixels)"
        );

        // PolyText8 paints ink only, so a glyph pixel of its own foreground on
        // the child can only come from the inferior route (C-76, C-214). The
        // shared `boundary` child is four rows tall and sits below every
        // baseline tried here, so this probe gets its own pair.
        let text_parent = client.xid(0x92);
        let text_child = client.xid(0x93);
        window(
            &mut client,
            &mut server,
            text_parent,
            root,
            40,
            20,
            16,
            16,
            0,
            0,
        );
        window(
            &mut client,
            &mut server,
            text_child,
            text_parent,
            2,
            2,
            8,
            8,
            0,
            0,
        );
        let text_ink = client.xid(0x94);
        gc(
            &mut client,
            &mut server,
            text_ink,
            text_parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND | GC_FONT,
            &[GXCOPY, u32::MAX, 0x00FF_0000, text_font, 1],
        );
        let mut direct_ink = 0;
        client.send_and_pump(
            &mut server,
            &crate::core_fonts::poly_text8(
                order,
                text_parent,
                text_ink,
                2,
                12,
                &[2, 0, b'A', b'B'],
            ),
        );
        for y in 0..16i16 {
            for x in 0..16i16 {
                if pixel(&mut client, &mut server, text_parent, x, y) == 0x00FF_0000 {
                    direct_ink += 1;
                }
            }
        }
        let mut ink_pixels = 0;
        for y in 0..8i16 {
            for x in 0..8i16 {
                if pixel(&mut client, &mut server, text_child, x, y) == 0x00FF_0000 {
                    ink_pixels += 1;
                }
            }
        }
        ensure!(
            direct_ink > 0 && ink_pixels > 0,
            "{order:?} the poly-text ink missed the child (parent ink {direct_ink}, child ink {ink_pixels})"
        );

        // A window stacked above the named drawable, an unmapped child and an
        // `InputOnly` child bound what an inferior write may touch.
        let cover = client.xid(0x45);
        window(
            &mut client,
            &mut server,
            cover,
            root,
            9,
            0,
            2,
            2,
            0,
            0x0055_5555,
        );
        let unmapped = client.xid(0x46);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                unmapped,
                boundary,
                0,
                3,
                2,
                2,
                0,
                INPUT_OUTPUT,
                &WindowAttributes {
                    background_pixel: Some(0x0030_3030),
                    ..WindowAttributes::default()
                },
            ),
        );
        let input_only = client.xid(0x47);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                input_only,
                boundary,
                5,
                4,
                2,
                2,
                0,
                INPUT_ONLY,
                &WindowAttributes::default(),
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, input_only));

        let sweep = client.xid(0x48);
        gc(
            &mut client,
            &mut server,
            sweep,
            boundary,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00EE_1100, 1],
        );
        let covered_before = pixel(&mut client, &mut server, boundary, 9, 0);
        fill_rect(&mut client, &mut server, boundary, sweep, (0, 0, 12, 6));
        ensure!(
            pixel(&mut client, &mut server, cover, 0, 0) == 0x0055_5555,
            "{order:?} the fill overwrote the sibling above the drawable"
        );
        let covered = pixel(&mut client, &mut server, boundary, 9, 0);
        ensure!(
            covered == covered_before,
            "{order:?} the fill changed the sibling-covered pixel from {covered_before:#x} to {covered:#x}"
        );
        // The unmapped child owns no visible pixel: the area stays the
        // parent's own pixel instead of the child's backing store.
        ensure!(
            pixel(&mut client, &mut server, boundary, 1, 3) == 0x00EE_1100,
            "{order:?} the unmapped child claimed the parent's pixel"
        );
        ensure!(
            pixel(&mut client, &mut server, boundary, 6, 4) == 0x00EE_1100,
            "{order:?} the InputOnly child blocked the parent's own pixel"
        );

        // The owner of the written pixels reports them: an offset child's
        // DamageNotify is owner-local, not the named parent's (C-79, C-214).
        let (damage_major, _, _) =
            crate::session::extension_identity(&mut client, &mut server, order, b"DAMAGE")
                .expect("DAMAGE present");
        let version = client.roundtrip(
            &mut server,
            &crate::xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        ensure!(
            version[0] == 1,
            "{order:?} the DAMAGE version query answered {}",
            version[1]
        );
        let monitor = client.xid(0x4c);
        client.send_and_pump(
            &mut server,
            &crate::xfixes_damage_wire::damage_create(
                order,
                damage_major,
                monitor,
                boundary_child,
                0,
            ),
        );
        // Drop the monitor's initial report and the creation events so the
        // next DamageNotify belongs to the measured write.
        let reply = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        ensure!(
            reply[0] == 1,
            "{order:?} damage_create answered code {}",
            reply[1]
        );
        while client.has_pending() {
            let _ = client.event();
        }
        fill_rect(&mut client, &mut server, boundary, sweep, (4, 2, 1, 1));
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let event_base = server
            .registry()
            .find_name(b"DAMAGE")
            .and_then(|extension| extension.event_base)
            .expect("DAMAGE event base");
        let mut seen = Vec::new();
        let mut kinds = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            kinds.push(bytes[0]);
            if bytes[0] == event_base {
                seen.push(crate::xfixes_damage_wire::parse_damage_event(order, &bytes));
            }
        }
        ensure!(
            seen.iter().any(|event| {
                event.drawable == boundary_child
                    && event.area.x <= 1
                    && event.area.y <= 1
                    && 1 < event.area.x as i32 + event.area.width as i32
                    && 1 < event.area.y as i32 + event.area.height as i32
            }),
            "{order:?} the child owner's DAMAGE missed its written pixel: {seen:?} kinds {kinds:?} base {event_base}"
        );
        // A write that misses the owner's visible area, and one the GC clip
        // removes entirely, must report nothing for that owner (C-79, C-214).
        fill_rect(&mut client, &mut server, boundary, sweep, (0, 0, 1, 1));
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut stray = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == event_base {
                stray.push(crate::xfixes_damage_wire::parse_damage_event(order, &bytes));
            }
        }
        ensure!(
            !stray.iter().any(|event| event.drawable == boundary_child),
            "{order:?} a write outside the owner reported DAMAGE: {stray:?}"
        );

        let clipped_gc = client.xid(0x4d);
        gc(
            &mut client,
            &mut server,
            clipped_gc,
            boundary,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00CC_5500, 1],
        );
        client.send_and_pump(
            &mut server,
            &crate::drawing_requests::set_clip_rectangles(
                order,
                0,
                clipped_gc,
                0,
                0,
                &[(0, 0, 3, 6)],
            ),
        );
        let reply = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        ensure!(
            reply[0] == 1,
            "{order:?} the clip install answered code {}",
            reply[1]
        );
        while client.has_pending() {
            let _ = client.event();
        }
        let child_before = pixel(&mut client, &mut server, boundary_child, 1, 1);
        fill_rect(
            &mut client,
            &mut server,
            boundary,
            clipped_gc,
            (0, 0, 12, 6),
        );
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut clipped = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == event_base {
                clipped.push(crate::xfixes_damage_wire::parse_damage_event(order, &bytes));
            }
        }
        ensure!(
            !clipped.iter().any(|event| event.drawable == boundary_child),
            "{order:?} a fully clipped write reported DAMAGE: {clipped:?}"
        );
        ensure!(
            pixel(&mut client, &mut server, boundary_child, 1, 1) == child_before,
            "{order:?} a fully clipped write changed the child pixel"
        );

        // TC-336: a line crossing the child reports through the same owner
        // monitor, and a fully clipped arc reports nothing.
        client.send_and_pump(
            &mut server,
            &poly_line(order, boundary, form, &[(0, 2), (11, 2)]),
        );
        let line_sequence = client.sequence();
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut line_reports = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == event_base {
                line_reports.push(crate::xfixes_damage_wire::parse_damage_event(order, &bytes));
            }
        }
        ensure!(
            line_reports
                .iter()
                .any(|event| event.drawable == boundary_child && event.sequence == line_sequence),
            "{order:?} the line's child damage is {line_reports:?} for sequence {line_sequence}"
        );
        // The arc's bounding box and the GC clip intersect (one pixel of the
        // child), but every arc pixel lies outside that clip, so the plan is
        // non-empty while the commit is empty: only a pixel-exact commit can
        // keep DAMAGE silent.
        let arc_clip = client.xid(0x9A);
        gc(
            &mut client,
            &mut server,
            arc_clip,
            boundary,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00AA_0000, 1],
        );
        set_clip(&mut client, &mut server, arc_clip, (0, 0), &[(3, 1, 1, 1)]);
        client.send_and_pump(
            &mut server,
            &core_wire::poly_fill_arcs(
                order,
                boundary,
                arc_clip,
                &[core_wire::ArcSpec {
                    x: 3,
                    y: 1,
                    width: 6,
                    height: 4,
                    angle1: 0,
                    angle2: 90 * 64,
                }],
            ),
        );
        let arc_sequence = client.sequence();
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut arc_reports = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == event_base {
                arc_reports.push(crate::xfixes_damage_wire::parse_damage_event(order, &bytes));
            }
        }
        ensure!(
            !arc_reports
                .iter()
                .any(|event| event.drawable == boundary_child && event.sequence == arc_sequence),
            "{order:?} a fully clipped arc damaged the owner: {arc_reports:?}"
        );

        // The monitor is raw-rectangle based, so drop it before the remaining
        // requests: its reports would otherwise precede their replies.
        client.send_and_pump(
            &mut server,
            &crate::xfixes_damage_wire::damage_destroy(order, damage_major, monitor),
        );
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        while client.has_pending() {
            let _ = client.event();
        }

        // A SHAPE clip on the child bounds its share of the write: the child
        // keeps the shaped-out pixel and the parent takes it instead
        // (C-41, C-214).
        let reset = client.xid(0x4b);
        gc(
            &mut client,
            &mut server,
            reset,
            boundary_child,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x0020_2020],
        );
        fill_rect(
            &mut client,
            &mut server,
            boundary_child,
            reset,
            (0, 0, 6, 4),
        );
        // The query keeps any queued event, so a late DAMAGE report cannot
        // masquerade as the extension reply.
        // PolySegment and PolyRectangle cross the same boundary (C-195,
        // C-198, C-214): the child keeps its own pixel, the parent keeps the
        // part outside it, and the rectangle's inset stays untouched.
        let shape_parent = client.xid(0x50);
        let shape_child = client.xid(0x51);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                shape_parent,
                root,
                0,
                12,
                12,
                6,
                0,
                INPUT_OUTPUT,
                &WindowAttributes {
                    background_pixel: Some(0x0010_1010),
                    ..WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, shape_parent));
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                shape_child,
                shape_parent,
                3,
                1,
                6,
                4,
                0,
                INPUT_OUTPUT,
                &WindowAttributes {
                    background_pixel: Some(0x0020_2020),
                    ..WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, shape_child));
        let line_gc = client.xid(0x52);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                line_gc,
                shape_parent,
                GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
                &[GXCOPY, u32::MAX, 0x00AA_1100, 1],
            ),
        );
        let wide_gc = client.xid(0x53);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                wide_gc,
                shape_parent,
                GC_SUBWINDOW_MODE
                    | GC_FUNCTION
                    | GC_PLANE_MASK
                    | GC_FOREGROUND
                    | GC_LINE_WIDTH
                    | GC_CAP_STYLE,
                &[GXCOPY, u32::MAX, 0x00CC_2200, 2, 3, 1],
            ),
        );
        // PolySegment uses the same thin-line routing as PolyLine, so on a
        // fresh parent/child pair the segment must land on the child's own
        // pixels (C-198, C-214). The shared fixture above is occluded on
        // purpose, so this probe gets a parent of its own.
        let segment_parent = client.xid(0x90);
        let segment_child = client.xid(0x91);
        let segment_root = client.root;
        window(
            &mut client,
            &mut server,
            segment_parent,
            segment_root,
            20,
            20,
            12,
            6,
            0,
            0x0033_4455,
        );
        window(
            &mut client,
            &mut server,
            segment_child,
            segment_parent,
            3,
            1,
            6,
            4,
            0,
            0x0055_6677,
        );
        let mut segment = Raw::new()
            .u8(66)
            .u8(0)
            .u16(order, 5)
            .u32(order, segment_parent)
            .u32(order, line_gc);
        segment = segment
            .i16(order, 0)
            .i16(order, 3)
            .i16(order, 11)
            .i16(order, 3);
        client.send_and_pump(&mut server, &segment.done());
        ensure!(
            pixel(&mut client, &mut server, segment_child, 0, 2) == 0x00AA_1100,
            "{order:?} PolySegment missed the child pixel"
        );
        ensure!(
            pixel(&mut client, &mut server, segment_parent, 1, 3) == 0x00AA_1100,
            "{order:?} PolySegment missed the parent pixel outside the child"
        );
        let mut line = Raw::new()
            .u8(65)
            .u8(0)
            .u16(order, 5)
            .u32(order, segment_parent)
            .u32(order, line_gc);
        line = line
            .i16(order, 0)
            .i16(order, 4)
            .i16(order, 11)
            .i16(order, 4);
        client.send_and_pump(&mut server, &line.done());
        ensure!(
            pixel(&mut client, &mut server, segment_child, 0, 3) == 0x00AA_1100,
            "{order:?} PolyLine missed the child pixel"
        );
        let mut ring = Raw::new()
            .u8(67)
            .u8(0)
            .u16(order, 5)
            .u32(order, shape_parent)
            .u32(order, wide_gc);
        ring = ring.i16(order, 4).i16(order, 1).u16(order, 4).u16(order, 3);
        client.send_and_pump(&mut server, &ring.done());
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut diag = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            diag.push(bytes[0]);
        }
        let mut line = Raw::new()
            .u8(65)
            .u8(0)
            .u16(order, 5)
            .u32(order, shape_parent)
            .u32(order, line_gc);
        line = line
            .i16(order, 0)
            .i16(order, 4)
            .i16(order, 11)
            .i16(order, 4);
        client.send_and_pump(&mut server, &line.done());
        eprintln!(
            "DIAG c00={:#08x} c12={:#08x} c22={:#08x} p03={:#08x} p13={:#08x}",
            pixel(&mut client, &mut server, shape_child, 0, 2),
            pixel(&mut client, &mut server, shape_child, 1, 2),
            pixel(&mut client, &mut server, shape_child, 2, 2),
            pixel(&mut client, &mut server, shape_parent, 0, 3),
            pixel(&mut client, &mut server, shape_parent, 1, 3)
        );
        let ring_pixel = pixel(&mut client, &mut server, shape_child, 1, 0);
        let ring_parent = pixel(&mut client, &mut server, shape_parent, 4, 1);
        ensure!(
            ring_pixel == 0x00CC_2200,
            "{order:?} PolyRectangle missed the child pixel ({ring_pixel:#x}, parent {ring_parent:#x})"
        );
        ensure!(
            pixel(&mut client, &mut server, shape_child, 2, 1) == 0x0020_2020,
            "{order:?} PolyRectangle painted its inset"
        );
        let shape_reply = client.roundtrip_reply(
            &mut server,
            &crate::session::query_extension_request(order, b"SHAPE"),
        );
        ensure!(
            shape_reply[0] == 1 && shape_reply[8] == 1,
            "{order:?} SHAPE is absent"
        );
        let shape_major = shape_reply[9];
        client.send_and_pump(
            &mut server,
            &crate::shape_wire::rectangles(
                order,
                shape_major,
                0,
                0,
                0,
                boundary_child,
                0,
                0,
                &[crate::shape_wire::rect(0, 0, 1, 1)],
            ),
        );
        let extents = client.roundtrip(
            &mut server,
            &crate::shape_wire::query_extents(order, shape_major, boundary_child),
        );
        let extents = crate::shape_wire::parse_extents(order, &extents);
        ensure!(
            extents.bounding.width == 1 && extents.bounding.height == 1,
            "{order:?} the child bounding shape is {:?}",
            (
                extents.bounding.x,
                extents.bounding.y,
                extents.bounding.width,
                extents.bounding.height
            )
        );
        fill_rect(&mut client, &mut server, boundary, sweep, (0, 0, 12, 6));
        ensure!(
            pixel(&mut client, &mut server, boundary_child, 0, 0) == 0x00EE_1100,
            "{order:?} the SHAPE-inside child pixel was not painted"
        );
        let excluded_child = pixel(&mut client, &mut server, boundary_child, 4, 3);
        let excluded_parent = pixel(&mut client, &mut server, boundary, 7, 4);
        ensure!(
            excluded_child != 0x00EE_1100 && excluded_parent == 0x00EE_1100,
            "{order:?} the SHAPE-excluded pixel stayed with the child (child {excluded_child:#x}, parent {excluded_parent:#x})"
        );
    }
    Ok(())
}

/// TC-337/TC-338: `CopyArea` reads visible inferior pixels on the source side
/// and writes them on the destination side; the clip only crops the
/// destination (C-146–C-148, C-214).
pub fn copy_area__subwindow_mode_applies_to_each_operand() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // The copy's descendant damage is observed on the same commit, so the
        // profile carries DAMAGE.
        let mut server = crate::session::server_with_extensions_embedded(
            xserver_core::ENABLED_XFIXES_DAMAGE,
            false,
        );
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let parent = client.xid(1);
        let child = client.xid(2);
        let grandchild = client.xid(3);
        let cover = client.xid(4);
        window(&mut client, &mut server, parent, root, 0, 0, 8, 2, 0, 0);
        window(&mut client, &mut server, child, parent, 1, 0, 4, 2, 0, 0);
        window(
            &mut client,
            &mut server,
            grandchild,
            child,
            1,
            0,
            2,
            2,
            0,
            0,
        );
        // A later root child sits above the parent and obscures x=5–6.
        window(
            &mut client,
            &mut server,
            cover,
            root,
            5,
            0,
            2,
            2,
            0,
            0x0055_5555,
        );

        let paint = client.xid(5);
        gc(
            &mut client,
            &mut server,
            paint,
            parent,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x10],
        );
        fill_rect(&mut client, &mut server, parent, paint, (0, 0, 1, 2));
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, paint, GC_FOREGROUND, &[0x20]),
        );
        fill_rect(&mut client, &mut server, child, paint, (0, 0, 4, 2));
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, paint, GC_FOREGROUND, &[0x30]),
        );
        fill_rect(&mut client, &mut server, grandchild, paint, (0, 0, 2, 2));
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, paint, GC_FOREGROUND, &[0x55]),
        );
        fill_rect(&mut client, &mut server, cover, paint, (0, 0, 2, 2));

        let destination = client.xid(6);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, destination, client.root, 8, 2),
        );
        let sentinel = client.xid(7);
        gc(
            &mut client,
            &mut server,
            sentinel,
            destination,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x99],
        );
        fill_rect(
            &mut client,
            &mut server,
            destination,
            sentinel,
            (0, 0, 8, 2),
        );

        let include = client.xid(8);
        gc(
            &mut client,
            &mut server,
            include,
            parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_GRAPHICS_EXPOSURES,
            &[GXCOPY, u32::MAX, 1, 0],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, parent, destination, include, 0, 0, 0, 0, 6, 1),
        );
        for (x, expected) in [0x10u32, 0x20, 0x30, 0x30, 0x20, 0x99]
            .into_iter()
            .enumerate()
        {
            let actual = pixel(&mut client, &mut server, destination, x as i16, 0);
            ensure!(
                actual == expected,
                "{order:?} IncludeInferiors source x={x} read {actual:#x}"
            );
        }

        // ClipByChildren reads only the parent's own pixels; the child area
        // and the obscured pixel stay the sentinel (C-160, C-214).
        let clipped = client.xid(9);
        gc(
            &mut client,
            &mut server,
            clipped,
            parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_GRAPHICS_EXPOSURES,
            &[GXCOPY, u32::MAX, 0, 0],
        );
        fill_rect(
            &mut client,
            &mut server,
            destination,
            sentinel,
            (0, 0, 8, 2),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, parent, destination, clipped, 0, 0, 0, 0, 6, 1),
        );
        for x in 1..6i16 {
            let actual = pixel(&mut client, &mut server, destination, x, 0);
            ensure!(
                actual == 0x99,
                "{order:?} ClipByChildren source x={x} read {actual:#x}"
            );
        }
        ensure!(
            pixel(&mut client, &mut server, destination, 0, 0) == 0x10,
            "{order:?} ClipByChildren lost the parent's own pixel"
        );

        // Destination side: a pixmap pattern only reaches the visible
        // pixels under IncludeInferiors.
        let pattern = client.xid(10);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, pattern, client.root, 8, 1),
        );
        let pattern_gc = client.xid(11);
        gc(
            &mut client,
            &mut server,
            pattern_gc,
            pattern,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x40],
        );
        fill_rect(&mut client, &mut server, pattern, pattern_gc, (0, 0, 8, 1));
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, pattern, parent, include, 0, 0, 0, 0, 8, 1),
        );
        ensure!(
            pixel(&mut client, &mut server, grandchild, 0, 0) == 0x40,
            "{order:?} the destination copy skipped the grandchild"
        );
        ensure!(
            pixel(&mut client, &mut server, child, 3, 0) == 0x40,
            "{order:?} the destination copy skipped the child"
        );
        ensure!(
            pixel(&mut client, &mut server, parent, 0, 0) == 0x40,
            "{order:?} the destination copy skipped the parent"
        );
        // The sibling-covered destination pixel is not part of the write.
        ensure!(
            pixel(&mut client, &mut server, parent, 6, 0) == 0,
            "{order:?} the destination copy wrote the sibling-covered pixel"
        );

        // A GC clip crops only the destination, and the source stays readable
        // at its own offset: the pattern holds a distinct value per column, so
        // applying the destination clip to the source, or swapping the two
        // origins, changes the expected pixel.
        let columns = client.xid(0x30);
        gc(
            &mut client,
            &mut server,
            columns,
            pattern,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x40],
        );
        for column in 0..8i16 {
            client.send_and_pump(
                &mut server,
                &core_wire::change_gc(order, columns, GC_FOREGROUND, &[0x40 + column as u32]),
            );
            fill_rect(
                &mut client,
                &mut server,
                pattern,
                columns,
                (column, 0, 1, 1),
            );
        }
        set_clip(&mut client, &mut server, include, (0, 0), &[(2, 0, 1, 1)]);
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, pattern, parent, include, 3, 0, 0, 0, 4, 1),
        );
        ensure!(
            pixel(&mut client, &mut server, child, 1, 0) == 0x45,
            "{order:?} the clipped copy read the wrong source column"
        );
        ensure!(
            pixel(&mut client, &mut server, parent, 4, 0) == 0x40,
            "{order:?} the clipped copy wrote outside the clip"
        );

        // C-148: a window source reports its holes, reports NoExposure when it
        // has none, and respects the GC's `GraphicsExposures` bit (C-146).
        // `parent` already carries a sibling above root x=5..6, so a copy of
        // its first row has exactly those two holes.
        let exposure_dst = client.xid(0x61);
        window(
            &mut client,
            &mut server,
            exposure_dst,
            root,
            0,
            8,
            8,
            1,
            0,
            0x33,
        );
        let hole_gc = client.xid(0x63);
        gc(
            &mut client,
            &mut server,
            hole_gc,
            exposure_dst,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_GRAPHICS_EXPOSURES,
            &[GXCOPY, u32::MAX, 1, 1],
        );
        // Seed the two hole positions with a value the destination background
        // never has, so a skipped background fill is visible instead of
        // reading the pre-existing background.
        let seed = client.xid(0xA0);
        gc(
            &mut client,
            &mut server,
            seed,
            exposure_dst,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x99],
        );
        fill_rect(&mut client, &mut server, exposure_dst, seed, (5, 0, 1, 1));
        fill_rect(&mut client, &mut server, exposure_dst, seed, (6, 0, 1, 1));
        ensure!(
            pixel(&mut client, &mut server, exposure_dst, 5, 0) == 0x99
                && pixel(&mut client, &mut server, exposure_dst, 6, 0) == 0x99,
            "{order:?} the hole seeds did not land"
        );
        let source_visible = pixel(&mut client, &mut server, parent, 0, 0);
        // Drain the creation events so only the measured request reports.
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        while client.has_pending() {
            let _ = client.event();
        }
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, parent, exposure_dst, hole_gc, 0, 0, 0, 0, 8, 1),
        );
        let copy_sequence = client.sequence();
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut reports = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == 13 || bytes[0] == 14 {
                reports.push(bytes);
            }
        }
        let mut holes = 0u32;
        let mut no_exposure = false;
        let mut exposed = Vec::new();
        for bytes in &reports {
            if bytes[0] == 14 {
                no_exposure = true;
            } else {
                let exposure = core_wire::parse_graphics_exposure(order, bytes);
                ensure!(
                    exposure.drawable == exposure_dst
                        && exposure.major == 62
                        && exposure.minor == 0
                        && exposure.sequence == copy_sequence
                        && exposure.y == 0
                        && exposure.x >= 5
                        && exposure.x + i16::try_from(exposure.width).unwrap_or(0) <= 7,
                    "{order:?} the hole exposure is {exposure:?} for sequence {copy_sequence}"
                );
                holes += u32::from(exposure.width) * u32::from(exposure.height);
                exposed.push(exposure);
            }
        }
        // A rectangle report counts the reports still queued behind it, and the
        // last one carries zero (GraphicsExpose convention, C-148).
        for (index, exposure) in exposed.iter().enumerate() {
            ensure!(
                usize::from(exposure.count) == exposed.len() - 1 - index,
                "{order:?} exposure {index}/{} carries count {}",
                exposed.len(),
                exposure.count
            );
        }
        // The destination's solid background fills the hole, while a visible
        // destination pixel takes the source value (C-148).
        ensure!(
            pixel(&mut client, &mut server, exposure_dst, 5, 0) == 0x33,
            "{order:?} the solid background did not fill the hole"
        );
        ensure!(
            pixel(&mut client, &mut server, exposure_dst, 0, 0) == source_visible
                && source_visible != 0x33,
            "{order:?} the copy did not write the exact source value {source_visible:#x} (read {:#x})",
            pixel(&mut client, &mut server, exposure_dst, 0, 0)
        );
        ensure!(
            pixel(&mut client, &mut server, exposure_dst, 6, 0) == 0x33,
            "{order:?} the second hole pixel is {:#x}, not the background",
            pixel(&mut client, &mut server, exposure_dst, 6, 0)
        );
        ensure!(
            holes == 2 && !no_exposure,
            "{order:?} a two-pixel source hole produced {holes} exposed pixels, no-exposure={no_exposure} (dst x5 {:#x}, x0 {:#x})",
            pixel(&mut client, &mut server, exposure_dst, 5, 0),
            pixel(&mut client, &mut server, exposure_dst, 0, 0)
        );

        // A copy whose source row is fully visible reports `NoExposure` once.
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        while client.has_pending() {
            let _ = client.event();
        }
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, parent, exposure_dst, hole_gc, 0, 0, 0, 0, 5, 1),
        );
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut kinds = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == 13 || bytes[0] == 14 {
                kinds.push(bytes[0]);
            }
        }
        ensure!(
            kinds == [14],
            "{order:?} the hole-free copy reported {kinds:?}"
        );

        // Turning the GC bit off silences both reports without changing the
        // pixels: the same copy still leaves the destination row written.
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, hole_gc, GC_GRAPHICS_EXPOSURES, &[0]),
        );
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        while client.has_pending() {
            let _ = client.event();
        }
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, parent, exposure_dst, hole_gc, 0, 0, 0, 0, 8, 1),
        );
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut kinds = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == 13 || bytes[0] == 14 {
                kinds.push(bytes[0]);
            }
        }
        ensure!(
            kinds.is_empty(),
            "{order:?} a disabled exposure bit still reported {kinds:?}"
        );

        // C-160: an overlapping self-copy reads the pixels as they were before
        // the copy, so a column shifts onto its own previous value.
        // C-160: an overlapping self-copy reads the pixels as they were before
        // the copy, so a column shifts onto its own previous value. The
        // requests below avoid the reply helpers, because a mapped window's
        // VisibilityNotify would otherwise precede their replies.
        let snap = client.xid(0x64);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                snap,
                root,
                0,
                10,
                4,
                1,
                0,
                INPUT_OUTPUT,
                &WindowAttributes {
                    background_pixel: Some(0),
                    ..WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(&mut server, &core_wire::map_window(order, snap));
        let snap_gc = client.xid(0x65);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                snap_gc,
                snap,
                GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
                &[GXCOPY, u32::MAX, 0x11],
            ),
        );
        for (column, value) in [(0i16, 0x11u32), (1, 0x22), (2, 0x33), (3, 0x44)] {
            if column > 0 {
                client.send_and_pump(
                    &mut server,
                    &core_wire::change_gc(order, snap_gc, GC_FOREGROUND, &[value]),
                );
            }
            client.send_and_pump(
                &mut server,
                &core_wire::poly_fill_rectangles(client.order, snap, snap_gc, &[(column, 0, 1, 1)]),
            );
        }
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, snap, snap, snap_gc, 0, 0, 1, 0, 3, 1),
        );
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        while client.has_pending() {
            let _ = client.event();
        }
        ensure!(
            pixel(&mut client, &mut server, snap, 1, 0) == 0x11
                && pixel(&mut client, &mut server, snap, 2, 0) == 0x22
                && pixel(&mut client, &mut server, snap, 3, 0) == 0x33,
            "{order:?} an overlapping self-copy did not keep the pre-copy row"
        );

        // The same snapshot rule with `IncludeInferiors` over a real child:
        // the source reads the child's pixels and the destination writes into
        // them, both from the pre-copy state (C-160, C-214).
        let include_target = client.xid(0x70);
        let include_child = client.xid(0x71);
        window(
            &mut client,
            &mut server,
            include_target,
            root,
            0,
            12,
            4,
            1,
            0,
            0,
        );
        window(
            &mut client,
            &mut server,
            include_child,
            include_target,
            1,
            0,
            2,
            1,
            0,
            0x77,
        );
        let include_target_gc = client.xid(0x72);
        gc(
            &mut client,
            &mut server,
            include_target_gc,
            include_target,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x11],
        );
        for (column, value) in [(0i16, 0x11u32), (1, 0x22), (2, 0x33), (3, 0x44)] {
            if column > 0 {
                client.send_and_pump(
                    &mut server,
                    &core_wire::change_gc(order, include_target_gc, GC_FOREGROUND, &[value]),
                );
            }
            client.send_and_pump(
                &mut server,
                &core_wire::poly_fill_rectangles(
                    client.order,
                    include_target,
                    include_target_gc,
                    &[(column, 0, 1, 1)],
                ),
            );
        }
        let include_child_gc = client.xid(0x73);
        gc(
            &mut client,
            &mut server,
            include_child_gc,
            include_child,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x77],
        );
        fill_rect(
            &mut client,
            &mut server,
            include_child,
            include_child_gc,
            (0, 0, 1, 1),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, include_child_gc, GC_FOREGROUND, &[0x88]),
        );
        fill_rect(
            &mut client,
            &mut server,
            include_child,
            include_child_gc,
            (1, 0, 1, 1),
        );
        let include_copy = client.xid(0x74);
        gc(
            &mut client,
            &mut server,
            include_copy,
            include_target,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0, 1],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(
                order,
                include_target,
                include_target,
                include_copy,
                0,
                0,
                1,
                0,
                3,
                1,
            ),
        );
        client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        while client.has_pending() {
            let _ = client.event();
        }
        ensure!(
            pixel(&mut client, &mut server, include_child, 0, 0) == 0x11
                && pixel(&mut client, &mut server, include_child, 1, 0) == 0x77
                && pixel(&mut client, &mut server, include_target, 3, 0) == 0x88,
            "{order:?} an include-mode self-copy over a child read or wrote the wrong pixels (child {:#x}/{:#x}, parent {:#x})",
            pixel(&mut client, &mut server, include_child, 0, 0),
            pixel(&mut client, &mut server, include_child, 1, 0),
            pixel(&mut client, &mut server, include_target, 3, 0)
        );

        // TC-337: the copy's own descendant reports local damage. A monitor is
        // attached to the written child, and the report must name this copy's
        // sequence and the monitor itself.
        let (damage_major, damage_event, _) =
            crate::session::extension_identity(&mut client, &mut server, order, b"DAMAGE")
                .expect("DAMAGE present");
        let version = client.roundtrip(
            &mut server,
            &crate::xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        ensure!(
            version[0] == 1,
            "{order:?} the DAMAGE version query answered {}",
            version[1]
        );
        let copy_monitor = client.xid(0xA1);
        client.send_and_pump(
            &mut server,
            &crate::xfixes_damage_wire::damage_create(order, damage_major, copy_monitor, child, 0),
        );
        let reply = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        ensure!(
            reply[0] == 1,
            "{order:?} damage_create answered code {}",
            reply[1]
        );
        while client.has_pending() {
            let _ = client.event();
        }
        // The include-mode copy fills the child's pixels from the parent's.
        let copy_src = client.xid(0xA2);
        gc(
            &mut client,
            &mut server,
            copy_src,
            parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00E0_0000, 1],
        );
        fill_rect(&mut client, &mut server, parent, copy_src, (0, 0, 1, 1));
        let child_box = |client: &mut Client, server: &mut Server| -> Vec<Vec<u32>> {
            (0..2)
                .map(|y| {
                    (0..4)
                        .map(|x| pixel(client, server, child, x as i16, y as i16))
                        .collect()
                })
                .collect()
        };
        let child_before_copy = child_box(&mut client, &mut server);
        // A dedicated include GC: the shared one still carries an earlier clip.
        let copy_inc = client.xid(0xA7);
        gc(
            &mut client,
            &mut server,
            copy_inc,
            parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00E0_0000, 1],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, parent, parent, copy_inc, 0, 0, 1, 0, 4, 1),
        );
        let copy_sequence = client.sequence();
        let reply = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        ensure!(
            reply[0] == 1,
            "{order:?} the damage copy answered code {}",
            reply[1]
        );
        let mut child_reports = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == damage_event {
                child_reports.push(crate::xfixes_damage_wire::parse_damage_event(order, &bytes));
            }
        }
        let matched: Vec<&crate::xfixes_damage_wire::DamageEvent> = child_reports
            .iter()
            .filter(|event| {
                event.drawable == child
                    && event.sequence == copy_sequence
                    && event.damage == copy_monitor
            })
            .collect();
        ensure!(
            !matched.is_empty(),
            "{order:?} the copy's child damage is {child_reports:?} for sequence {copy_sequence}"
        );
        // The report is owner-local: every area must sit inside the child's
        // own 4x2 box, and the copied column must be one of them. Reporting in
        // the parent's coordinates would land at x=2..5.
        let mut child_local = Vec::new();
        for event in &matched {
            let (x, y) = (i32::from(event.area.x), i32::from(event.area.y));
            let width = i32::from(event.area.width);
            let height = i32::from(event.area.height);
            ensure!(
                x >= 0 && y >= 0 && x + width <= 4 && y + height <= 2,
                "{order:?} the copy damage {event:?} is not child-local"
            );
            for py in y..y + height {
                for px in x..x + width {
                    child_local.push((px, py));
                }
            }
        }
        // The reports must cover every child-local pixel this copy actually
        // changed, whatever grouping the server chose.
        let changed_before = &child_before_copy;
        let changed_after = child_box(&mut client, &mut server);
        let mut changed = Vec::new();
        for (y, (before_row, after_row)) in
            changed_before.iter().zip(changed_after.iter()).enumerate()
        {
            for (x, (before, after)) in before_row.iter().zip(after_row.iter()).enumerate() {
                // The grandchild covers the child's (1..3, 0..2); a pixel
                // there belongs to the grandchild's storage, not the child's.
                let grandchild_area = (1..3).contains(&x) && (0..2).contains(&y);
                if before != after && !grandchild_area {
                    changed.push((x as i32, y as i32));
                }
            }
        }
        ensure!(
            !changed.is_empty(),
            "{order:?} the copy changed no child pixel, so the damage check is vacuous"
        );
        for point in &changed {
            ensure!(
                child_local.contains(point),
                "{order:?} the copy damage {child_local:?} misses the written point {point:?}"
            );
        }

        // TC-338/C-148: the same source row in both modes reports hole ranges
        // that differ exactly by the pixels the include mode reaches through
        // its child, and every report carries major, minor, sequence and the
        // queued count.
        let holes = |client: &mut Client,
                     server: &mut Server,
                     sequence: u16,
                     label: &str|
         -> Result<(u32, Vec<crate::core_wire::GraphicsExposure>), String> {
            let root = client.root;
            let reply = client.roundtrip_reply(server, &core_wire::get_geometry(order, root));
            ensure!(reply[0] == 1, "{label}: sync answered {}", reply[1]);
            let mut exposed = Vec::new();
            while client.has_pending() {
                let bytes = client.event();
                if bytes[0] == 13 {
                    let exposure = core_wire::parse_graphics_exposure(order, &bytes);
                    ensure!(
                        exposure.drawable != 0
                            && exposure.major == 62
                            && exposure.minor == 0
                            && exposure.sequence == sequence,
                        "{label}: exposure {exposure:?} for sequence {sequence}"
                    );
                    exposed.push(exposure);
                } else if bytes[0] == 14 {
                    ensure!(false, "{label}: the copy answered NoExposure");
                }
            }
            for (index, exposure) in exposed.iter().enumerate() {
                ensure!(
                    usize::from(exposure.count) == exposed.len() - 1 - index,
                    "{label}: exposure {index}/{} carries count {}",
                    exposed.len(),
                    exposure.count
                );
            }
            let area = exposed
                .iter()
                .map(|exposure| u32::from(exposure.width) * u32::from(exposure.height))
                .sum();
            Ok((area, exposed))
        };
        let dst_cc = client.xid(0xA3);
        let dst_inc = client.xid(0xA4);
        for id in [dst_cc, dst_inc] {
            window(&mut client, &mut server, id, root, 0, 4, 8, 1, 0, 0x33);
        }
        let expose_cc = client.xid(0xA5);
        gc(
            &mut client,
            &mut server,
            expose_cc,
            dst_cc,
            GC_FUNCTION | GC_PLANE_MASK | GC_GRAPHICS_EXPOSURES,
            &[GXCOPY, u32::MAX, 1],
        );
        let expose_inc = client.xid(0xA6);
        gc(
            &mut client,
            &mut server,
            expose_inc,
            dst_inc,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_GRAPHICS_EXPOSURES,
            &[GXCOPY, u32::MAX, 1, 1],
        );
        for id in [dst_cc, dst_inc] {
            let _ = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, id));
        }
        while client.has_pending() {
            let _ = client.event();
        }
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, parent, dst_cc, expose_cc, 0, 0, 0, 0, 6, 1),
        );
        let cc_sequence = client.sequence();
        let (cc_area, cc_exposures) =
            holes(&mut client, &mut server, cc_sequence, "clip-by-children")?;
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, parent, dst_inc, expose_inc, 0, 0, 0, 0, 6, 1),
        );
        let inc_sequence = client.sequence();
        let (inc_area, inc_exposures) =
            holes(&mut client, &mut server, inc_sequence, "include-inferiors")?;
        // Pixel-exact holes on the same six-pixel source row: the include copy
        // reaches the four pixels its child covers and reports only the
        // obscured column, while the default mode reports those four plus the
        // obscured one. Every packet must name its own destination.
        let mut inc_columns: Vec<i16> = Vec::new();
        for exposure in &inc_exposures {
            ensure!(
                exposure.drawable == dst_inc,
                "{order:?} an include hole names {:#x}, not {:#x}",
                exposure.drawable,
                dst_inc
            );
            for step in 0..exposure.width {
                inc_columns.push(exposure.x + step as i16);
            }
        }
        inc_columns.sort_unstable();
        for exposure in &inc_exposures {
            ensure!(
                exposure.y == 0 && exposure.height == 1,
                "{order:?} an include hole is not on the copied row: {exposure:?}"
            );
        }
        ensure!(
            inc_columns == vec![5] && inc_area == 1,
            "{order:?} the include copy reported holes at {inc_columns:?} ({inc_area} pixels): {inc_exposures:?}"
        );
        let mut cc_columns: Vec<i16> = Vec::new();
        for exposure in &cc_exposures {
            ensure!(
                exposure.drawable == dst_cc,
                "{order:?} a clip-by-children hole names {:#x}, not {:#x}",
                exposure.drawable,
                dst_cc
            );
            for step in 0..exposure.width {
                cc_columns.push(exposure.x + step as i16);
            }
        }
        cc_columns.sort_unstable();
        cc_columns.dedup();
        for exposure in &cc_exposures {
            ensure!(
                exposure.y == 0 && exposure.height == 1,
                "{order:?} a clip-by-children hole is not on the copied row: {exposure:?}"
            );
        }
        ensure!(
            cc_columns == vec![1, 2, 3, 4, 5] && cc_area == 5,
            "{order:?} the clip-by-children copy reported holes at {cc_columns:?} ({cc_area} pixels): {cc_exposures:?}"
        );
    }
    Ok(())
}

/// TC-339: the signed GC origin moves an installed destination clip and is
/// inert without one (C-147, C-201, C-214).
pub fn clip_origin__shifts_only_an_installed_destination_clip() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let target = client.xid(1);
        window(&mut client, &mut server, target, root, 0, 0, 8, 8, 0, 0);
        let clear = client.xid(2);
        gc(
            &mut client,
            &mut server,
            clear,
            target,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0],
        );
        let gc_id = client.xid(3);
        gc(
            &mut client,
            &mut server,
            gc_id,
            target,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0xAA],
        );

        set_clip(&mut client, &mut server, gc_id, (0, 0), &[(2, 3, 2, 2)]);
        fill_rect(&mut client, &mut server, target, clear, (0, 0, 8, 8));
        fill_rect(&mut client, &mut server, target, gc_id, (0, 0, 8, 8));
        ensure!(
            pixel(&mut client, &mut server, target, 2, 3) == 0xAA,
            "{order:?} the installed clip did not cover its origin"
        );
        ensure!(
            pixel(&mut client, &mut server, target, 1, 3) == 0,
            "{order:?} the installed clip covered outside its shape"
        );

        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc_id, GC_CLIP_ORIGIN_X, &[0x0002_FFFF]),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} ChangeGC origin X answered"
        );
        fill_rect(&mut client, &mut server, target, clear, (0, 0, 8, 8));
        fill_rect(&mut client, &mut server, target, gc_id, (0, 0, 8, 8));
        ensure!(
            pixel(&mut client, &mut server, target, 1, 3) == 0xAA,
            "{order:?} origin X did not move the clip"
        );
        ensure!(
            pixel(&mut client, &mut server, target, 3, 3) == 0,
            "{order:?} origin X did not keep the clip shape"
        );

        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc_id, GC_CLIP_ORIGIN_Y, &[0x0001_FFFE]),
        );
        fill_rect(&mut client, &mut server, target, clear, (0, 0, 8, 8));
        fill_rect(&mut client, &mut server, target, gc_id, (0, 0, 8, 8));
        ensure!(
            pixel(&mut client, &mut server, target, 1, 1) == 0xAA,
            "{order:?} origin Y did not move the clip"
        );
        ensure!(
            pixel(&mut client, &mut server, target, 2, 2) == 0xAA,
            "{order:?} origin Y lost the second column"
        );
        ensure!(
            pixel(&mut client, &mut server, target, 1, 3) == 0,
            "{order:?} origin Y did not move the clip up"
        );

        // Clearing the clip with a nonzero origin in the same mask leaves no
        // clip to shift; the fill covers the drawable.
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc_id, GC_CLIP_MASK | GC_CLIP_ORIGIN_X, &[0x0005, 0]),
        );
        fill_rect(&mut client, &mut server, target, clear, (0, 0, 8, 8));
        fill_rect(&mut client, &mut server, target, gc_id, (0, 0, 8, 8));
        ensure!(
            pixel(&mut client, &mut server, target, 0, 0) == 0xAA,
            "{order:?} the cleared clip still bound the fill"
        );
        ensure!(
            pixel(&mut client, &mut server, target, 7, 7) == 0xAA,
            "{order:?} the cleared clip did not cover the drawable"
        );

        // Both origins at once move the installed 2x2 clip by (-1, -2). The
        // high slot halves are noise that is neither the signed low half nor
        // its sign extension, so a whole-slot read lands the clip far away and
        // leaves the drawable empty (C-201, C-214).
        set_clip(&mut client, &mut server, gc_id, (0, 0), &[(2, 3, 2, 2)]);
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(
                order,
                gc_id,
                GC_CLIP_ORIGIN_X | GC_CLIP_ORIGIN_Y,
                &[0x0003_FFFF, 0x0004_FFFE],
            ),
        );
        fill_rect(&mut client, &mut server, target, clear, (0, 0, 8, 8));
        fill_rect(&mut client, &mut server, target, gc_id, (0, 0, 8, 8));
        for (x, y) in [(1, 1), (2, 1), (1, 2), (2, 2)] {
            ensure!(
                pixel(&mut client, &mut server, target, x, y) == 0xAA,
                "{order:?} a two-axis origin missed clip pixel ({x},{y})"
            );
        }
        for (x, y) in [(0, 0), (3, 1), (1, 0), (2, 3), (3, 2), (0, 1), (7, 7)] {
            ensure!(
                pixel(&mut client, &mut server, target, x, y) == 0,
                "{order:?} the moved clip painted ({x},{y}) outside its shape"
            );
        }

        // Without a clip the same origins are inert (C-201).
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc_id, GC_CLIP_MASK, &[0]),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(
                order,
                gc_id,
                GC_CLIP_ORIGIN_X | GC_CLIP_ORIGIN_Y,
                &[0xFFFF_FFF0, 0xFFFF_FFF0],
            ),
        );
        fill_rect(&mut client, &mut server, target, clear, (0, 0, 8, 8));
        fill_rect(&mut client, &mut server, target, gc_id, (0, 0, 8, 8));
        ensure!(
            pixel(&mut client, &mut server, target, 0, 0) == 0xAA
                && pixel(&mut client, &mut server, target, 7, 7) == 0xAA,
            "{order:?} an origin without a clip changed the coverage"
        );

        // An empty clip suppresses output.
        set_clip(&mut client, &mut server, gc_id, (0, 0), &[]);
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc_id, GC_FOREGROUND, &[0x55]),
        );
        fill_rect(&mut client, &mut server, target, gc_id, (0, 0, 8, 8));
        ensure!(
            pixel(&mut client, &mut server, target, 0, 0) == 0xAA,
            "{order:?} an empty clip let the fill through"
        );

        // A clip installed on the destination crops the inferior's pixels
        // too, and a high-bit origin moves it out of range (C-147, C-201,
        // C-214).
        let parent = client.xid(0x20);
        let child = client.xid(0x21);
        window(&mut client, &mut server, parent, root, 0, 0, 8, 4, 0, 0);
        window(&mut client, &mut server, child, parent, 2, 0, 4, 4, 0, 0);
        let include = client.xid(0x22);
        gc(
            &mut client,
            &mut server,
            include,
            parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x77, 1],
        );
        set_clip(&mut client, &mut server, include, (0, 0), &[(3, 0, 1, 4)]);
        fill_rect(&mut client, &mut server, parent, include, (0, 0, 8, 4));
        ensure!(
            pixel(&mut client, &mut server, child, 1, 0) == 0x77,
            "{order:?} the destination clip missed the child pixel"
        );
        ensure!(
            pixel(&mut client, &mut server, child, 0, 0) == 0,
            "{order:?} the destination clip did not crop the child"
        );
        ensure!(
            pixel(&mut client, &mut server, parent, 7, 0) == 0,
            "{order:?} the destination clip did not crop the parent"
        );
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(
                order,
                include,
                GC_CLIP_ORIGIN_X | GC_FOREGROUND,
                &[0xFFFF_8000, 0x66],
            ),
        );
        fill_rect(&mut client, &mut server, parent, include, (0, 0, 8, 4));
        ensure!(
            pixel(&mut client, &mut server, child, 1, 0) == 0x77,
            "{order:?} a high-bit origin did not move the clip"
        );
    }

    Ok(())
}

/// CopyArea whose IncludeInferiors destination reaches many not-yet-retained
/// border pixels of a child: the preflight refuses the whole copy before any
/// pixel changes, without owner damage and without spending budget (C-25,
/// C-146, C-214).
pub fn copy_area__refused_border_budget_leaves_the_ledger_alone() -> Result<(), String> {
    use xserver_core::{ExtensionRegistry, ServerConfig};

    for order in [Order::Le, Order::Be] {
        let descriptors = xserver_core::profile::select(xserver_core::ENABLED_XFIXES_DAMAGE)
            .expect("damage selection");
        let mut registry = ExtensionRegistry::new();
        for descriptor in descriptors {
            registry.register(descriptor).expect("complete descriptor");
        }
        // Root pixels are charged at startup; the remainder is far below the
        // 5 632 bytes the child's 352 border pixels would need, yet far above
        // what the two windows and three GCs cost.
        let mut config = ServerConfig::new(crate::session::COOKIE);
        config.registry = registry;
        config.embedded = false;
        config.limits.max_pixmap_bytes = 640 * 480 * 4 + 8_000;
        let mut server = Server::new(config).expect("budget profile");
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let parent = client.xid(0xC0);
        let child = client.xid(0xC1);
        for (id, parent_id, x, y, width, height, border) in [
            (parent, root, 0, 0, 30, 30, 0u16),
            (child, parent, 2, 2, 4, 2, 8),
        ] {
            client.send_and_pump(
                &mut server,
                &core_wire::create_window(
                    order,
                    id,
                    parent_id,
                    x,
                    y,
                    width,
                    height,
                    border,
                    INPUT_OUTPUT,
                    &WindowAttributes {
                        background_pixel: Some(0),
                        border_pixel: Some(0),
                        ..WindowAttributes::default()
                    },
                ),
            );
            client.send_and_pump(&mut server, &core_wire::map_window(order, id));
        }
        let (damage_major, damage_event, _) =
            crate::session::extension_identity(&mut client, &mut server, order, b"DAMAGE")
                .expect("DAMAGE present");
        client.roundtrip(
            &mut server,
            &crate::xfixes_damage_wire::damage_query_version(order, damage_major, 1, 1),
        );
        let monitor = client.xid(0xC2);
        client.send_and_pump(
            &mut server,
            &crate::xfixes_damage_wire::damage_create(order, damage_major, monitor, child, 0),
        );
        let reply = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        ensure!(
            reply[0] == 1,
            "{order:?} damage_create answered {}",
            reply[1]
        );
        while client.has_pending() {
            let _ = client.event();
        }
        let source = client.xid(0xC3);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, source, root, 20, 18),
        );
        let fill_src = client.xid(0xC4);
        gc(
            &mut client,
            &mut server,
            fill_src,
            source,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x00C0_0000],
        );
        fill_rect(&mut client, &mut server, source, fill_src, (0, 0, 20, 18));
        let copy_gc = client.xid(0xC5);
        gc(
            &mut client,
            &mut server,
            copy_gc,
            parent,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0, 1],
        );
        // Two border pixels of the child read back through the parent before
        // and after the refused copy.
        let border_before = (0..2)
            .map(|x| pixel(&mut client, &mut server, parent, x + 3, 3))
            .collect::<Vec<_>>();
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, source, parent, copy_gc, 0, 0, 2, 2, 20, 18),
        );
        ensure!(
            error.code == 11,
            "{order:?} the refused copy answered {}",
            error.code
        );
        let border_after = (0..2)
            .map(|x| pixel(&mut client, &mut server, parent, x + 3, 3))
            .collect::<Vec<_>>();
        ensure!(
            border_after == border_before,
            "{order:?} the refused copy changed the child border: {border_before:?} → {border_after:?}"
        );
        // The ledger is unchanged: a fresh allocation still fits and freeing
        // it restores the same headroom.
        let probe = client.xid(0xC6);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, probe, root, 2, 2),
        );
        let reply = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        ensure!(
            reply[0] == 1,
            "{order:?} the post-refusal allocation answered {}",
            reply[1]
        );
        client.send_and_pump(&mut server, &core_wire::free_pixmap(order, probe));
        let reply = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        ensure!(reply[0] == 1, "{order:?} the free answered {}", reply[1]);
        let mut reports = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == damage_event {
                reports.push(crate::xfixes_damage_wire::parse_damage_event(order, &bytes));
            }
        }
        ensure!(
            !reports.iter().any(|event| event.drawable == child),
            "{order:?} the refused copy damaged the child: {reports:?}"
        );
    }
    Ok(())
}

/// CopyArea over SHAPE gaps on the source and an obscured destination: the
/// shaped-out source pixels are holes reported per packet, while a destination
/// pixel hidden behind a sibling is neither written nor reported (C-146,
/// C-148, C-214).
pub fn copy_area__shaped_source_and_hidden_destination() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = crate::session::server_with_extensions_embedded(
            xserver_core::ENABLED_SHAPE | xserver_core::ENABLED_XFIXES_DAMAGE,
            false,
        );
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let shape_reply = client.roundtrip(
            &mut server,
            &crate::session::query_extension_request(order, b"SHAPE"),
        );
        ensure!(
            shape_reply[0] == 1 && shape_reply[8] == 1,
            "{order:?} SHAPE is absent"
        );
        let shape_major = shape_reply[9];

        // Source: the window's own shape leaves a gap at columns 3 and 4, and
        // its ancestor's bounding shape cuts column 9.
        let src_parent = client.xid(0xD0);
        window(
            &mut client,
            &mut server,
            src_parent,
            root,
            0,
            10,
            10,
            4,
            0,
            0,
        );
        client.send_and_pump(
            &mut server,
            &crate::shape_wire::rectangles(
                order,
                shape_major,
                0,
                0,
                0,
                src_parent,
                0,
                0,
                &[crate::shape_wire::rect(0, 0, 9, 4)],
            ),
        );
        let shape_src = client.xid(0xD1);
        window(
            &mut client,
            &mut server,
            shape_src,
            src_parent,
            0,
            0,
            10,
            4,
            0,
            0,
        );
        let paint = client.xid(0xD2);
        gc(
            &mut client,
            &mut server,
            paint,
            shape_src,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x10],
        );
        for column in 0..10i16 {
            client.send_and_pump(
                &mut server,
                &core_wire::change_gc(order, paint, GC_FOREGROUND, &[0x10 + column as u32]),
            );
            fill_rect(
                &mut client,
                &mut server,
                shape_src,
                paint,
                (column, 0, 1, 4),
            );
        }
        client.send_and_pump(
            &mut server,
            &crate::shape_wire::rectangles(
                order,
                shape_major,
                0,
                0,
                0,
                shape_src,
                0,
                0,
                &[
                    crate::shape_wire::rect(0, 0, 3, 4),
                    crate::shape_wire::rect(5, 0, 3, 4),
                ],
            ),
        );
        let dst_pixmap = client.xid(0xD3);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 24, dst_pixmap, root, 10, 4),
        );
        let expose_gc = client.xid(0xD4);
        gc(
            &mut client,
            &mut server,
            expose_gc,
            dst_pixmap,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_GRAPHICS_EXPOSURES,
            &[GXCOPY, u32::MAX, 1, 1],
        );
        let _ = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        while client.has_pending() {
            let _ = client.event();
        }
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, shape_src, dst_pixmap, expose_gc, 0, 0, 0, 0, 10, 4),
        );
        let sequence = client.sequence();
        let _ = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut columns = Vec::new();
        let mut exposed = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == 13 {
                let exposure = core_wire::parse_graphics_exposure(order, &bytes);
                ensure!(
                    exposure.drawable == dst_pixmap
                        && exposure.sequence == sequence
                        && exposure.major == 62
                        && exposure.minor == 0,
                    "{order:?} the shaped-source exposure is {exposure:?} for {sequence}"
                );
                for step in 0..exposure.width {
                    columns.push(exposure.x + step as i16);
                }
                exposed.push(exposure);
            } else if bytes[0] == 14 {
                ensure!(false, "{order:?} the shaped copy answered NoExposure");
            }
        }
        for (index, exposure) in exposed.iter().enumerate() {
            ensure!(
                usize::from(exposure.count) == exposed.len() - 1 - index,
                "{order:?} exposure {index}/{} carries count {}",
                exposed.len(),
                exposure.count
            );
        }
        columns.sort_unstable();
        columns.dedup();
        ensure!(
            columns == vec![3, 4, 8, 9],
            "{order:?} the shaped source reported holes at {columns:?}"
        );
        for column in [0i16, 1, 2, 5, 6, 7] {
            let expected = 0x10 + column as u32;
            let got = pixel(&mut client, &mut server, dst_pixmap, column, 0);
            ensure!(
                got == expected,
                "{order:?} the shaped copy wrote {got:#x} at column {column}, want {expected:#x}"
            );
        }

        // Destination: a mapped sibling hides dst columns 5 and 6, so those
        // pixels are neither written nor reported as holes.
        let src = client.xid(0xD5);
        window(&mut client, &mut server, src, root, 0, 20, 8, 2, 0, 0);
        let src_paint = client.xid(0xD6);
        gc(
            &mut client,
            &mut server,
            src_paint,
            src,
            GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND,
            &[GXCOPY, u32::MAX, 0x30],
        );
        fill_rect(&mut client, &mut server, src, src_paint, (0, 0, 8, 2));
        // The obscured columns carry no valid source pixel, so a destination
        // that wrongly kept them visible would report them as holes.
        client.send_and_pump(
            &mut server,
            &crate::shape_wire::rectangles(
                order,
                shape_major,
                0,
                0,
                0,
                src,
                0,
                0,
                &[
                    crate::shape_wire::rect(0, 0, 5, 2),
                    crate::shape_wire::rect(7, 0, 1, 2),
                ],
            ),
        );
        let dst = client.xid(0xD7);
        window(&mut client, &mut server, dst, root, 0, 24, 8, 2, 0, 0x55);
        let cover = client.xid(0xD8);
        window(&mut client, &mut server, cover, root, 5, 24, 2, 2, 0, 0x66);
        let hidden_gc = client.xid(0xD9);
        gc(
            &mut client,
            &mut server,
            hidden_gc,
            dst,
            GC_SUBWINDOW_MODE | GC_FUNCTION | GC_PLANE_MASK | GC_GRAPHICS_EXPOSURES,
            &[GXCOPY, u32::MAX, 1, 1],
        );
        let _ = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        while client.has_pending() {
            let _ = client.event();
        }
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, src, dst, hidden_gc, 0, 0, 0, 0, 8, 2),
        );
        let sequence = client.sequence();
        let _ = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        let mut covered_holes = Vec::new();
        let mut covered_packets = Vec::new();
        while client.has_pending() {
            let bytes = client.event();
            if bytes[0] == 13 {
                let exposure = core_wire::parse_graphics_exposure(order, &bytes);
                // Same field checks as the shaped-source branch: the packet
                // must name this destination, this copy's sequence, and the
                // core CopyArea major/minor.
                ensure!(
                    exposure.drawable == dst
                        && exposure.sequence == sequence
                        && exposure.major == 62
                        && exposure.minor == 0,
                    "{order:?} the hidden-destination exposure is {exposure:?} for {sequence}"
                );
                for step in 0..exposure.width {
                    covered_holes.push(exposure.x + step as i16);
                }
                covered_packets.push(exposure);
            }
        }
        for (index, exposure) in covered_packets.iter().enumerate() {
            ensure!(
                usize::from(exposure.count) == covered_packets.len() - 1 - index,
                "{order:?} hidden exposure {index}/{} carries count {}",
                covered_packets.len(),
                exposure.count
            );
        }
        ensure!(
            !covered_holes.iter().any(|column| (5..7).contains(column)),
            "{order:?} the hidden destination reported holes at {covered_holes:?} for {sequence}"
        );
        for column in [5i16, 6] {
            let got = pixel(&mut client, &mut server, dst, column, 0);
            ensure!(
                got == 0x55,
                "{order:?} the hidden destination pixel {column} is {got:#x}"
            );
        }
        for column in [0i16, 1, 2, 3, 4, 7] {
            let got = pixel(&mut client, &mut server, dst, column, 0);
            ensure!(
                got == 0x30,
                "{order:?} the visible destination pixel {column} is {got:#x}"
            );
        }
    }
    Ok(())
}
