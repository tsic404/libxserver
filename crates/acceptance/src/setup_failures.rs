use crate::ensure;
use crate::session::{parse_error, pump, pump_dispatch, Client, COOKIE};
use crate::wirebytes::{Order, Raw};
use xserver_core::{Server, ServerConfig};

/// One embedded instance with a single client slot, configured the way an ABI
/// host configures `xsv_create_v2`: the failed Setup peer stays open, so only
/// the library can release the slot.
fn single_client_server() -> Server {
    let mut config = ServerConfig::new(COOKIE);
    config.embedded = true;
    config.max_clients = 1;
    Server::new(config).expect("single-client embedded server starts")
}

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // Invalid cookie: the failure envelope and the close both have to come
        // from the budgeted dispatch loop, not `run_until_idle`'s reap pass.
        let mut server = single_client_server();
        let mut refused = Client::open_driven(&mut server, order, b"not-the-cookie", pump_dispatch)
            .map_err(|error| format!("{order:?} refused setup: {error}"))?;
        ensure!(
            refused.setup_status == 0,
            "{order:?} invalid cookie produced status {}",
            refused.setup_status
        );
        let reason_len = refused.setup[1] as usize;
        ensure!(reason_len > 0, "{order:?} empty setup failure reason");
        ensure!(
            order.u16(&refused.setup[2..4]) == 11 && order.u16(&refused.setup[4..6]) == 0,
            "{order:?} failure envelope version"
        );
        ensure!(
            order.u16(&refused.setup[6..8]) as usize * 4 + 8 == refused.setup.len(),
            "{order:?} failure envelope length"
        );
        ensure!(
            refused.eof(),
            "{order:?} connection stayed open after setup failure"
        );
        // The refused peer still holds its descriptor; the slot must be free.
        let mut admitted = Client::open_driven(&mut server, order, COOKIE, pump_dispatch)
            .map_err(|error| format!("{order:?} legal client after failed setup: {error}"))?;
        ensure!(
            admitted.setup_status == 1,
            "{order:?} legal client status {} after failed setup",
            admitted.setup_status
        );

        // Zero request length closes the connection without resynchronization.
        let mut server = crate::session::default_server();
        let mut zero = Client::connect(&mut server, order);
        let order_byte = match order {
            Order::Le => b'l',
            Order::Be => b'B',
        };
        zero.send(&Raw::new().u8(order_byte).u8(0).u16(order, 0).done());
        pump(&mut server);
        ensure!(zero.eof(), "{order:?} zero length did not close");

        // Oversized nonzero frame: BadLength, then the next aligned request works.
        let mut server = crate::session::default_server();
        let mut client = Client::connect(&mut server, order);
        let oversized_units = client.max_request_units + 1;
        let mut frame = Raw::new().u8(14).u8(0).u16(order, oversized_units).done();
        frame.extend(std::iter::repeat_n(0u8, oversized_units as usize * 4 - 4));
        let error = parse_error(order, &client.roundtrip(&mut server, &frame));
        ensure!(
            error.code == 16,
            "{order:?} oversized frame code {}",
            error.code
        );
        ensure!(
            error.sequence == 1,
            "{order:?} oversized frame sequence {}",
            error.sequence
        );
        ensure!(
            error.major == 14,
            "{order:?} oversized frame major {}",
            error.major
        );

        let request = Raw::new()
            .u8(14)
            .u8(0)
            .u16(order, 2)
            .u32(order, client.root)
            .done();
        let reply = client.roundtrip(&mut server, &request);
        ensure!(
            reply[0] == 1 && order.u16(&reply[2..4]) == 2,
            "{order:?} aligned request after oversized frame did not reply with sequence 2"
        );
        ensure!(
            order.u16(&reply[4..8]) == 0 && reply.len() == 32,
            "{order:?} GetGeometry reply length"
        );
        ensure!(
            order.u32(&reply[8..12]) == client.root,
            "{order:?} root geometry"
        );
        ensure!(
            &client.setup[40..40 + b"libxserver".len()] == b"libxserver",
            "{order:?} cookie accepted for the wrong reason"
        );
        println!("TC-12 {order:?}: bad cookie, zero length, and oversized frame recovery");
    }
    Ok(())
}
