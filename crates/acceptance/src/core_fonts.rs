//! Core bitmap fonts: `OpenFont`, `QueryFont`, `CloseFont`, `ListFonts`,
//! glyph cursors and the two text requests (C-157, AC-161, TC-265/TC-266).
//!
//! Requests and replies are assembled and decoded from fixed protocol
//! offsets, never from libxserver's own codecs.

use xserver_core::Server;

use crate::core_wire::{self, bitmap_bit, WindowAttributes};
use crate::ensure;
use crate::session::{expect_error, parse_error, Client};
use crate::wirebytes::{Order, Raw};

const ERROR_BAD_CURSOR: u8 = 6;
const ERROR_BAD_FONT: u8 = 7;
const ERROR_BAD_NAME: u8 = 15;
const ERROR_BAD_LENGTH: u8 = 16;
const ERROR_BAD_VALUE: u8 = 2;

pub const GC_FONT: u32 = 1 << 14;

const FIXED: &[u8] = b"-misc-fixed-medium-r-semicondensed--13-120-75-75-c-60-iso8859-1";
const WIDE: &[u8] = b"-misc-fixed-medium-r-normal--13-120-75-75-c-80-iso8859-1";
const XT_PATTERN: &[u8] = b"-*-*-*-R-*-*-*-120-*-*-*-*-ISO8859-1";

pub fn open_font(order: Order, fid: u32, name: &[u8]) -> Vec<u8> {
    let pad = (4 - name.len() % 4) % 4;
    let units = (12 + name.len() + pad) / 4;
    Raw::new()
        .u8(45)
        .u8(0)
        .u16(order, units as u16)
        .u32(order, fid)
        .u16(order, name.len() as u16)
        .u16(order, 0)
        .raw(name)
        .pad(pad)
        .done()
}

pub fn close_font(order: Order, font: u32) -> Vec<u8> {
    Raw::new()
        .u8(46)
        .u8(0)
        .u16(order, 2)
        .u32(order, font)
        .done()
}

pub fn query_font(order: Order, font: u32) -> Vec<u8> {
    Raw::new()
        .u8(47)
        .u8(0)
        .u16(order, 2)
        .u32(order, font)
        .done()
}

pub fn list_fonts(order: Order, max_names: u16, pattern: &[u8]) -> Vec<u8> {
    let pad = (4 - pattern.len() % 4) % 4;
    let units = (8 + pattern.len() + pad) / 4;
    Raw::new()
        .u8(49)
        .u8(0)
        .u16(order, units as u16)
        .u16(order, max_names)
        .u16(order, pattern.len() as u16)
        .raw(pattern)
        .pad(pad)
        .done()
}

pub fn create_glyph_cursor(
    order: Order,
    cid: u32,
    source_font: u32,
    mask_font: u32,
    source_char: u16,
    mask_char: u16,
) -> Vec<u8> {
    Raw::new()
        .u8(94)
        .u8(0)
        .u16(order, 8)
        .u32(order, cid)
        .u32(order, source_font)
        .u32(order, mask_font)
        .u16(order, source_char)
        .u16(order, mask_char)
        .u16(order, 0)
        .u16(order, 0)
        .u16(order, 0)
        .u16(order, 0xFFFF)
        .u16(order, 0xFFFF)
        .u16(order, 0xFFFF)
        .done()
}

pub fn free_cursor(order: Order, cursor: u32) -> Vec<u8> {
    Raw::new()
        .u8(95)
        .u8(0)
        .u16(order, 2)
        .u32(order, cursor)
        .done()
}

pub fn text_item(chars: &[u8], delta: i8) -> Vec<u8> {
    let mut bytes = vec![chars.len() as u8, delta as u8];
    bytes.extend_from_slice(chars);
    bytes
}

/// A PolyText8 font shift: 255 followed by the big-endian font ID.
pub fn font_shift(font: u32) -> Vec<u8> {
    let mut bytes = vec![255u8];
    bytes.extend_from_slice(&font.to_be_bytes());
    bytes
}

pub fn poly_text8(order: Order, drawable: u32, gc: u32, x: i16, y: i16, items: &[u8]) -> Vec<u8> {
    let pad = (4 - items.len() % 4) % 4;
    let units = (16 + items.len() + pad) / 4;
    let mut raw = Raw::new()
        .u8(74)
        .u8(0)
        .u16(order, units as u16)
        .u32(order, drawable)
        .u32(order, gc)
        .i16(order, x)
        .i16(order, y)
        .raw(items);
    raw = raw.pad(pad);
    raw.done()
}

