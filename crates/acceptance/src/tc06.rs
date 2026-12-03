use xserver_wire::semantics::{
    encode_error, validate_change_window_attributes, ERROR_CODE_BAD_VALUE,
};
use xserver_wire::WireErrorKind;

use crate::ensure;
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mask = 0x0000_0202;
        let make = |slots: &[u32]| {
            let mut raw = Raw::new()
                .u8(2)
                .u8(0)
                .u16(order, 3 + slots.len() as u16)
                .u32(order, 0x0102_0304)
                .u32(order, mask);
            for slot in slots {
                raw = raw.u32(order, *slot);
            }
            raw.done()
        };

        let missing = make(&[0x1111_1111]);
        let error = validate_change_window_attributes(missing.len(), mask)
            .expect_err("missing slot must fail");
        ensure!(
            error.kind == WireErrorKind::BadLength,
            "{order:?} missing slot was {:?}",
            error.kind
        );

        let extra = make(&[0x1111_1111, 0x2222_2222, 0x3333_3333]);
        let error =
            validate_change_window_attributes(extra.len(), mask).expect_err("extra slot must fail");
        ensure!(
            error.kind == WireErrorKind::BadLength,
            "{order:?} extra slot was {:?}",
            error.kind
        );

        let undefined_mask = 0x0010_0002;
        let undefined = Raw::new()
            .u8(2)
            .u8(0)
            .u16(order, 5)
            .u32(order, 0x0102_0304)
            .u32(order, undefined_mask)
            .u32(order, 0x1111_1111)
            .u32(order, 0x2222_2222)
            .done();
        let error = validate_change_window_attributes(undefined.len(), undefined_mask)
            .expect_err("undefined mask bit must fail");
        ensure!(
            error.kind == WireErrorKind::BadValue,
            "{order:?} undefined bit was {:?}",
            error.kind
        );
        ensure!(
            error.bad_value == undefined_mask,
            "{order:?} BadValue payload was {:#x}",
            error.bad_value
        );
        let envelope = encode_error(order.wire(), ERROR_CODE_BAD_VALUE, 9, error.bad_value, 2, 0);
        ensure!(
            envelope[1] == ERROR_CODE_BAD_VALUE,
            "{order:?} error envelope code"
        );
        ensure!(
            envelope[4..8]
                == match order {
                    Order::Le => undefined_mask.to_le_bytes(),
                    Order::Be => undefined_mask.to_be_bytes(),
                },
            "{order:?} BadValue envelope bytes 4..8 were {:?}",
            &envelope[4..8]
        );
        println!("TC-06 {order:?}: missing/extra slots BadLength, undefined bit BadValue");
    }
    Ok(())
}
