//! G9 GTK3 probe core closure (C-142–C-153, AC-143–AC-154).
//!
//! Requests and events are assembled and inspected independently in
//! `core_wire`; DAMAGE expectations reuse the XFIXES/DAMAGE wire helpers.

use xserver_core::{HostEvent, Server, Status, ENABLED_SHAPE, ENABLED_XFIXES_DAMAGE, ENABLED_XKB};

use crate::core_wire::{self, WindowAttributes, INPUT_ONLY, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{self, extension_identity, parse_error, Client, ErrorPacket};
use crate::shape_wire as shape;
use crate::wirebytes::Order;
use crate::xfixes_damage_wire as damage_wire;
use crate::xfixes_region::{attach, commit, pair_server, pair_server_with};

const PRIMARY_ATOM: u32 = 1;
const UNDEFINED_ATOM: u32 = 0x00FF_FF00;
const SUBSTRUCTURE: u32 = core_wire::EVENT_MASK_SUBSTRUCTURE_NOTIFY;
const STRUCTURE: u32 = core_wire::EVENT_MASK_STRUCTURE_NOTIFY;
const COLOR_MAP_CHANGE: u32 = 1 << 23;
const ROOT_VISUAL: u32 = 0x0000_0021;

/// Host input kinds that commit a seat transition on the next dispatch.
const SEAT_ACTIVATE: u32 = 6;

fn pump(server: &mut Server) {
    server.run_until_idle();
}

/// Commit a queued seat transition, which only the host drive loop applies.
fn drive(server: &mut Server) {
    for _ in 0..8 {
        server.dispatch(4096);
    }
}

fn drain_events(client: &mut Client) {
    while client.has_pending() {
        let _ = client.event();
    }
}

fn opposite(order: Order) -> Order {
    match order {
        Order::Le => Order::Be,
        Order::Be => Order::Le,
    }
}

/// An embedded instance over an explicit extension selection and frame
/// credit, for host-frame observations.
fn embedded_server(enabled: u32, frame_credit: usize) -> Server {
    let descriptors =
        xserver_core::profile::select(enabled).expect("linked selection is available");
    let mut registry = xserver_core::ExtensionRegistry::new();
    for descriptor in descriptors {
        registry
            .register(descriptor)
            .expect("selected descriptor is complete");
    }
    let mut config = xserver_core::ServerConfig::new(session::COOKIE);
    config.registry = registry;
    config.embedded = true;
    config.limits.frame_credit = frame_credit;
    Server::new(config).expect("embedded profile starts")
}

/// Inspect the queued frame without dequeuing it, so frame credit stays held.
#[allow(clippy::type_complexity)]
fn peek_frame(
    server: &mut Server,
) -> Option<(
    xserver_core::SurfaceId,
    u64,
    u32,
    u32,
    Vec<xserver_core::Damage>,
)> {
    loop {
        match server.peek_host_event() {
            Some(HostEvent::Frame {
                surface,
                token,
                width,
                height,
                damage,
                ..
            }) => {
                return Some((*surface, token.0, *width, *height, damage.clone()));
            }
            Some(_) => {
                let _ = server.pop_host_event();
            }
            None => return None,
        }
    }
}

fn damage_event_base(server: &Server) -> u8 {
    server
        .registry()
        .find_name(b"DAMAGE")
        .and_then(|extension| extension.event_base)
        .expect("DAMAGE event base")
}

fn drain_damage(client: &mut Client, base: u8) -> Vec<damage_wire::DamageEvent> {
    let order = client.order;
    let mut events = Vec::new();
    while client.has_pending() {
        let bytes = client.event();
        if bytes[0] == base {
            events.push(damage_wire::parse_damage_event(order, &bytes));
        }
    }
    events
}

#[allow(clippy::type_complexity)]
fn pop_frame(
    server: &mut Server,
) -> Option<(
    xserver_core::SurfaceId,
    u64,
    u32,
    u32,
    Vec<xserver_core::Damage>,
)> {
    while let Some(event) = server.pop_host_event() {
        if let HostEvent::Frame {
            surface,
            token,
            width,
            height,
            damage,
            ..
        } = event
        {
            return Some((surface, token.0, width, height, damage));
        }
    }
    None
}

fn frame_pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let offset = ((y * width + x) * 4) as usize;
    [pixels[offset + 2], pixels[offset + 1], pixels[offset]]
}

fn damage_covers(damage: &[xserver_core::Damage], x: u32, y: u32) -> bool {
    damage.iter().any(|rect| {
        x as i64 >= rect.x as i64
            && y as i64 >= rect.y as i64
            && (x as i64) < rect.x as i64 + rect.width as i64
            && (y as i64) < rect.y as i64 + rect.height as i64
    })
}

#[allow(clippy::too_many_arguments)]
fn create_window(
    client: &mut Client,
    server: &mut Server,
    wid: u32,
    parent: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    border: u16,
    class: u16,
    attributes: &WindowAttributes,
) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order, wid, parent, x, y, width, height, border, class, attributes,
        ),
    );
}

fn map_window(client: &mut Client, server: &mut Server, window: u32) {
    let order = client.order;
    client.send_and_pump(server, &core_wire::map_window(order, window));
}

fn destroy(client: &mut Client, server: &mut Server, window: u32) {
    let order = client.order;
    client.send_and_pump(server, &core_wire::destroy_window(order, window));
}

fn select_mask(client: &mut Client, server: &mut Server, window: u32, mask: u32) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::change_window_attributes(
            order,
            window,
            &WindowAttributes {
                event_mask: Some(mask),
                ..WindowAttributes::default()
            },
        ),
    );
}

fn intern(client: &mut Client, server: &mut Server, name: &[u8]) -> u32 {
    let order = client.order;
    let reply = client.roundtrip(server, &core_wire::intern_atom(order, false, name));
    core_wire::parse_intern_atom_reply(order, &reply)
}

fn sync_sequence(client: &mut Client, server: &mut Server) -> Result<u16, String> {
    let order = client.order;
    let reply = client.roundtrip_reply(server, &core_wire::get_geometry(order, client.root));
    ensure!(reply[0] == 1, "sync reply was an error");
    Ok(order.u16(&reply[2..4]))
}

/// The ICCCM withdrawal notice C-144 admits in every profile (ADR-015): a
/// synthetic `UnmapNotify` for the root, with `from_configure` false.
fn withdrawal_payload(order: Order, event: u32, window: u32) -> [u8; 32] {
    let mut payload = [0u8; 32];
    payload[0] = 18;
    payload[4..8].copy_from_slice(&order.put_u32(event));
    payload[8..12].copy_from_slice(&order.put_u32(window));
    payload
}

fn exchange_error(client: &mut Client, server: &mut Server, request: &[u8]) -> ErrorPacket {
    client.send_and_pump(server, request);
    let order = client.order;
    parse_error(order, &client.packet())
}

fn expect_error(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
    code: u8,
    context: &str,
) -> Result<ErrorPacket, String> {
    let error = exchange_error(client, server, request);
    ensure!(
        error.code == code,
        "{context}: expected error {code}, got {}",
        error.code
    );
    Ok(error)
}

fn create_pixmap(
    client: &mut Client,
    server: &mut Server,
    depth: u8,
    id: u32,
    width: u16,
    height: u16,
) {
    let order = client.order;
    let root = client.root;
    client.send_and_pump(
        server,
        &core_wire::create_pixmap(order, depth, id, root, width, height),
    );
}

fn create_gc(
    client: &mut Client,
    server: &mut Server,
    gc: u32,
    drawable: u32,
    mask: u32,
    values: &[u32],
) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::create_gc(order, gc, drawable, mask, values),
    );
}

fn change_gc(client: &mut Client, server: &mut Server, gc: u32, mask: u32, values: &[u32]) {
    let order = client.order;
    client.send_and_pump(server, &core_wire::change_gc(order, gc, mask, values));
}

fn fill(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    gc: u32,
    foreground: u32,
    rectangles: &[(i16, i16, u16, u16)],
) {
    change_gc(client, server, gc, core_wire::GC_FOREGROUND, &[foreground]);
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::poly_fill_rectangles(order, drawable, gc, rectangles),
    );
}

fn read_pixel(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    x: i16,
    y: i16,
) -> Result<u32, String> {
    let order = client.order;
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, drawable, x, y, 1, 1, 0x00FF_FFFF),
    );
    ensure!(
        reply[0] == 1,
        "GetImage failed with type {} code {} major {} value {:#x}",
        reply[0],
        reply[1],
        reply[10],
        order.u32(&reply[4..8])
    );
    let image = core_wire::parse_image(order, &reply);
    ensure!(image.data.len() >= 4, "GetImage returned no pixel");
    Ok(
        u32::from_le_bytes([image.data[0], image.data[1], image.data[2], image.data[3]])
            & 0x00FF_FFFF,
    )
}

/// TC-237/TC-238: names survive the creator's disconnect and invalid atoms
/// report `BadAtom` without side effects.
pub fn atom_name_lookups_survive_the_creator() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut creator = Client::connect(&mut server, order);
        let mut reader = Client::connect(&mut server, opposite(order));
        let reader_order = reader.order;

        let atom = intern(&mut creator, &mut server, b"TSI49");
        ensure!(atom > 68, "{order:?} interned atom {atom} is not fresh");
        let reply = creator.roundtrip(&mut server, &core_wire::get_atom_name(order, atom));
        ensure!(
            core_wire::parse_atom_name(order, &reply) == b"TSI49",
            "{order:?} creator read a different five-byte name"
        );
        let reply = creator.roundtrip(&mut server, &core_wire::get_atom_name(order, PRIMARY_ATOM));
        ensure!(
            core_wire::parse_atom_name(order, &reply) == b"PRIMARY",
            "{order:?} predefined PRIMARY name differs"
        );

        drop(creator);
        pump(&mut server);

        let reply = reader.roundtrip(&mut server, &core_wire::get_atom_name(reader_order, atom));
        ensure!(
            core_wire::parse_atom_name(reader_order, &reply) == b"TSI49",
            "{reader_order:?} atom name did not survive the creator"
        );

        let error = expect_error(
            &mut reader,
            &mut server,
            &core_wire::get_atom_name(reader_order, 0),
            5,
            "GetAtomName(None)",
        )?;
        ensure!(error.bad_value == 0, "BadAtom named {}", error.bad_value);
        let error = expect_error(
            &mut reader,
            &mut server,
            &core_wire::get_atom_name(reader_order, UNDEFINED_ATOM),
            5,
            "GetAtomName(undefined)",
        )?;
        ensure!(
            error.bad_value == UNDEFINED_ATOM,
            "BadAtom named {:#x}",
            error.bad_value
        );
        let reply = reader.roundtrip(&mut server, &core_wire::get_atom_name(reader_order, atom));
        ensure!(
            core_wire::parse_atom_name(reader_order, &reply) == b"TSI49",
            "valid lookup after BadAtom failed"
        );
        ensure!(!reader.has_pending(), "atom lookups emitted an event");
    }
    Ok(())
}

