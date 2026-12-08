//! XFIXES `SelectSelectionInput` subscriptions, `SelectionNotify` delivery and
//! the core ownership changes that feed them (C-140, C-163, C-165).
//!
//! Request and event bytes are built and read independently in
//! `xfixes_damage_wire` and `core_wire`.

use xserver_core::{Server, ENABLED_XFIXES_DAMAGE};

use crate::core_wire::{self, WindowAttributes, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{self, extension_identity, Client};
use crate::wirebytes::Order;
use crate::xfixes_damage_wire as wire;

fn pair_server() -> Server {
    session::server_with_extensions(ENABLED_XFIXES_DAMAGE)
}

fn attach(server: &mut Server, order: Order) -> Result<(Client, u8), String> {
    let mut client = Client::connect(server, order);
    let (major, _, _) = extension_identity(&mut client, server, order, b"XFIXES")
        .ok_or("XFIXES is not discoverable")?;
    Ok((client, major))
}

fn negotiate(client: &mut Client, server: &mut Server, major: u8, version: u32, minor: u32) {
    let order = client.order;
    client.roundtrip(
        server,
        &wire::query_version(order, major, 0, version, minor),
    );
}

fn create_window(client: &mut Client, server: &mut Server, window: u32) {
    let order = client.order;
    let root = client.root;
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            window,
            root,
            0,
            0,
            10,
            10,
            0,
            INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
}

fn intern(client: &mut Client, server: &mut Server, name: &[u8]) -> u32 {
    let order = client.order;
    let reply = client.roundtrip(server, &core_wire::intern_atom(order, false, name));
    core_wire::parse_intern_atom_reply(order, &reply)
}

fn subscribe(
    client: &mut Client,
    server: &mut Server,
    major: u8,
    window: u32,
    selection: u32,
    event_mask: u32,
) {
    let order = client.order;
    client.send_and_pump(
        server,
        &wire::select_selection_input(order, major, window, selection, event_mask),
    );
}

fn set_owner(client: &mut Client, server: &mut Server, owner: u32, selection: u32, time: u32) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::set_selection_owner(order, owner, selection, time),
    );
}

fn query_owner(client: &mut Client, server: &mut Server, selection: u32) -> Result<u32, String> {
    let order = client.order;
    let reply = client.roundtrip(server, &core_wire::get_selection_owner(order, selection));
    ensure!(
        reply[0] == 1,
        "owner lookup returned a packet type {}",
        reply[0]
    );
    Ok(core_wire::parse_selection_owner(order, &reply))
}

fn sync_sequence(client: &mut Client, server: &mut Server) -> Result<u16, String> {
    let order = client.order;
    let root = client.root;
    let reply = client.roundtrip(server, &core_wire::get_geometry(order, root));
    ensure!(reply[0] == 1, "sync reply was a packet type {}", reply[0]);
    Ok(order.u16(&reply[2..4]))
}

fn next_selection_event(
    client: &mut Client,
    server: &mut Server,
) -> Result<wire::SelectionEvent, String> {
    let base = server
        .registry()
        .find_name(b"XFIXES")
        .and_then(|extension| extension.event_base)
        .ok_or("XFIXES has no event base")?;
    let bytes = client.wait_event(server);
    ensure!(
        bytes[0] == base,
        "unexpected event type {} instead of XFIXES base {base}",
        bytes[0]
    );
    Ok(wire::parse_selection_event(client.order, &bytes))
}

fn expect_no_event(client: &mut Client, server: &mut Server) -> Result<(), String> {
    let order = client.order;
    let root = client.root;
    let reply = client.roundtrip(server, &core_wire::get_geometry(order, root));
    ensure!(
        reply[0] == 1,
        "a selection event arrived before the sync reply"
    );
    Ok(())
}