pub fn image_text8(order: Order, drawable: u32, gc: u32, x: i16, y: i16, text: &[u8]) -> Vec<u8> {
    let pad = (4 - text.len() % 4) % 4;
    let units = (16 + text.len() + pad) / 4;
    let mut raw = Raw::new()
        .u8(76)
        .u8(text.len() as u8)
        .u16(order, units as u16)
        .u32(order, drawable)
        .u32(order, gc)
        .i16(order, x)
        .i16(order, y)
        .raw(text);
    raw = raw.pad(pad);
    raw.done()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CharInfo {
    pub left: i16,
    pub right: i16,
    pub width: i16,
    pub ascent: i16,
    pub descent: i16,
    pub attributes: u16,
}

fn parse_charinfo(order: Order, bytes: &[u8], offset: usize) -> CharInfo {
    CharInfo {
        left: order.i16(&bytes[offset..offset + 2]),
        right: order.i16(&bytes[offset + 2..offset + 4]),
        width: order.i16(&bytes[offset + 4..offset + 6]),
        ascent: order.i16(&bytes[offset + 6..offset + 8]),
        descent: order.i16(&bytes[offset + 8..offset + 10]),
        attributes: order.u16(&bytes[offset + 10..offset + 12]),
    }
}

pub struct QueryFont {
    pub ascent: i16,
    pub descent: i16,
    pub min_char: u16,
    pub max_char: u16,
    pub default_char: u16,
    pub all_chars_exist: bool,
    pub min_bounds: CharInfo,
    pub max_bounds: CharInfo,
    pub char_infos: Vec<CharInfo>,
}

pub fn parse_query_font(order: Order, reply: &[u8]) -> QueryFont {
    assert_eq!(reply[0], 1, "QueryFont reply type");
    let properties_len = order.u16(&reply[46..48]) as usize;
    let char_infos_len = order.u32(&reply[56..60]) as usize;
    assert_eq!(
        reply.len(),
        60 + properties_len * 8 + char_infos_len * 12,
        "QueryFont reply length"
    );
    let char_start = 60 + properties_len * 8;
    let char_infos = (0..char_infos_len)
        .map(|index| parse_charinfo(order, reply, char_start + index * 12))
        .collect();
    QueryFont {
        ascent: order.i16(&reply[52..54]),
        descent: order.i16(&reply[54..56]),
        min_char: order.u16(&reply[40..42]),
        max_char: order.u16(&reply[42..44]),
        default_char: order.u16(&reply[44..46]),
        all_chars_exist: reply[51] != 0,
        min_bounds: parse_charinfo(order, reply, 8),
        max_bounds: parse_charinfo(order, reply, 24),
        char_infos,
    }
}

/// Names in a `ListFonts` reply; `names_len` counts entries, not bytes.
pub fn parse_list_fonts(order: Order, reply: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(reply[0], 1, "ListFonts reply type");
    let count = order.u16(&reply[8..10]) as usize;
    let mut names = Vec::with_capacity(count);
    let mut at = 32;
    for _ in 0..count {
        let length = reply[at] as usize;
        at += 1;
        names.push(reply[at..at + length].to_vec());
        at += length;
    }
    names
}

fn open_fixed(client: &mut Client, server: &mut Server, order: Order, fid: u32) {
    client.send_and_pump(server, &open_font(order, fid, b"fixed"));
}

fn read_bitmap(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    pixmap: u32,
    width: u16,
    height: u16,
) -> Vec<u8> {
    let reply = client.roundtrip(
        server,
        &core_wire::get_image(order, 0, pixmap, 0, 0, width, height, !0),
    );
    core_wire::parse_image(order, &reply).data
}

/// TC-265: the shipped aliases and the Xt XLFD pattern resolve, and
/// `QueryFont` reports the catalog metrics and glyph bounds.
pub fn opens_shipped_fonts_and_reports_catalog_metrics() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = core_wire_server();
        let mut client = Client::connect(&mut server, order);
        let fixed = client.xid(1);
        let wide = client.xid(2);
        let cursor = client.xid(3);
        let pattern = client.xid(4);
        open_fixed(&mut client, &mut server, order, fixed);
        let reply = client.roundtrip(&mut server, &query_font(order, fixed));
        let font = parse_query_font(order, &reply);
        ensure!(
            font.ascent == 11 && font.descent == 2,
            "{order:?} fixed ascent/descent are {}/{}",
            font.ascent,
            font.descent
        );
        ensure!(
            font.min_char == 0 && font.max_char == 255 && font.default_char == 0,
            "{order:?} fixed character range is {}-{} default {}",
            font.min_char,
            font.max_char,
            font.default_char
        );
        ensure!(
            !font.all_chars_exist && font.char_infos.len() == 256,
            "{order:?} fixed all_chars_exist={} infos={}",
            font.all_chars_exist,
            font.char_infos.len()
        );
        let min = font.min_bounds;
        let max = font.max_bounds;
        ensure!(
            min == CharInfo {
                left: 0,
                right: 0,
                width: 6,
                ascent: -1,
                descent: -10,
                attributes: 0
            },
            "{order:?} fixed min bounds {min:?}"
        );
        ensure!(
            max == CharInfo {
                left: 2,
                right: 6,
                width: 6,
                ascent: 11,
                descent: 2,
                attributes: 0
            },
            "{order:?} fixed max bounds {max:?}"
        );
        ensure!(
            font.char_infos[0x41]
                == CharInfo {
                    left: 0,
                    right: 5,
                    width: 6,
                    ascent: 9,
                    descent: 0,
                    attributes: 0
                },
            "{order:?} fixed 'A' is {:?}",
            font.char_infos[0x41]
        );
        ensure!(
            font.char_infos[0x20]
                == CharInfo {
                    left: 0,
                    right: 0,
                    width: 6,
                    ascent: 0,
                    descent: 0,
                    attributes: 0
                },
            "{order:?} fixed space is {:?}",
            font.char_infos[0x20]
        );

        client.send_and_pump(&mut server, &open_font(order, wide, b"8x13"));
        let reply = client.roundtrip(&mut server, &query_font(order, wide));
        let font = parse_query_font(order, &reply);
        ensure!(
            font.ascent == 11 && font.descent == 2 && font.char_infos.len() == 256,
            "{order:?} 8x13 metrics disagree"
        );
        ensure!(
            font.char_infos[0x41].width == 8
                && font.char_infos[0x41].left == 1
                && font.char_infos[0x41].right == 7,
            "{order:?} 8x13 'A' is {:?}",
            font.char_infos[0x41]
        );

        client.send_and_pump(&mut server, &open_font(order, cursor, b"cursor"));
        let reply = client.roundtrip(&mut server, &query_font(order, cursor));
        let font = parse_query_font(order, &reply);
        ensure!(
            font.min_char == 0 && font.max_char == 153 && font.all_chars_exist,
            "{order:?} cursor range {}-{} all={}",
            font.min_char,
            font.max_char,
            font.all_chars_exist
        );
        ensure!(
            font.ascent == 16 && font.descent == 17 && font.char_infos.len() == 154,
            "{order:?} cursor metrics disagree"
        );
        ensure!(
            font.char_infos[0x41].left == -8
                && font.char_infos[0x41].right == 8
                && font.char_infos[0x41].width == 17,
            "{order:?} cursor 'A' is {:?}",
            font.char_infos[0x41]
        );

        // The Xt clients ask for this pattern before naming a font; the
        // pattern must resolve to the same pinned face as the full name.
        client.send_and_pump(&mut server, &open_font(order, pattern, XT_PATTERN));
        let reply = client.roundtrip(&mut server, &query_font(order, pattern));
        let pattern_face = parse_query_font(order, &reply);
        let named = client.roundtrip(&mut server, &query_font(order, fixed));
        let named_face = parse_query_font(order, &named);
        ensure!(
            pattern_face.ascent == named_face.ascent
                && pattern_face.descent == named_face.descent
                && pattern_face.min_bounds == named_face.min_bounds
                && pattern_face.max_bounds == named_face.max_bounds
                && pattern_face.char_infos == named_face.char_infos,
            "{order:?} the Xt XLFD pattern did not resolve to the shipped fixed face"
        );

        let reply = client.roundtrip(&mut server, &list_fonts(order, 1, XT_PATTERN));
        let names = parse_list_fonts(order, &reply);
        ensure!(
            names.len() == 1 && names[0] == FIXED,
            "{order:?} ListFonts(pattern, 1) returned {names:?}"
        );
        let reply = client.roundtrip(&mut server, &list_fonts(order, 3, b"-misc-fixed-*"));
        let names = parse_list_fonts(order, &reply);
        ensure!(
            names
                == vec![
                    FIXED.to_vec(),
                    WIDE.to_vec(),
                    b"-misc-fixed-bold-r-normal--13-120-75-75-c-70-iso8859-1".to_vec()
                ],
            "{order:?} ListFonts(-misc-fixed-*) returned {names:?}"
        );

        // QueryFont also accepts a GC that references the font.
        let gc = client.xid(5);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, client.root, GC_FONT, &[fixed]),
        );
        let reply = client.roundtrip(&mut server, &query_font(order, gc));
        ensure!(
            parse_query_font(order, &reply).char_infos[0x41].width == 6,
            "{order:?} QueryFont(GC) lost the fixed metrics"
        );
    }
    Ok(())
}

