use crate::ensure;
use crate::session::{parse_error, xc_misc_major, xc_misc_server_with_limits, Client};
use crate::wirebytes::Order;
use crate::xc_misc::{create_window, destroy_window, get_geometry, get_list_request, parse_list};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let root_bytes = 640usize * 480 * 4;
        let mut server = xc_misc_server_with_limits(0x0003_FFFF, 256 * 1024, root_bytes + 4);
        let mut client = Client::connect(&mut server, order);
        let major = xc_misc_major(&mut client, &mut server, order)?;
        let ids = parse_list(
            order,
            &client.roundtrip(&mut server, &get_list_request(order, major, 2)),
        )?;
        ensure!(ids.len() == 2, "{order:?} missing grants");

        client.send_and_pump(
            &mut server,
            &create_window(order, ids[0], client.root, 1, 1),
        );
        let error = parse_error(
            order,
            &client.roundtrip(
                &mut server,
                &create_window(order, ids[1], client.root, 1, 1),
            ),
        );
        ensure!(
            error.code == 11 && error.major == 1,
            "{order:?} over-budget grant code {} major {}",
            error.code,
            error.major
        );

        // Freeing the first window makes room; the unconsumed grant works.
        client.send_and_pump(&mut server, &destroy_window(order, ids[0]));
        client.send_and_pump(
            &mut server,
            &create_window(order, ids[1], client.root, 1, 1),
        );
        let geometry = client.roundtrip(&mut server, &get_geometry(order, ids[1]));
        ensure!(
            geometry[0] == 1 && geometry[1] == 24,
            "{order:?} grant {:#x} unusable after freeing space",
            ids[1]
        );

        println!("TC-48 {order:?}: granted creates honor the pixel budget");
    }
    Ok(())
}
