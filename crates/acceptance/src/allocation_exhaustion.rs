use crate::ensure;
use crate::session::{xc_misc_major, xc_misc_server_with, Client};
use crate::wirebytes::Order;
use crate::xc_misc::{
    create_window, destroy_window, get_geometry, get_list_request, get_range_request, parse_list,
    parse_range,
};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mask = 0x3Fu32;
        let mut server = xc_misc_server_with(mask, 256 * 1024);
        let mut client = Client::connect(&mut server, order);
        ensure!(
            client.mask == mask,
            "{order:?} setup mask {:#x} differs from {mask:#x}",
            client.mask
        );
        let major = xc_misc_major(&mut client, &mut server, order)?;
        let end = client.base | client.mask;

        // Occupy every ID in this connection's setup allocation.
        let mut request = Vec::new();
        for id in client.base..=end {
            request.extend_from_slice(&create_window(order, id, client.root, 1, 1));
        }
        client.send_and_pump(&mut server, &request);
        let probe = client.roundtrip(&mut server, &get_geometry(order, client.base));
        ensure!(
            probe[0] == 1 && probe[1] == 24,
            "{order:?} occupying the allocation failed at {:#x}",
            client.base
        );

        ensure!(
            parse_range(
                order,
                &client.roundtrip(&mut server, &get_range_request(order, major))
            )?
            .count
                == 0,
            "{order:?} range granted an ID with the allocation full"
        );
        ensure!(
            parse_list(
                order,
                &client.roundtrip(&mut server, &get_list_request(order, major, 4))
            )?
            .is_empty(),
            "{order:?} list granted an ID with the allocation full"
        );

        let freed = client.base | 7;
        client.send_and_pump(&mut server, &destroy_window(order, freed));
        let ids = parse_list(
            order,
            &client.roundtrip(&mut server, &get_list_request(order, major, 1)),
        )?;
        ensure!(
            ids == vec![freed],
            "{order:?} freed ID {freed:#x} was not the only grant: {ids:?}"
        );

        println!("TC-44 {order:?}: a full allocation grants nothing until one ID is freed");
    }
    Ok(())
}
