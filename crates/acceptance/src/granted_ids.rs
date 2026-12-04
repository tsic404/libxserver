use crate::ensure;
use crate::session::{parse_error, xc_misc_major, xc_misc_server, Client};
use crate::wirebytes::Order;
use crate::xc_misc::{
    create_gc, create_pixmap, create_window, destroy_window, get_geometry, get_list_request,
    get_range_request, parse_list, parse_range,
};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = xc_misc_server();
        let mut client = Client::connect(&mut server, order);
        let major = xc_misc_major(&mut client, &mut server, order)?;
        let allocation_end = client.base | client.mask;

        let range = parse_range(
            order,
            &client.roundtrip(&mut server, &get_range_request(order, major)),
        )?;
        ensure!(
            range.count > 0 && range.count <= 256,
            "{order:?} range count {}",
            range.count
        );
        ensure!(
            range.start != 0
                && range.start >= client.base
                && range.start + range.count - 1 <= allocation_end,
            "{order:?} range {:#x}+{} outside allocation",
            range.start,
            range.count
        );

        let ids = parse_list(
            order,
            &client.roundtrip(&mut server, &get_list_request(order, major, 16)),
        )?;
        ensure!(ids.len() == 16, "{order:?} list length {}", ids.len());
        let mut seen = std::collections::BTreeSet::new();
        for id in &ids {
            ensure!(
                *id != 0 && *id >= client.base && *id <= allocation_end,
                "{order:?} list ID {id:#x} outside setup"
            );
            ensure!(
                !(range.start..range.start + range.count).contains(id),
                "{order:?} list ID {id:#x} overlaps the held range"
            );
            ensure!(seen.insert(*id), "{order:?} list repeated {id:#x}");
        }

        // Granted IDs create ordinary resources in the same connection.
        client.send_and_pump(
            &mut server,
            &create_window(order, range.start, client.root, 2, 2),
        );
        client.send_and_pump(
            &mut server,
            &create_pixmap(order, ids[0], client.root, 2, 2),
        );
        client.send_and_pump(&mut server, &create_gc(order, ids[1], client.root));
        for drawable in [range.start, ids[0]] {
            let reply = client.roundtrip(&mut server, &get_geometry(order, drawable));
            ensure!(
                reply[0] == 1 && reply[1] == 24,
                "{order:?} granted drawable {drawable:#x} depth {}",
                reply[1]
            );
        }

        // A live ID stays unavailable to a second resource type.
        let error = parse_error(
            order,
            &client.roundtrip(
                &mut server,
                &create_pixmap(order, range.start, client.root, 1, 1),
            ),
        );
        ensure!(
            error.code == 14 && error.major == 53,
            "{order:?} live-ID reuse code {} major {}",
            error.code,
            error.major
        );

        // Freeing the resource makes the ID usable again.
        client.send_and_pump(&mut server, &destroy_window(order, range.start));
        client.send_and_pump(
            &mut server,
            &create_pixmap(order, range.start, client.root, 1, 1),
        );
        let reply = client.roundtrip(&mut server, &get_geometry(order, range.start));
        ensure!(
            reply[0] == 1 && reply[1] == 24,
            "{order:?} freed ID {:#x} was not reusable",
            range.start
        );

        // Fresh grants exclude every live ID.
        let live = [range.start, ids[0], ids[1]];
        let fresh = parse_list(
            order,
            &client.roundtrip(&mut server, &get_list_request(order, major, 8)),
        )?;
        ensure!(
            fresh.len() == 8,
            "{order:?} fresh list length {}",
            fresh.len()
        );
        for id in &fresh {
            ensure!(!live.contains(id), "{order:?} fresh grant {id:#x} is live");
        }

        println!("TC-41 {order:?}: grants are unique, usable, and disjoint from live IDs");
    }
    Ok(())
}