/// TC-266: unknown names and IDs fail without claiming a resource, and a
/// closed font keeps serving the GC that references it.
pub fn rejects_unknown_fonts_and_keeps_live_gc_fonts() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = core_wire_server();
        let mut client = Client::connect(&mut server, order);
        let font = client.xid(1);
        let error = expect_error(
            &mut client,
            &mut server,
            &open_font(order, font, b"no-such-font"),
        );
        ensure!(
            error.code == ERROR_BAD_NAME && error.major == 45 && error.sequence == 1,
            "{order:?} missing name reported {error:?}"
        );
        // A rejected OpenFont claims no ID (C-157).
        open_fixed(&mut client, &mut server, order, font);
        let reply = client.roundtrip(&mut server, &query_font(order, font));
        ensure!(
            parse_query_font(order, &reply).ascent == 11,
            "{order:?} the rejected font ID was not reusable"
        );

        let unknown = client.xid(9);
        let error = expect_error(&mut client, &mut server, &query_font(order, unknown));
        ensure!(
            error.code == ERROR_BAD_FONT && error.major == 47,
            "{order:?} unknown QueryFont reported {error:?}"
        );

        let gc = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, gc, client.root, 0, &[]),
        );
        let error = expect_error(&mut client, &mut server, &query_font(order, gc));
        ensure!(
            error.code == ERROR_BAD_FONT,
            "{order:?} fontless GC QueryFont reported {error:?}"
        );

        // Bind a text GC while the font is live, then retire the ID: the
        // GC keeps drawing and QueryFont keeps answering through it.
        let bound = client.xid(3);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, bound, client.root, GC_FONT, &[font]),
        );
        let pixmap = client.xid(4);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, pixmap, client.root, 32, 16),
        );
        let draw_gc = client.xid(5);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                draw_gc,
                pixmap,
                GC_FONT | core_wire::GC_FOREGROUND,
                &[1, font],
            ),
        );
        client.send_and_pump(&mut server, &close_font(order, font));
        let reply = client.roundtrip(&mut server, &query_font(order, bound));
        ensure!(
            parse_query_font(order, &reply).ascent == 11,
            "{order:?} QueryFont(GC) failed after CloseFont"
        );
        let error = expect_error(&mut client, &mut server, &query_font(order, font));
        ensure!(
            error.code == ERROR_BAD_FONT,
            "{order:?} the closed font ID still answered QueryFont"
        );
        let error = expect_error(&mut client, &mut server, &close_font(order, font));
        ensure!(
            error.code == ERROR_BAD_FONT && error.major == 46,
            "{order:?} second CloseFont reported {error:?}"
        );

        // The surviving GC still draws the retired font's glyphs.
        client.send_and_pump(
            &mut server,
            &image_text8(order, pixmap, draw_gc, 0, 11, b"A"),
        );
        let data = read_bitmap(&mut client, &mut server, order, pixmap, 16, 13);
        ensure!(
            bitmap_bit(&data, 16, 2, 4),
            "{order:?} the closed font's GC no longer draws"
        );
    }
    Ok(())
}

