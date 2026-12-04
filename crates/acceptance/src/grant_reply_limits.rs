use crate::ensure;
use crate::session::{xc_misc_major, xc_misc_server, xc_misc_server_with, Client};
use crate::wirebytes::Order;
use crate::xc_misc::{get_geometry, get_list_request, parse_list};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = xc_misc_server();
        let mut client = Client::connect(&mut server, order);
        let major = xc_misc_major(&mut client, &mut server, order)?;

        // Demand is capped by the 256-ID reply limit, never by the request.
        for (demand, expected) in [
            (0u32, 0usize),
            (1, 1),
            (256, 256),
            (257, 256),
            (u32::MAX, 256),
        ] {
            let reply = client.roundtrip(&mut server, &get_list_request(order, major, demand));
            let ids = parse_list(order, &reply)?;
            ensure!(
                ids.len() == expected,
                "{order:?} demand {demand} returned {} IDs, want {expected}",
                ids.len()
            );
            ensure!(
                reply.len() == 32 + expected * 4,
                "{order:?} demand {demand} frame length {}",
                reply.len()
            );
        }

        // The output bound caps a large reply to what fits beside its header.
        let mut bounded = xc_misc_server_with(0x0003_FFFF, 1024);
        let mut client = Client::connect(&mut bounded, order);
        let major = xc_misc_major(&mut client, &mut bounded, order)?;
        let reply = client.roundtrip(&mut bounded, &get_list_request(order, major, u32::MAX));
        let ids = parse_list(order, &reply)?;
        ensure!(
            ids.len() == 248,
            "{order:?} 1024-byte bound returned {} IDs, want 248",
            ids.len()
        );
        ensure!(
            reply.len() == 1024,
            "{order:?} bounded reply length {}",
            reply.len()
        );
        let geometry = client.roundtrip(&mut bounded, &get_geometry(order, client.root));
        ensure!(
            geometry[0] == 1,
            "{order:?} core round trip after bounded list"
        );

        println!("TC-42 {order:?}: list replies honor demand and output limits");
    }
    Ok(())
}
