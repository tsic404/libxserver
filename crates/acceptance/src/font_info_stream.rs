use xserver_wire::generated::core::{
    encode_list_fonts_with_info_reply, is_list_fonts_with_info_terminator, ListFontsWithInfoReply,
    LIST_FONTS_WITH_INFO_TERMINATOR_BYTES,
};
use xserver_wire::generated::dispatch::CORE_REQUESTS;
use xserver_wire::reply_stream::ReplyStream;
use xserver_wire::semantics::Sequence;

use crate::ensure;
use crate::font_info_records::{item_reply, terminator};
use crate::wirebytes::Order;

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // Empty result: exactly one 60-byte terminator, unrelated hint value.
        let hint = 0xdead_beef;
        let empty = ListFontsWithInfoReply {
            replies_hint: hint,
            ..Default::default()
        };
        let encoded = encode_list_fonts_with_info_reply(order.wire(), 0xffff, &empty)
            .map_err(|error| format!("{order:?} empty result: {error}"))?;
        ensure!(
            encoded.len() == LIST_FONTS_WITH_INFO_TERMINATOR_BYTES,
            "{order:?} empty result was not one terminator"
        );
        ensure!(
            is_list_fonts_with_info_terminator(&encoded),
            "{order:?} empty result terminator"
        );
        ensure!(
            encoded == terminator(order, 0xffff, hint),
            "{order:?} empty result bytes differ from the independent terminator"
        );

        // One sequence per stream: both replies carry the same low 16 bits.
        let (item_bytes, item) = item_reply(order, 0xffff);
        let terminator_bytes = encode_list_fonts_with_info_reply(order.wire(), 0xffff, &empty)
            .map_err(|error| format!("{order:?} terminator: {error}"))?;
        let mut stream_bytes = item_bytes.clone();
        stream_bytes.extend_from_slice(&terminator_bytes);

        let mut stream = ReplyStream::new(&stream_bytes);
        let first = stream
            .next(order.wire())
            .map_err(|error| format!("{order:?} stream item: {error}"))?
            .ok_or_else(|| format!("{order:?} stream lost its item"))?;
        ensure!(
            !is_list_fonts_with_info_terminator(first),
            "{order:?} first was terminator"
        );
        let sequence = match order {
            Order::Le => u16::from_le_bytes([first[2], first[3]]),
            Order::Be => u16::from_be_bytes([first[2], first[3]]),
        };
        ensure!(
            sequence == 0xffff,
            "{order:?} item sequence was {sequence:#x}"
        );
        ensure!(item.replies_hint == 0xaabb_ccdd, "{order:?} hint field");

        let second = stream
            .next(order.wire())
            .map_err(|error| format!("{order:?} stream terminator: {error}"))?
            .ok_or_else(|| format!("{order:?} stream lost its terminator"))?;
        ensure!(
            is_list_fonts_with_info_terminator(second),
            "{order:?} second was not the terminator"
        );
        let sequence = match order {
            Order::Le => u16::from_le_bytes([second[2], second[3]]),
            Order::Be => u16::from_be_bytes([second[2], second[3]]),
        };
        ensure!(
            sequence == 0xffff,
            "{order:?} terminator sequence was {sequence:#x}"
        );
        ensure!(
            stream
                .next(order.wire())
                .map_err(|error| error.to_string())?
                .is_none(),
            "{order:?} stream continued past the terminator"
        );

        // Low-16-bit wrap happens once per stream, not per reply.
        let mut sequence = Sequence::new(0xffff);
        ensure!(sequence.current() == 0xffff, "{order:?} initial sequence");
        ensure!(
            sequence.advance() == 0xffff,
            "{order:?} first stream sequence"
        );
        ensure!(sequence.current() == 0, "{order:?} wrap to zero");
        ensure!(sequence.advance() == 0, "{order:?} second stream sequence");
        ensure!(sequence.current() == 1, "{order:?} sequence after wrap");

        println!("TC-10 {order:?}: empty result is one terminator, hint ignored, sequence wraps");
    }

    let font = CORE_REQUESTS
        .iter()
        .find(|entry| entry.name == "ListFontsWithInfo")
        .ok_or_else(|| "dispatch metadata lacks ListFontsWithInfo".to_owned())?;
    ensure!(font.codec_only, "font entry claims a runtime handler");
    ensure!(
        font.major_opcode == Some(50) && font.minor_opcode.is_none(),
        "font dispatch metadata is wrong"
    );
    Ok(())
}