/// TC-265: image text fills the font cell and glyph advances move the pen;
/// PolyText8 applies its per-item delta and font shifts.
pub fn paints_ink_advances_and_image_background() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = core_wire_server();
        let mut client = Client::connect(&mut server, order);
        let font = client.xid(1);
        open_fixed(&mut client, &mut server, order, font);
        let wide = client.xid(2);
        client.send_and_pump(&mut server, &open_font(order, wide, b"8x13"));

        let image = client.xid(3);
        let poly = client.xid(4);
        let blank = client.xid(5);
        for pixmap in [image, poly, blank] {
            client.send_and_pump(
                &mut server,
                &core_wire::create_pixmap(order, 1, pixmap, client.root, 40, 16),
            );
        }
        // Background 1 and foreground 0 make the filled cell visible in the
        // bitmap read-back, with glyph ink cleared through the same GX.
        let image_gc = client.xid(6);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                image_gc,
                image,
                GC_FONT | core_wire::GC_FOREGROUND | core_wire::GC_BACKGROUND,
                &[0, 1, font],
            ),
        );
        client.send_and_pump(
            &mut server,
            &image_text8(order, image, image_gc, 0, 11, b"AB"),
        );
        let data = read_bitmap(&mut client, &mut server, order, image, 16, 13);
        // The 6x13 cell is 12 pixels wide for "AB" and 13 tall.
        ensure!(
            bitmap_bit(&data, 16, 0, 0),
            "{order:?} image-text background missing"
        );
        ensure!(
            bitmap_bit(&data, 16, 11, 12),
            "{order:?} image-text background truncated"
        );
        ensure!(
            !bitmap_bit(&data, 16, 12, 0),
            "{order:?} image-text background exceeds overall width"
        );
        // 'A' ink: top row has its center pixel, row 4 the left stem.
        ensure!(
            !bitmap_bit(&data, 16, 2, 4),
            "{order:?} 'A' top ink missing"
        );
        ensure!(
            !bitmap_bit(&data, 16, 0, 6),
            "{order:?} 'A' left stem ink missing"
        );
        ensure!(
            bitmap_bit(&data, 16, 5, 6),
            "{order:?} 'A' advance filled past its ink"
        );
        // 'B' starts at x = 6 after the 6-pixel advance.
        ensure!(
            !bitmap_bit(&data, 16, 6, 4),
            "{order:?} 'B' first ink missing"
        );
        ensure!(
            bitmap_bit(&data, 16, 10, 4),
            "{order:?} 'B' advance is not 6"
        );

        let poly_gc = client.xid(7);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                poly_gc,
                poly,
                GC_FONT | core_wire::GC_FOREGROUND,
                &[1, font],
            ),
        );
        let mut items = text_item(b"A", 3);
        items.extend(text_item(b"B", 0));
        client.send_and_pump(
            &mut server,
            &poly_text8(order, poly, poly_gc, 0, 11, &items),
        );
        let data = read_bitmap(&mut client, &mut server, order, poly, 16, 13);
        // The first item's delta of 3 moves the pen before "A", so its ink is
        // at x=5 and "B" follows at x=12 (C-197).
        ensure!(
            bitmap_bit(&data, 16, 5, 4),
            "{order:?} PolyText8 delta did not move the first item"
        );
        ensure!(
            !bitmap_bit(&data, 16, 2, 4),
            "{order:?} PolyText8 drew before its item delta"
        );
        ensure!(
            bitmap_bit(&data, 16, 9, 4),
            "{order:?} PolyText8 delta ignored"
        );
        ensure!(
            !bitmap_bit(&data, 16, 6, 4),
            "{order:?} PolyText8 delta misplaced"
        );

        // A font shift applies to the following item and uses its advances.
        let mut shifted = font_shift(wide);
        shifted.extend(text_item(b"A", 0));
        client.send_and_pump(
            &mut server,
            &poly_text8(order, poly, poly_gc, 20, 11, &shifted),
        );
        let data = read_bitmap(&mut client, &mut server, order, poly, 40, 13);
        // 8x13 'A' has left bearing 1 and its top row starts at column 3.
        ensure!(
            bitmap_bit(&data, 40, 24, 4),
            "{order:?} font-shift glyph ink missing"
        );
        ensure!(
            !bitmap_bit(&data, 40, 23, 4),
            "{order:?} font-shift glyph placed without its left bearing"
        );

        // A truncated item list is rejected before any pixel changes.
        client.send_and_pump(
            &mut server,
            &poly_text8(order, blank, poly_gc, 0, 11, &[255, 0, 0]),
        );
        let error = parse_error(order, &client.packet());
        ensure!(
            error.code == ERROR_BAD_LENGTH && error.major == 74,
            "{order:?} truncated PolyText8 reported {error:?}"
        );
        let data = read_bitmap(&mut client, &mut server, order, blank, 16, 13);
        ensure!(
            (0..13 * 16).all(|index| {
                let x = (index % 16) as u16;
                let y = (index / 16) as u16;
                !bitmap_bit(&data, 16, x, y)
            }),
            "{order:?} the rejected PolyText8 changed pixels"
        );
    }
    Ok(())
}

