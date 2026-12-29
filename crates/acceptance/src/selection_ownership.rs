//! Selection ownership changes and retirement (C-140, C-163; AC-167, TC-272).
//!
//! Requests and events are built and read independently in `core_wire`, so an
//! assertion fails when the committed owner or the ICCCM notification stops
//! matching the frozen X11 layouts.

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{self, Client};
use crate::wirebytes::Order;
use xserver_core::Status;

const PRIMARY_ATOM: u32 = 1;
const SECONDARY_ATOM: u32 = 2;
const UNDEFINED_ATOM: u32 = 0x00FF_FF00;
const SET_SELECTION_OWNER: u8 = 22;
const GET_SELECTION_OWNER: u8 = 23;
const SEAT_ACTIVATE: u32 = 6;

fn create_window(client: &mut Client, server: &mut xserver_core::Server, order: Order, wid: u32) {
    let root = client.root;
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            wid,
            root,
            0,
            0,
            60,
            40,
            0,
            core_wire::INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
}

fn owner_of(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    selection: u32,
) -> u32 {
    let reply = client.roundtrip(server, &core_wire::get_selection_owner(order, selection));
    core_wire::parse_selection_owner(order, &reply)
}

fn set_owner(
    client: &mut Client,
    server: &mut xserver_core::Server,
    order: Order,
    owner: u32,
    selection: u32,
    time: u32,
) {
    client.send_and_pump(
        server,
        &core_wire::set_selection_owner(order, owner, selection, time),
    );
}

/// TC-272: ownership moves between live clients, a replaced owner observes one
/// `SelectionClear`, and stale, future and invalid changes leave the committed
/// owner untouched.
pub fn ownership_transfer__notifies_previous_owner_and_ignores_rejected_changes(
) -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut a = Client::connect(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let window_a = a.xid(1);
        let window_b = b.xid(1);
        create_window(&mut a, &mut server, order, window_a);
        create_window(&mut b, &mut server, order, window_b);

        ensure!(
            owner_of(&mut a, &mut server, order, PRIMARY_ATOM) == 0,
            "{order:?} PRIMARY starts owned"
        );

        set_owner(&mut a, &mut server, order, window_a, PRIMARY_ATOM, 0);
        ensure!(
            owner_of(&mut b, &mut server, order, PRIMARY_ATOM) == window_a,
            "{order:?} B did not see A as the PRIMARY owner"
        );
        ensure!(
            !a.has_pending(),
            "{order:?} first ownership change notified a previous owner"
        );

        set_owner(&mut b, &mut server, order, window_b, PRIMARY_ATOM, 0);
        ensure!(
            a.has_pending(),
            "{order:?} the replaced owner received no SelectionClear"
        );
        let clear = core_wire::parse_selection_clear(order, &a.event());
        ensure!(
            clear.owner == window_a && clear.selection == PRIMARY_ATOM,
            "{order:?} SelectionClear named owner {:#x} selection {}",
            clear.owner,
            clear.selection
        );
        ensure!(
            clear.time != 0,
            "{order:?} SelectionClear carried no server timestamp"
        );
        ensure!(
            owner_of(&mut b, &mut server, order, PRIMARY_ATOM) == window_b,
            "{order:?} B is not the committed PRIMARY owner"
        );

        // Re-setting the same owner at `CurrentTime` is accepted without a
        // replacement notification.
        set_owner(&mut b, &mut server, order, window_b, PRIMARY_ATOM, 0);
        ensure!(
            !a.has_pending(),
            "{order:?} a same-owner change notified another connection"
        );

        // The timestamp just before the last accepted change is ignored.
        let stale = clear.time - 1;
        set_owner(&mut a, &mut server, order, window_a, PRIMARY_ATOM, stale);
        ensure!(
            !a.has_pending(),
            "{order:?} a stale ownership change produced an event"
        );
        ensure!(
            owner_of(&mut b, &mut server, order, PRIMARY_ATOM) == window_b,
            "{order:?} a stale timestamp replaced the owner"
        );

        // A timestamp later than server time is ignored.
        set_owner(&mut a, &mut server, order, window_a, PRIMARY_ATOM, u32::MAX);
        ensure!(
            !a.has_pending(),
            "{order:?} a future ownership change produced an event"
        );
        ensure!(
            owner_of(&mut b, &mut server, order, PRIMARY_ATOM) == window_b,
            "{order:?} a future timestamp replaced the owner"
        );

        // Rejected operands keep the committed owner and emit no event.
        let missing = b.xid(0x0123);
        let error = session::expect_error(
            &mut b,
            &mut server,
            &core_wire::set_selection_owner(order, missing, PRIMARY_ATOM, 0),
        );
        ensure!(
            error.code == core_wire::ERROR_WINDOW
                && error.bad_value == missing
                && error.major == SET_SELECTION_OWNER,
            "{order:?} SetSelectionOwner with a missing window: {error:?}"
        );
        let error = session::expect_error(
            &mut b,
            &mut server,
            &core_wire::set_selection_owner(order, window_a, UNDEFINED_ATOM, 0),
        );
        ensure!(
            error.code == core_wire::ERROR_ATOM
                && error.bad_value == UNDEFINED_ATOM
                && error.major == SET_SELECTION_OWNER,
            "{order:?} SetSelectionOwner with an unknown atom: {error:?}"
        );
        ensure!(
            !a.has_pending(),
            "{order:?} rejected ownership changes emitted events"
        );
        ensure!(
            owner_of(&mut a, &mut server, order, PRIMARY_ATOM) == window_b,
            "{order:?} rejected ownership changes altered the owner"
        );

        // Clearing with `None` retires the owner and notifies that window.
        set_owner(&mut b, &mut server, order, 0, PRIMARY_ATOM, 0);
        ensure!(
            b.has_pending(),
            "{order:?} clearing the selection did not notify the owner"
        );
        let clear = core_wire::parse_selection_clear(order, &b.event());
        ensure!(
            clear.owner == window_b && clear.selection == PRIMARY_ATOM,
            "{order:?} clearing notified owner {:#x}",
            clear.owner
        );
        ensure!(
            owner_of(&mut a, &mut server, order, PRIMARY_ATOM) == 0,
            "{order:?} PRIMARY stayed owned after being cleared"
        );

        let error = session::expect_error(
            &mut a,
            &mut server,
            &core_wire::get_selection_owner(order, UNDEFINED_ATOM),
        );
        ensure!(
            error.code == core_wire::ERROR_ATOM
                && error.bad_value == UNDEFINED_ATOM
                && error.major == GET_SELECTION_OWNER,
            "{order:?} GetSelectionOwner with an unknown atom: {error:?}"
        );
    }
    Ok(())
}

