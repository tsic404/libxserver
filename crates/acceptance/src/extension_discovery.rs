//! TC-37 / AC-23: discovery lists only the selected, complete, exact name.

use crate::ensure;
use crate::session::{
    default_server, list_extensions_request, query_extension_request, test_server, Client,
};
use crate::wirebytes::Order;

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let name = b"LIBXSERVER-TEST";

        // Off: nothing is listed or matched, and the miss fields are zeroed.
        let mut server = default_server();
        let mut client = Client::connect(&mut server, order);
        let list = client.roundtrip(&mut server, &list_extensions_request(order));
        ensure!(
            list[0] == 1 && list[1] == 0 && list.len() == 32,
            "{order:?} default ListExtensions names_len {} len {}",
            list[1],
            list.len()
        );
        let miss = client.roundtrip(&mut server, &query_extension_request(order, name));
        ensure!(
            miss[0] == 1 && miss[8] == 0,
            "{order:?} default QueryExtension present {}",
            miss[8]
        );
        ensure!(
            miss[9] == 0 && miss[10] == 0 && miss[11] == 0,
            "{order:?} default QueryExtension returned opcode/bases"
        );

        // On: the name is listed once, with a dynamic major and no bases.
        let mut server = test_server();
        let mut client = Client::connect(&mut server, order);
        let list = client.roundtrip(&mut server, &list_extensions_request(order));
        ensure!(
            list[0] == 1 && list[1] == 1,
            "{order:?} test ListExtensions names_len {}",
            list[1]
        );
        ensure!(
            list[32] as usize == name.len() && &list[33..33 + name.len()] == name,
            "{order:?} test ListExtensions name bytes"
        );
        ensure!(
            list.len() == 48,
            "{order:?} test ListExtensions reply length {}",
            list.len()
        );
        let present = client.roundtrip(&mut server, &query_extension_request(order, name));
        ensure!(
            present[0] == 1 && present[8] == 1,
            "{order:?} test QueryExtension present {}",
            present[8]
        );
        ensure!(
            (128..=255).contains(&present[9]),
            "{order:?} test QueryExtension major {}",
            present[9]
        );
        ensure!(
            present[10] == 0 && present[11] == 0,
            "{order:?} test QueryExtension event/error bases"
        );

        // Exact name bytes: a case variant and an unknown name both miss with
        // zero fields (C-10).
        for absent in [b"libxserver-test".as_slice(), b"XC-MISC".as_slice()] {
            let miss = client.roundtrip(&mut server, &query_extension_request(order, absent));
            ensure!(
                miss[0] == 1 && miss[8] == 0,
                "{order:?} case/unknown name present {}",
                miss[8]
            );
            ensure!(
                miss[9] == 0 && miss[10] == 0 && miss[11] == 0,
                "{order:?} case/unknown name returned opcode/bases"
            );
        }

        println!("TC-37 {order:?}: test profile lists only the exact registered name");
    }
    Ok(())
}
