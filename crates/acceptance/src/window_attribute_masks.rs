use xserver_wire::generated::core::decode_change_window_attributes_request;

use crate::ensure;
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mask = 0x0000_0202;
        let frame = Raw::new()
            .u8(2)
            .u8(0)
            .u16(order, 5)
            .u32(order, 0x0102_0304)
            .u32(order, mask)
            .u32(order, 0x1122_3344)
            .u32(order, 1)
            .done();
        ensure!(frame.len() == 20, "fixture shape");
        let decoded = decode_change_window_attributes_request(order.wire(), &frame)
            .map_err(|error| format!("{order:?} ChangeWindowAttributes: {error}"))?;
        ensure!(decoded.window == 0x0102_0304, "{order:?} window");
        ensure!(decoded.value_mask == mask, "{order:?} mask");
        ensure!(
            decoded.value_list.background_pixel == Some(0x1122_3344),
            "{order:?} background_pixel slot"
        );
        ensure!(
            decoded.value_list.override_redirect == Some(1),
            "{order:?} override_redirect slot"
        );
        ensure!(
            decoded.value_list.background_pixmap.is_none()
                && decoded.value_list.border_pixel.is_none()
                && decoded.value_list.cursor.is_none(),
            "{order:?} unset slots were populated"
        );
        println!("TC-05 {order:?}: bit 1 and bit 9 values landed in their own slots");
    }
    Ok(())
}
