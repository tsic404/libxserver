use crate::ensure;
use crate::session::{default_server, parse_error, Client};
use crate::wirebytes::{Order, Raw};

/// `GetImage` data follows the setup-advertised LSBFirst image order, not the
/// client connection order (C-4, C-13).
fn pixel(reply: &[u8], width: u32, x: u32, y: u32) -> u32 {
    let offset = 32 + ((y * width + x) * 4) as usize;
    u32::from_le_bytes([
        reply[offset],
        reply[offset + 1],
        reply[offset + 2],
        reply[offset + 3],
    ])
}

fn create_window(order: Order, wid: u32, parent: u32, class: u16) -> Vec<u8> {
    Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 8)
        .u32(order, wid)
        .u32(order, parent)
        .i16(order, 0)
        .i16(order, 0)
        .u16(order, 100)
        .u16(order, 100)
        .u16(order, 0)
        .u16(order, class)
        .u32(order, 0)
        .u32(order, 0)
        .done()
}

fn map_window(order: Order, wid: u32) -> Vec<u8> {
    Raw::new().u8(8).u8(0).u16(order, 2).u32(order, wid).done()
}

fn create_gc(order: Order, gc: u32, drawable: u32, function: u32, foreground: u32) -> Vec<u8> {
    Raw::new()
        .u8(55)
        .u8(0)
        .u16(order, 6)
        .u32(order, gc)
        .u32(order, drawable)
        .u32(order, 5)
        .u32(order, function)
        .u32(order, foreground)
        .done()
}

fn fill(order: Order, drawable: u32, gc: u32, width: u16, height: u16) -> Vec<u8> {
    Raw::new()
        .u8(70)
        .u8(0)
        .u16(order, 5)
        .u32(order, drawable)
        .u32(order, gc)
        .i16(order, 0)
        .i16(order, 0)
        .u16(order, width)
        .u16(order, height)
        .done()
}