/// TC-239/TC-240: mask selection, creator-only routing and one-level
/// propagation decide every `SendEvent` recipient.
pub fn send_event_reaches_only_selected_connections() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut sender = Client::connect(&mut server, order);
        let mut observer = Client::connect(&mut server, order);
        let mut other = Client::connect(&mut server, order);
        let root = sender.root;

        select_mask(
            &mut observer,
            &mut server,
            root,
            SUBSTRUCTURE | 1 << 20 | STRUCTURE,
        );
        select_mask(
            &mut other,
            &mut server,
            root,
            core_wire::EVENT_MASK_EXPOSURE,
        );
        let observer_sequence = sync_sequence(&mut observer, &mut server)?;

        let message =
            core_wire::client_message_32(order, 0x00FF_FF00, 0x0000_0027, &[1, 2, 3, 4, 5]);
        let request = core_wire::send_event(order, 0, root, SUBSTRUCTURE | 1 << 20, &message);
        sender.send_and_pump(&mut server, &request);

        let event = observer.event();
        let delivered = core_wire::parse_client_message(order, &event);
        ensure!(
            delivered.synthetic
                && delivered.format == 32
                && delivered.window == 0x00FF_FF00
                && delivered.message_type == 0x0000_0027
                && delivered.data32 == [1, 2, 3, 4, 5],
            "{order:?} delivered ClientMessage differs: {delivered:?}"
        );
        ensure!(
            delivered.sequence == observer_sequence,
            "{order:?} recipient sequence {} is not {observer_sequence}",
            delivered.sequence
        );
        ensure!(
            !other.has_pending(),
            "{order:?} unmatched client got an event"
        );
        ensure!(!sender.has_pending(), "{order:?} sender got its own event");

        // Mask zero reaches only the destination window's creator.
        let window = sender.xid(0x0100);
        create_window(
            &mut sender,
            &mut server,
            window,
            root,
            5,
            5,
            40,
            30,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        drain_events(&mut observer);
        let sender_sequence = sync_sequence(&mut sender, &mut server)?;
        for propagate in [0u8, 1u8] {
            let request = core_wire::send_event(order, propagate, window, 0, &message);
            sender.send_and_pump(&mut server, &request);
        }
        for index in 0..2 {
            let event = sender.event();
            let delivered = core_wire::parse_client_message(order, &event);
            ensure!(
                delivered.synthetic && delivered.window == 0x00FF_FF00,
                "{order:?} creator delivery {index} differs: {delivered:?}"
            );
            ensure!(
                delivered.sequence == sender_sequence + index as u16 + 1,
                "{order:?} self sequence {}",
                delivered.sequence
            );
        }
        ensure!(
            !observer.has_pending(),
            "{order:?} mask zero hit another client"
        );

        // Root has no creator, so mask zero delivers nothing.
        let request = core_wire::send_event(order, 0, root, 0, &message);
        sender.send_and_pump(&mut server, &request);
        ensure!(!sender.has_pending(), "mask zero on root delivered");
        ensure!(
            !observer.has_pending(),
            "mask zero on root reached a subscriber"
        );

        // Propagation: a match at the parent stops before the root.
        let parent = sender.xid(0x0110);
        let child = sender.xid(0x0111);
        create_window(
            &mut sender,
            &mut server,
            parent,
            root,
            10,
            10,
            100,
            100,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        create_window(
            &mut sender,
            &mut server,
            child,
            parent,
            10,
            10,
            40,
            40,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        drain_events(&mut observer);
        select_mask(&mut other, &mut server, parent, STRUCTURE);
        let request = core_wire::send_event(order, 0, child, STRUCTURE, &message);
        sender.send_and_pump(&mut server, &request);
        ensure!(
            !other.has_pending(),
            "{order:?} propagate=False still reached the parent"
        );
        let request = core_wire::send_event(order, 1, child, STRUCTURE, &message);
        sender.send_and_pump(&mut server, &request);
        let event = other.wait_event(&mut server);
        ensure!(
            core_wire::parse_client_message(order, &event).synthetic,
            "{order:?} ancestor delivery was not synthetic"
        );
        ensure!(
            !observer.has_pending(),
            "{order:?} propagation also reached the root"
        );
        ensure!(
            !other.has_pending(),
            "{order:?} ancestor delivery was repeated"
        );

        // A destination match stops there even with propagation enabled.
        select_mask(&mut other, &mut server, child, STRUCTURE);
        let request = core_wire::send_event(order, 1, child, STRUCTURE, &message);
        sender.send_and_pump(&mut server, &request);
        let event = other.wait_event(&mut server);
        ensure!(
            core_wire::parse_client_message(order, &event).synthetic,
            "{order:?} destination delivery was not synthetic"
        );

        // No mask match anywhere is a silent drop.
        let request = core_wire::send_event(order, 1, child, 1 << 24, &message);
        sender.send_and_pump(&mut server, &request);
        ensure!(!other.has_pending(), "{order:?} unmatched mask delivered");
    }
    Ok(())
}

/// TC-241/TC-242: all three ClientMessage formats cross byte orders with
/// payload preserved, and every rejected form reports its protocol error.
pub fn synthetic_client_messages_keep_payload_and_sequence() -> Result<(), String> {
    let mut server = session::default_server();
    let mut sender = Client::connect(&mut server, Order::Le);
    let mut receiver = Client::connect(&mut server, Order::Be);
    let root = sender.root;
    select_mask(
        &mut receiver,
        &mut server,
        root,
        core_wire::EVENT_MASK_PROPERTY_CHANGE,
    );
    let sequence = sync_sequence(&mut receiver, &mut server)?;
    let message_type = intern(&mut sender, &mut server, b"_NET_WM_STATE");
    let bogus_window = 0xDEAD_BEEF;

    let data8: [u8; 20] = core::array::from_fn(|index| 0xA0 | index as u8);
    let data16: [u16; 10] = core::array::from_fn(|index| 0x1100 + index as u16);
    let data32: [u32; 5] = core::array::from_fn(|index| 0x1122_3300 + index as u32);

    for event in [
        core_wire::client_message_8(Order::Le, bogus_window, message_type, &data8),
        core_wire::client_message_16(Order::Le, bogus_window, message_type, &data16),
        core_wire::client_message_32(Order::Le, bogus_window, message_type, &data32),
    ] {
        let request = core_wire::send_event(
            Order::Le,
            0,
            root,
            core_wire::EVENT_MASK_PROPERTY_CHANGE,
            &event,
        );
        sender.send_and_pump(&mut server, &request);
        let received = receiver.event();
        let message = core_wire::parse_client_message(Order::Be, &received);
        ensure!(
            message.synthetic && message.sequence == sequence,
            "Be receiver saw synthetic {} sequence {}",
            message.synthetic,
            message.sequence
        );
        ensure!(
            message.window == bogus_window && message.message_type == message_type,
            "Be receiver lost the payload window or type"
        );
        match message.format {
            8 => ensure!(message.data8 == data8, "format-8 data differs"),
            16 => ensure!(message.data16 == data16, "format-16 data differs"),
            32 => ensure!(message.data32 == data32, "format-32 data differs"),
            other => return Err(format!("unexpected format {other}")),
        }
    }

    let pixmap = sender.xid(0x0F00);
    create_pixmap(&mut sender, &mut server, 24, pixmap, 8, 8);
    let client_message_32 =
        core_wire::client_message_32(Order::Le, bogus_window, message_type, &data32);
    let error = expect_error(
        &mut sender,
        &mut server,
        &core_wire::send_event(
            Order::Le,
            0,
            pixmap,
            core_wire::EVENT_MASK_PROPERTY_CHANGE,
            &client_message_32,
        ),
        3,
        "SendEvent to a pixmap",
    )?;
    ensure!(
        error.bad_value == pixmap,
        "BadWindow named {:#x}",
        error.bad_value
    );
    expect_error(
        &mut sender,
        &mut server,
        &core_wire::send_event(Order::Le, 0, 1, 0, &client_message_32),
        17,
        "SendEvent to InputFocus",
    )?;
    expect_error(
        &mut sender,
        &mut server,
        &core_wire::send_event(Order::Le, 2, root, 0, &client_message_32),
        2,
        "SendEvent with propagate 2",
    )?;
    expect_error(
        &mut sender,
        &mut server,
        &core_wire::send_event(Order::Le, 0, root, 1 << 30, &client_message_32),
        2,
        "SendEvent with an undefined mask bit",
    )?;
    let mut unknown = client_message_32;
    unknown[0] = 60;
    expect_error(
        &mut sender,
        &mut server,
        &core_wire::send_event(Order::Le, 0, root, 0, &unknown),
        2,
        "SendEvent with an unknown event code",
    )?;
    let mut extension_code = client_message_32;
    extension_code[0] = 65;
    expect_error(
        &mut sender,
        &mut server,
        &core_wire::send_event(Order::Le, 0, root, 0, &extension_code),
        2,
        "SendEvent with an unregistered extension code",
    )?;
    let mut bad_format = client_message_32;
    bad_format[1] = 7;
    expect_error(
        &mut sender,
        &mut server,
        &core_wire::send_event(Order::Le, 0, root, 0, &bad_format),
        2,
        "SendEvent with format 7",
    )?;
    let mut expose = client_message_32;
    expose[0] = 12;
    expect_error(
        &mut sender,
        &mut server,
        &core_wire::send_event(Order::Le, 0, root, 0, &expose),
        17,
        "SendEvent with a non-ClientMessage core event",
    )?;
    ensure!(
        !receiver.has_pending(),
        "rejected SendEvent requests delivered an event"
    );
    Ok(())
}

/// TC-241 / AC-145: the bounded ICCCM withdrawal notice is delivered once to
/// each root subscriber whose selection intersects the mask, in that
/// recipient's byte order, with an opaque `window` field; no subscriber is a
/// silent void success, and every off-form type-18 request keeps
/// `BadImplementation`.
pub fn withdrawal_notice_reaches_only_root_subscribers() -> Result<(), String> {
    let mask = SUBSTRUCTURE | 1 << 20;
    let opaque_window = 0x00AB_CDEF;
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut sender = Client::connect(&mut server, order);
        let mut both = Client::connect(&mut server, order);
        let mut notify = Client::connect(&mut server, order);
        let mut disjoint = Client::connect(&mut server, order);
        let root = sender.root;
        select_mask(&mut both, &mut server, root, mask);
        select_mask(&mut notify, &mut server, root, SUBSTRUCTURE);
        select_mask(&mut disjoint, &mut server, root, STRUCTURE);
        let sequence = sync_sequence(&mut both, &mut server)?;
        let notify_sequence = sync_sequence(&mut notify, &mut server)?;

        let payload = withdrawal_payload(order, root, opaque_window);
        sender.send_and_pump(
            &mut server,
            &core_wire::send_event(order, 0, root, mask, &payload),
        );

        let event = both.event();
        ensure!(
            event[0] == 0x92,
            "{order:?} delivered event code {:#x}",
            event[0]
        );
        ensure!(event[1] == 0, "{order:?} pad byte is {}", event[1]);
        ensure!(
            order.u16(&event[2..4]) == sequence,
            "{order:?} recipient sequence {} is not {sequence}",
            order.u16(&event[2..4])
        );
        ensure!(
            order.u32(&event[4..8]) == root,
            "{order:?} payload event is not the root"
        );
        ensure!(
            order.u32(&event[8..12]) == opaque_window,
            "{order:?} payload window differs from the sender's field"
        );
        ensure!(event[12] == 0, "{order:?} from_configure is not false");
        ensure!(
            event[13..].iter().all(|byte| *byte == 0),
            "{order:?} unused outbound bytes are not zero"
        );
        // C-143 selects by mask intersection: a `SubstructureNotify`-only
        // subscriber matches, while a disjoint selection stays untouched.
        let notify_event = notify.event();
        ensure!(
            notify_event[0] == 0x92
                && order.u16(&notify_event[2..4]) == notify_sequence
                && order.u32(&notify_event[4..8]) == root
                && order.u32(&notify_event[8..12]) == opaque_window,
            "{order:?} the intersect-only subscriber saw a different notice"
        );
        ensure!(
            !disjoint.has_pending(),
            "{order:?} a disjoint subscriber got the notice"
        );
        ensure!(
            !sender.has_pending(),
            "{order:?} sender received an event or an error"
        );

        // No root subscriber: the request is a void success (not an error).
        let mut bare = session::default_server();
        let mut lone = Client::connect(&mut bare, order);
        let bare_root = lone.root;
        let payload = withdrawal_payload(order, bare_root, opaque_window);
        lone.send_and_pump(
            &mut bare,
            &core_wire::send_event(order, 0, bare_root, mask, &payload),
        );
        ensure!(
            !lone.has_pending(),
            "{order:?} an unselected notice answered on the wire"
        );

        // Off-form type-18 requests keep the generic layout refusal.
        let mut server = session::default_server();
        let mut sender = Client::connect(&mut server, order);
        let mut watcher = Client::connect(&mut server, order);
        let root = sender.root;
        select_mask(&mut watcher, &mut server, root, mask);
        let child = sender.xid(0x0A00);
        create_window(
            &mut sender,
            &mut server,
            child,
            root,
            5,
            5,
            20,
            20,
            1,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        drain_events(&mut watcher);
        let valid = withdrawal_payload(order, root, opaque_window);
        let mut other_event = valid;
        other_event[4..8].copy_from_slice(&order.put_u32(child));
        let mut from_configure = valid;
        from_configure[12] = 1;
        let mut other_code = valid;
        other_code[0] = 19;
        let cases: [([u8; 32], u8, u32, u32, u32, &str); 7] = [
            (
                valid,
                0,
                root,
                SUBSTRUCTURE,
                18,
                "mask without the redirect bit",
            ),
            (valid, 0, root, mask | STRUCTURE, 18, "an extra mask bit"),
            (valid, 0, child, mask, 18, "a child destination"),
            (valid, 1, root, mask, 18, "propagate=True"),
            (other_event, 0, root, mask, 18, "a non-root payload event"),
            (from_configure, 0, root, mask, 18, "from_configure=True"),
            (other_code, 0, root, mask, 19, "another core event code"),
        ];
        for (payload, propagate, destination, event_mask, bad_value, context) in cases {
            let error = expect_error(
                &mut sender,
                &mut server,
                &core_wire::send_event(order, propagate, destination, event_mask, &payload),
                17,
                context,
            )?;
            ensure!(
                error.bad_value == bad_value,
                "{order:?} {context}: bad value {:#x} is not {bad_value:#x}",
                error.bad_value
            );
            ensure!(
                error.major == 25 && error.minor == 0,
                "{order:?} {context}: error names {}.{}",
                error.major,
                error.minor
            );
        }
        ensure!(
            !watcher.has_pending(),
            "{order:?} a refused notice was delivered"
        );
    }
    Ok(())
}

/// Input payload for the admitted withdrawal form.  A dirty payload sets the
/// unused bytes nonzero so a preserved input byte is visible in the delivery.
fn withdrawal_request(
    order: Order,
    root: u32,
    window: u32,
    synthetic: u8,
    dirty: bool,
) -> [u8; 32] {
    let mut payload = [0u8; 32];
    payload[0] = 18 | synthetic;
    payload[2..4].copy_from_slice(&order.put_u16(0x5A5A));
    payload[4..8].copy_from_slice(&order.put_u32(root));
    payload[8..12].copy_from_slice(&order.put_u32(window));
    if dirty {
        payload[1] = 0x7F;
        for byte in &mut payload[13..] {
            *byte = 0xA5;
        }
    }
    payload
}

/// The exact 32-byte event a recipient in `recipient` order must receive.
fn expected_withdrawal_event(recipient: Order, sequence: u16, root: u32, window: u32) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 0x92;
    bytes[2..4].copy_from_slice(&recipient.put_u16(sequence));
    bytes[4..8].copy_from_slice(&recipient.put_u32(root));
    bytes[8..12].copy_from_slice(&recipient.put_u32(window));
    bytes
}