/// TC-265/TC-266 cursor half: glyph cursors are built from shipped glyphs,
/// install on windows, and retire their references.
pub fn glyph_cursors_install_and_retire() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = core_wire_server();
        let mut client = Client::connect(&mut server, order);
        let font = client.xid(1);
        client.send_and_pump(&mut server, &open_font(order, font, b"cursor"));
        let window = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                window,
                client.root,
                0,
                0,
                16,
                16,
                0,
                core_wire::INPUT_OUTPUT,
                &WindowAttributes::default(),
            ),
        );
        let cursor = client.xid(3);
        client.send_and_pump(
            &mut server,
            &create_glyph_cursor(order, cursor, font, font, 60, 61),
        );
        let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, window));
        ensure!(
            reply[0] == 1,
            "{order:?} CreateGlyphCursor with two glyphs failed"
        );
        let mut attributes = WindowAttributes::default();
        attributes.cursor = Some(cursor);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, window));
        ensure!(
            reply[0] == 1,
            "{order:?} a glyph cursor did not install on the window"
        );
        client.send_and_pump(&mut server, &free_cursor(order, cursor));
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &attributes),
        );
        let error = parse_error(order, &client.packet());
        ensure!(
            error.code == ERROR_BAD_CURSOR && error.major == 2,
            "{order:?} the freed cursor still installed: {error:?}"
        );

        // A mask-less cursor is valid; failures claim no ID.
        let maskless = client.xid(4);
        client.send_and_pump(
            &mut server,
            &create_glyph_cursor(order, maskless, font, 0, 68, 0),
        );
        let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, window));
        ensure!(
            reply[0] == 1,
            "{order:?} mask-less CreateGlyphCursor failed"
        );

        let missing_font = client.xid(9);
        let error = expect_error(
            &mut client,
            &mut server,
            &create_glyph_cursor(order, cursor, missing_font, 0, 60, 61),
        );
        ensure!(
            error.code == ERROR_BAD_FONT && error.major == 94,
            "{order:?} unknown source font reported {error:?}"
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &create_glyph_cursor(order, cursor, font, 0, 999, 0),
        );
        ensure!(
            error.code == ERROR_BAD_VALUE && error.major == 94,
            "{order:?} undefined source glyph reported {error:?}"
        );
        client.send_and_pump(
            &mut server,
            &create_glyph_cursor(order, cursor, font, 0, 68, 0),
        );
        let reply = client.roundtrip(&mut server, &core_wire::get_geometry(order, window));
        ensure!(
            reply[0] == 1,
            "{order:?} a rejected cursor creation claimed the ID"
        );

        let missing_cursor = client.xid(8);
        let error = expect_error(
            &mut client,
            &mut server,
            &free_cursor(order, missing_cursor),
        );
        ensure!(
            error.code == ERROR_BAD_CURSOR && error.major == 95,
            "{order:?} unknown FreeCursor reported {error:?}"
        );

        // Retiring the font invalidates new glyph cursors, not live ones.
        client.send_and_pump(&mut server, &close_font(order, font));
        let late_cursor = client.xid(7);
        let error = expect_error(
            &mut client,
            &mut server,
            &create_glyph_cursor(order, late_cursor, font, 0, 68, 0),
        );
        ensure!(
            error.code == ERROR_BAD_FONT,
            "{order:?} the closed cursor font was still usable"
        );
    }
    Ok(())
}

