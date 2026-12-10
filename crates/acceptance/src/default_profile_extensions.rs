use crate::ensure;
use crate::session::{default_server, parse_error, Client};
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);

        // The unused data byte is padding and may be nonzero (C-5).
        let list = client.roundtrip(
            &mut server,
            &Raw::new().u8(99).u8(0xAA).u16(order, 1).done(),
        );
        ensure!(
            list[0] == 1 && list[1] == 0,
            "{order:?} default ListExtensions names_len {}",
            list[1]
        );
        ensure!(
            order.u32(&list[4..8]) == 0 && list.len() == 32,
            "{order:?} default ListExtensions body"
        );

        let name = b"LIBXSERVER-TEST";
        let mut query = Raw::new()
            .u8(98)
            .u8(0)
            .u16(order, 6)
            .u16(order, name.len() as u16)
            .u16(order, 0)
            .raw(name)
            .pad((4 - name.len() % 4) % 4)
            .done();
        let reply = client.roundtrip(&mut server, &query);
        ensure!(
            reply[0] == 1 && reply[8] == 0,
            "{order:?} absent QueryExtension present={}",
            reply[8]
        );
        ensure!(
            reply[9] == 0 && reply[10] == 0 && reply[11] == 0,
            "{order:?} absent QueryExtension returned bases"
        );

        query = Raw::new()
            .u8(128)
            .u8(1)
            .u16(order, 2)
            .u32(order, 0x1111_2222)
            .done();
        let error = parse_error(order, &client.roundtrip(&mut server, &query));
        ensure!(
            error.code == 1,
            "{order:?} unregistered major code {}",
            error.code
        );
        ensure!(
            error.major == 128 && error.minor == 1,
            "{order:?} unregistered major payload"
        );

        // Font codecs do not imply a font handler: the stream is one terminal
        // 60-byte record carrying this request's sequence (C-8).
        let pattern = b"fixed";
        let fonts = Raw::new()
            .u8(50)
            .u8(0)
            .u16(order, 4)
            .u16(order, 1)
            .u16(order, pattern.len() as u16)
            .raw(pattern)
            .pad((4 - pattern.len() % 4) % 4)
            .done();
        let reply = client.roundtrip(&mut server, &fonts);
        ensure!(
            reply[0] == 1 && reply[1] == 0,
            "{order:?} ListFontsWithInfo terminator name_len {}",
            reply[1]
        );
        ensure!(
            order.u16(&reply[2..4]) == 4 && reply.len() == 60,
            "{order:?} ListFontsWithInfo reply sequence/length"
        );
        ensure!(
            order.u16(&reply[46..48]) == 0,
            "{order:?} ListFontsWithInfo properties_len"
        );
        println!("TC-17 {order:?}: default profile advertises and dispatches no extension");
    }
    Ok(())
}