/// TC-241 / AC-145: the admitted notice crosses byte orders in the core-only
/// and xkb-only profiles.  Each pair sends from one order to the other with
/// both synthetic-bit input settings, a distinct payload XID and sequence
/// marker, and dirty unused input bytes; the received event must equal the
/// recipient-order form byte for byte, and no sender request sequence may
/// leak into it.
pub fn withdrawal_notice_crosses_byte_orders() -> Result<(), String> {
    let mask = SUBSTRUCTURE | 1 << 20;
    for (label, enabled) in [("core-only", 0u32), ("xkb-only", ENABLED_XKB)] {
        for sender_order in [Order::Le, Order::Be] {
            let recipient_order = opposite(sender_order);
            for synthetic in [0u8, 0x80] {
                let context = format!(
                    "{label} {sender_order:?}->{recipient_order:?} synthetic={synthetic:#x}"
                );
                let mut server = session::server_with_extensions(enabled);
                let mut sender = Client::connect(&mut server, sender_order);
                let mut first = Client::connect(&mut server, recipient_order);
                let mut second = Client::connect(&mut server, recipient_order);
                let root = sender.root;
                select_mask(&mut first, &mut server, root, mask);
                select_mask(&mut second, &mut server, root, SUBSTRUCTURE);
                let first_sequence = sync_sequence(&mut first, &mut server)?;
                sync_sequence(&mut second, &mut server)?;
                let second_sequence = sync_sequence(&mut second, &mut server)?;
                for _ in 0..3 {
                    sync_sequence(&mut sender, &mut server)?;
                }
                ensure!(
                    first_sequence != second_sequence,
                    "{context}: the recipient sequences coincide"
                );

                let window = 0x00CD_EF01;
                let payload = withdrawal_request(sender_order, root, window, synthetic, true);
                sender.send_and_pump(
                    &mut server,
                    &core_wire::send_event(sender_order, 0, root, mask, &payload),
                );
                let sender_sequence = sender.sequence();
                ensure!(
                    sender_sequence != first_sequence && sender_sequence != second_sequence,
                    "{context}: the sender sequence {sender_sequence} collides with a recipient"
                );
                // Delimit the void request with a later round trip.
                sync_sequence(&mut sender, &mut server)?;

                let first_event = first.event();
                ensure!(
                    first_event
                        == expected_withdrawal_event(recipient_order, first_sequence, root, window)
                            .to_vec(),
                    "{context}: the both-bit subscriber saw {first_event:02x?}"
                );
                let second_event = second.event();
                ensure!(
                    second_event
                        == expected_withdrawal_event(
                            recipient_order,
                            second_sequence,
                            root,
                            window
                        )
                        .to_vec(),
                    "{context}: the notify-only subscriber saw {second_event:02x?}"
                );
                ensure!(
                    !first.has_pending() && !second.has_pending(),
                    "{context}: a recipient received a second copy"
                );
                ensure!(
                    !sender.has_pending(),
                    "{context}: the sender received an event"
                );
            }
        }
    }
    Ok(())
}

/// TC-241 / AC-145: the synthetic notice is delivered exactly once per
/// matching connection, leaves a live mapped payload window and the focus
/// unchanged, is distinguishable from a real `UnmapWindow` notification, and
/// still preserves a retired XID without recreating the window.
pub fn withdrawal_notice_delivers_once_and_runs_no_action() -> Result<(), String> {
    let mask = SUBSTRUCTURE | 1 << 20;
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut sender = Client::connect(&mut server, order);
        let mut both = Client::connect(&mut server, order);
        let mut notify = Client::connect(&mut server, order);
        let root = sender.root;
        select_mask(&mut both, &mut server, root, mask);
        select_mask(&mut notify, &mut server, root, SUBSTRUCTURE);

        let live = sender.xid(0x0C00);
        create_window(
            &mut sender,
            &mut server,
            live,
            root,
            20,
            20,
            40,
            30,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        sender.send_and_pump(&mut server, &core_wire::map_window(order, live));
        // Activate the seat through the supported host path and commit a real
        // focus target with a non-default revert policy: a cleared pair is
        // then distinguishable from an untouched one.
        assert_eq!(
            server.inject_input(SEAT_ACTIVATE, 2, 2, 0, 0, 1),
            Status::Ok,
            "{order:?} the seat activation was refused"
        );
        drive(&mut server);
        sender.send_and_pump(&mut server, &core_wire::set_input_focus(order, 2, live, 0));
        ensure!(
            !sender.has_pending(),
            "{order:?} the fixture focus request answered"
        );
        let before_attributes = core_wire::parse_window_attributes(
            order,
            &sender.roundtrip_reply(&mut server, &core_wire::get_window_attributes(order, live)),
        );
        let before_focus = core_wire::parse_input_focus(
            order,
            &sender.roundtrip_reply(&mut server, &core_wire::get_input_focus(order)),
        );
        ensure!(
            before_focus == (2, live),
            "{order:?} the fixture did not commit revert {:#x} on {live:#x}: {before_focus:?}",
            before_focus.0
        );
        drain_events(&mut both);
        drain_events(&mut notify);
        let both_sequence = sync_sequence(&mut both, &mut server)?;
        let notify_sequence = sync_sequence(&mut notify, &mut server)?;

        let payload = withdrawal_request(order, root, live, 0, false);
        sender.send_and_pump(
            &mut server,
            &core_wire::send_event(order, 0, root, mask, &payload),
        );
        sync_sequence(&mut sender, &mut server)?;

        let both_event = both.event();
        ensure!(
            both_event == expected_withdrawal_event(order, both_sequence, root, live).to_vec(),
            "{order:?} the both-bit subscriber saw {both_event:02x?}"
        );
        ensure!(
            !both.has_pending(),
            "{order:?} the both-bit subscriber received a second copy"
        );
        let notify_event = notify.event();
        ensure!(
            notify_event == expected_withdrawal_event(order, notify_sequence, root, live).to_vec(),
            "{order:?} the notify-only subscriber saw {notify_event:02x?}"
        );
        ensure!(
            !notify.has_pending(),
            "{order:?} the notify-only subscriber received a second copy"
        );

        let after_attributes = core_wire::parse_window_attributes(
            order,
            &sender.roundtrip_reply(&mut server, &core_wire::get_window_attributes(order, live)),
        );
        ensure!(
            before_attributes.map_state == 2 && after_attributes.map_state == 2,
            "{order:?} the payload window left the viewable state: {before_attributes:?} -> {after_attributes:?}"
        );
        ensure!(
            before_attributes.map_is_installed == after_attributes.map_is_installed,
            "{order:?} the notice changed map_is_installed"
        );
        let after_focus = core_wire::parse_input_focus(
            order,
            &sender.roundtrip_reply(&mut server, &core_wire::get_input_focus(order)),
        );
        ensure!(
            before_focus == after_focus,
            "{order:?} the notice changed focus {before_focus:?} -> {after_focus:?}"
        );

        // A real UnmapWindow notification is a separate, non-synthetic event.
        sender.send_and_pump(&mut server, &core_wire::unmap_window(order, live));
        for (label, client) in [("both-bit", &mut both), ("notify-only", &mut notify)] {
            let event = client.event();
            ensure!(
                event[0] == 18
                    && order.u32(&event[4..8]) == root
                    && order.u32(&event[8..12]) == live,
                "{order:?} {label} real UnmapNotify is {event:02x?}"
            );
            ensure!(
                event != expected_withdrawal_event(order, 0, root, live).to_vec(),
                "{order:?} {label} real UnmapNotify satisfied the notice check"
            );
        }

        // The admitted notice still delivers after that real notification.
        let both_sequence = sync_sequence(&mut both, &mut server)?;
        let payload = withdrawal_request(order, root, live, 0x80, true);
        sender.send_and_pump(
            &mut server,
            &core_wire::send_event(order, 0, root, mask, &payload),
        );
        sync_sequence(&mut sender, &mut server)?;
        let event = both.event();
        ensure!(
            event == expected_withdrawal_event(order, both_sequence, root, live).to_vec(),
            "{order:?} the post-unmap notice is {event:02x?}"
        );
        ensure!(
            !both.has_pending(),
            "{order:?} the post-unmap notice was duplicated"
        );

        // A retired payload XID is preserved without recreating the window.
        sender.send_and_pump(&mut server, &core_wire::destroy_window(order, live));
        drain_events(&mut both);
        drain_events(&mut notify);
        let both_sequence = sync_sequence(&mut both, &mut server)?;
        let payload = withdrawal_request(order, root, live, 0, true);
        sender.send_and_pump(
            &mut server,
            &core_wire::send_event(order, 0, root, mask, &payload),
        );
        sync_sequence(&mut sender, &mut server)?;
        let event = both.event();
        ensure!(
            event == expected_withdrawal_event(order, both_sequence, root, live).to_vec(),
            "{order:?} the retired-XID notice is {event:02x?}"
        );
        let attributes =
            sender.roundtrip_reply(&mut server, &core_wire::get_window_attributes(order, live));
        ensure!(
            attributes[0] == 0 && attributes[1] == 3,
            "{order:?} the retired payload window was recreated or the query answered {:02x?}",
            &attributes[..2]
        );
        ensure!(
            !sender.has_pending(),
            "{order:?} the sender received an unexpected packet"
        );
    }
    Ok(())
}

/// TC-241 / AC-145: a type-18 request reports `BadLength`, `BadWindow`,
/// `BadValue` and only then the layout refusal, all before any delivery; an
/// off-form notice never reaches the destination's own subscriber, and the
/// admitted form still delivers afterwards on the same connection.
pub fn withdrawal_notice_request_errors_precede_the_layout_rule() -> Result<(), String> {
    let mask = SUBSTRUCTURE | 1 << 20;
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut sender = Client::connect(&mut server, order);
        let mut root_watcher = Client::connect(&mut server, order);
        let mut child_watcher = Client::connect(&mut server, order);
        let root = sender.root;
        select_mask(&mut root_watcher, &mut server, root, mask);
        let child = sender.xid(0x0D00);
        create_window(
            &mut sender,
            &mut server,
            child,
            root,
            10,
            10,
            30,
            30,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        select_mask(&mut child_watcher, &mut server, child, mask);
        drain_events(&mut root_watcher);
        drain_events(&mut child_watcher);
        let valid = withdrawal_request(order, root, child, 0, false);

        let short = core_wire::send_event_frame(order, 0, root, mask, &[0x92, 1, 2, 3]);
        let error = expect_error(
            &mut sender,
            &mut server,
            &short,
            16,
            "type-18 with a complete frame of the wrong event length",
        )?;
        ensure!(
            error.bad_value == 4 && error.major == 25 && error.minor == 0,
            "{order:?} the wrong-length refusal is {error:?}"
        );

        let pixmap = sender.xid(0x0E00);
        create_pixmap(&mut sender, &mut server, 24, pixmap, 8, 8);
        let error = expect_error(
            &mut sender,
            &mut server,
            &core_wire::send_event(order, 0, pixmap, mask, &valid),
            3,
            "type-18 to an explicit non-window",
        )?;
        ensure!(
            error.bad_value == pixmap && error.major == 25 && error.minor == 0,
            "{order:?} the non-window refusal is {error:?}"
        );

        let error = expect_error(
            &mut sender,
            &mut server,
            &core_wire::send_event(order, 2, root, mask, &valid),
            2,
            "type-18 with a non-boolean propagate",
        )?;
        ensure!(
            error.bad_value == 2 && error.major == 25 && error.minor == 0,
            "{order:?} the propagate refusal is {error:?}"
        );

        let error = expect_error(
            &mut sender,
            &mut server,
            &core_wire::send_event(order, 0, root, 1 << 30, &valid),
            2,
            "type-18 with an undefined mask bit",
        )?;
        ensure!(
            error.bad_value == 1 << 30 && error.major == 25 && error.minor == 0,
            "{order:?} the mask refusal is {error:?}"
        );

        let error = expect_error(
            &mut sender,
            &mut server,
            &core_wire::send_event(order, 0, child, mask, &valid),
            17,
            "type-18 to a live non-root destination",
        )?;
        ensure!(
            error.bad_value == 18 && error.major == 25 && error.minor == 0,
            "{order:?} the layout refusal is {error:?}"
        );
        ensure!(
            !child_watcher.has_pending(),
            "{order:?} a refused notice reached the destination's own subscriber"
        );
        ensure!(
            !root_watcher.has_pending(),
            "{order:?} a refused notice reached a root subscriber"
        );

        // Recovery: the admitted form still delivers on the same connection.
        let sequence = sync_sequence(&mut root_watcher, &mut server)?;
        let window = 0x00CD_EF01;
        let payload = withdrawal_request(order, root, window, 0, true);
        sender.send_and_pump(
            &mut server,
            &core_wire::send_event(order, 0, root, mask, &payload),
        );
        sync_sequence(&mut sender, &mut server)?;
        let event = root_watcher.event();
        ensure!(
            event == expected_withdrawal_event(order, sequence, root, window).to_vec(),
            "{order:?} the recovery notice is {event:02x?}"
        );
        ensure!(
            !root_watcher.has_pending(),
            "{order:?} the recovery notice was duplicated"
        );
        ensure!(
            !child_watcher.has_pending(),
            "{order:?} the recovery notice reached the child subscriber"
        );
    }
    Ok(())
}

