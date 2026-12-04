use crate::ensure;
use crate::session::{xc_misc_major, xc_misc_server, Client};
use crate::wirebytes::{Order, Raw};
use crate::xc_misc::{
    get_list_request, get_range_request, get_version_request, parse_list, parse_range,
};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = xc_misc_server();
        let mut client = Client::connect(&mut server, order);
        let major = xc_misc_major(&mut client, &mut server, order)?;

        // A fresh connection may use range and list before any version
        // exchange; compare every byte with an independent encoding.
        let range = client.roundtrip(&mut server, &get_range_request(order, major));
        let parsed = parse_range(order, &range)?;
        let sequence = order.u16(&range[2..4]);
        let expected = Raw::new()
            .u8(1)
            .u8(0)
            .u16(order, sequence)
            .u32(order, 0)
            .u32(order, parsed.start)
            .u32(order, parsed.count)
            .pad(16)
            .done();
        ensure!(
            range == expected,
            "{order:?} range bytes differ from the independent encoding"
        );

        let list = client.roundtrip(&mut server, &get_list_request(order, major, 2));
        let ids = parse_list(order, &list)?;
        let sequence = order.u16(&list[2..4]);
        let mut expected = Raw::new()
            .u8(1)
            .u8(0)
            .u16(order, sequence)
            .u32(order, ids.len() as u32)
            .u32(order, ids.len() as u32)
            .pad(20);
        for id in &ids {
            expected = expected.u32(order, *id);
        }
        ensure!(
            list == expected.done(),
            "{order:?} list bytes differ from the independent encoding"
        );

        // Any client version negotiates 1.1.
        for (client_major, client_minor) in [(1u16, 0u16), (1, 1), (2, 0)] {
            let reply = client.roundtrip(
                &mut server,
                &get_version_request(order, major, client_major, client_minor),
            );
            ensure!(
                reply.len() == 32 && reply[0] == 1 && reply[1] == 0,
                "{order:?} GetVersion({client_major}.{client_minor}) shape"
            );
            let sequence = order.u16(&reply[2..4]);
            let expected = Raw::new()
                .u8(1)
                .u8(0)
                .u16(order, sequence)
                .u32(order, 0)
                .u16(order, 1)
                .u16(order, 1)
                .pad(20)
                .done();
            ensure!(
                reply == expected,
                "{order:?} GetVersion({client_major}.{client_minor}) bytes"
            );
        }

        println!("TC-53 {order:?}: XC-MISC negotiates 1.1 and matches independent bytes");
    }
    Ok(())
}