/// C-157: a `ChangeGC` that does not name `GCFont` leaves the GC's bound
/// font in place, so an unrelated attribute change cannot break text drawing.
pub fn gc_value_change__keeps_the_bound_font_drawing() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = core_wire_server();
        let mut client = Client::connect(&mut server, order);
        let font = client.xid(1);
        open_fixed(&mut client, &mut server, order, font);
        let pixmap = client.xid(2);
        client.send_and_pump(
            &mut server,
            &core_wire::create_pixmap(order, 1, pixmap, client.root, 32, 16),
        );
        let gc = client.xid(3);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                gc,
                pixmap,
                GC_FONT | core_wire::GC_FOREGROUND,
                &[1, font],
            ),
        );
        client.send_and_pump(&mut server, &image_text8(order, pixmap, gc, 0, 11, b"A"));
        // An unrelated value must not clear the font (C-157).
        client.send_and_pump(
            &mut server,
            &core_wire::change_gc(order, gc, core_wire::GC_FOREGROUND, &[1]),
        );
        client.send_and_pump(&mut server, &image_text8(order, pixmap, gc, 12, 11, b"A"));
        ensure!(
            !client.has_pending(),
            "{order:?} ChangeGC without GCFont made the text GC fontless"
        );
        let data = read_bitmap(&mut client, &mut server, order, pixmap, 32, 13);
        ensure!(
            bitmap_bit(&data, 32, 2, 4) && bitmap_bit(&data, 32, 14, 4),
            "{order:?} the GC font stopped drawing after an unrelated ChangeGC"
        );
        // An explicit GCFont=0 still clears it.
        client.send_and_pump(&mut server, &core_wire::change_gc(order, gc, GC_FONT, &[0]));
        let error = expect_error(
            &mut client,
            &mut server,
            &image_text8(order, pixmap, gc, 0, 11, b"A"),
        );
        ensure!(
            error.code == ERROR_BAD_FONT && error.major == 76,
            "{order:?} GCFont=0 did not clear the font: {error:?}"
        );
    }
    Ok(())
}