/// TC-243/TC-244: translations use committed interior origins and report the
/// topmost mapped child without clamping.
pub fn translations_follow_committed_geometry() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let unmapped = client.xid(0x0200);
        create_window(
            &mut client,
            &mut server,
            unmapped,
            root,
            20,
            30,
            40,
            30,
            1,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        let reply = client.roundtrip(
            &mut server,
            &core_wire::translate_coordinates(order, unmapped, root, 0, 0),
        );
        let translated = core_wire::parse_translate_coordinates(order, &reply);
        ensure!(
            translated.same_screen
                && translated.dst_x == 21
                && translated.dst_y == 31
                && translated.child == 0,
            "{order:?} unmapped translation {translated:?}"
        );

        let destination = client.xid(0x0210);
        let first = client.xid(0x0211);
        let second = client.xid(0x0212);
        create_window(
            &mut client,
            &mut server,
            destination,
            root,
            100,
            100,
            80,
            80,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        create_window(
            &mut client,
            &mut server,
            first,
            destination,
            10,
            10,
            50,
            50,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        create_window(
            &mut client,
            &mut server,
            second,
            destination,
            20,
            20,
            25,
            25,
            0,
            INPUT_ONLY,
            &WindowAttributes::default(),
        );
        map_window(&mut client, &mut server, first);
        map_window(&mut client, &mut server, second);
        let reply = client.roundtrip(
            &mut server,
            &core_wire::translate_coordinates(order, root, destination, 130, 130),
        );
        let translated = core_wire::parse_translate_coordinates(order, &reply);
        ensure!(
            translated.dst_x == 30 && translated.dst_y == 30 && translated.child == second,
            "{order:?} topmost InputOnly child translation {translated:?}"
        );

        let order_wire = client.order;
        client.send_and_pump(&mut server, &core_wire::unmap_window(order_wire, second));
        let reply = client.roundtrip(
            &mut server,
            &core_wire::translate_coordinates(order, root, destination, 130, 130),
        );
        let translated = core_wire::parse_translate_coordinates(order, &reply);
        ensure!(
            translated.child == first,
            "{order:?} child after unmap is {:#x}",
            translated.child
        );

        let reply = client.roundtrip(
            &mut server,
            &core_wire::translate_coordinates(order, root, destination, 0, 0),
        );
        let translated = core_wire::parse_translate_coordinates(order, &reply);
        ensure!(
            translated.dst_x == -100 && translated.dst_y == -100,
            "{order:?} negative translation was clamped: {translated:?}"
        );

        let pixmap = client.xid(0x0220);
        create_pixmap(&mut client, &mut server, 24, pixmap, 8, 8);
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::translate_coordinates(order, pixmap, root, 0, 0),
            3,
            "TranslateCoordinates with a pixmap source",
        )?;
        ensure!(
            error.bad_value == pixmap,
            "BadWindow named the wrong operand"
        );
        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::translate_coordinates(order, root, pixmap, 0, 0),
            3,
            "TranslateCoordinates with a pixmap destination",
        )?;
        ensure!(
            error.bad_value == pixmap,
            "BadWindow named the wrong operand"
        );
    }
    Ok(())
}

fn striped_pixmap(
    client: &mut Client,
    server: &mut Server,
    pixmap: u32,
    gc: u32,
    width: u16,
    height: u16,
) {
    for x in 0..width {
        let pixel = 0x0001_0000 + u32::from(x);
        let order = client.order;
        change_gc(client, server, gc, core_wire::GC_FOREGROUND, &[pixel]);
        client.send_and_pump(
            server,
            &core_wire::poly_fill_rectangles(order, pixmap, gc, &[(x as i16, 0, 1, height)]),
        );
    }
}

/// TC-245/TC-246: copies translate, clip and read pre-copy pixels, while
/// non-copyable operands report their errors without writes.
pub fn copy_area_translates_and_clips_pixels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let source = client.xid(0x0300);
        let gc = client.xid(0x0301);
        create_pixmap(&mut client, &mut server, 24, source, 16, 8);
        create_gc(&mut client, &mut server, gc, source, 0, &[]);
        change_gc(
            &mut client,
            &mut server,
            gc,
            core_wire::GC_GRAPHICS_EXPOSURES,
            &[0],
        );
        striped_pixmap(&mut client, &mut server, source, gc, 16, 8);

        let destination = client.xid(0x0302);
        create_pixmap(&mut client, &mut server, 24, destination, 20, 10);
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, destination, gc, 0, 0, 2, 1, 16, 8),
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 2, 1)? == 0x0001_0000,
            "{order:?} copied origin is wrong"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 9, 1)? == 0x0001_0007,
            "{order:?} translated column is wrong"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 17, 8)? == 0x0001_000F,
            "{order:?} copied far corner is wrong"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 0, 0)? == 0,
            "{order:?} copy wrote outside the request"
        );

        // A self-copy overlapping its source reads the pre-copy pixels.
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, source, gc, 0, 0, 4, 0, 12, 8),
        );
        ensure!(
            read_pixel(&mut client, &mut server, source, 8, 0)? == 0x0001_0004,
            "{order:?} overlapping copy read a rewritten source pixel"
        );

        // Window with BackgroundPixmap=None keeps holes intact.
        let holey = client.xid(0x0310);
        create_window(
            &mut client,
            &mut server,
            holey,
            root,
            0,
            0,
            20,
            10,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        map_window(&mut client, &mut server, holey);
        fill(
            &mut client,
            &mut server,
            holey,
            gc,
            0x0000_00AA,
            &[(0, 0, 20, 10)],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, holey, gc, 12, 0, 0, 0, 8, 2),
        );
        ensure!(
            read_pixel(&mut client, &mut server, holey, 0, 0)? == 0x0001_0008,
            "{order:?} window copy missed the source pixel"
        );
        ensure!(
            read_pixel(&mut client, &mut server, holey, 5, 0)? == 0x0000_00AA,
            "{order:?} background-None hole was repainted"
        );

        // A solid background repaints holes with GXcopy and all planes.
        let solid = client.xid(0x0311);
        create_window(
            &mut client,
            &mut server,
            solid,
            root,
            0,
            20,
            20,
            10,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0x0000_0077),
                ..WindowAttributes::default()
            },
        );
        map_window(&mut client, &mut server, solid);
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, solid, gc, 12, 0, 0, 0, 8, 2),
        );
        ensure!(
            read_pixel(&mut client, &mut server, solid, 5, 0)? == 0x0000_0077,
            "{order:?} solid hole did not take the background"
        );

        // A fully clipped copy is a successful no-op.
        let before = read_pixel(&mut client, &mut server, solid, 0, 0)?;
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, solid, gc, 0, 0, -40, 0, 8, 2),
        );
        ensure!(
            read_pixel(&mut client, &mut server, solid, 0, 0)? == before,
            "{order:?} fully clipped copy wrote pixels"
        );

        let missing = client.xid(0x03F0);
        expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, missing, destination, gc, 0, 0, 0, 0, 4, 4),
            9,
            "CopyArea with a missing source",
        )?;
        expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, source, missing, gc, 0, 0, 0, 0, 4, 4),
            9,
            "CopyArea with a missing destination",
        )?;
        expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, source, destination, missing, 0, 0, 0, 0, 4, 4),
            13,
            "CopyArea with a missing GC",
        )?;
        let input_only = client.xid(0x0320);
        create_window(
            &mut client,
            &mut server,
            input_only,
            root,
            0,
            40,
            20,
            10,
            0,
            INPUT_ONLY,
            &WindowAttributes::default(),
        );
        expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, source, input_only, gc, 0, 0, 0, 0, 4, 4),
            8,
            "CopyArea into InputOnly",
        )?;
        // A depth-24 InputOutput window is a valid copy source (C-160).
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, holey, destination, gc, 10, 0, 0, 0, 4, 4),
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 1, 1)? == 0x0000_00AA,
            "{order:?} window source did not supply its pixel"
        );
        let shallow = client.xid(0x0330);
        create_pixmap(&mut client, &mut server, 8, shallow, 8, 8);
        let shallow_gc = client.xid(0x0331);
        create_gc(&mut client, &mut server, shallow_gc, shallow, 0, &[]);
        expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, source, shallow, gc, 0, 0, 0, 0, 4, 4),
            8,
            "CopyArea across unequal depths",
        )?;
        // Equal depths at depth 8 copy (C-146, ADR-007). Two distinct
        // pixmaps: the destination starts on another value, so a copy that
        // wrote nothing and one that wrote outside the request both fail.
        for x in 0..8i16 {
            fill(
                &mut client,
                &mut server,
                shallow,
                shallow_gc,
                0x0000_0010 + x as u32,
                &[(x, 0, 1, 8)],
            );
        }
        let shallow_destination = client.xid(0x0332);
        create_pixmap(&mut client, &mut server, 8, shallow_destination, 8, 8);
        fill(
            &mut client,
            &mut server,
            shallow_destination,
            shallow_gc,
            0x0000_005A,
            &[(0, 0, 8, 8)],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(
                order,
                shallow,
                shallow_destination,
                shallow_gc,
                0,
                0,
                2,
                1,
                4,
                4,
            ),
        );
        ensure!(
            read_pixel(&mut client, &mut server, shallow_destination, 2, 1)? == 0x0000_0010,
            "{order:?} equal-depth depth-8 copy did not write the source origin"
        );
        ensure!(
            read_pixel(&mut client, &mut server, shallow_destination, 5, 4)? == 0x0000_0013,
            "{order:?} equal-depth depth-8 copy did not translate the source column"
        );
        ensure!(
            read_pixel(&mut client, &mut server, shallow_destination, 6, 1)? == 0x0000_005A,
            "{order:?} equal-depth depth-8 copy wrote past the request width"
        );
        ensure!(
            read_pixel(&mut client, &mut server, shallow_destination, 0, 0)? == 0x0000_005A,
            "{order:?} equal-depth depth-8 copy wrote outside the request"
        );
        expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, source, destination, shallow_gc, 0, 0, 0, 0, 4, 4),
            8,
            "CopyArea with a mismatched GC depth",
        )?;

        // A mapped child hides the parent pixels a copy would otherwise write.
        let occluded = client.xid(0x0340);
        create_window(
            &mut client,
            &mut server,
            occluded,
            root,
            0,
            40,
            16,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        map_window(&mut client, &mut server, occluded);
        fill(
            &mut client,
            &mut server,
            occluded,
            gc,
            0x0000_00BB,
            &[(0, 0, 16, 8)],
        );
        fill(
            &mut client,
            &mut server,
            source,
            gc,
            0x0000_FF00,
            &[(0, 0, 16, 8)],
        );
        let cover = client.xid(0x0341);
        create_window(
            &mut client,
            &mut server,
            cover,
            occluded,
            4,
            2,
            4,
            4,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        map_window(&mut client, &mut server, cover);
        fill(
            &mut client,
            &mut server,
            cover,
            gc,
            0x00FF_0000,
            &[(0, 0, 4, 4)],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, occluded, gc, 0, 0, 0, 0, 16, 8),
        );
        ensure!(
            read_pixel(&mut client, &mut server, occluded, 0, 0)? == 0x0000_FF00,
            "{order:?} unoccluded parent pixel did not copy"
        );
        ensure!(
            read_pixel(&mut client, &mut server, occluded, 4, 2)? == 0x00FF_0000,
            "{order:?} composed child pixel changed"
        );
        client.send_and_pump(&mut server, &core_wire::unmap_window(client.order, cover));
        ensure!(
            read_pixel(&mut client, &mut server, occluded, 4, 2)? == 0x0000_00BB,
            "{order:?} copy wrote under a mapped child"
        );

        // SHAPE and a GC region clip each restrict the written rectangle.
        let mut shaped_server = pair_server_with(ENABLED_SHAPE);
        let mut pair = attach(&mut shaped_server, order);
        let xfixes = pair.xfixes_major;
        let mut shaped = pair.client;
        let shaped_root = shaped.root;
        shaped.roundtrip(
            &mut shaped_server,
            &damage_wire::query_version(order, xfixes, 0, 2, 0),
        );
        let (shape_major, _, _) =
            extension_identity(&mut shaped, &mut shaped_server, order, b"SHAPE")
                .expect("SHAPE is discoverable");
        let shaped_source = shaped.xid(0x0350);
        let shaped_gc = shaped.xid(0x0351);
        create_pixmap(&mut shaped, &mut shaped_server, 24, shaped_source, 16, 8);
        create_gc(
            &mut shaped,
            &mut shaped_server,
            shaped_gc,
            shaped_source,
            0,
            &[],
        );
        fill(
            &mut shaped,
            &mut shaped_server,
            shaped_source,
            shaped_gc,
            0x0000_FF00,
            &[(0, 0, 16, 8)],
        );
        let shaped_window = shaped.xid(0x0352);
        create_window(
            &mut shaped,
            &mut shaped_server,
            shaped_window,
            shaped_root,
            0,
            60,
            16,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        map_window(&mut shaped, &mut shaped_server, shaped_window);
        fill(
            &mut shaped,
            &mut shaped_server,
            shaped_window,
            shaped_gc,
            0x0000_00BB,
            &[(0, 0, 16, 8)],
        );
        commit(
            &mut shaped,
            &mut shaped_server,
            &shape::rectangles(
                order,
                shape_major,
                shape::OP_SET,
                shape::KIND_CLIP,
                shape::ORDERING_UNSORTED,
                shaped_window,
                0,
                0,
                &[shape::rect(0, 0, 8, 8)],
            ),
        )?;
        commit(
            &mut shaped,
            &mut shaped_server,
            &core_wire::copy_area(
                order,
                shaped_source,
                shaped_window,
                shaped_gc,
                0,
                0,
                0,
                0,
                16,
                8,
            ),
        )?;
        commit(
            &mut shaped,
            &mut shaped_server,
            &shape::rectangles(
                order,
                shape_major,
                shape::OP_SET,
                shape::KIND_CLIP,
                shape::ORDERING_UNSORTED,
                shaped_window,
                0,
                0,
                &[shape::rect(0, 0, 16, 8)],
            ),
        )?;
        ensure!(
            read_pixel(&mut shaped, &mut shaped_server, shaped_window, 0, 0)? == 0x0000_FF00,
            "{order:?} SHAPE clip did not admit the written half"
        );
        ensure!(
            read_pixel(&mut shaped, &mut shaped_server, shaped_window, 12, 0)? == 0x0000_00BB,
            "{order:?} SHAPE clip did not exclude the other half"
        );

        let region = shaped.xid(0x0353);
        commit(
            &mut shaped,
            &mut shaped_server,
            &damage_wire::create_region(order, xfixes, region, &[shape::rect(0, 0, 4, 8)]),
        )?;
        let clipped_window = shaped.xid(0x0354);
        create_window(
            &mut shaped,
            &mut shaped_server,
            clipped_window,
            shaped_root,
            0,
            80,
            16,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        map_window(&mut shaped, &mut shaped_server, clipped_window);
        fill(
            &mut shaped,
            &mut shaped_server,
            clipped_window,
            shaped_gc,
            0x0000_00BB,
            &[(0, 0, 16, 8)],
        );
        commit(
            &mut shaped,
            &mut shaped_server,
            &damage_wire::set_gc_clip_region(order, xfixes, shaped_gc, region, 0, 0),
        )?;
        commit(
            &mut shaped,
            &mut shaped_server,
            &core_wire::copy_area(
                order,
                shaped_source,
                clipped_window,
                shaped_gc,
                0,
                0,
                0,
                0,
                16,
                8,
            ),
        )?;
        commit(
            &mut shaped,
            &mut shaped_server,
            &damage_wire::set_gc_clip_region(order, xfixes, shaped_gc, 0, 0, 0),
        )?;
        ensure!(
            read_pixel(&mut shaped, &mut shaped_server, clipped_window, 0, 0)? == 0x0000_FF00,
            "{order:?} GC region clip did not admit the written part"
        );
        ensure!(
            read_pixel(&mut shaped, &mut shaped_server, clipped_window, 6, 0)? == 0x0000_00BB,
            "{order:?} GC region clip did not exclude the rest"
        );
    }
    Ok(())
}

/// TC-247: a Tiled, exposure-free depth-24 GC copies the full source pattern
/// rather than using its fill style as a source, and the fill-style enum
/// follows C-147.
pub fn copy_area_uses_gc_raster_state() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let source = client.xid(0x0400);
        let gc = client.xid(0x0401);
        create_pixmap(&mut client, &mut server, 24, source, 320, 240);
        // 0=Solid, 1=Tiled; Tiled must be accepted and must not become the
        // source of the copy (C-147).
        create_gc(
            &mut client,
            &mut server,
            gc,
            source,
            core_wire::GC_FILL_STYLE | core_wire::GC_GRAPHICS_EXPOSURES,
            &[1, 0],
        );
        for y in 0..240u16 {
            fill(
                &mut client,
                &mut server,
                source,
                gc,
                (u32::from(y) + 1) << 8,
                &[(0, y as i16, 320, 1)],
            );
        }
        let window = client.xid(0x0410);
        create_window(
            &mut client,
            &mut server,
            window,
            root,
            0,
            0,
            320,
            240,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        map_window(&mut client, &mut server, window);
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, window, gc, 0, 0, 0, 0, 320, 240),
        );
        // Read the whole 320x240 result in six strips so one reply stays
        // inside the configured output bound.
        for strip in 0..6usize {
            let y0 = strip * 40;
            let reply = client.roundtrip_reply(
                &mut server,
                &core_wire::get_image(order, 2, window, 0, y0 as i16, 320, 40, 0x00FF_FFFF),
            );
            ensure!(
                reply[0] == 1,
                "{order:?} strip {strip} read-back failed with {}",
                reply[0]
            );
            let image = core_wire::parse_image(order, &reply);
            ensure!(
                image.data.len() == 320 * 40 * 4,
                "{order:?} strip {strip} is {} bytes",
                image.data.len()
            );
            for row in 0..40usize {
                let y = y0 + row;
                let expected = ((y as u32 + 1) << 8).to_le_bytes();
                for x in 0..320usize {
                    let offset = (row * 320 + x) * 4;
                    ensure!(
                        image.data[offset..offset + 4] == expected,
                        "{order:?} pattern pixel {x},{y} is {:02x?}, expected {expected:02x?}",
                        &image.data[offset..offset + 4]
                    );
                }
            }
        }

        // 0/1 are admitted; 2/3 are defined but unsupported; 4/5 and above
        // are outside the enum (C-147).
        for value in [0u32, 1u32] {
            let id = client.xid(0x0420 + value);
            commit(
                &mut client,
                &mut server,
                &core_wire::create_gc(order, id, source, core_wire::GC_FILL_STYLE, &[value]),
            )?;
        }
        let exposure_gc = client.xid(0x0430);
        let tile_gc = client.xid(0x0431);
        let tile_value = client.xid(0x0432);
        let subwindow_gc = client.xid(0x0433);
        for (value, code) in [(2u32, 17u8), (3u32, 17u8), (4u32, 2u8), (5u32, 2u8)] {
            let id = client.xid(0x0420 + value);
            expect_error(
                &mut client,
                &mut server,
                &core_wire::create_gc(order, id, source, core_wire::GC_FILL_STYLE, &[value]),
                code,
                "CreateGC with an out-of-subset FillStyle",
            )?;
        }
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                exposure_gc,
                source,
                core_wire::GC_GRAPHICS_EXPOSURES,
                &[2],
            ),
            2,
            "CreateGC with GraphicsExposures=2",
        )?;
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_gc(order, tile_gc, source, core_wire::GC_TILE, &[tile_value]),
            17,
            "CreateGC with an explicit tile",
        )?;
        // C-147 admits `IncludeInferiors`; C-214 gives it the visible
        // inferior pixels for the admitted drawing forms.
        commit(
            &mut client,
            &mut server,
            &core_wire::create_gc(
                order,
                subwindow_gc,
                source,
                core_wire::GC_SUBWINDOW_MODE,
                &[1],
            ),
        )?;

        let xor_source = client.xid(0x0440);
        let xor_gc = client.xid(0x0441);
        create_pixmap(&mut client, &mut server, 24, xor_source, 8, 4);
        create_gc(&mut client, &mut server, xor_gc, xor_source, 0, &[]);
        fill(
            &mut client,
            &mut server,
            xor_source,
            xor_gc,
            0x00AA_0000,
            &[(0, 0, 8, 4)],
        );
        let xor_window = client.xid(0x0442);
        create_window(
            &mut client,
            &mut server,
            xor_window,
            root,
            0,
            250,
            8,
            4,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0x0033_0000),
                ..WindowAttributes::default()
            },
        );
        map_window(&mut client, &mut server, xor_window);
        fill(
            &mut client,
            &mut server,
            xor_window,
            xor_gc,
            0x0033_0000,
            &[(0, 0, 8, 4)],
        );
        change_gc(
            &mut client,
            &mut server,
            xor_gc,
            core_wire::GC_FUNCTION | core_wire::GC_PLANE_MASK,
            &[6, 0x00FF_0000],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, xor_source, xor_window, xor_gc, 0, 0, 0, 0, 8, 4),
        );
        ensure!(
            read_pixel(&mut client, &mut server, xor_window, 3, 2)? == 0x0099_0000,
            "{order:?} GXxor with a plane mask produced the wrong pixel"
        );
    }
    Ok(())
}

