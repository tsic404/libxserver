use xserver_wire::generated::core::{
    decode_list_fonts_with_info_reply, decode_list_fonts_with_info_request,
    encode_list_fonts_with_info_reply, is_list_fonts_with_info_terminator, ListFontsWithInfoReply,
    CHARINFO, FONTPROP, LIST_FONTS_WITH_INFO_TERMINATOR_BYTES,
};

use crate::ensure;
use crate::wirebytes::{Order, Raw};

pub fn item_reply(order: Order, sequence: u16) -> (Vec<u8>, ListFontsWithInfoReply) {
    let value = ListFontsWithInfoReply {
        min_bounds: CHARINFO {
            left_side_bearing: -15,
            right_side_bearing: -14,
            character_width: 7,
            ascent: 8,
            descent: 9,
            attributes: 0x0102,
        },
        max_bounds: CHARINFO {
            left_side_bearing: 10,
            right_side_bearing: 11,
            character_width: 12,
            ascent: 13,
            descent: 14,
            attributes: 0x0304,
        },
        min_char_or_byte2: 0x0020,
        max_char_or_byte2: 0x007e,
        default_char: 0x0041,
        draw_direction: 0,
        min_byte1: 0,
        max_byte1: 0,
        all_chars_exist: 1,
        font_ascent: 12,
        font_descent: 3,
        replies_hint: 0xaabb_ccdd,
        properties: vec![FONTPROP {
            name: 0x21,
            value: 0x2a,
        }],
        name: b"fixed".to_vec(),
    };
    let bytes = Raw::new()
        .u8(1)
        .u8(5)
        .u16(order, sequence)
        .u32(order, 11)
        .i16(order, -15)
        .i16(order, -14)
        .i16(order, 7)
        .i16(order, 8)
        .i16(order, 9)
        .u16(order, 0x0102)
        .pad(4)
        .i16(order, 10)
        .i16(order, 11)
        .i16(order, 12)
        .i16(order, 13)
        .i16(order, 14)
        .u16(order, 0x0304)
        .pad(4)
        .u16(order, 0x0020)
        .u16(order, 0x007e)
        .u16(order, 0x0041)
        .u16(order, 1)
        .u8(0)
        .u8(0)
        .u8(0)
        .u8(1)
        .i16(order, 12)
        .i16(order, 3)
        .u32(order, 0xaabb_ccdd)
        .u32(order, 0x21)
        .u32(order, 0x2a)
        .raw(b"fixed")
        .pad(3)
        .done();
    (bytes, value)
}

pub fn terminator(order: Order, sequence: u16, hint: u32) -> Vec<u8> {
    Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, sequence)
        .u32(order, 7)
        .pad(48)
        .u32(order, hint)
        .done()
}

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let pattern = b"-*-fixed*";
        let frame = Raw::new()
            .u8(50)
            .u8(0)
            .u16(order, 5)
            .u16(order, 10)
            .u16(order, pattern.len() as u16)
            .raw(pattern)
            .fill(0xaa, 3)
            .done();
        ensure!(frame.len() == 20, "request fixture shape");
        let decoded = decode_list_fonts_with_info_request(order.wire(), &frame)
            .map_err(|error| format!("{order:?} ListFontsWithInfo request: {error}"))?;
        ensure!(decoded.max_names == 10, "{order:?} max_names");
        ensure!(
            decoded.pattern == pattern,
            "{order:?} pattern with nonzero inbound padding"
        );

        let (expected_item, value) = item_reply(order, 0x0201);
        ensure!(expected_item.len() == 76, "item fixture shape");
        let encoded = encode_list_fonts_with_info_reply(order.wire(), 0x0201, &value)
            .map_err(|error| format!("{order:?} item encode: {error}"))?;
        ensure!(
            encoded == expected_item,
            "{order:?} font item bytes differ:\n got {encoded:02x?}\nwant {expected_item:02x?}"
        );
        let decoded_item = decode_list_fonts_with_info_reply(order.wire(), &expected_item)
            .map_err(|error| format!("{order:?} item decode: {error}"))?;
        ensure!(
            decoded_item == value,
            "{order:?} decoded item fields differ"
        );
        ensure!(
            !is_list_fonts_with_info_terminator(&expected_item),
            "{order:?} item was treated as terminator"
        );

        let expected_terminator = terminator(order, 0x0201, 0);
        ensure!(
            expected_terminator.len() == LIST_FONTS_WITH_INFO_TERMINATOR_BYTES,
            "terminator length constant disagrees with the independent record"
        );
        let empty = ListFontsWithInfoReply::default();
        let encoded = encode_list_fonts_with_info_reply(order.wire(), 0x0201, &empty)
            .map_err(|error| format!("{order:?} terminator encode: {error}"))?;
        ensure!(
            encoded == expected_terminator,
            "{order:?} terminator bytes differ:\n got {encoded:02x?}\nwant {expected_terminator:02x?}"
        );
        ensure!(
            is_list_fonts_with_info_terminator(&expected_terminator),
            "{order:?} 60-byte terminator was not recognized"
        );
        println!("TC-09 {order:?}: padded pattern, item reply, and 60-byte terminator match");
    }
    Ok(())
}
