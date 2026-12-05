use crate::ensure;
use crate::session::{default_server, parse_error, Client};
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let input_only = client.xid(1);

        let create = Raw::new()
            .u8(1)
            .u8(0)
            .u16(order, 8)
            .u32(order, input_only)
            .u32(order, root)
            .i16(order, 5)
            .i16(order, 6)
            .u16(order, 50)
            .u16(order, 50)
            .u16(order, 0)
            .u16(order, 2)
            .u32(order, 0)
            .u32(order, 0)
            .done();
        client.send_and_pump(&mut server, &create);

        let geometry = client.roundtrip(
            &mut server,
            &Raw::new()
                .u8(14)
                .u8(0)
                .u16(order, 2)
                .u32(order, input_only)
                .done(),
        );
        ensure!(
            geometry[0] == 1 && order.u16(&geometry[2..4]) == 2,
            "{order:?} InputOnly geometry sequence"
        );
        ensure!(
            geometry[1] == 0,
            "{order:?} InputOnly depth {}",
            geometry[1]
        );
        ensure!(
            order.u16(&geometry[20..22]) == 0,
            "{order:?} InputOnly border width {}",
            order.u16(&geometry[20..22])
        );
        ensure!(
            order.u16(&geometry[16..18]) == 50 && order.u16(&geometry[18..20]) == 50,
            "{order:?} InputOnly size"
        );

        let missing_drawable = client.xid(8);
        let missing_gc = client.xid(9);
        let error = parse_error(
            order,
            &client.roundtrip(
                &mut server,
                &Raw::new()
                    .u8(55)
                    .u8(0)
                    .u16(order, 4)
                    .u32(order, missing_gc)
                    .u32(order, missing_drawable)
                    .u32(order, 0)
                    .done(),
            ),
        );
        ensure!(
            error.code == 9 && error.bad_value == missing_drawable && error.major == 55,
            "{order:?} missing CreateGC drawable code {}",
            error.code
        );

        let gc = client.xid(2);
        let create_gc = Raw::new()
            .u8(55)
            .u8(0)
            .u16(order, 4)
            .u32(order, gc)
            .u32(order, root)
            .u32(order, 0)
            .done();
        client.send_and_pump(&mut server, &create_gc);

        let undefined = Raw::new()
            .u8(2)
            .u8(0)
            .u16(order, 4)
            .u32(order, root)
            .u32(order, 0x0010_0000)
            .u32(order, 0)
            .done();
        let error = parse_error(order, &client.roundtrip(&mut server, &undefined));
        ensure!(
            error.code == 2,
            "{order:?} undefined attribute mask code {}",
            error.code
        );

        // `BitGravity` remains a creation-time operand; `BackgroundPixmap=None`
        // is accepted by `ChangeWindowAttributes` for the G9 startup path.
        let unsupported = Raw::new()
            .u8(2)
            .u8(0)
            .u16(order, 4)
            .u32(order, root)
            .u32(order, 0x10)
            .u32(order, 0)
            .done();
        let error = parse_error(order, &client.roundtrip(&mut server, &unsupported));
        ensure!(
            error.code == 17,
            "{order:?} unsupported attribute mask code {}",
            error.code
        );

        let fill = Raw::new()
            .u8(70)
            .u8(0)
            .u16(order, 5)
            .u32(order, input_only)
            .u32(order, gc)
            .i16(order, 0)
            .i16(order, 0)
            .u16(order, 10)
            .u16(order, 10)
            .done();
        let error = parse_error(order, &client.roundtrip(&mut server, &fill));
        ensure!(
            error.code == 8,
            "{order:?} InputOnly fill code {}",
            error.code
        );
        ensure!(
            error.bad_value == input_only && error.major == 70,
            "{order:?} InputOnly fill payload"
        );

        // Root read-back is unchanged: the rejected draw left no damage.
        let image = client.roundtrip(
            &mut server,
            &Raw::new()
                .u8(73)
                .u8(2)
                .u16(order, 5)
                .u32(order, root)
                .i16(order, 0)
                .i16(order, 0)
                .u16(order, 1)
                .u16(order, 1)
                .u32(order, 0xFFFF_FFFF)
                .done(),
        );
        ensure!(
            image[0] == 1 && order.u32(&image[32..36]) == 0,
            "{order:?} root pixel changed after rejected fill"
        );
        println!("TC-15 {order:?}: InputOnly geometry and BadMatch fill");
    }
    Ok(())
}