/// TC-248/TC-249: exposure events cover the holes only and DAMAGE reports the
/// pixels the copy actually writes.
pub fn copy_area_reports_holes_and_damage() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let mut subscriber = Client::connect(&mut server, order);

        let source = client.xid(0x0500);
        let gc = client.xid(0x0501);
        create_pixmap(&mut client, &mut server, 24, source, 16, 4);
        create_gc(&mut client, &mut server, gc, source, 0, &[]);
        striped_pixmap(&mut client, &mut server, source, gc, 16, 4);

        let window = client.xid(0x0510);
        create_window(
            &mut client,
            &mut server,
            window,
            root,
            0,
            0,
            20,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0x0000_0055),
                ..WindowAttributes::default()
            },
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, window, gc, 12, 0, 0, 0, 8, 2),
        );
        let event = client.event();
        let exposure = core_wire::parse_graphics_exposure(order, &event);
        ensure!(
            exposure.drawable == window
                && exposure.major == 62
                && exposure.minor == 0
                && exposure.count == 0
                && exposure.x == 4
                && exposure.y == 0
                && exposure.width == 4
                && exposure.height == 2,
            "{order:?} hole exposure is {exposure:?}"
        );
        ensure!(
            !subscriber.has_pending(),
            "{order:?} hole exposure reached a non-requester"
        );

        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, window, gc, 0, 0, 0, 0, 8, 2),
        );
        let event = client.event();
        let (sequence, drawable, major) = core_wire::parse_no_exposure(order, &event);
        ensure!(
            drawable == window && major == 62,
            "{order:?} NoExposure names {drawable:#x}/{major}"
        );
        let _ = sequence;

        change_gc(
            &mut client,
            &mut server,
            gc,
            core_wire::GC_GRAPHICS_EXPOSURES,
            &[0],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, window, gc, 12, 0, 0, 0, 8, 2),
        );
        let synced = client.roundtrip_reply(&mut server, &core_wire::get_geometry(order, root));
        ensure!(synced[0] == 1, "sync after exposures-off copy failed");
        ensure!(
            !client.has_pending(),
            "{order:?} exposures-off copy emitted an event"
        );

        // DAMAGE: a copied pixmap region reports only the written pixels.
        let mut damage_server = pair_server();
        let mut pair = attach(&mut damage_server, order);
        let damage = pair.damage_major;
        let xfixes = pair.xfixes_major;
        let mut reader = pair.client;
        reader.roundtrip(
            &mut damage_server,
            &damage_wire::query_version(order, xfixes, 0, 2, 0),
        );
        reader.roundtrip(
            &mut damage_server,
            &damage_wire::damage_query_version(order, damage, 1, 1),
        );
        let src = reader.xid(0x0600);
        let dst = reader.xid(0x0601);
        let dgc = reader.xid(0x0602);
        create_pixmap(&mut reader, &mut damage_server, 24, src, 16, 4);
        create_pixmap(&mut reader, &mut damage_server, 24, dst, 12, 4);
        create_gc(&mut reader, &mut damage_server, dgc, src, 0, &[]);
        striped_pixmap(&mut reader, &mut damage_server, src, dgc, 16, 4);
        let monitor = reader.xid(0x0603);
        commit(
            &mut reader,
            &mut damage_server,
            &damage_wire::damage_create(order, damage, monitor, dst, 0),
        )?;
        commit(
            &mut reader,
            &mut damage_server,
            &core_wire::copy_area(order, src, dst, dgc, 12, 0, 0, 0, 8, 2),
        )?;
        let base = damage_server
            .registry()
            .find_name(b"DAMAGE")
            .and_then(|extension| extension.event_base)
            .expect("DAMAGE event base");
        let mut seen = Vec::new();
        while reader.has_pending() {
            let bytes = reader.event();
            if bytes[0] == base {
                seen.push(damage_wire::parse_damage_event(order, &bytes));
            }
        }
        ensure!(
            seen.len() == 1,
            "pixmap copy produced {} DamageNotify",
            seen.len()
        );
        ensure!(
            seen[0].drawable == dst
                && seen[0].area.x == 0
                && seen[0].area.y == 0
                && seen[0].area.width == 4
                && seen[0].area.height == 2,
            "pixmap damage area {:?}",
            seen[0].area
        );

        // A solid window background repaints holes, so DAMAGE covers them.
        let solid = reader.xid(0x0610);
        create_window(
            &mut reader,
            &mut damage_server,
            solid,
            root,
            0,
            0,
            12,
            4,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0x0000_0055),
                ..WindowAttributes::default()
            },
        );
        let window_monitor = reader.xid(0x0611);
        commit(
            &mut reader,
            &mut damage_server,
            &damage_wire::damage_create(order, damage, window_monitor, solid, 0),
        )?;
        commit(
            &mut reader,
            &mut damage_server,
            &core_wire::copy_area(order, src, solid, dgc, 12, 0, 0, 0, 8, 2),
        )?;
        let mut window_seen = Vec::new();
        while reader.has_pending() {
            let bytes = reader.event();
            if bytes[0] == base {
                window_seen.push(damage_wire::parse_damage_event(order, &bytes));
            }
        }
        ensure!(
            window_seen.len() == 1
                && window_seen[0].drawable == solid
                && window_seen[0].area.x == 0
                && window_seen[0].area.width == 8,
            "solid window damage {:?}",
            window_seen
        );

        // Errors, fully clipped copies and empty copies add no DAMAGE and
        // write no pixels (C-146, C-148).
        let quiet = reader.xid(0x0620);
        let quiet_monitor = reader.xid(0x0621);
        create_pixmap(&mut reader, &mut damage_server, 24, quiet, 12, 4);
        commit(
            &mut reader,
            &mut damage_server,
            &damage_wire::damage_create(order, damage, quiet_monitor, quiet, 0),
        )?;
        // An unmapped window source has no available pixels: the copy succeeds
        // without writing the pixmap, repainting, or reporting DAMAGE (C-160,
        // C-148).
        commit(
            &mut reader,
            &mut damage_server,
            &core_wire::copy_area(order, solid, quiet, dgc, 0, 0, 0, 0, 4, 2),
        )?;
        commit(
            &mut reader,
            &mut damage_server,
            &core_wire::copy_area(order, src, quiet, dgc, 0, 0, -40, 0, 8, 2),
        )?;
        commit(
            &mut reader,
            &mut damage_server,
            &core_wire::copy_area(order, src, quiet, dgc, 0, 0, 0, 0, 0, 2),
        )?;
        ensure!(
            drain_damage(&mut reader, base).is_empty(),
            "{order:?} error or empty copy produced DamageNotify"
        );
        ensure!(
            read_pixel(&mut reader, &mut damage_server, quiet, 0, 0)? == 0,
            "{order:?} error or empty copy wrote pixels"
        );
    }
    Ok(())
}

