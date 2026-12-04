//! TC-51 / AC-22: selection 0 keeps the frozen core-only profile.

use crate::ensure;
use crate::session::{
    default_server, list_extensions_request, parse_error, query_extension_request, Client,
};
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);

        // Selection 0 is core-only: an empty list and a zeroed XC-MISC miss.
        let list = client.roundtrip(&mut server, &list_extensions_request(order));
        ensure!(
            list[0] == 1 && list[1] == 0 && list.len() == 32,
            "{order:?} selection 0 ListExtensions names_len {} len {}",
            list[1],
            list.len()
        );
        let miss = client.roundtrip(&mut server, &query_extension_request(order, b"XC-MISC"));
        ensure!(
            miss[0] == 1 && miss[8] == 0,
            "{order:?} selection 0 XC-MISC present {}",
            miss[8]
        );
        ensure!(
            miss[9] == 0 && miss[10] == 0 && miss[11] == 0,
            "{order:?} selection 0 XC-MISC returned opcode/bases"
        );

        // An unassigned extension major is a framed BadRequest.
        let unassigned = Raw::new().u8(128).u8(0).u16(order, 2).u32(order, 0).done();
        let error = parse_error(order, &client.roundtrip(&mut server, &unassigned));
        ensure!(
            error.code == 1 && error.major == 128 && error.minor == 0,
            "{order:?} unassigned major code {} major {} minor {}",
            error.code,
            error.major,
            error.minor
        );
        ensure!(
            error.sequence == 3,
            "{order:?} unassigned major sequence {}",
            error.sequence
        );

        // Core geometry still succeeds on the same session.
        let root = client.root;
        let geometry = Raw::new()
            .u8(14)
            .u8(0)
            .u16(order, 2)
            .u32(order, root)
            .done();
        let reply = client.roundtrip(&mut server, &geometry);
        ensure!(
            reply[0] == 1 && reply[1] == 24,
            "{order:?} GetGeometry depth {}",
            reply[1]
        );
        ensure!(
            order.u16(&reply[2..4]) == 4,
            "{order:?} GetGeometry sequence {}",
            order.u16(&reply[2..4])
        );
        ensure!(
            order.u32(&reply[8..12]) == root
                && order.u16(&reply[16..18]) == client.width
                && order.u16(&reply[18..20]) == client.height,
            "{order:?} GetGeometry root/geometry"
        );

        let list = client.roundtrip(&mut server, &list_extensions_request(order));
        ensure!(
            list[0] == 1 && list[1] == 0 && order.u16(&list[2..4]) == 5,
            "{order:?} session did not continue after core geometry"
        );

        println!("TC-51 {order:?}: selection 0 keeps the frozen core-only profile");
    }
    Ok(())
}