/// C-157: `PolyText8` stops at the real end of the item list and treats the
/// trailing 4-byte alignment padding as padding, not as an item.
pub fn poly_text8__ignores_trailing_alignment_padding() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = core_wire_server();
        let mut client = Client::connect(&mut server, order);
        let font = client.xid(1);
        open_fixed(&mut client, &mut server, order, font);
        let one = client.xid(2);
        let three = client.xid(3);
        for pixmap in [one, three] {
            client.send_and_pump(
                &mut server,
                &core_wire::create_pixmap(order, 1, pixmap, client.root, 32, 16),
            );
        }
        let gc = client.xid(4);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                gc,
                one,
                GC_FONT | core_wire::GC_FOREGROUND,
                &[1, font],
            ),
        );
        // One character is a 3-byte item plus one padding byte.
        client.send_and_pump(
            &mut server,
            &poly_text8(order, one, gc, 0, 11, &text_item(b"A", 0)),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} PolyText8 rejected a 1-padding-byte item list"
        );
        let data = read_bitmap(&mut client, &mut server, order, one, 32, 13);
        ensure!(
            bitmap_bit(&data, 32, 2, 4),
            "{order:?} the padded single-character item did not draw"
        );
        // Three characters are a 5-byte item plus three padding bytes.
        client.send_and_pump(
            &mut server,
            &poly_text8(order, three, gc, 0, 11, &text_item(b"ABC", 0)),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} PolyText8 rejected a 3-padding-byte item list"
        );
        let data = read_bitmap(&mut client, &mut server, order, three, 32, 13);
        ensure!(
            bitmap_bit(&data, 32, 2, 4),
            "{order:?} the padded three-character item did not draw"
        );
        ensure!(
            (0..13).any(|y| (12..18).any(|x| bitmap_bit(&data, 32, x, y))),
            "{order:?} the last character of the padded item list was dropped"
        );
    }
    Ok(())
}

