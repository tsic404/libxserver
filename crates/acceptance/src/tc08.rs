use xserver_wire::frame::{FrameDecoder, FramePoll};
use xserver_wire::generated::core::decode_poly_fill_rectangle_request;
use xserver_wire::{WireErrorKind, ADVERTISED_REQUEST_UNITS};

use crate::ensure;
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let frame = Raw::new()
            .u8(70)
            .u8(0)
            .u16(order, 7)
            .u32(order, 5)
            .u32(order, 6)
            .i16(order, 1)
            .i16(order, 2)
            .u16(order, 3)
            .u16(order, 4)
            .i16(order, 5)
            .i16(order, 6)
            .u16(order, 7)
            .u16(order, 8)
            .done();
        ensure!(frame.len() == 28, "fixture shape");

        let mut decoder = FrameDecoder::new(ADVERTISED_REQUEST_UNITS);
        decoder.feed(&frame[..10]);
        ensure!(
            matches!(decoder.poll(order.wire()), Ok(FramePoll::Pending)),
            "{order:?} partial frame was not pending"
        );
        ensure!(
            decoder.pending_bytes() == 10,
            "{order:?} lost buffered bytes"
        );
        decoder.feed(&frame[10..]);
        let decoded = match decoder
            .poll(order.wire())
            .map_err(|error| error.to_string())?
        {
            FramePoll::Frame(complete) => {
                decode_poly_fill_rectangle_request(order.wire(), complete)
                    .map_err(|error| format!("{order:?} completed frame failed: {error}"))?
            }
            other => return Err(format!("{order:?} completed frame was {other:?}")),
        };
        ensure!(
            decoded.rectangles.len() == 2,
            "{order:?} completed frame lost rectangles"
        );

        // A complete frame whose payload ends in half a rectangle.
        let partial = Raw::new()
            .u8(70)
            .u8(0)
            .u16(order, 6)
            .u32(order, 5)
            .u32(order, 6)
            .i16(order, 1)
            .i16(order, 2)
            .u16(order, 3)
            .u16(order, 4)
            .i16(order, 9)
            .i16(order, 10)
            .done();
        ensure!(partial.len() == 24, "partial fixture shape");
        let error = decode_poly_fill_rectangle_request(order.wire(), &partial)
            .expect_err("partial rectangle must fail");
        ensure!(
            error.kind == WireErrorKind::BadLength,
            "{order:?} partial rectangle was {:?}",
            error.kind
        );
        println!("TC-08 {order:?}: split frame completed, partial rectangle got BadLength");
    }
    Ok(())
}
