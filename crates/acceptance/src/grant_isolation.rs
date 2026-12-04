use crate::ensure;
use crate::session::{parse_error, xc_misc_major, xc_misc_server, Client};
use crate::wirebytes::{Order, Raw};
use crate::xc_misc::{
    create_window, get_geometry, get_list_request, get_range_request, map_window, parse_list,
    parse_range,
};

fn select_substructure(order: Order, root: u32) -> Vec<u8> {
    Raw::new()
        .u8(2)
        .u8(0)
        .u16(order, 4)
        .u32(order, root)
        .u32(order, 1 << 11)
        .u32(order, 1 << 19)
        .done()
}

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = xc_misc_server();
        let mut owner = Client::connect(&mut server, order);
        let owner_major = xc_misc_major(&mut owner, &mut server, order)?;
        let mut observer = Client::connect(&mut server, order);
        let observer_major = xc_misc_major(&mut observer, &mut server, order)?;

        let owner_range = parse_range(
            order,
            &owner.roundtrip(&mut server, &get_range_request(order, owner_major)),
        )?;
        let observer_range = parse_range(
            order,
            &observer.roundtrip(&mut server, &get_range_request(order, observer_major)),
        )?;
        ensure!(
            owner_range.count > 0 && observer_range.count > 0,
            "{order:?} empty range"
        );
        ensure!(
            owner_range.start != observer_range.start,
            "{order:?} two connections shared an allocation"
        );

        // Another connection cannot use or obtain the owner's grant.
        let error = parse_error(
            order,
            &observer.roundtrip(
                &mut server,
                &create_window(order, owner_range.start, observer.root, 1, 1),
            ),
        );
        ensure!(
            error.code == 14 && error.major == 1,
            "{order:?} foreign grant code {} major {}",
            error.code,
            error.major
        );
        let observer_ids = parse_list(
            order,
            &observer.roundtrip(&mut server, &get_list_request(order, observer_major, 256)),
        )?;
        ensure!(
            !observer_ids.contains(&owner_range.start),
            "{order:?} observer obtained the owner's grant"
        );

        // The owner maps a granted window, then closes with unused grants.
        observer.send_and_pump(&mut server, &select_substructure(order, observer.root));
        let window = owner_range.start;
        owner.send_and_pump(&mut server, &create_window(order, window, owner.root, 4, 4));
        owner.send_and_pump(&mut server, &map_window(order, window));
        let create = observer.wait_event(&mut server);
        let map = observer.wait_event(&mut server);
        ensure!(
            create[0] == 16 && map[0] == 19,
            "{order:?} observer events {} {}",
            create[0],
            map[0]
        );
        drop(owner);
        let destroy = observer.wait_event(&mut server);
        ensure!(
            destroy[0] == 17 && order.u32(&destroy[8..12]) == window,
            "{order:?} missing DestroyNotify for {window:#x}"
        );

        // The observer still uses its own grant and completes a core round trip.
        observer.send_and_pump(
            &mut server,
            &create_window(order, observer_range.start, observer.root, 2, 2),
        );
        let own_create = observer.wait_event(&mut server);
        ensure!(
            own_create[0] == 16,
            "{order:?} observer did not receive its own CreateNotify"
        );
        let geometry = observer.roundtrip(&mut server, &get_geometry(order, observer_range.start));
        ensure!(
            geometry[0] == 1 && geometry[1] == 24,
            "{order:?} observer grant unusable after the owner closed"
        );

        println!("TC-45 {order:?}: grants are isolated and reclaimed with their connection");
    }
    Ok(())
}
