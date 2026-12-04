use crate::ensure;
use crate::session::{xc_misc_major, xc_misc_server_with, Client};
use crate::wirebytes::Order;
use crate::xc_misc::{create_window, get_geometry, get_list_request, parse_list};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mask = 0x3Fu32;
        let mut server = xc_misc_server_with(mask, 256 * 1024);
        let mut first = Client::connect(&mut server, order);
        let major = xc_misc_major(&mut first, &mut server, order)?;
        let grant = parse_list(
            order,
            &first.roundtrip(&mut server, &get_list_request(order, major, 1)),
        )?;
        ensure!(grant.len() == 1, "{order:?} first grant missing");
        let reserved = grant[0];
        let base = first.base;
        drop(first);
        for _ in 0..100 {
            server.run_until_idle();
            if server.client_count() == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        ensure!(
            server.client_count() == 0,
            "{order:?} closed connection was not reclaimed"
        );

        // The next connection reuses the released allocation slot.
        let mut second = Client::connect(&mut server, order);
        ensure!(
            second.base == base,
            "{order:?} allocation slot not reused: {:#x} vs {base:#x}",
            second.base
        );
        let major = xc_misc_major(&mut second, &mut server, order)?;
        let offset = reserved & mask;
        let mut request = Vec::new();
        let mut probe = second.base;
        for index in 0..=mask {
            let id = second.base | index;
            if id == reserved {
                continue;
            }
            if probe == reserved {
                probe = id;
            }
            request.extend_from_slice(&create_window(order, id, second.root, 1, 1));
        }
        second.send_and_pump(&mut server, &request);
        let geometry = second.roundtrip(&mut server, &get_geometry(order, probe));
        ensure!(
            geometry[0] == 1,
            "{order:?} allocation fill failed before {probe:#x} (offset {offset})"
        );

        let ids = parse_list(
            order,
            &second.roundtrip(&mut server, &get_list_request(order, major, 1)),
        )?;
        ensure!(
            ids == vec![reserved],
            "{order:?} released grant {reserved:#x} was not reservable: {ids:?}"
        );

        println!("TC-46 {order:?}: a closed connection's grant is reservable after slot reuse");
    }
    Ok(())
}
