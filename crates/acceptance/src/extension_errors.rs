//! TC-40 / AC-24: framed errors keep opcode, minor, sequence and session.

use crate::ensure;
use crate::session::{
    default_server, list_extensions_request, parse_error, query_extension_request, test_server,
    Client,
};
use crate::wirebytes::{Order, Raw};

fn echo_request(order: Order, major: u8, minor: u8, value: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(minor)
        .u16(order, 2)
        .u32(order, value)
        .done()
}

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // Extension off: an unassigned major is a framed BadRequest carrying
        // the failed opcode and minor.
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let unassigned = echo_request(order, 128, 1, 0x1111_2222);
        let error = parse_error(order, &client.roundtrip(&mut server, &unassigned));
        ensure!(
            error.code == 1 && error.major == 128 && error.minor == 1,
            "{order:?} unassigned major code {} major {} minor {}",
            error.code,
            error.major,
            error.minor
        );
        ensure!(
            error.sequence == 1,
            "{order:?} unassigned major sequence {}",
            error.sequence
        );
        let list = client.roundtrip(&mut server, &list_extensions_request(order));
        ensure!(
            list[0] == 1 && order.u16(&list[2..4]) == 2 && list[1] == 0,
            "{order:?} session did not continue after BadRequest"
        );

        // Extension on: unknown minor and a bad known-minor shape keep their
        // own error codes and sequence.
        let mut server = test_server();
        let mut client = Client::connect(&mut server, order);
        let present = client.roundtrip(
            &mut server,
            &query_extension_request(order, b"LIBXSERVER-TEST"),
        );
        ensure!(present[8] == 1, "{order:?} LIBXSERVER-TEST absent");
        let major = present[9];

        let unknown = echo_request(order, major, 2, 0);
        let error = parse_error(order, &client.roundtrip(&mut server, &unknown));
        ensure!(
            error.code == 1 && error.major == major && error.minor == 2,
            "{order:?} unknown minor code {} major {} minor {}",
            error.code,
            error.major,
            error.minor
        );
        ensure!(
            error.sequence == 2,
            "{order:?} unknown minor sequence {}",
            error.sequence
        );

        let short = Raw::new().u8(major).u8(1).u16(order, 1).done();
        let error = parse_error(order, &client.roundtrip(&mut server, &short));
        ensure!(
            error.code == 16 && error.major == major && error.minor == 1,
            "{order:?} bad Echo32 shape code {} major {} minor {}",
            error.code,
            error.major,
            error.minor
        );
        ensure!(
            error.sequence == 3,
            "{order:?} bad shape sequence {}",
            error.sequence
        );

        let reply = client.roundtrip(&mut server, &echo_request(order, major, 1, 0xCAFE_F00D));
        ensure!(
            reply[0] == 1 && order.u16(&reply[2..4]) == 4,
            "{order:?} next valid reply sequence {}",
            order.u16(&reply[2..4])
        );
        ensure!(
            order.u32(&reply[8..12]) == 0xCAFE_F00D,
            "{order:?} next valid Echo32 value {:#x}",
            order.u32(&reply[8..12])
        );

        println!("TC-40 {order:?}: framed errors keep opcode, minor, sequence and session");
    }
    Ok(())
}
