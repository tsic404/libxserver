use crate::ensure;
use crate::session::{default_server, parse_error, Client};
use crate::wirebytes::{Order, Raw};

fn create_window(order: Order, wid: u32, parent: u32, class: u16) -> Vec<u8> {
    Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 8)
        .u32(order, wid)
        .u32(order, parent)
        .i16(order, 0)
        .i16(order, 0)
        .u16(order, 20)
        .u16(order, 20)
        .u16(order, 0)
        .u16(order, class)
        .u32(order, 0)
        .u32(order, 0)
        .done()
}

fn get_geometry(order: Order, drawable: u32) -> Vec<u8> {
    Raw::new()
        .u8(14)
        .u8(0)
        .u16(order, 2)
        .u32(order, drawable)
        .done()
}

pub fn run() -> Result<(), String> {
    for (owner_order, other_order) in [(Order::Le, Order::Be), (Order::Be, Order::Le)] {
        let mut server = default_server();
        let mut owner = Client::connect(&mut server, owner_order);
        let mut other = Client::connect(&mut server, other_order);
        let root = owner.root;

        let owned = owner.xid(1);
        owner.send_and_pump(&mut server, &create_window(owner_order, owned, root, 1));

        // A foreign consumer may query an existing XID.
        let reply = other.roundtrip(&mut server, &get_geometry(other_order, owned));
        ensure!(
            reply[0] == 1 && other_order.u16(&reply[2..4]) == 1,
            "{other_order:?} foreign geometry query sequence"
        );
        ensure!(
            other_order.u16(&reply[16..18]) == 20 && other_order.u16(&reply[18..20]) == 20,
            "{other_order:?} foreign geometry differs"
        );

        // Creating inside another client's allocation is BadIDChoice.
        let stolen = owner.xid(2);
        let error = parse_error(
            other_order,
            &other.roundtrip(&mut server, &create_window(other_order, stolen, root, 1)),
        );
        ensure!(
            error.code == 14,
            "{other_order:?} foreign allocation error {}",
            error.code
        );
        ensure!(
            error.bad_value == stolen && error.major == 1,
            "{other_order:?} BadIDChoice payload"
        );
        ensure!(
            error.sequence == 2,
            "{other_order:?} BadIDChoice sequence {}",
            error.sequence
        );

        // The rejected XID left no resource behind.
        let error = parse_error(
            other_order,
            &other.roundtrip(&mut server, &get_geometry(other_order, stolen)),
        );
        ensure!(
            error.code == 9,
            "{other_order:?} rejected XID is still a drawable (code {})",
            error.code
        );

        // The owner's original XID is still usable after the failed clone.
        let reply = other.roundtrip(&mut server, &get_geometry(other_order, owned));
        ensure!(reply[0] == 1, "{other_order:?} original XID disappeared");
        println!("TC-14 {owner_order:?}/{other_order:?}: allocation ownership enforced, foreign use permitted");
    }
    Ok(())
}