/// `fixed` alias regression only: a four-byte label drawn as two items with two
/// deltas lands at the `fixed` face's offsets, and the surviving GC redraws the
/// same label after the font ID is closed. TC-314 itself stays a `gap`: it
/// requires the Symbol face, Symbol bytes and a depth-24 window, and the head
/// has neither that face nor an apply-delta-before-draw order.
pub fn fixed_alias_items__keep_ink_and_deltas_through_the_live_gc() -> Result<(), String> {
    const WIDTH: u16 = 40;
    const HEIGHT: u16 = 13;
    for order in [Order::Le, Order::Be] {
        let mut server = core_wire_server();
        let mut client = Client::connect(&mut server, order);
        let font = client.xid(1);
        open_fixed(&mut client, &mut server, order, font);

        let drawn = client.xid(3);
        let trailing = client.xid(4);
        let after_close = client.xid(5);
        for pixmap in [drawn, trailing, after_close] {
            client.send_and_pump(
                &mut server,
                &core_wire::create_pixmap(order, 1, pixmap, client.root, WIDTH, HEIGHT),
            );
        }
        // Paint every pixel first: the depth-1 bitmap is otherwise undefined,
        // and ink must be readable against a known background.
        let fill = client.xid(6);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(order, fill, drawn, core_wire::GC_FOREGROUND, &[1]),
        );
        for pixmap in [drawn, trailing, after_close] {
            client.send_and_pump(
                &mut server,
                &core_wire::poly_fill_rectangles(order, pixmap, fill, &[(0, 0, WIDTH, HEIGHT)]),
            );
        }
        let gc = client.xid(7);
        client.send_and_pump(
            &mut server,
            &core_wire::create_gc(
                order,
                gc,
                drawn,
                GC_FONT | core_wire::GC_FOREGROUND,
                &[0, font],
            ),
        );

        // C-197: each item's delta moves the pen before its own text.  A
        // 6-pixel advance and the 4-pixel first delta put "LU" at columns 4
        // and 10; the pen ends at 16, so the 3-pixel second delta puts "WE"
        // at 19 and 25.
        let mut label = text_item(b"LU", 4);
        label.extend(text_item(b"WE", 3));
        client.send_and_pump(&mut server, &poly_text8(order, drawn, gc, 0, 11, &label));
        let bitmap = read_bitmap(&mut client, &mut server, order, drawn, WIDTH, HEIGHT);

        for (index, cell) in [4u16, 10, 19, 25].into_iter().enumerate() {
            ensure!(
                (0..HEIGHT).any(|y| (cell..cell + 6).any(|x| !bitmap_bit(&bitmap, WIDTH, x, y))),
                "{order:?} label cell {index} at column {cell} carries no ink"
            );
        }
        ensure!(
            (0..HEIGHT).all(|y| (0..4).all(|x| bitmap_bit(&bitmap, WIDTH, x, y))
                && (16..19).all(|x| bitmap_bit(&bitmap, WIDTH, x, y))),
            "{order:?} an item delta did not move only its own text"
        );
        ensure!(
            (0..HEIGHT).all(|y| (31..WIDTH).all(|x| bitmap_bit(&bitmap, WIDTH, x, y))),
            "{order:?} the label wrote past its four cells"
        );

        // Zeroing the second item's delta leaves "LU" where it was and pulls
        // "WE" back three columns, so each delta belongs to its own item.
        let mut zero_second = text_item(b"LU", 4);
        zero_second.extend(text_item(b"WE", 0));
        client.send_and_pump(
            &mut server,
            &poly_text8(order, trailing, gc, 0, 11, &zero_second),
        );
        let pulled = read_bitmap(&mut client, &mut server, order, trailing, WIDTH, HEIGHT);
        for (index, cell) in [4u16, 10, 16, 22].into_iter().enumerate() {
            ensure!(
                (0..HEIGHT).any(|y| (cell..cell + 6).any(|x| !bitmap_bit(&pulled, WIDTH, x, y))),
                "{order:?} zero second delta cell {index} at column {cell} carries no ink"
            );
        }
        ensure!(
            (0..HEIGHT).all(|y| (28..WIDTH).all(|x| bitmap_bit(&pulled, WIDTH, x, y))),
            "{order:?} zero second delta wrote past its four cells"
        );

        // Close the font ID and repeat the same label through its live GC.
        client.send_and_pump(&mut server, &close_font(order, font));
        client.send_and_pump(
            &mut server,
            &poly_text8(order, after_close, gc, 0, 11, &label),
        );
        let redrawn = read_bitmap(&mut client, &mut server, order, after_close, WIDTH, HEIGHT);
        ensure!(
            redrawn == bitmap,
            "{order:?} the live GC no longer draws the label after CloseFont"
        );
    }
    Ok(())
}

fn core_wire_server() -> Server {
    crate::session::default_server()
}