/// TC-249: with frame credit held, DAMAGE and pixels settle before the
/// covering frame, whose damage covers only the written region.
pub fn copy_area_frames_cover_only_written_pixels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = embedded_server(ENABLED_XFIXES_DAMAGE, 1);
        let mut pair = attach(&mut server, order);
        let damage = pair.damage_major;
        let xfixes = pair.xfixes_major;
        let mut client = pair.client;
        let root = client.root;
        client.roundtrip(
            &mut server,
            &damage_wire::query_version(order, xfixes, 0, 2, 0),
        );
        client.roundtrip(
            &mut server,
            &damage_wire::damage_query_version(order, damage, 1, 1),
        );
        let base = damage_event_base(&server);
        let src = client.xid(0x0700);
        let gc = client.xid(0x0701);
        create_pixmap(&mut client, &mut server, 24, src, 16, 8);
        create_gc(&mut client, &mut server, gc, src, 0, &[]);
        striped_pixmap(&mut client, &mut server, src, gc, 16, 8);

        // Draw before mapping so the first frame is the settled background.
        let window = client.xid(0x0710);
        create_window(
            &mut client,
            &mut server,
            window,
            root,
            0,
            0,
            16,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        fill(
            &mut client,
            &mut server,
            window,
            gc,
            0x0000_00BB,
            &[(0, 0, 16, 8)],
        );
        map_window(&mut client, &mut server, window);

        // Consume and return the mapping frame so the measured copy starts
        // with no pending surface damage.
        let Some((surface, initial, width, height, _)) = pop_frame(&mut server) else {
            return Err("mapping did not publish a frame".to_owned());
        };
        ensure!(
            width == 16 && height == 8,
            "initial frame is {width}x{height}"
        );
        let initial_pixels = server
            .frame_pixels(initial)
            .ok_or_else(|| "initial frame has no pixels".to_string())?
            .to_vec();
        ensure!(
            frame_pixel(&initial_pixels, width, 1, 1) == [0, 0, 0xBB],
            "initial frame is not the drawn background"
        );
        ensure!(
            server.finish_frame(initial) == Status::Ok,
            "{order:?} initial frame was not released"
        );

        let monitor = client.xid(0x0711);
        commit(
            &mut client,
            &mut server,
            &damage_wire::damage_create(order, damage, monitor, window, 0),
        )?;
        commit(
            &mut client,
            &mut server,
            &damage_wire::damage_subtract(order, damage, monitor, 0, 0),
        )?;
        let _ = drain_damage(&mut client, base);

        // The single frame credit is consumed by the queued copy frame, so it
        // stays undelivered while pixels and DAMAGE are read.
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, src, window, gc, 12, 0, 0, 0, 8, 2),
        )?;
        let Some((queued_surface, _, queued_width, _, queued_damage)) = peek_frame(&mut server)
        else {
            return Err(format!("{order:?} copy did not queue a covering frame"));
        };
        ensure!(
            queued_surface == surface && queued_width == 16,
            "{order:?} queued frame names {queued_surface:?}"
        );
        ensure!(
            damage_covers(&queued_damage, 0, 0) && !damage_covers(&queued_damage, 5, 0),
            "{order:?} queued frame damage {:?}",
            queued_damage
        );
        let seen = drain_damage(&mut client, base);
        ensure!(
            seen.len() == 1
                && seen[0].drawable == window
                && seen[0].area.x == 0
                && seen[0].area.y == 0
                && seen[0].area.width == 4
                && seen[0].area.height == 2,
            "{order:?} held-credit damage {:?}",
            seen
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 0, 0)? == 0x0001_000C,
            "{order:?} copied pixel waited for frame credit"
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 5, 0)? == 0x0000_00BB,
            "{order:?} hole took a source pixel"
        );

        // Empty and fully clipped copies do not extend the queued damage.
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, src, window, gc, 0, 0, 0, 0, 0, 2),
        )?;
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, src, window, gc, 0, 0, -40, 0, 8, 2),
        )?;
        ensure!(
            drain_damage(&mut client, base).is_empty(),
            "{order:?} empty or fully clipped copy produced DamageNotify"
        );
        let Some((_, _, _, _, unchanged)) = peek_frame(&mut server) else {
            return Err(format!("{order:?} queued covering frame disappeared"));
        };
        ensure!(
            damage_covers(&unchanged, 0, 0) && !damage_covers(&unchanged, 5, 0),
            "{order:?} empty copy extended queued damage {:?}",
            unchanged
        );

        // Returning credit delivers the covering frame with the copy pixels
        // and only the written damage.
        let Some((framed, token, framed_width, _, damage_rects)) = pop_frame(&mut server) else {
            return Err(format!("{order:?} no covering frame to deliver"));
        };
        ensure!(
            framed == surface && framed_width == 16,
            "{order:?} covering frame names {framed:?}"
        );
        ensure!(
            damage_covers(&damage_rects, 0, 0) && !damage_covers(&damage_rects, 5, 0),
            "{order:?} covering frame damage {:?}",
            damage_rects
        );
        let pixels = server
            .frame_pixels(token)
            .ok_or_else(|| "covering frame has no pixels".to_string())?
            .to_vec();
        ensure!(
            frame_pixel(&pixels, framed_width, 0, 0) == [0x01, 0x00, 0x0C],
            "{order:?} covering frame missed the copied pixel"
        );
        ensure!(
            frame_pixel(&pixels, framed_width, 5, 0) == [0, 0, 0xBB],
            "{order:?} covering frame repainted the hole"
        );
        ensure!(
            server.finish_frame(token) == Status::Ok,
            "{order:?} covering frame was not released"
        );
    }
    Ok(())
}

/// TC-250/TC-251: creation validates the TrueColor map without installing it
/// and its colors decode from the setup visual.
pub fn colormap_creation_and_queries_validate() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let default_colormap = client.default_colormap;
        let black = client.black_pixel;
        let white = client.white_pixel;

        let map = client.xid(0x0700);
        client.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, map, root, ROOT_VISUAL),
        );
        ensure!(
            !client.has_pending(),
            "{order:?} CreateColormap replied or emitted an event"
        );

        let reply = client.roundtrip(
            &mut server,
            &core_wire::query_colors(order, map, &[black, 0x0012_3456, white]),
        );
        let colors = core_wire::parse_query_colors_reply(order, &reply);
        ensure!(
            colors
                == vec![
                    core_wire::ColorRecord {
                        red: 0,
                        green: 0,
                        blue: 0
                    },
                    core_wire::ColorRecord {
                        red: 0x1212,
                        green: 0x3434,
                        blue: 0x5656
                    },
                    core_wire::ColorRecord {
                        red: 0xFFFF,
                        green: 0xFFFF,
                        blue: 0xFFFF
                    },
                ],
            "{order:?} new map colors {colors:?}"
        );

        let error = expect_error(
            &mut client,
            &mut server,
            &core_wire::query_colors(order, map, &[0x0100_0000]),
            2,
            "QueryColors with a set high bit",
        )?;
        ensure!(
            error.bad_value == 0x0100_0000,
            "BadValue named {:#x}",
            error.bad_value
        );
        let pixmap = client.xid(0x0701);
        create_pixmap(&mut client, &mut server, 24, pixmap, 4, 4);
        expect_error(
            &mut client,
            &mut server,
            &core_wire::query_colors(order, pixmap, &[0]),
            12,
            "QueryColors on a pixmap",
        )?;
        let reply = client.roundtrip(
            &mut server,
            &core_wire::query_colors(order, default_colormap, &[black, white]),
        );
        let colors = core_wire::parse_query_colors_reply(order, &reply);
        ensure!(
            colors.len() == 2
                && colors[0].red == 0
                && colors[1].red == 0xFFFF
                && colors[1].green == 0xFFFF,
            "{order:?} default map reads changed: {colors:?}"
        );

        let used = client.xid(0x0702);
        create_window(
            &mut client,
            &mut server,
            used,
            root,
            0,
            0,
            10,
            10,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_colormap(order, 0, used, root, ROOT_VISUAL),
            14,
            "CreateColormap with a used ID",
        )?;
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_colormap(order, 0, 0x0200_0000, root, ROOT_VISUAL),
            14,
            "CreateColormap with a foreign ID",
        )?;
        let visual_id = client.xid(0x0703);
        let alloc_all_id = client.xid(0x0704);
        let alloc_bad_id = client.xid(0x0705);
        let pixmap_operand = client.xid(0x0706);
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_colormap(order, 0, visual_id, root, 0x99),
            8,
            "CreateColormap with an unadvertised visual",
        )?;
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_colormap(order, 1, alloc_all_id, root, ROOT_VISUAL),
            8,
            "CreateColormap with AllocAll",
        )?;
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_colormap(order, 2, alloc_bad_id, root, ROOT_VISUAL),
            2,
            "CreateColormap with an invalid allocation",
        )?;
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_colormap(order, 0, pixmap_operand, pixmap, ROOT_VISUAL),
            3,
            "CreateColormap on a pixmap",
        )?;
        for rejected in [0x0703u32, 0x0704, 0x0705, 0x0706] {
            let rejected_id = client.xid(rejected);
            expect_error(
                &mut client,
                &mut server,
                &core_wire::query_colors(order, rejected_id, &[0]),
                12,
                "rejected CreateColormap created a map",
            )?;
        }
    }
    Ok(())
}

/// TC-252: window creation binds a live matching map without enabling later
/// reassignment.
pub fn window_creation_binds_live_maps() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;

        let map = client.xid(0x0800);
        client.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, map, root, ROOT_VISUAL),
        );
        let window = client.xid(0x0801);
        create_window(
            &mut client,
            &mut server,
            window,
            root,
            1,
            2,
            30,
            20,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(map),
                ..WindowAttributes::default()
            },
        );
        let reply = client.roundtrip_reply(
            &mut server,
            &core_wire::get_window_attributes(order, window),
        );
        let attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            attributes.colormap == map && attributes.map_is_installed == 0,
            "{order:?} bound window attributes {:?}",
            attributes
        );
        let default = client.xid(0x0802);
        create_window(
            &mut client,
            &mut server,
            default,
            root,
            1,
            2,
            30,
            20,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        let reply = client.roundtrip_reply(
            &mut server,
            &core_wire::get_window_attributes(order, default),
        );
        let attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            attributes.colormap == client.default_colormap && attributes.map_is_installed == 1,
            "{order:?} default window attributes {:?}",
            attributes
        );

        map_window(&mut client, &mut server, window);
        let gc = client.xid(0x0803);
        create_gc(&mut client, &mut server, gc, window, 0, &[]);
        fill(
            &mut client,
            &mut server,
            window,
            gc,
            0x0012_3456,
            &[(0, 0, 30, 20)],
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 4, 4)? == 0x0012_3456,
            "{order:?} bound map window did not draw"
        );

        expect_error(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(
                order,
                window,
                &WindowAttributes {
                    colormap: Some(map),
                    ..WindowAttributes::default()
                },
            ),
            17,
            "ChangeWindowAttributes with CWColormap",
        )?;
        let reply = client.roundtrip_reply(
            &mut server,
            &core_wire::get_window_attributes(order, window),
        );
        ensure!(
            core_wire::parse_window_attributes(order, &reply).colormap == map,
            "{order:?} rejected change altered the colormap"
        );

        let missing_window = client.xid(0x0804);
        let missing_map = client.xid(0x08FF);
        let input_window = client.xid(0x0805);
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                missing_window,
                root,
                0,
                0,
                10,
                10,
                0,
                INPUT_OUTPUT,
                &WindowAttributes {
                    colormap: Some(missing_map),
                    ..WindowAttributes::default()
                },
            ),
            12,
            "CreateWindow with a missing map",
        )?;
        expect_error(
            &mut client,
            &mut server,
            &core_wire::create_window(
                order,
                input_window,
                root,
                0,
                0,
                10,
                10,
                0,
                INPUT_ONLY,
                &WindowAttributes {
                    colormap: Some(map),
                    ..WindowAttributes::default()
                },
            ),
            8,
            "CreateWindow binding a map to InputOnly",
        )?;

        // The bound map window also reaches the host frame (TC-252).
        let mut hosted = embedded_server(0, 2);
        let mut hosted_client = Client::connect(&mut hosted, order);
        let hosted_root = hosted_client.root;
        let hosted_map = hosted_client.xid(0x0860);
        hosted_client.send_and_pump(
            &mut hosted,
            &core_wire::create_colormap(order, 0, hosted_map, hosted_root, ROOT_VISUAL),
        );
        let hosted_window = hosted_client.xid(0x0861);
        create_window(
            &mut hosted_client,
            &mut hosted,
            hosted_window,
            hosted_root,
            0,
            0,
            30,
            20,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(hosted_map),
                ..WindowAttributes::default()
            },
        );
        map_window(&mut hosted_client, &mut hosted, hosted_window);
        let hosted_gc = hosted_client.xid(0x0862);
        create_gc(
            &mut hosted_client,
            &mut hosted,
            hosted_gc,
            hosted_window,
            0,
            &[],
        );
        fill(
            &mut hosted_client,
            &mut hosted,
            hosted_window,
            hosted_gc,
            0x0012_3456,
            &[(0, 0, 30, 20)],
        );
        let mut observed = false;
        for _ in 0..8 {
            hosted.dispatch(4096);
            while let Some((_, token, width, _, damage)) = pop_frame(&mut hosted) {
                let pixels = hosted
                    .frame_pixels(token)
                    .ok_or_else(|| "hosted frame has no pixels".to_string())?
                    .to_vec();
                if frame_pixel(&pixels, width, 4, 4) == [0x12, 0x34, 0x56] {
                    ensure!(
                        damage_covers(&damage, 4, 4),
                        "{order:?} drawn pixel is outside frame damage"
                    );
                    observed = true;
                }
            }
        }
        ensure!(
            observed,
            "{order:?} bound map window never reached a host frame"
        );
    }
    Ok(())
}

