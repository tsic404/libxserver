//! Core window attribute changes exercised by the G9 GTK3 probe (C-53).
//!
//! The startup form sets `BackgroundPixmap=None` at creation; standard
//! clients repeat it through `ChangeWindowAttributes`, so the accepted set
//! must keep that value while every other startup operand stays creation-only.

use xserver_core::Server;

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{self, Client};
use crate::wirebytes::{Order, Raw};

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

fn create(client: &mut Client, server: &mut Server, order: Order, window: u32) {
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            window,
            client.root,
            0,
            0,
            64,
            48,
            0,
            core_wire::INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
}

fn geometry(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    window: u32,
) -> Result<(u16, u16), String> {
    let reply = client.roundtrip(server, &core_wire::get_geometry(order, window));
    ensure!(reply[0] == 1, "geometry request returned an error");
    let geometry = core_wire::parse_geometry(order, &reply);
    Ok((geometry.width, geometry.height))
}

/// A `BackgroundPixmap=None` replacement matches the creation-time form and
/// leaves the window usable for later attribute changes.
pub fn background_pixmap_none__is_accepted() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        create(&mut client, &mut server, order, window);

        let none = WindowAttributes {
            background_pixmap: Some(0),
            ..WindowAttributes::default()
        };
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &none),
        );
        let (width, height) = geometry(&mut client, &mut server, order, window)?;
        ensure!(
            width == 64 && height == 48,
            "{order:?} BackgroundPixmap=None changed the window: {width}x{height}"
        );

        // The window still accepts the ordinary G2 attributes afterwards.
        let pixel = WindowAttributes {
            background_pixel: Some(0x0012_3456),
            ..WindowAttributes::default()
        };
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &pixel),
        );
        let (width, height) = geometry(&mut client, &mut server, order, window)?;
        ensure!(
            width == 64 && height == 48,
            "{order:?} attribute change after None failed: {width}x{height}"
        );
    }
    Ok(())
}

/// A nonzero pixmap stays the unsupported startup form.
pub fn nonzero_background_pixmap__reports_bad_implementation() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        create(&mut client, &mut server, order, window);

        let pixmap = 0x0000_1234;
        let change = WindowAttributes {
            background_pixmap: Some(pixmap),
            ..WindowAttributes::default()
        };
        let error = session::expect_error(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(order, window, &change),
        );
        ensure!(
            error.code == core_wire::ERROR_IMPLEMENTATION
                && error.bad_value == pixmap
                && error.major == 2
                && error.minor == 0,
            "{order:?} nonzero pixmap gave code {} value {:?}",
            error.code,
            error.bad_value
        );

        // The rejection preserves the window and the session.
        let pixel = WindowAttributes {
            background_pixel: Some(0),
            ..WindowAttributes::default()
        };
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(order, window, &pixel),
        );
        let (width, height) = geometry(&mut client, &mut server, order, window)?;
        ensure!(
            width == 64 && height == 48,
            "{order:?} window lost after rejected pixmap: {width}x{height}"
        );
    }
    Ok(())
}

/// Undefined attribute bits stay `BadValue`, independent of the accepted set.
pub fn undefined_attribute_bit__reports_bad_value() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let window = client.xid(1);
        create(&mut client, &mut server, order, window);

        let undefined = 1u32 << 20;
        let mask = core_wire::CW_BACK_PIXMAP | undefined;
        let request = Raw::new()
            .u8(2)
            .u8(0)
            .u16(order, 4)
            .u32(order, window)
            .u32(order, mask)
            .u32(order, 0)
            .done();
        let error = session::expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == core_wire::ERROR_VALUE && error.bad_value == mask,
            "{order:?} undefined attribute bit gave code {} value {:?}",
            error.code,
            error.bad_value
        );
        let (width, height) = geometry(&mut client, &mut server, order, window)?;
        ensure!(
            width == 64 && height == 48,
            "{order:?} session lost after BadValue: {width}x{height}"
        );
    }
    Ok(())
}
