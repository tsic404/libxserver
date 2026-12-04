use crate::ensure;
use crate::session::{xc_misc_major, xc_misc_server_with, Client};
use crate::wirebytes::Order;
use crate::xc_misc::{
    create_window, get_geometry, get_list_request, get_range_request, parse_list, parse_range,
};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // Setup is 132 bytes; 160 leaves room for five geometry replies and
        // rejects the sixth packet before it can commit a grant.
        let mut server = xc_misc_server_with(0x0003_FFFF, 160);
        let mut stalled = Client::connect(&mut server, order);
        let stalled_major = xc_misc_major(&mut stalled, &mut server, order)?;
        let stalled_range = parse_range(
            order,
            &stalled.roundtrip(&mut server, &get_range_request(order, stalled_major)),
        )?;
        ensure!(stalled_range.count > 0, "{order:?} stalled range empty");

        let mut survivor = Client::connect(&mut server, order);
        let survivor_major = xc_misc_major(&mut survivor, &mut server, order)?;
        let survivor_range = parse_range(
            order,
            &survivor.roundtrip(&mut server, &get_range_request(order, survivor_major)),
        )?;
        ensure!(survivor_range.count > 0, "{order:?} survivor range empty");

        // The rejected reply never reaches the client, so "commits no grant"
        // is a code-path property: IDs are recorded only after the queue
        // accepts the bytes. This test observes the disconnect and that the
        // survivor's grants and session stay intact.
        // Queue five 32-byte replies and then a range reply in one pass.
        let mut burst = Vec::new();
        for _ in 0..5 {
            burst.extend_from_slice(&get_geometry(order, survivor.root));
        }
        burst.extend_from_slice(&get_range_request(order, stalled_major));
        stalled.send_and_pump(&mut server, &burst);
        ensure!(
            server.client_count() == 1,
            "{order:?} rejected reply did not reclaim the stalled client"
        );

        // The survivor still uses its own grant and a core round trip.
        survivor.send_and_pump(
            &mut server,
            &create_window(order, survivor_range.start, survivor.root, 2, 2),
        );
        let geometry = survivor.roundtrip(&mut server, &get_geometry(order, survivor_range.start));
        ensure!(
            geometry[0] == 1,
            "{order:?} survivor grant blocked by the rejected reply"
        );
        let ids = parse_list(
            order,
            &survivor.roundtrip(&mut server, &get_list_request(order, survivor_major, 2)),
        )?;
        ensure!(
            !ids.contains(&stalled_range.start),
            "{order:?} stalled client's grant leaked to the survivor"
        );

        println!("TC-49 {order:?}: rejected replies commit no grant and reclaim cleanly");
    }
    Ok(())
}