/// AC-154/TC-255: GTK3 sets `BackgroundPixmap=None` before mapping; the
/// attribute must be accepted and clear a solid background.
pub fn change_window_attributes_accepts_background_pixmap_none() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let window = client.xid(0x0A00);
        create_window(
            &mut client,
            &mut server,
            window,
            root,
            0,
            0,
            16,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(0x0000_00FF),
                ..WindowAttributes::default()
            },
        );
        map_window(&mut client, &mut server, window);
        let gc = client.xid(0x0A01);
        create_gc(&mut client, &mut server, gc, window, 0, &[]);
        fill(
            &mut client,
            &mut server,
            window,
            gc,
            0x0011_2233,
            &[(0, 0, 16, 8)],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::clear_area(order, false, window, 0, 0, 0, 0),
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 0, 0)? == 0x0000_00FF,
            "{order:?} solid background did not repaint on ClearArea"
        );

        commit(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(
                order,
                window,
                &WindowAttributes {
                    background_pixmap: Some(0),
                    event_mask: Some(core_wire::EVENT_MASK_PROPERTY_CHANGE),
                    ..WindowAttributes::default()
                },
            ),
        )?;
        fill(
            &mut client,
            &mut server,
            window,
            gc,
            0x0011_2233,
            &[(0, 0, 16, 8)],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::clear_area(order, false, window, 0, 0, 0, 0),
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 0, 0)? == 0x0011_2233,
            "{order:?} BackgroundPixmap=None still repainted"
        );
        let reply = client.roundtrip_reply(
            &mut server,
            &core_wire::get_window_attributes(order, window),
        );
        let attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            attributes.your_event_mask & core_wire::EVENT_MASK_PROPERTY_CHANGE != 0,
            "{order:?} combined attribute change was not applied"
        );

        // A bitmap background stays outside the subset and must not change
        // any attribute.
        let pixmap = client.xid(0x0A02);
        create_pixmap(&mut client, &mut server, 24, pixmap, 4, 4);
        expect_error(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(
                order,
                window,
                &WindowAttributes {
                    background_pixmap: Some(pixmap),
                    ..WindowAttributes::default()
                },
            ),
            17,
            "ChangeWindowAttributes with a bitmap background",
        )?;
        fill(
            &mut client,
            &mut server,
            window,
            gc,
            0x0044_5566,
            &[(0, 0, 16, 8)],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::clear_area(order, false, window, 0, 0, 0, 0),
        );
        ensure!(
            read_pixel(&mut client, &mut server, window, 0, 0)? == 0x0044_5566,
            "{order:?} rejected bitmap background changed the window"
        );
    }
    Ok(())
}

/// AC-154/TC-255: GTK3 raises its top-level window with
/// `ConfigureWindow(stack-mode=Above)`; stacking must be applied.
pub fn configure_window_stacks_root_children() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let controls = [client.xid(0x0C00), client.xid(0x0C01), client.xid(0x0C02)];
        let colors = [0x0000_00FFu32, 0x00FF_0000, 0x0000_FF00];
        for (index, id) in controls.iter().enumerate() {
            create_window(
                &mut client,
                &mut server,
                *id,
                root,
                0,
                0,
                8,
                8,
                0,
                INPUT_OUTPUT,
                &WindowAttributes {
                    background_pixel: Some(colors[index]),
                    ..WindowAttributes::default()
                },
            );
            map_window(&mut client, &mut server, *id);
        }
        let [a, _b, c] = controls;
        ensure!(
            read_pixel(&mut client, &mut server, root, 4, 4)? == colors[2],
            "{order:?} initial top window is not the last child"
        );

        let configure = |client: &mut Client,
                         server: &mut Server,
                         window: u32,
                         sibling: Option<u32>,
                         mode: u32|
         -> Result<(), String> {
            commit(
                client,
                server,
                &core_wire::configure_window_stack(client.order, window, sibling, Some(mode)),
            )
        };
        // Above with no sibling raises to the top.
        configure(&mut client, &mut server, a, None, 0)?;
        ensure!(
            read_pixel(&mut client, &mut server, root, 4, 4)? == colors[0],
            "{order:?} Above without sibling did not raise"
        );
        // Above a sibling places the window immediately above it.
        configure(&mut client, &mut server, c, Some(a), 0)?;
        ensure!(
            read_pixel(&mut client, &mut server, root, 4, 4)? == colors[2],
            "{order:?} Above sibling did not raise"
        );
        // TopIf raises only when the sibling occludes the window.
        configure(&mut client, &mut server, a, Some(c), 2)?;
        ensure!(
            read_pixel(&mut client, &mut server, root, 4, 4)? == colors[0],
            "{order:?} TopIf did not raise an occluded window"
        );
        // BottomIf lowers only when the window occludes the sibling.
        configure(&mut client, &mut server, a, Some(c), 3)?;
        ensure!(
            read_pixel(&mut client, &mut server, root, 4, 4)? == colors[2],
            "{order:?} BottomIf did not lower the top window"
        );
        // Opposite alternates between the two.
        configure(&mut client, &mut server, a, Some(c), 4)?;
        ensure!(
            read_pixel(&mut client, &mut server, root, 4, 4)? == colors[0],
            "{order:?} Opposite did not raise"
        );
        configure(&mut client, &mut server, a, Some(c), 4)?;
        ensure!(
            read_pixel(&mut client, &mut server, root, 4, 4)? == colors[2],
            "{order:?} Opposite did not lower"
        );

        // A stacking-only change notifies StructureNotify with the sibling
        // immediately above.
        select_mask(&mut client, &mut server, c, STRUCTURE);
        client.send_and_pump(
            &mut server,
            &core_wire::configure_window_stack(order, c, Some(a), Some(1)),
        );
        let event = client.event();
        ensure!(
            event[0] == 22 && order.u32(&event[8..12]) == c && order.u32(&event[12..16]) == a,
            "{order:?} ConfigureNotify above field is {:#x}",
            order.u32(&event[12..16])
        );
        ensure!(
            read_pixel(&mut client, &mut server, root, 4, 4)? == colors[1],
            "{order:?} Below sibling did not lower"
        );

        // A sibling without a stack-mode is a BadMatch and leaves the order
        // alone (X11 ConfigureWindow errors).
        expect_error(
            &mut client,
            &mut server,
            &core_wire::configure_window_stack(order, a, Some(c), None),
            8,
            "ConfigureWindow with a sibling but no stack-mode",
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, root, 4, 4)? == colors[1],
            "{order:?} rejected sibling-only request restacked"
        );

        // A window occluded by a sibling is raised by the sibling-less TopIf.
        let overlap = client.xid(0x0C03);
        let over_color = 0x00FF_FF00u32;
        create_window(
            &mut client,
            &mut server,
            overlap,
            root,
            4,
            4,
            8,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(over_color),
                ..WindowAttributes::default()
            },
        );
        map_window(&mut client, &mut server, overlap);
        ensure!(
            read_pixel(&mut client, &mut server, root, 5, 5)? == over_color,
            "{order:?} new overlapping window is not on top"
        );
        configure(&mut client, &mut server, overlap, None, 1)?;
        ensure!(
            read_pixel(&mut client, &mut server, root, 5, 5)? == colors[1],
            "{order:?} Below without sibling did not lower"
        );
        select_mask(&mut client, &mut server, overlap, STRUCTURE);
        configure(&mut client, &mut server, overlap, None, 2)?;
        let event = client.event();
        ensure!(
            event[0] == 22 && order.u32(&event[8..12]) == overlap,
            "{order:?} sibling-less TopIf did not notify"
        );
        ensure!(
            read_pixel(&mut client, &mut server, root, 5, 5)? == over_color,
            "{order:?} sibling-less TopIf did not raise an occluded window"
        );
        // With no sibling above it, TopIf leaves the stack alone.
        configure(&mut client, &mut server, overlap, None, 2)?;
        ensure!(
            !client.has_pending(),
            "{order:?} no-op sibling-less TopIf emitted ConfigureNotify"
        );
        // The top window occludes its siblings below, so BottomIf lowers it.
        configure(&mut client, &mut server, overlap, None, 3)?;
        let event = client.event();
        ensure!(
            event[0] == 22 && order.u32(&event[8..12]) == overlap,
            "{order:?} sibling-less BottomIf did not notify"
        );
        ensure!(
            read_pixel(&mut client, &mut server, root, 5, 5)? == colors[1],
            "{order:?} sibling-less BottomIf did not lower the top window"
        );
        // Opposite raises when occluded and lowers when it occludes.
        configure(&mut client, &mut server, overlap, None, 4)?;
        let event = client.event();
        ensure!(
            event[0] == 22 && order.u32(&event[8..12]) == overlap,
            "{order:?} sibling-less Opposite did not raise"
        );
        ensure!(
            read_pixel(&mut client, &mut server, root, 5, 5)? == over_color,
            "{order:?} sibling-less Opposite did not raise"
        );
        configure(&mut client, &mut server, overlap, None, 4)?;
        let event = client.event();
        ensure!(
            event[0] == 22 && order.u32(&event[8..12]) == overlap,
            "{order:?} sibling-less Opposite did not lower"
        );
        ensure!(
            read_pixel(&mut client, &mut server, root, 5, 5)? == colors[1],
            "{order:?} sibling-less Opposite did not lower"
        );

        // A sibling above without geometric overlap does not occlude, so all
        // three conditional modes leave the stack and events alone.
        let apart = client.xid(0x0C04);
        let apart_color = 0x00FF_00FFu32;
        create_window(
            &mut client,
            &mut server,
            apart,
            root,
            16,
            0,
            8,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(apart_color),
                ..WindowAttributes::default()
            },
        );
        map_window(&mut client, &mut server, apart);
        configure(&mut client, &mut server, apart, None, 1)?;
        select_mask(&mut client, &mut server, apart, STRUCTURE);
        for mode in [2, 3, 4] {
            configure(&mut client, &mut server, apart, None, mode)?;
            ensure!(
                !client.has_pending(),
                "{order:?} mode {mode} moved a window no sibling occludes"
            );
        }
        ensure!(
            read_pixel(&mut client, &mut server, root, 18, 2)? == apart_color,
            "{order:?} rejected conditional restack changed the stack"
        );

        expect_error(
            &mut client,
            &mut server,
            &core_wire::configure_window_stack(order, a, None, Some(5)),
            2,
            "ConfigureWindow with stack-mode 5",
        )?;
        expect_error(
            &mut client,
            &mut server,
            &core_wire::configure_window_stack(order, a, Some(a), Some(0)),
            8,
            "ConfigureWindow with itself as sibling",
        )?;
        let other_parent = client.xid(0x0C10);
        let other_child = client.xid(0x0C11);
        create_window(
            &mut client,
            &mut server,
            other_parent,
            root,
            20,
            0,
            8,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        create_window(
            &mut client,
            &mut server,
            other_child,
            other_parent,
            0,
            0,
            4,
            4,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        expect_error(
            &mut client,
            &mut server,
            &core_wire::configure_window_stack(order, a, Some(other_child), Some(0)),
            8,
            "ConfigureWindow with a non-sibling",
        )?;
    }
    Ok(())
}

/// AC-154/TC-255: GTK3 resets the pointer cursor with
/// `ChangeWindowAttributes(Cursor=None)` when the pointer enters its window.
pub fn change_window_attributes_accepts_cursor_none() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let window = client.xid(0x0A10);
        create_window(
            &mut client,
            &mut server,
            window,
            root,
            0,
            0,
            16,
            16,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        map_window(&mut client, &mut server, window);
        commit(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(
                order,
                window,
                &WindowAttributes {
                    cursor: Some(0),
                    ..WindowAttributes::default()
                },
            ),
        )?;
        let reply = client.roundtrip_reply(
            &mut server,
            &core_wire::get_window_attributes(order, window),
        );
        ensure!(
            core_wire::parse_window_attributes(order, &reply).map_state != 0,
            "{order:?} accepted Cursor=None changed the window state"
        );

        // An ID that is not a live glyph cursor is rejected.
        expect_error(
            &mut client,
            &mut server,
            &core_wire::change_window_attributes(
                order,
                window,
                &WindowAttributes {
                    cursor: Some(0x0A11),
                    ..WindowAttributes::default()
                },
            ),
            6,
            "ChangeWindowAttributes with an unknown cursor",
        )?;
    }
    Ok(())
}

