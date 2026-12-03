use std::collections::BTreeSet;

use crate::ensure;
use crate::session::{default_server, Client, COOKIE};
use crate::wirebytes::Order;

pub fn run() -> Result<(), String> {
    for (first_order, second_order) in [(Order::Le, Order::Be), (Order::Be, Order::Le)] {
        let mut server = default_server();
        let first = Client::connect(&mut server, first_order);
        let second = Client::connect(&mut server, second_order);

        for client in [&first, &second] {
            ensure!(
                client.setup_status == 1,
                "{:?} setup status {}",
                client.order,
                client.setup_status
            );
            ensure!(
                client.order.u16(&client.setup[2..4]) == 11
                    && client.order.u16(&client.setup[4..6]) == 0,
                "{:?} setup version",
                client.order
            );
            ensure!(
                client.max_request_units >= 4096,
                "{:?} advertised request cap {}",
                client.order,
                client.max_request_units
            );
            ensure!(client.width > 0 && client.height > 0, "screen size");
            ensure!(
                client.image_byte_order == 0 && client.bitmap_bit_order == 0,
                "{:?} image/bitmap orders are not the fixed LSBFirst pair",
                client.order
            );
            ensure!(client.mask != 0, "XID mask is zero");
            ensure!(
                client.mask.count_ones() >= 18 && client.mask & client.mask.wrapping_add(1) == 0,
                "{:?} XID mask {:#x} is not at least 18 contiguous bits",
                client.order,
                client.mask
            );
            ensure!(
                client.base & client.mask == 0,
                "{:?} XID base {:#x} overlaps mask {:#x}",
                client.order,
                client.base,
                client.mask
            );
        }

        ensure!(
            first.root == second.root,
            "two clients see different roots {:#x} / {:#x}",
            first.root,
            second.root
        );
        ensure!(
            first.width == second.width && first.height == second.height,
            "two clients see different screen geometry"
        );
        ensure!(
            first.base != second.base,
            "two clients received the same XID base {:#x}",
            first.base
        );
        let first_low = first.base;
        let first_high = first.base | first.mask;
        let second_low = second.base;
        let second_high = second.base | second.mask;
        ensure!(
            first_high < second_low || second_high < first_low,
            "XID allocations overlap: {first_low:#x}-{first_high:#x} and {second_low:#x}-{second_high:#x}"
        );

        let vendor_len = first.order.u16(&first.setup[24..26]) as usize;
        ensure!(
            &first.setup[40..40 + vendor_len] == b"libxserver",
            "vendor string"
        );
        ensure!(
            first.order.u16(&first.setup[6..8]) as usize * 4 + 8 == first.setup.len(),
            "setup length field does not describe the reply"
        );
        println!(
            "TC-11 {first_order:?}/{second_order:?}: separate sessions, disjoint allocations, fixed image orders"
        );
    }

    // The setup mask must give every concurrent client a distinct allocation.
    let mut server = default_server();
    let mut clients = Vec::new();
    let mut bases = BTreeSet::new();
    for index in 0..64 {
        let order = if index % 2 == 0 { Order::Le } else { Order::Be };
        let client = Client::connect(&mut server, order);
        ensure!(
            bases.insert(client.base),
            "duplicate XID base {:#x} at client {index}",
            client.base
        );
        clients.push(client);
    }
    ensure!(
        server.client_count() == 64,
        "only {} of 64 clients were admitted",
        server.client_count()
    );
    ensure!(
        Client::open(&mut server, Order::Le, COOKIE).is_err(),
        "a 65th concurrent client was accepted"
    );
    println!("TC-11: 64 concurrent clients hold distinct 18-bit allocations");
    Ok(())
}
