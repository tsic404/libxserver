use xserver_wire::generated::core::{decode_poly_fill_rectangle_request, RECTANGLE};

use crate::ensure;
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let rectangles = [
            RECTANGLE {
                x: -1,
                y: 2,
                width: 3,
                height: 4,
            },
            RECTANGLE {
                x: 5,
                y: -6,
                width: 7,
                height: 8,
            },
        ];
        let frame = Raw::new()
            .u8(70)
            .u8(0)
            .u16(order, 7)
            .u32(order, 0x0000_0005)
            .u32(order, 0x0000_0006)
            .i16(order, -1)
            .i16(order, 2)
            .u16(order, 3)
            .u16(order, 4)
            .i16(order, 5)
            .i16(order, -6)
            .u16(order, 7)
            .u16(order, 8)
            .done();
        ensure!(frame.len() == 28, "fixture shape");

        let decoded = decode_poly_fill_rectangle_request(order.wire(), &frame)
            .map_err(|error| format!("{order:?} PolyFillRectangle: {error}"))?;
        ensure!(decoded.drawable == 5 && decoded.gc == 6, "{order:?} prefix");
        ensure!(
            decoded.rectangles == rectangles,
            "{order:?} rectangle fields or order differ: {:?}",
            decoded.rectangles
        );
        println!("TC-07 {order:?}: two rectangles decoded in order with signed fields");
    }
    Ok(())
}
