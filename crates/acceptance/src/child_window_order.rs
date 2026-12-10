use crate::ensure;
use crate::session::{default_server, Client};
use crate::wirebytes::{Order, Raw};

pub fn run() -> Result<(), String> {
    for (observer_order, actor_order) in [(Order::Le, Order::Be), (Order::Be, Order::Le)] {
        let mut server = default_server();
        let mut observer = Client::connect(&mut server, observer_order);
        let mut actor = Client::connect(&mut server, actor_order);
        let root = observer.root;

        let select = Raw::new()
            .u8(2)
            .u8(0)
            .u16(observer_order, 4)
            .u32(observer_order, root)
            .u32(observer_order, 2048)
            .u32(observer_order, 0x0008_0000)
            .done();
        observer.send_and_pump(&mut server, &select);

        let roundtrip = Raw::new()
            .u8(14)
            .u8(0)
            .u16(observer_order, 2)
            .u32(observer_order, root)
            .done();
        let reply = observer.roundtrip(&mut server, &roundtrip);
        ensure!(
            reply[0] == 1 && observer_order.u16(&reply[2..4]) == 2,
            "{observer_order:?} observer round trip sequence"
        );

        let child = actor.xid(1);
        let create = Raw::new()
            .u8(1)
            .u8(0)
            .u16(actor_order, 9)
            .u32(actor_order, child)
            .u32(actor_order, root)
            .i16(actor_order, 10)
            .i16(actor_order, 20)
            .u16(actor_order, 30)
            .u16(actor_order, 40)
            .u16(actor_order, 0)
            .u16(actor_order, 1)
            .u32(actor_order, 0)
            .u32(actor_order, 2048)
            .u32(actor_order, 0x0002_0000)
            .done();
        let map = Raw::new()
            .u8(8)
            .u8(0)
            .u16(actor_order, 2)
            .u32(actor_order, child)
            .done();
        let mut both = create;
        both.extend_from_slice(&map);
        actor.send_and_pump(&mut server, &both);

        let create_event = observer.event();
        ensure!(
            create_event[0] == 16,
            "{observer_order:?} expected CreateNotify, got type {}",
            create_event[0]
        );
        ensure!(
            observer_order.u16(&create_event[2..4]) == 2,
            "{observer_order:?} CreateNotify sequence {}",
            observer_order.u16(&create_event[2..4])
        );
        ensure!(
            observer_order.u32(&create_event[4..8]) == root,
            "{observer_order:?} CreateNotify event window"
        );
        ensure!(
            observer_order.u32(&create_event[8..12]) == child,
            "{observer_order:?} CreateNotify child window"
        );
        ensure!(
            observer_order.u16(&create_event[12..14]) == 10
                && observer_order.u16(&create_event[14..16]) == 20
                && observer_order.u16(&create_event[16..18]) == 30
                && observer_order.u16(&create_event[18..20]) == 40
                && observer_order.u16(&create_event[20..22]) == 0,
            "{observer_order:?} CreateNotify geometry"
        );

        let map_event = observer.event();
        ensure!(
            map_event[0] == 19,
            "{observer_order:?} expected MapNotify, got type {}",
            map_event[0]
        );
        ensure!(
            observer_order.u16(&map_event[2..4]) == 2,
            "{observer_order:?} MapNotify sequence {}",
            observer_order.u16(&map_event[2..4])
        );
        ensure!(
            observer_order.u32(&map_event[4..8]) == root,
            "{observer_order:?} MapNotify event window"
        );
        ensure!(
            observer_order.u32(&map_event[8..12]) == child,
            "{observer_order:?} MapNotify mapped window"
        );

        // CreateWindow's EventMask selects StructureNotify on the new window.
        let actor_event = actor.event();
        ensure!(
            actor_event[0] == 19,
            "{actor_order:?} CreateWindow EventMask did not deliver MapNotify"
        );
        ensure!(
            actor_order.u16(&actor_event[2..4]) == 2,
            "{actor_order:?} self MapNotify sequence {}",
            actor_order.u16(&actor_event[2..4])
        );
        ensure!(
            actor_order.u32(&actor_event[4..8]) == child
                && actor_order.u32(&actor_event[8..12]) == child,
            "{actor_order:?} self MapNotify windows"
        );

        let query = Raw::new()
            .u8(14)
            .u8(0)
            .u16(observer_order, 2)
            .u32(observer_order, child)
            .done();
        let geometry = observer.roundtrip(&mut server, &query);
        ensure!(
            geometry[0] == 1 && observer_order.u16(&geometry[2..4]) == 3,
            "{observer_order:?} child geometry sequence"
        );
        ensure!(
            geometry[1] == 24,
            "{observer_order:?} child depth {}",
            geometry[1]
        );
        ensure!(
            observer_order.u32(&geometry[8..12]) == root
                && observer_order.u16(&geometry[12..14]) as i16 == 10
                && observer_order.u16(&geometry[14..16]) as i16 == 20
                && observer_order.u16(&geometry[16..18]) == 30
                && observer_order.u16(&geometry[18..20]) == 40,
            "{observer_order:?} child geometry differs"
        );
        println!(
            "TC-13 {observer_order:?}/{actor_order:?}: committed child visible in protocol order"
        );
    }
    Ok(())
}