/// One committed owner change reaches every matching subscription exactly
/// once, carries the subscriber's window and the changed owner, and never
/// reaches a connection that did not subscribe.
pub fn owner_changes_notify_each_subscription() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let (mut watcher, major) = attach(&mut server, order)?;
        let mut owner = Client::connect(&mut server, order);
        let mut bystander = Client::connect(&mut server, order);
        let selection = intern(&mut watcher, &mut server, b"CLIPBOARD");
        let watch_a = watcher.xid(0x0100);
        let watch_b = watcher.xid(0x0101);
        let owner_window = owner.xid(0x0200);
        create_window(&mut watcher, &mut server, watch_a);
        create_window(&mut watcher, &mut server, watch_b);
        create_window(&mut owner, &mut server, owner_window);
        negotiate(&mut watcher, &mut server, major, 1, 0);
        negotiate(&mut bystander, &mut server, major, 1, 0);
        subscribe(
            &mut watcher,
            &mut server,
            major,
            watch_a,
            selection,
            wire::SELECTION_MASK_SET_OWNER,
        );
        subscribe(
            &mut watcher,
            &mut server,
            major,
            watch_b,
            selection,
            wire::SELECTION_MASK_SET_OWNER,
        );
        let watcher_sequence = sync_sequence(&mut watcher, &mut server)?;

        set_owner(&mut owner, &mut server, owner_window, selection, 2);
        let mut notified_windows = Vec::new();
        for _ in 0..2 {
            let event = next_selection_event(&mut watcher, &mut server)?;
            ensure!(
                event.subtype == wire::SELECTION_SET_OWNER
                    && event.owner == owner_window
                    && event.selection == selection
                    && event.selection_timestamp == 2
                    && event.sequence == watcher_sequence,
                "{order:?} unexpected owner-change event {event:?}"
            );
            ensure!(
                event.timestamp > 0 && event.timestamp >= event.selection_timestamp,
                "{order:?} event timestamps regressed: {event:?}"
            );
            notified_windows.push(event.window);
        }
        notified_windows.sort_unstable();
        ensure!(
            notified_windows == vec![watch_a, watch_b],
            "{order:?} notified windows {notified_windows:?}"
        );
        expect_no_event(&mut bystander, &mut server)?;
        ensure!(
            query_owner(&mut watcher, &mut server, selection)? == owner_window,
            "{order:?} the committed owner was not readable"
        );

        // The same owner window with a newer stamp is still one change per
        // subscription.
        set_owner(&mut owner, &mut server, owner_window, selection, 3);
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.selection_timestamp == 3 && event.owner == owner_window,
            "{order:?} a replacement did not notify: {event:?}"
        );
    }
    Ok(())
}

/// A zero event mask removes the subscription and a later nonzero request
/// installs it again.
pub fn zero_mask_removes_and_resubscribe_restores() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let (mut watcher, major) = attach(&mut server, order)?;
        let mut owner = Client::connect(&mut server, order);
        let selection = intern(&mut watcher, &mut server, b"CLIPBOARD");
        let watch = watcher.xid(0x0100);
        let owner_window = owner.xid(0x0200);
        create_window(&mut watcher, &mut server, watch);
        create_window(&mut owner, &mut server, owner_window);
        negotiate(&mut watcher, &mut server, major, 1, 0);
        subscribe(
            &mut watcher,
            &mut server,
            major,
            watch,
            selection,
            wire::SELECTION_EVENT_ALL,
        );
        subscribe(&mut watcher, &mut server, major, watch, selection, 0);

        set_owner(&mut owner, &mut server, owner_window, selection, 2);
        expect_no_event(&mut watcher, &mut server)?;
        set_owner(&mut owner, &mut server, 0, selection, 3);
        expect_no_event(&mut watcher, &mut server)?;

        subscribe(
            &mut watcher,
            &mut server,
            major,
            watch,
            selection,
            wire::SELECTION_MASK_SET_OWNER,
        );
        set_owner(&mut owner, &mut server, owner_window, selection, 4);
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.subtype == wire::SELECTION_SET_OWNER
                && event.window == watch
                && event.owner == owner_window
                && event.selection_timestamp == 4,
            "{order:?} re-subscription did not notify: {event:?}"
        );
    }
    Ok(())
}