/// TC-253/TC-254: retiring a map clears surviving references, notifies
/// subscribers and leaves the pixels alone.
pub fn map_retirement_clears_bindings() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut owner = Client::connect(&mut server, order);
        let mut subscriber = Client::connect(&mut server, order);
        let root = owner.root;

        let map = owner.xid(0x0900);
        owner.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, map, root, ROOT_VISUAL),
        );
        let window = owner.xid(0x0901);
        create_window(
            &mut owner,
            &mut server,
            window,
            root,
            0,
            0,
            16,
            16,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(map),
                ..WindowAttributes::default()
            },
        );
        map_window(&mut owner, &mut server, window);
        let gc = owner.xid(0x0902);
        create_gc(&mut owner, &mut server, gc, window, 0, &[]);
        fill(
            &mut owner,
            &mut server,
            window,
            gc,
            0x00AB_CDEF,
            &[(0, 0, 16, 16)],
        );
        select_mask(&mut subscriber, &mut server, window, COLOR_MAP_CHANGE);

        owner.send_and_pump(&mut server, &core_wire::free_colormap(order, map));
        let event = subscriber.wait_event(&mut server);
        let notice = core_wire::parse_colormap_notify(order, &event);
        ensure!(
            notice.window == window
                && notice.colormap == 0
                && notice.new_value
                && notice.state == 0,
            "{order:?} ColormapNotify is {notice:?}"
        );
        let reply = owner.roundtrip_reply(
            &mut server,
            &core_wire::get_window_attributes(order, window),
        );
        let attributes = core_wire::parse_window_attributes(order, &reply);
        ensure!(
            attributes.colormap == 0 && attributes.map_is_installed == 0,
            "{order:?} retired binding {:?}",
            attributes
        );
        ensure!(
            read_pixel(&mut owner, &mut server, window, 3, 3)? == 0x00AB_CDEF,
            "{order:?} retiring the map changed pixels"
        );
        expect_error(
            &mut owner,
            &mut server,
            &core_wire::query_colors(order, map, &[0]),
            12,
            "QueryColors after FreeColormap",
        )?;
        expect_error(
            &mut owner,
            &mut server,
            &core_wire::free_colormap(order, map),
            12,
            "repeated FreeColormap",
        )?;

        // Reusing the XID creates an independent map that does not rebind.
        owner.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, map, root, ROOT_VISUAL),
        );
        let reply = owner.roundtrip_reply(&mut server, &core_wire::query_colors(order, map, &[0]));
        ensure!(reply[0] == 1, "reused map does not answer");
        let attributes = core_wire::parse_window_attributes(
            order,
            &owner.roundtrip_reply(
                &mut server,
                &core_wire::get_window_attributes(order, window),
            ),
        );
        ensure!(
            attributes.colormap == 0,
            "{order:?} reused map rebound the window"
        );
        owner.send_and_pump(&mut server, &core_wire::free_colormap(order, map));

        // A retired map is not freed with its window.
        let second = owner.xid(0x0910);
        owner.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, second, root, ROOT_VISUAL),
        );
        let second_window = owner.xid(0x0911);
        create_window(
            &mut owner,
            &mut server,
            second_window,
            root,
            0,
            0,
            8,
            8,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(second),
                ..WindowAttributes::default()
            },
        );
        destroy(&mut owner, &mut server, second_window);
        let reply =
            owner.roundtrip_reply(&mut server, &core_wire::query_colors(order, second, &[0]));
        ensure!(reply[0] == 1, "destroying a window freed its map");

        // Freeing the setup default is a no-op without an event.
        owner.send_and_pump(
            &mut server,
            &core_wire::free_colormap(order, owner.default_colormap),
        );
        ensure!(
            !subscriber.has_pending(),
            "{order:?} FreeColormap(default) emitted an event"
        );
        let reply = owner.roundtrip_reply(
            &mut server,
            &core_wire::query_colors(order, owner.default_colormap, &[0x00FF_FFFF]),
        );
        ensure!(reply[0] == 1, "default map stopped answering");

        // Owner disconnect retires its map and clears the other client's
        // window without changing its identity or pixels.
        let shared = owner.xid(0x0920);
        owner.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, shared, root, ROOT_VISUAL),
        );
        let foreign = subscriber.xid(0x0921);
        create_window(
            &mut subscriber,
            &mut server,
            foreign,
            root,
            0,
            0,
            10,
            10,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                colormap: Some(shared),
                ..WindowAttributes::default()
            },
        );
        map_window(&mut subscriber, &mut server, foreign);
        let foreign_gc = subscriber.xid(0x0922);
        create_gc(&mut subscriber, &mut server, foreign_gc, foreign, 0, &[]);
        fill(
            &mut subscriber,
            &mut server,
            foreign,
            foreign_gc,
            0x0011_2233,
            &[(0, 0, 10, 10)],
        );
        select_mask(&mut subscriber, &mut server, foreign, COLOR_MAP_CHANGE);
        drop(owner);
        pump(&mut server);
        let event = subscriber.wait_event(&mut server);
        let notice = core_wire::parse_colormap_notify(order, &event);
        ensure!(
            notice.window == foreign
                && notice.colormap == 0
                && notice.new_value
                && notice.state == 0,
            "{order:?} disconnect notice {notice:?}"
        );
        let attributes = core_wire::parse_window_attributes(
            order,
            &subscriber.roundtrip_reply(
                &mut server,
                &core_wire::get_window_attributes(order, foreign),
            ),
        );
        ensure!(
            attributes.colormap == 0 && attributes.map_is_installed == 0,
            "{order:?} disconnect left the map bound: {attributes:?}"
        );
        expect_error(
            &mut subscriber,
            &mut server,
            &core_wire::query_colors(order, shared, &[0]),
            12,
            "QueryColors after the map owner disconnected",
        )?;
        ensure!(
            read_pixel(&mut subscriber, &mut server, foreign, 1, 1)? == 0x0011_2233,
            "{order:?} disconnect changed surviving pixels"
        );
    }
    Ok(())
}

/// TC-242 / AC-145: a `SendEvent` carrying the ordinary MIT-SHM Completion
/// code reaches the window creator in the creator's byte order with the
/// synthetic bit and every payload field intact, and no upload is signalled.
/// Core-only treats the same code as an unregistered extension code: BadValue
/// with no delivery.
pub fn send_event_delivers_a_synthetic_shm_completion() -> Result<(), String> {
    // The Completion event code the shm profile actually allocates; the
    // core-only half sends this same code, not an arbitrary unregistered one.
    let mut shm_event_base = 0u8;
    for sender_order in [Order::Le, Order::Be] {
        let creator_order = opposite(sender_order);
        let mut server = crate::shm_wire::server();
        let mut sender = Client::connect(&mut server, sender_order);
        let mut creator = Client::connect(&mut server, creator_order);
        let (major, first_event, _) =
            extension_identity(&mut sender, &mut server, sender_order, b"MIT-SHM")
                .expect("MIT-SHM was not advertised");
        shm_event_base = first_event;
        let window = creator.xid(0x0100);
        let creator_root = creator.root;
        create_window(
            &mut creator,
            &mut server,
            window,
            creator_root,
            5,
            5,
            40,
            30,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        let creator_sequence = sync_sequence(&mut creator, &mut server)?;

        let mut payload = [0u8; 32];
        payload[0] = first_event;
        payload[4..8].copy_from_slice(&sender_order.put_u32(window));
        payload[8..10].copy_from_slice(&sender_order.put_u16(3));
        payload[10] = major;
        payload[11] = 0;
        payload[12..16].copy_from_slice(&sender_order.put_u32(0xDEAD_BEEF));
        payload[16..20].copy_from_slice(&sender_order.put_u32(64));
        let request = core_wire::send_event(sender_order, 0, window, 0, &payload);
        sender.send_and_pump(&mut server, &request);

        ensure!(
            !sender.has_pending(),
            "{sender_order:?}->{creator_order:?} the sender received its own event"
        );
        let event = creator.event();
        ensure!(
            event[0] == first_event | 0x80,
            "{sender_order:?}->{creator_order:?} synthetic type {:#x}",
            event[0]
        );
        ensure!(
            creator_order.u16(&event[2..4]) == creator_sequence,
            "{sender_order:?}->{creator_order:?} recipient sequence {} is not {creator_sequence}",
            creator_order.u16(&event[2..4])
        );
        ensure!(
            creator_order.u32(&event[4..8]) == window,
            "{sender_order:?}->{creator_order:?} drawable {} is not {window:#x}",
            creator_order.u32(&event[4..8])
        );
        ensure!(
            creator_order.u16(&event[8..10]) == 3 && event[10] == major && event[11] == 0,
            "{sender_order:?}->{creator_order:?} Completion minor/major/pad {}/{}/{}",
            creator_order.u16(&event[8..10]),
            event[10],
            event[11]
        );
        ensure!(
            creator_order.u32(&event[12..16]) == 0xDEAD_BEEF
                && creator_order.u32(&event[16..20]) == 64,
            "{sender_order:?}->{creator_order:?} Completion payload changed: {event:02x?}"
        );
        ensure!(
            !creator.has_pending(),
            "{sender_order:?}->{creator_order:?} a second event signalled an upload"
        );
    }

    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut sender = Client::connect(&mut server, order);
        let window = sender.xid(0x0100);
        let sender_root = sender.root;
        create_window(
            &mut sender,
            &mut server,
            window,
            sender_root,
            5,
            5,
            40,
            30,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        let mut payload = [0u8; 32];
        payload[0] = shm_event_base;
        let error = exchange_error(
            &mut sender,
            &mut server,
            &core_wire::send_event(order, 0, window, 0, &payload),
        );
        ensure!(
            error.code == core_wire::ERROR_VALUE && error.bad_value == u32::from(shm_event_base),
            "{order:?} core-only MIT-SHM code gave error {} bad {}",
            error.code,
            error.bad_value
        );
        ensure!(
            !sender.has_pending(),
            "{order:?} core-only MIT-SHM code was delivered"
        );
    }
    Ok(())
}

/// TC-269: a depth-24 window source supplies only its visible pixels.
/// Obscured, out-of-bounds and nonviewable source regions become holes that
/// take the destination background and report exposures (C-146-C-148, C-160).
pub fn copy_area_copies_only_visible_window_pixels() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);
        let root = client.root;
        let source_color = 0x0012_3456;
        let cover_color = 0x0065_4321;
        let destination_background = 0x0000_00AA;
        let untouched_color = 0x0000_00CC;

        let source = client.xid(0x0700);
        let gc = client.xid(0x0701);
        create_window(
            &mut client,
            &mut server,
            source,
            root,
            20,
            20,
            8,
            4,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        create_gc(&mut client, &mut server, gc, source, 0, &[]);
        map_window(&mut client, &mut server, source);
        fill(
            &mut client,
            &mut server,
            source,
            gc,
            source_color,
            &[(0, 0, 8, 4)],
        );
        // A sibling stacked above the source covers its right half; the copy
        // must never read those pixels through it.
        let cover = client.xid(0x0702);
        create_window(
            &mut client,
            &mut server,
            cover,
            root,
            24,
            20,
            4,
            4,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        );
        map_window(&mut client, &mut server, cover);
        fill(
            &mut client,
            &mut server,
            cover,
            gc,
            cover_color,
            &[(0, 0, 4, 4)],
        );

        // A window destination repaints unavailable source pixels with its
        // background (C-148).
        let window_dest = client.xid(0x0703);
        create_window(
            &mut client,
            &mut server,
            window_dest,
            root,
            0,
            0,
            12,
            4,
            0,
            INPUT_OUTPUT,
            &WindowAttributes {
                background_pixel: Some(destination_background),
                ..WindowAttributes::default()
            },
        );
        map_window(&mut client, &mut server, window_dest);
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, window_dest, gc, 0, 0, 0, 0, 8, 4),
        );
        ensure!(
            read_pixel(&mut client, &mut server, window_dest, 0, 0)? == source_color,
            "{order:?} visible window source pixel was not copied"
        );
        ensure!(
            read_pixel(&mut client, &mut server, window_dest, 3, 3)? == source_color,
            "{order:?} visible window source corner was not copied"
        );
        ensure!(
            read_pixel(&mut client, &mut server, window_dest, 4, 0)? == destination_background,
            "{order:?} obscured source pixel did not take the destination background"
        );
        ensure!(
            read_pixel(&mut client, &mut server, window_dest, 7, 3)? == destination_background,
            "{order:?} obscured source corner did not take the destination background"
        );
        let event = client.event();
        let exposure = core_wire::parse_graphics_exposure(order, &event);
        ensure!(
            exposure.drawable == window_dest
                && exposure.major == 62
                && exposure.minor == 0
                && exposure.count == 0
                && exposure.x == 4
                && exposure.y == 0
                && exposure.width == 4
                && exposure.height == 4,
            "{order:?} obscured-source exposure is {exposure:?}"
        );

        // A pixmap destination keeps unavailable pixels and still reports the
        // exposure; a request wider than the source is clipped at its bounds.
        let pixmap_dest = client.xid(0x0704);
        create_pixmap(&mut client, &mut server, 24, pixmap_dest, 12, 4);
        fill(
            &mut client,
            &mut server,
            pixmap_dest,
            gc,
            untouched_color,
            &[(0, 0, 12, 4)],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, pixmap_dest, gc, 0, 0, 0, 0, 12, 4),
        );
        ensure!(
            read_pixel(&mut client, &mut server, pixmap_dest, 0, 0)? == source_color,
            "{order:?} pixmap destination missed the visible source pixel"
        );
        ensure!(
            read_pixel(&mut client, &mut server, pixmap_dest, 4, 0)? == untouched_color,
            "{order:?} obscured source pixel overwrote the pixmap"
        );
        ensure!(
            read_pixel(&mut client, &mut server, pixmap_dest, 8, 0)? == untouched_color,
            "{order:?} out-of-bounds source pixel overwrote the pixmap"
        );
        ensure!(
            read_pixel(&mut client, &mut server, pixmap_dest, 11, 3)? == untouched_color,
            "{order:?} out-of-bounds source corner overwrote the pixmap"
        );
        let event = client.event();
        let exposure = core_wire::parse_graphics_exposure(order, &event);
        ensure!(
            exposure.drawable == pixmap_dest
                && exposure.major == 62
                && exposure.count == 0
                && exposure.x == 4
                && exposure.y == 0
                && exposure.width == 8
                && exposure.height == 4,
            "{order:?} clipped-source exposure is {exposure:?}"
        );

        // An unmapped source has no available pixels at all (C-160).
        client.send_and_pump(&mut server, &core_wire::unmap_window(order, source));
        let unmapped_dest = client.xid(0x0705);
        create_pixmap(&mut client, &mut server, 24, unmapped_dest, 8, 4);
        fill(
            &mut client,
            &mut server,
            unmapped_dest,
            gc,
            untouched_color,
            &[(0, 0, 8, 4)],
        );
        client.send_and_pump(
            &mut server,
            &core_wire::copy_area(order, source, unmapped_dest, gc, 0, 0, 0, 0, 8, 4),
        );
        ensure!(
            read_pixel(&mut client, &mut server, unmapped_dest, 0, 0)? == untouched_color
                && read_pixel(&mut client, &mut server, unmapped_dest, 7, 3)? == untouched_color,
            "{order:?} unmapped source supplied pixels"
        );
        let event = client.event();
        let exposure = core_wire::parse_graphics_exposure(order, &event);
        ensure!(
            exposure.drawable == unmapped_dest
                && exposure.major == 62
                && exposure.count == 0
                && exposure.x == 0
                && exposure.y == 0
                && exposure.width == 8
                && exposure.height == 4,
            "{order:?} unmapped-source exposure is {exposure:?}"
        );
    }
    Ok(())
}
