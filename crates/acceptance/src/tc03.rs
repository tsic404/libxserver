use xserver_wire::generated::core::{
    decode_get_geometry_reply, decode_get_geometry_request, encode_get_geometry_reply,
    GetGeometryReply,
};

use crate::ensure;
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let request = Raw::new()
            .u8(14)
            .u8(0)
            .u16(order, 2)
            .u32(order, 0x1234_5678)
            .done();
        let decoded = decode_get_geometry_request(order.wire(), &request)
            .map_err(|error| format!("{order:?} GetGeometry request: {error}"))?;
        ensure!(
            decoded.drawable == 0x1234_5678,
            "{order:?} drawable decoded as {:#x}",
            decoded.drawable
        );

        let reply = GetGeometryReply {
            depth: 24,
            root: 0x0000_0123,
            x: -2,
            y: -3,
            width: 640,
            height: 480,
            border_width: 5,
        };
        let expected = Raw::new()
            .u8(1)
            .u8(24)
            .u16(order, 0x0102)
            .u32(order, 0)
            .u32(order, 0x0000_0123)
            .i16(order, -2)
            .i16(order, -3)
            .u16(order, 640)
            .u16(order, 480)
            .u16(order, 5)
            .pad(10)
            .done();
        ensure!(expected.len() == 32, "independent reply is not 32 bytes");

        let encoded = encode_get_geometry_reply(order.wire(), 0x0102, &reply)
            .map_err(|error| format!("{order:?} reply encode: {error}"))?;
        ensure!(
            encoded == expected,
            "{order:?} GetGeometry reply bytes differ:\n got {encoded:02x?}\nwant {expected:02x?}"
        );
        let decoded = decode_get_geometry_reply(order.wire(), &expected)
            .map_err(|error| format!("{order:?} reply decode: {error}"))?;
        ensure!(decoded == reply, "{order:?} decoded reply fields differ");
        println!("TC-03 {order:?}: 8-byte request and 32-byte reply match independent bytes");
    }
    Ok(())
}