/// Destroying the owner window reports one window-destroy event with no owner;
/// closing the owner connection reports one client-close event and clears the
/// ownership exactly once.
pub fn owner_retirement_reports_one_subtype() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let (mut watcher, major) = attach(&mut server, order)?;
        let mut owner = Client::connect(&mut server, order);
        let selection = intern(&mut watcher, &mut server, b"PRIMARY");
        let watch = watcher.xid(0x0100);
        let first = owner.xid(0x0200);
        let second = owner.xid(0x0201);
        create_window(&mut watcher, &mut server, watch);
        create_window(&mut owner, &mut server, first);
        negotiate(&mut watcher, &mut server, major, 1, 0);
        subscribe(
            &mut watcher,
            &mut server,
            major,
            watch,
            selection,
            wire::SELECTION_EVENT_ALL,
        );

        set_owner(&mut owner, &mut server, first, selection, 2);
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.subtype == wire::SELECTION_SET_OWNER && event.owner == first,
            "{order:?} owner change was not announced: {event:?}"
        );

        owner.send_and_pump(&mut server, &core_wire::destroy_window(order, first));
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.subtype == wire::SELECTION_WINDOW_DESTROY
                && event.owner == 0
                && event.selection == selection
                && event.selection_timestamp == 2,
            "{order:?} window destroy reported {event:?}"
        );
        ensure!(
            query_owner(&mut watcher, &mut server, selection)? == 0,
            "{order:?} destroying the owner window kept the owner"
        );

        create_window(&mut owner, &mut server, second);
        set_owner(&mut owner, &mut server, second, selection, 3);
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.subtype == wire::SELECTION_SET_OWNER && event.owner == second,
            "{order:?} second owner change reported {event:?}"
        );

        drop(owner);
        session::pump(&mut server);
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.subtype == wire::SELECTION_CLIENT_CLOSE
                && event.owner == 0
                && event.selection == selection
                && event.selection_timestamp == 3,
            "{order:?} client close reported {event:?}"
        );
        expect_no_event(&mut watcher, &mut server)?;
        ensure!(
            query_owner(&mut watcher, &mut server, selection)? == 0,
            "{order:?} closing the owner connection kept the owner"
        );
    }
    Ok(())
}

/// Destroying a subscribing window or closing its connection ends that
/// subscription while other subscribers keep receiving (C-165).
pub fn subscriber_retirement_stops_its_delivery() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let (mut watcher, major) = attach(&mut server, order)?;
        let mut owner = Client::connect(&mut server, order);
        let selection = intern(&mut watcher, &mut server, b"CLIPBOARD");
        let doomed = watcher.xid(0x0100);
        let survivor = watcher.xid(0x0101);
        let owner_window = owner.xid(0x0200);
        create_window(&mut watcher, &mut server, doomed);
        create_window(&mut watcher, &mut server, survivor);
        create_window(&mut owner, &mut server, owner_window);
        negotiate(&mut watcher, &mut server, major, 1, 0);
        subscribe(
            &mut watcher,
            &mut server,
            major,
            doomed,
            selection,
            wire::SELECTION_MASK_SET_OWNER,
        );
        subscribe(
            &mut watcher,
            &mut server,
            major,
            survivor,
            selection,
            wire::SELECTION_MASK_SET_OWNER,
        );

        // Both subscriptions are live.
        set_owner(&mut owner, &mut server, owner_window, selection, 2);
        let mut windows = Vec::new();
        for _ in 0..2 {
            windows.push(next_selection_event(&mut watcher, &mut server)?.window);
        }
        windows.sort_unstable();
        ensure!(
            windows == vec![doomed, survivor],
            "{order:?} initial subscriptions notified {windows:?}"
        );

        // Destroying one subscribing window leaves only the survivor.
        watcher.send_and_pump(&mut server, &core_wire::destroy_window(order, doomed));
        set_owner(&mut owner, &mut server, owner_window, selection, 3);
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.window == survivor && event.selection_timestamp == 3,
            "{order:?} a destroyed subscription still received {event:?}"
        );
        expect_no_event(&mut watcher, &mut server)?;

        // A second connection subscribes on its own window; closing the first
        // connection drops only its subscriptions, so the surviving one still
        // receives exactly one event per change (C-165).
        let mut second = Client::connect(&mut server, order);
        let second_window = second.xid(0x0300);
        create_window(&mut second, &mut server, second_window);
        negotiate(&mut second, &mut server, major, 1, 0);
        subscribe(
            &mut second,
            &mut server,
            major,
            second_window,
            selection,
            wire::SELECTION_MASK_SET_OWNER,
        );
        drop(watcher);
        session::pump(&mut server);
        set_owner(&mut owner, &mut server, owner_window, selection, 4);
        let event = next_selection_event(&mut second, &mut server)?;
        ensure!(
            event.window == second_window && event.selection_timestamp == 4,
            "{order:?} the surviving subscriber reported {event:?}"
        );
        expect_no_event(&mut second, &mut server)?;
        ensure!(
            query_owner(&mut second, &mut server, selection)? == owner_window,
            "{order:?} a closed subscription blocked the ownership change"
        );
    }
    Ok(())
}