fn get_image(order: Order, drawable: u32, width: u16, height: u16) -> Vec<u8> {
    Raw::new()
        .u8(73)
        .u8(2)
        .u16(order, 5)
        .u32(order, drawable)
        .i16(order, 0)
        .i16(order, 0)
        .u16(order, width)
        .u16(order, height)
        .u32(order, 0xFFFF_FFFF)
        .done()
}

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut creator = Client::connect(&mut server, order);
        let mut observer = Client::connect(&mut server, order);
        let root = creator.root;
        let window = creator.xid(1);

        let create = create_window(order, window, root, 1);
        let map = map_window(order, window);
        let mut create_map = create;
        create_map.extend_from_slice(&map);
        creator.send_and_pump(&mut server, &create_map);

        let select = Raw::new()
            .u8(2)
            .u8(0)
            .u16(order, 4)
            .u32(order, root)
            .u32(order, 2048)
            .u32(order, 0x0008_0000)
            .done();
        observer.send_and_pump(&mut server, &select);

        let gc = creator.xid(2);
        creator.send_and_pump(&mut server, &create_gc(order, gc, root, 6, 0x00FF_FFFF));

        let fill_request = Raw::new()
            .u8(70)
            .u8(0)
            .u16(order, 7)
            .u32(order, window)
            .u32(order, gc)
            .i16(order, 10)
            .i16(order, 10)
            .u16(order, 40)
            .u16(order, 40)
            .i16(order, 30)
            .i16(order, 30)
            .u16(order, 40)
            .u16(order, 40)
            .done();
        creator.send_and_pump(&mut server, &fill_request);

        let reply = creator.roundtrip(&mut server, &get_image(order, window, 90, 90));
        ensure!(
            reply[0] == 1 && reply.len() == 32 + 90 * 90 * 4,
            "{order:?} image reply shape"
        );
        ensure!(pixel(&reply, 90, 0, 0) == 0, "{order:?} untouched pixel");
        ensure!(
            pixel(&reply, 90, 12, 12) == 0x00FF_FFFF,
            "{order:?} first rectangle pixel {:#x}",
            pixel(&reply, 90, 12, 12)
        );
        ensure!(
            pixel(&reply, 90, 55, 55) == 0x00FF_FFFF,
            "{order:?} second rectangle pixel {:#x}",
            pixel(&reply, 90, 55, 55)
        );
        ensure!(
            pixel(&reply, 90, 35, 35) == 0,
            "{order:?} GXxor overlap pixel {:#x}",
            pixel(&reply, 90, 35, 35)
        );
        ensure!(
            pixel(&reply, 90, 80, 80) == 0,
            "{order:?} outside pixel {:#x}",
            pixel(&reply, 90, 80, 80)
        );
        let white_offset = 32 + ((12 * 90 + 12) * 4) as usize;
        ensure!(
            reply[white_offset..white_offset + 4] == [0xFF, 0xFF, 0xFF, 0x00],
            "{order:?} image data is not LSBFirst: {:02x?}",
            &reply[white_offset..white_offset + 4]
        );

        drop(creator);
        server.run_until_idle();
        let event = observer.event();
        ensure!(
            event[0] == 17,
            "{order:?} expected DestroyNotify, got type {}",
            event[0]
        );
        ensure!(
            order.u16(&event[2..4]) == 1,
            "{order:?} DestroyNotify sequence {}",
            order.u16(&event[2..4])
        );
        ensure!(
            order.u32(&event[4..8]) == root && order.u32(&event[8..12]) == window,
            "{order:?} DestroyNotify windows"
        );

        let error = parse_error(
            order,
            &observer.roundtrip(
                &mut server,
                &Raw::new()
                    .u8(14)
                    .u8(0)
                    .u16(order, 2)
                    .u32(order, window)
                    .done(),
            ),
        );
        ensure!(
            error.code == 9,
            "{order:?} destroyed window is still a drawable (code {})",
            error.code
        );

        stacking(order)?;
        println!("TC-16 {order:?}: GXxor overlap pixels, stacking, disconnect cleanup, LSBFirst read-back");
    }
    Ok(())
}

