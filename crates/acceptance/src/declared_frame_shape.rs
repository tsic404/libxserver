use xserver_wire::frame::{FrameDecoder, FramePoll};
use xserver_wire::generated::core::decode_get_geometry_request;
use xserver_wire::semantics::{encode_error, ERROR_CODE_BAD_LENGTH};
use xserver_wire::{WireErrorKind, ADVERTISED_REQUEST_UNITS};

use crate::ensure;
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // Declared three units for a fixed two-unit request.
        let malformed = Raw::new()
            .u8(14)
            .u8(0)
            .u16(order, 3)
            .u32(order, 0x0000_00aa)
            .u32(order, 0x0000_00bb)
            .done();
        let aligned = Raw::new()
            .u8(14)
            .u8(0)
            .u16(order, 2)
            .u32(order, 0x0000_00cc)
            .done();
        ensure!(
            malformed.len() == 12 && aligned.len() == 8,
            "bad fixture shape"
        );

        let mut stream = malformed.clone();
        stream.extend_from_slice(&aligned);
        let mut decoder = FrameDecoder::new(ADVERTISED_REQUEST_UNITS);
        decoder.feed(&stream);

        match decoder
            .poll(order.wire())
            .map_err(|error| error.to_string())?
        {
            FramePoll::Frame(frame) => {
                ensure!(frame.len() == 12, "declared frame was not consumed whole");
                let error = decode_get_geometry_request(order.wire(), frame)
                    .expect_err("invalid declared shape must fail");
                ensure!(
                    error.kind == WireErrorKind::BadLength,
                    "{order:?} shape error was {:?}, expected BadLength",
                    error.kind
                );
                ensure!(
                    error.bad_value == 3,
                    "{order:?} BadLength bad value was {}",
                    error.bad_value
                );
                let envelope = encode_error(
                    order.wire(),
                    ERROR_CODE_BAD_LENGTH,
                    7,
                    error.bad_value,
                    14,
                    0,
                );
                ensure!(
                    envelope[0] == 0 && envelope[1] == 16,
                    "{order:?} error envelope has the wrong type/code"
                );
                ensure!(
                    envelope[2..4]
                        == match order {
                            Order::Le => [7, 0],
                            Order::Be => [0, 7],
                        },
                    "{order:?} error envelope has the wrong sequence"
                );
            }
            other => return Err(format!("{order:?} first frame was {other:?}")),
        }

        match decoder
            .poll(order.wire())
            .map_err(|error| error.to_string())?
        {
            FramePoll::Frame(frame) => {
                let decoded = decode_get_geometry_request(order.wire(), frame)
                    .map_err(|error| format!("{order:?} aligned request failed: {error}"))?;
                ensure!(
                    decoded.drawable == 0x0000_00cc,
                    "{order:?} aligned request decoded the wrong drawable"
                );
            }
            other => return Err(format!("{order:?} second frame was {other:?}")),
        }
        ensure!(
            matches!(decoder.poll(order.wire()), Ok(FramePoll::Pending)),
            "{order:?} decoder did not end on an empty buffer"
        );
        println!("TC-04 {order:?}: declared-shape BadLength reported, next frame parsed");
    }
    Ok(())
}