/// Invalid window, atom and mask are rejected without dropping an existing
/// subscription.
pub fn rejected_inputs_preserve_subscriptions() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let (mut watcher, major) = attach(&mut server, order)?;
        let mut owner = Client::connect(&mut server, order);
        let selection = intern(&mut watcher, &mut server, b"CLIPBOARD");
        let watch = watcher.xid(0x0100);
        let owner_window = owner.xid(0x0200);
        create_window(&mut watcher, &mut server, watch);
        create_window(&mut owner, &mut server, owner_window);
        negotiate(&mut watcher, &mut server, major, 1, 0);
        subscribe(
            &mut watcher,
            &mut server,
            major,
            watch,
            selection,
            wire::SELECTION_MASK_SET_OWNER,
        );

        let missing = watcher.xid(0x0F00);
        let error = session::expect_error(
            &mut watcher,
            &mut server,
            &wire::select_selection_input(
                order,
                major,
                missing,
                selection,
                wire::SELECTION_MASK_SET_OWNER,
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_WINDOW
                && error.bad_value == missing
                && error.major == major
                && error.minor == 2,
            "{order:?} missing window: {error:?}"
        );
        let undefined = 0x00FF_FF00;
        let error = session::expect_error(
            &mut watcher,
            &mut server,
            &wire::select_selection_input(
                order,
                major,
                watch,
                undefined,
                wire::SELECTION_MASK_SET_OWNER,
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_ATOM
                && error.bad_value == undefined
                && error.major == major
                && error.minor == 2,
            "{order:?} undefined atom: {error:?}"
        );
        let error = session::expect_error(
            &mut watcher,
            &mut server,
            &wire::select_selection_input(order, major, watch, selection, 0x8),
        );
        ensure!(
            error.code == core_wire::ERROR_VALUE
                && error.bad_value == 0x8
                && error.major == major
                && error.minor == 2,
            "{order:?} invalid mask: {error:?}"
        );

        set_owner(&mut owner, &mut server, owner_window, selection, 2);
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.subtype == wire::SELECTION_SET_OWNER
                && event.window == watch
                && event.owner == owner_window,
            "{order:?} rejection dropped the subscription: {event:?}"
        );
    }
    Ok(())
}

/// `SelectSelectionInput` needs a negotiated major version of at least one.
pub fn selection_input_requires_version_one() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let (mut watcher, major) = attach(&mut server, order)?;
        let selection = intern(&mut watcher, &mut server, b"CLIPBOARD");
        let watch = watcher.xid(0x0100);
        create_window(&mut watcher, &mut server, watch);

        let error = session::expect_error(
            &mut watcher,
            &mut server,
            &wire::select_selection_input(
                order,
                major,
                watch,
                selection,
                wire::SELECTION_MASK_SET_OWNER,
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_REQUEST && error.major == major && error.minor == 2,
            "{order:?} unnegotiated selection input: {error:?}"
        );

        negotiate(&mut watcher, &mut server, major, 0, 9);
        let error = session::expect_error(
            &mut watcher,
            &mut server,
            &wire::select_selection_input(
                order,
                major,
                watch,
                selection,
                wire::SELECTION_MASK_SET_OWNER,
            ),
        );
        ensure!(
            error.code == core_wire::ERROR_REQUEST && error.major == major && error.minor == 2,
            "{order:?} 0.9 selection input: {error:?}"
        );

        negotiate(&mut watcher, &mut server, major, 1, 0);
        subscribe(
            &mut watcher,
            &mut server,
            major,
            watch,
            selection,
            wire::SELECTION_MASK_SET_OWNER,
        );
        sync_sequence(&mut watcher, &mut server)?;
    }
    Ok(())
}

