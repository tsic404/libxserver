use crate::ensure;
use crate::session::{parse_error, test_server, Client};
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = test_server();
        let mut client = Client::connect(&mut server, order);

        let list = client.roundtrip(&mut server, &Raw::new().u8(99).u8(0).u16(order, 1).done());
        ensure!(
            list[0] == 1 && list[1] == 1,
            "{order:?} test ListExtensions names_len {}",
            list[1]
        );
        ensure!(
            &list[33..33 + 15] == b"LIBXSERVER-TEST",
            "{order:?} ListExtensions name"
        );

        let name = b"LIBXSERVER-TEST";
        let query = Raw::new()
            .u8(98)
            .u8(0)
            .u16(order, 6)
            .u16(order, name.len() as u16)
            .u16(order, 0)
            .raw(name)
            .pad((4 - name.len() % 4) % 4)
            .done();
        let reply = client.roundtrip(&mut server, &query);
        ensure!(
            reply[0] == 1 && reply[8] == 1,
            "{order:?} QueryExtension present={}",
            reply[8]
        );
        let major = reply[9];
        ensure!(major >= 128, "{order:?} extension major {major}");
        ensure!(
            reply[10] == 0 && reply[11] == 0,
            "{order:?} empty event/error bases were not zero"
        );

        let echo = Raw::new()
            .u8(major)
            .u8(1)
            .u16(order, 2)
            .u32(order, 0xDEAD_BEEF)
            .done();
        let reply = client.roundtrip(&mut server, &echo);
        ensure!(
            reply[0] == 1 && order.u16(&reply[2..4]) == 3,
            "{order:?} Echo32 reply sequence"
        );
        ensure!(
            order.u32(&reply[8..12]) == 0xDEAD_BEEF,
            "{order:?} Echo32 value {:#x}",
            order.u32(&reply[8..12])
        );

        let unknown = Raw::new()
            .u8(major)
            .u8(2)
            .u16(order, 2)
            .u32(order, 0)
            .done();
        let error = parse_error(order, &client.roundtrip(&mut server, &unknown));
        ensure!(
            error.code == 1,
            "{order:?} unknown extension minor code {}",
            error.code
        );
        ensure!(
            error.major == major && error.minor == 2,
            "{order:?} unknown minor payload"
        );
        println!("TC-18 {order:?}: registered LIBXSERVER-TEST discovered and Echo32 works");
    }
    Ok(())
}
