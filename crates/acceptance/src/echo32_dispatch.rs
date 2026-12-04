//! TC-39 / AC-24: discovery and Echo32 follow the allocated major.

use xserver_core::{
    test_extension, ExtensionDescriptor, ExtensionKind, ExtensionRegistry, Server, ServerConfig,
};

use crate::ensure;
use crate::session::{query_extension_request, test_server, Client, COOKIE};
use crate::wirebytes::{Order, Raw};

fn echo_request(order: Order, major: u8, value: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(1)
        .u16(order, 2)
        .u32(order, value)
        .done()
}

fn discover(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    name: &[u8],
) -> Result<u8, String> {
    let reply = client.roundtrip(server, &query_extension_request(order, name));
    ensure!(reply[0] == 1, "{order:?} missing QueryExtension reply");
    ensure!(reply[8] == 1, "{order:?} extension not present");
    Ok(reply[9])
}

fn sorted_server() -> Server {
    // `AAA-TEST` sorts before `LIBXSERVER-TEST` in bytewise name order, so it
    // takes the dynamic major that LIBXSERVER-TEST had alone (C-9).
    let mut registry = ExtensionRegistry::new();
    registry
        .register(ExtensionDescriptor::new(
            "AAA-TEST",
            &[1],
            ExtensionKind::TestEcho32,
        ))
        .expect("earlier-sorting test extension");
    registry
        .register(test_extension())
        .expect("LIBXSERVER-TEST descriptor");
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    Server::new(config).expect("two-extension profile starts")
}

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        // One test extension: discovery and Echo32 in both orders.
        let mut server = test_server();
        let mut client = Client::connect(&mut server, order);
        let major = discover(&mut client, &mut server, order, b"LIBXSERVER-TEST")?;
        ensure!(
            (128..=255).contains(&major),
            "{order:?} LIBXSERVER-TEST major {major}"
        );
        for value in [0x0000_0001u32, 0xDEAD_BEEF, 0xFFFF_FFFF] {
            let reply = client.roundtrip(&mut server, &echo_request(order, major, value));
            ensure!(
                reply[0] == 1 && reply[1] == 0,
                "{order:?} Echo32 reply header"
            );
            ensure!(
                order.u32(&reply[8..12]) == value,
                "{order:?} Echo32 echoed {:#x}, want {value:#x}",
                order.u32(&reply[8..12])
            );
        }

        // An earlier-sorting complete extension shifts the dynamic major;
        // rediscovery returns the new one and dispatch follows it.
        let mut server = sorted_server();
        let mut client = Client::connect(&mut server, order);
        let aaa = discover(&mut client, &mut server, order, b"AAA-TEST")?;
        let lib = discover(&mut client, &mut server, order, b"LIBXSERVER-TEST")?;
        ensure!(
            aaa == 128 && lib == 129,
            "{order:?} bytewise majors {aaa}/{lib}"
        );
        for (major, value) in [(aaa, 0x1111_2222u32), (lib, 0x3333_4444)] {
            let reply = client.roundtrip(&mut server, &echo_request(order, major, value));
            ensure!(
                reply[0] == 1 && order.u32(&reply[8..12]) == value,
                "{order:?} Echo32 on major {major} returned {:#x}",
                order.u32(&reply[8..12])
            );
        }

        println!("TC-39 {order:?}: discovery and Echo32 follow the allocated major");
    }
    Ok(())
}
