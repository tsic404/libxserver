use crate::ensure;
use crate::session::{parse_error, xc_misc_major, xc_misc_server, Client};
use crate::wirebytes::Order;
use crate::xc_misc::{
    create_window, get_geometry, get_list_request, get_range_request, parse_list, parse_range,
};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = xc_misc_server();
        let mut client = Client::connect(&mut server, order);
        let major = xc_misc_major(&mut client, &mut server, order)?;

        let held = parse_range(
            order,
            &client.roundtrip(&mut server, &get_range_request(order, major)),
        )?;
        ensure!(
            held.count > 0 && held.count <= 256,
            "{order:?} held range count {}",
            held.count
        );

        // Fill the shared 4096-grant credit, then exhaustion returns empty.
        let mut granted = held.count as usize;
        loop {
            let ids = parse_list(
                order,
                &client.roundtrip(&mut server, &get_list_request(order, major, 256)),
            )?;
            if ids.is_empty() {
                break;
            }
            granted += ids.len();
        }
        ensure!(
            granted == 4096,
            "{order:?} granted {granted} IDs, want 4096"
        );
        ensure!(
            parse_range(
                order,
                &client.roundtrip(&mut server, &get_range_request(order, major))
            )?
            .count
                == 0,
            "{order:?} range granted at the credit limit"
        );
        ensure!(
            parse_list(
                order,
                &client.roundtrip(&mut server, &get_list_request(order, major, 256))
            )?
            .is_empty(),
            "{order:?} list granted at the credit limit"
        );

        // A failed create does not consume its grant or return credit.
        let error = parse_error(
            order,
            &client.roundtrip(
                &mut server,
                &create_window(order, held.start, client.root, 0, 1),
            ),
        );
        ensure!(
            error.code == 2 && error.major == 1,
            "{order:?} failed create code {} major {}",
            error.code,
            error.major
        );
        ensure!(
            parse_list(
                order,
                &client.roundtrip(&mut server, &get_list_request(order, major, 1))
            )?
            .is_empty(),
            "{order:?} failed create returned credit"
        );

        // A successful create consumes one grant; the next list grants one
        // different ID because the consumed ID is now live.
        client.send_and_pump(
            &mut server,
            &create_window(order, held.start, client.root, 1, 1),
        );
        let ids = parse_list(
            order,
            &client.roundtrip(&mut server, &get_list_request(order, major, 1)),
        )?;
        ensure!(
            ids.len() == 1 && ids[0] != held.start,
            "{order:?} consumed grant was reissued"
        );
        let geometry = client.roundtrip(&mut server, &get_geometry(order, held.start));
        ensure!(
            geometry[0] == 1,
            "{order:?} core round trip after exhaustion"
        );

        println!("TC-43 {order:?}: exhaustion is empty and failed creates keep credit");
    }
    Ok(())
}