/// Child windows clip parent fills, same-depth inferiors compose into parent
/// read-back, and pixmap read-back reports no visual (C-11, C-13).
fn stacking(order: Order) -> Result<(), String> {
    let mut server = default_server();
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let parent = client.xid(1);
    let child = client.xid(2);
    let unmapped = client.xid(3);
    let pixmap = client.xid(4);
    let white = client.xid(5);
    let black = client.xid(6);
    let red = client.xid(7);

    let mut setup = create_window(order, parent, root, 1);
    setup.extend_from_slice(&map_window(order, parent));
    client.send_and_pump(&mut server, &setup);
    client.send_and_pump(&mut server, &create_gc(order, white, root, 3, 0x00FF_FFFF));
    client.send_and_pump(&mut server, &fill(order, parent, white, 60, 60));

    let mut child_setup = Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 8)
        .u32(order, child)
        .u32(order, parent)
        .i16(order, 10)
        .i16(order, 10)
        .u16(order, 20)
        .u16(order, 20)
        .u16(order, 0)
        .u16(order, 1)
        .u32(order, 0)
        .u32(order, 0)
        .done();
    child_setup.extend_from_slice(&map_window(order, child));
    client.send_and_pump(&mut server, &child_setup);
    client.send_and_pump(&mut server, &create_gc(order, red, root, 3, 0x0000_FF00));
    client.send_and_pump(&mut server, &fill(order, child, red, 20, 20));

    let reply = client.roundtrip(&mut server, &get_image(order, parent, 60, 60));
    ensure!(
        pixel(&reply, 60, 15, 15) == 0x0000_FF00,
        "{order:?} inferior was not composed over the parent"
    );
    ensure!(
        pixel(&reply, 60, 5, 5) == 0x00FF_FFFF,
        "{order:?} parent pixel before the covering fill"
    );

    client.send_and_pump(&mut server, &create_gc(order, black, root, 3, 0));
    client.send_and_pump(&mut server, &fill(order, parent, black, 60, 60));
    let reply = client.roundtrip(&mut server, &get_image(order, parent, 60, 60));
    ensure!(
        pixel(&reply, 60, 5, 5) == 0,
        "{order:?} parent fill outside the child did not apply"
    );
    ensure!(
        pixel(&reply, 60, 15, 15) == 0x0000_FF00,
        "{order:?} parent fill overwrote the composed inferior"
    );

    client.send_and_pump(
        &mut server,
        &Raw::new()
            .u8(4)
            .u8(0)
            .u16(order, 2)
            .u32(order, child)
            .done(),
    );
    let reply = client.roundtrip(&mut server, &get_image(order, parent, 60, 60));
    ensure!(
        pixel(&reply, 60, 15, 15) == 0x00FF_FFFF,
        "{order:?} parent fill was not clipped by the child"
    );

    client.send_and_pump(&mut server, &create_window(order, unmapped, root, 1));
    let error = parse_error(
        order,
        &client.roundtrip(&mut server, &get_image(order, unmapped, 5, 5)),
    );
    ensure!(
        error.code == 8,
        "{order:?} unmapped GetImage code {}",
        error.code
    );

    // A bordered child composites its border band, while parent fills clip the
    // same outer extent (C-13).
    let bordered = client.xid(8);
    let mut bordered_setup = Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 9)
        .u32(order, bordered)
        .u32(order, parent)
        .i16(order, 40)
        .i16(order, 40)
        .u16(order, 10)
        .u16(order, 10)
        .u16(order, 3)
        .u16(order, 1)
        .u32(order, 0)
        .u32(order, 8)
        .u32(order, 0x0000_00FF)
        .done();
    bordered_setup.extend_from_slice(&map_window(order, bordered));
    client.send_and_pump(&mut server, &bordered_setup);
    client.send_and_pump(&mut server, &fill(order, bordered, red, 10, 10));
    let reply = client.roundtrip(&mut server, &get_image(order, parent, 60, 60));
    ensure!(
        pixel(&reply, 60, 41, 41) == 0x0000_00FF,
        "{order:?} child border band was not composed"
    );
    ensure!(
        pixel(&reply, 60, 45, 45) == 0x0000_FF00,
        "{order:?} bordered child interior was not composed"
    );

    let distinct = client.xid(10);
    client.send_and_pump(
        &mut server,
        &create_gc(order, distinct, root, 3, 0x0011_2233),
    );
    client.send_and_pump(&mut server, &fill(order, parent, distinct, 60, 60));
    let reply = client.roundtrip(&mut server, &get_image(order, parent, 60, 60));
    ensure!(
        pixel(&reply, 60, 41, 41) == 0x0000_00FF,
        "{order:?} border band changed after a parent fill"
    );
    ensure!(
        pixel(&reply, 60, 5, 5) == 0x0011_2233,
        "{order:?} parent fill outside the bordered child did not apply"
    );
    client.send_and_pump(
        &mut server,
        &Raw::new()
            .u8(4)
            .u8(0)
            .u16(order, 2)
            .u32(order, bordered)
            .done(),
    );
    let reply = client.roundtrip(&mut server, &get_image(order, parent, 60, 60));
    ensure!(
        pixel(&reply, 60, 41, 41) == 0,
        "{order:?} parent fill was not clipped by the child border band"
    );

    // A bordered middle window may hang partly off the root's top-left: its
    // interior origin, and the nested child's root origin, only become
    // non-negative when every ancestor border is counted (C-13). Reading the
    // child stays inside the child's own pixels, so only the root-space bound
    // check of GetImage can reject it.
    let middle = client.xid(12);
    let nested = client.xid(13);
    let middle_offset = -6i16;
    let middle_border = 6u16;
    let mut middle_setup = Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 8)
        .u32(order, middle)
        .u32(order, root)
        .i16(order, middle_offset)
        .i16(order, middle_offset)
        .u16(order, 40)
        .u16(order, 40)
        .u16(order, middle_border)
        .u16(order, 1)
        .u32(order, 0)
        .u32(order, 0)
        .done();
    middle_setup.extend_from_slice(&map_window(order, middle));
    client.send_and_pump(&mut server, &middle_setup);

    let mut nested_setup = Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 8)
        .u32(order, nested)
        .u32(order, middle)
        .i16(order, 2)
        .i16(order, 2)
        .u16(order, 16)
        .u16(order, 16)
        .u16(order, 0)
        .u16(order, 1)
        .u32(order, 0)
        .u32(order, 0)
        .done();
    nested_setup.extend_from_slice(&map_window(order, nested));
    client.send_and_pump(&mut server, &nested_setup);

    let nested_gc = client.xid(14);
    client.send_and_pump(
        &mut server,
        &create_gc(order, nested_gc, root, 3, 0x0012_3456),
    );
    client.send_and_pump(&mut server, &fill(order, nested, nested_gc, 16, 16));

    let reply = client.roundtrip(&mut server, &get_image(order, nested, 16, 16));
    ensure!(
        reply[0] == 1 && reply.len() == 32 + 16 * 16 * 4,
        "{order:?} nested child under a bordered ancestor at negative root coordinates was rejected"
    );
    ensure!(
        pixel(&reply, 16, 0, 0) == 0x0012_3456 && pixel(&reply, 16, 15, 15) == 0x0012_3456,
        "{order:?} nested child pixels {:#x} {:#x}",
        pixel(&reply, 16, 0, 0),
        pixel(&reply, 16, 15, 15)
    );

    // GetImage must reject a rectangle that leaves the screen even when it is
    // inside the window (C-13).
    let edge = client.xid(11);
    let edge_x = client.width - 20;
    let mut edge_setup = Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 8)
        .u32(order, edge)
        .u32(order, root)
        .i16(order, edge_x as i16)
        .i16(order, 0)
        .u16(order, 50)
        .u16(order, 50)
        .u16(order, 0)
        .u16(order, 1)
        .u32(order, 0)
        .u32(order, 0)
        .done();
    edge_setup.extend_from_slice(&map_window(order, edge));
    client.send_and_pump(&mut server, &edge_setup);
    let reply = client.roundtrip(&mut server, &get_image(order, edge, 20, 20));
    ensure!(
        reply[0] == 1,
        "{order:?} fully visible edge window rectangle was rejected"
    );
    let error = parse_error(
        order,
        &client.roundtrip(&mut server, &get_image(order, edge, 30, 30)),
    );
    ensure!(
        error.code == 8,
        "{order:?} off-screen GetImage code {}",
        error.code
    );
    let create_pixmap = Raw::new()
        .u8(53)
        .u8(24)
        .u16(order, 4)
        .u32(order, pixmap)
        .u32(order, root)
        .u16(order, 10)
        .u16(order, 10)
        .done();
    client.send_and_pump(&mut server, &create_pixmap);
    client.send_and_pump(&mut server, &fill(order, pixmap, white, 10, 10));
    let reply = client.roundtrip(&mut server, &get_image(order, pixmap, 10, 10));
    ensure!(
        order.u32(&reply[8..12]) == 0,
        "{order:?} pixmap visual {:#x}",
        order.u32(&reply[8..12])
    );
    ensure!(
        pixel(&reply, 10, 2, 2) == 0x00FF_FFFF,
        "{order:?} pixmap pixel"
    );
    ensure!(
        reply[32..36] == [0xFF, 0xFF, 0xFF, 0x00],
        "{order:?} pixmap image data is not LSBFirst"
    );
    Ok(())
}