/// C-163: clients quote the host monotonic clock they observed in events, so
/// the server clock must follow that timeline instead of a per-request tick,
/// and it must keep advancing while no new input arrives.
pub fn selection_time__follows_the_host_clock_quoted_by_clients() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        server.set_test_monotonic_clock_ns(100_000_000_000);
        let mut a = Client::connect(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let window_a = a.xid(1);
        let window_b = b.xid(1);
        create_window(&mut a, &mut server, order, window_a);
        create_window(&mut b, &mut server, order, window_b);
        ensure!(
            server.inject_input(SEAT_ACTIVATE, 2, 2, 0, 0, 100_000) == Status::Ok,
            "{order:?} seat activation was refused"
        );
        for _ in 0..8 {
            server.dispatch(4096);
        }
        set_owner(&mut a, &mut server, order, window_a, PRIMARY_ATOM, 100_000);
        ensure!(
            owner_of(&mut b, &mut server, order, PRIMARY_ATOM) == window_a,
            "{order:?} a host-clock timestamp was dropped"
        );

        // Host time advances without any new input; the server clock follows
        // it and the replaced owner observes the progressed timestamp.
        server.set_test_monotonic_clock_ns(100_020_000_000);
        set_owner(&mut b, &mut server, order, window_b, PRIMARY_ATOM, 100_020);
        ensure!(a.has_pending(), "{order:?} the replaced owner saw no clear");
        let clear = core_wire::parse_selection_clear(order, &a.event());
        ensure!(
            clear.owner == window_a && clear.time == 100_020,
            "{order:?} SelectionClear carried owner {:#x} time {}",
            clear.owner,
            clear.time
        );

        // A timestamp before the last change or beyond the host clock still
        // has no effect (C-163).
        set_owner(&mut a, &mut server, order, window_a, PRIMARY_ATOM, 100_019);
        ensure!(
            owner_of(&mut b, &mut server, order, PRIMARY_ATOM) == window_b,
            "{order:?} a stale host timestamp replaced the owner"
        );
        set_owner(&mut a, &mut server, order, window_a, PRIMARY_ATOM, 100_021);
        ensure!(
            owner_of(&mut b, &mut server, order, PRIMARY_ATOM) == window_b,
            "{order:?} a future host timestamp replaced the owner"
        );

        // CurrentTime resolves to the progressed server time even when no
        // input event has arrived since the last advance.
        server.set_test_monotonic_clock_ns(100_040_000_000);
        set_owner(&mut a, &mut server, order, window_a, PRIMARY_ATOM, 0);
        ensure!(b.has_pending(), "{order:?} CurrentTime saw no clear");
        let clear = core_wire::parse_selection_clear(order, &b.event());
        ensure!(
            clear.owner == window_b && clear.time == 100_040,
            "{order:?} CurrentTime clear carried owner {:#x} time {}",
            clear.owner,
            clear.time
        );
    }
    Ok(())
}

/// TC-272: destroying the owner window or closing its connection removes
/// ownership, and an XID reused after the destruction stays unowned.
pub fn owner_retirement__clears_on_destroy_and_disconnect() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut observer = Client::connect(&mut server, order);
        let mut owner = Client::connect(&mut server, order);
        let window = owner.xid(1);
        create_window(&mut owner, &mut server, order, window);

        set_owner(&mut owner, &mut server, order, window, SECONDARY_ATOM, 0);
        ensure!(
            owner_of(&mut observer, &mut server, order, SECONDARY_ATOM) == window,
            "{order:?} the window did not become the SECONDARY owner"
        );

        owner.send_and_pump(&mut server, &core_wire::destroy_window(order, window));
        ensure!(
            owner_of(&mut observer, &mut server, order, SECONDARY_ATOM) == 0,
            "{order:?} destroying the owner window kept ownership"
        );

        // A replacement window under the same XID must not resurrect the
        // retired selection.
        create_window(&mut owner, &mut server, order, window);
        ensure!(
            owner_of(&mut observer, &mut server, order, SECONDARY_ATOM) == 0,
            "{order:?} a reused XID inherited the retired ownership"
        );

        set_owner(&mut owner, &mut server, order, window, SECONDARY_ATOM, 0);
        ensure!(
            owner_of(&mut observer, &mut server, order, SECONDARY_ATOM) == window,
            "{order:?} the replacement window did not acquire ownership"
        );

        drop(owner);
        session::pump(&mut server);
        ensure!(
            owner_of(&mut observer, &mut server, order, SECONDARY_ATOM) == 0,
            "{order:?} disconnecting the owner client kept ownership"
        );
    }
    Ok(())
}