/// Ownership ignores stamps before the recorded last change and stamps after
/// the server clock; a rejected change never reaches a matching subscription.
pub fn set_selection_owner_ignores_stale_and_future_times() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = pair_server();
        let (mut watcher, major) = attach(&mut server, order)?;
        let mut a = Client::connect(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let root = a.root;
        let other = a.xid(0x0100);
        let watch = watcher.xid(0x0200);
        create_window(&mut a, &mut server, other);
        create_window(&mut watcher, &mut server, watch);
        negotiate(&mut watcher, &mut server, major, 1, 0);
        subscribe(
            &mut watcher,
            &mut server,
            major,
            watch,
            1,
            wire::SELECTION_MASK_SET_OWNER,
        );

        set_owner(&mut a, &mut server, root, 1, 2);
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.subtype == wire::SELECTION_SET_OWNER
                && event.owner == root
                && event.selection_timestamp == 2,
            "{order:?} the committed owner change was not announced: {event:?}"
        );

        set_owner(&mut a, &mut server, other, 1, 1);
        ensure!(
            query_owner(&mut b, &mut server, 1)? == root,
            "{order:?} a stale stamp replaced the owner"
        );
        expect_no_event(&mut watcher, &mut server)?;
        set_owner(&mut a, &mut server, other, 1, 0xF000_0000);
        ensure!(
            query_owner(&mut b, &mut server, 1)? == root,
            "{order:?} a future stamp replaced the owner"
        );
        expect_no_event(&mut watcher, &mut server)?;

        let missing = a.xid(0x0F00);
        let error = session::expect_error(
            &mut a,
            &mut server,
            &core_wire::set_selection_owner(order, missing, 1, 0),
        );
        ensure!(
            error.code == core_wire::ERROR_WINDOW && error.bad_value == missing,
            "{order:?} SetSelectionOwner for a missing window: {error:?}"
        );
        ensure!(
            query_owner(&mut b, &mut server, 1)? == root,
            "{order:?} a rejected window replaced the owner"
        );
        expect_no_event(&mut watcher, &mut server)?;

        set_owner(&mut a, &mut server, 0, 1, 1);
        ensure!(
            query_owner(&mut b, &mut server, 1)? == root,
            "{order:?} a stale stamp cleared the owner"
        );
        expect_no_event(&mut watcher, &mut server)?;
        set_owner(&mut a, &mut server, 0, 1, 0);
        ensure!(
            query_owner(&mut b, &mut server, 1)? == 0,
            "{order:?} CurrentTime did not clear the owner"
        );
        let event = next_selection_event(&mut watcher, &mut server)?;
        ensure!(
            event.subtype == wire::SELECTION_SET_OWNER
                && event.owner == 0
                && event.selection_timestamp > 2,
            "{order:?} the committed clear was not announced: {event:?}"
        );
    }
    Ok(())
}

/// Taking ownership from another connection sends that connection one
/// `SelectionClear` with the replaced window; the same owner taking it again
/// sends none.
pub fn selection_clear_reaches_the_replaced_connection() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut a = Client::connect(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let selection = 1;
        let window_a = a.xid(0x0100);
        let window_b = b.xid(0x0200);
        create_window(&mut a, &mut server, window_a);
        create_window(&mut b, &mut server, window_b);

        set_owner(&mut a, &mut server, window_a, selection, 2);
        set_owner(&mut b, &mut server, window_b, selection, 3);
        let event = a.wait_event(&mut server);
        let clear = core_wire::parse_selection_clear(order, &event);
        ensure!(
            clear
                == core_wire::SelectionClear {
                    time: 3,
                    owner: window_a,
                    selection,
                },
            "{order:?} replacement clear {clear:?}"
        );
        ensure!(
            query_owner(&mut b, &mut server, selection)? == window_b,
            "{order:?} replacement owner was not committed"
        );

        set_owner(&mut b, &mut server, window_b, selection, 4);
        expect_no_event(&mut a, &mut server)?;
    }
    Ok(())
}

/// The pair profile refuses service when its XFIXES half omits
/// `SelectSelectionInput` (C-84, C-165).
pub fn missing_selection_request_fails_the_pair() -> Result<(), String> {
    use xserver_core::profile::{request_sets_complete, ENABLED_XFIXES_DAMAGE};

    let mut incomplete = xserver_core::xfixes_extension();
    incomplete
        .request_minors
        .retain(|minor| *minor != wire::XFIXES_MINOR_SELECT_SELECTION_INPUT);
    ensure!(
        !request_sets_complete(&incomplete, &xserver_core::damage_extension()),
        "an XFIXES implementation without SelectSelectionInput passed the pair contract"
    );

    // The selected pair advertises the event range its notifications need.
    let server = session::server_with_extensions(ENABLED_XFIXES_DAMAGE);
    let extension = server.registry().find_name(b"XFIXES").expect("XFIXES");
    ensure!(
        extension.event_base.is_some(),
        "the selected XFIXES implementation declares no event base"
    );
    ensure!(
        extension.descriptor.request_minors.contains(&2),
        "the selected XFIXES implementation does not declare SelectSelectionInput"
    );
    Ok(())
}
