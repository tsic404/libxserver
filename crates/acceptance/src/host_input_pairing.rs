//! Host per-press pairing acceptance (C-XINPUT-PAIR, AC-X02-PAIR, AC-X05-PAIR).

use xserver_core::display::{Output, FLAG_ACTIVE, FLAG_CONNECTED, FLAG_PRIMARY};
use xserver_core::{
    big_requests_extension, generic_event_extension, xinput_modern_extension, ExtensionRegistry,
    Server, ServerConfig, PROFILE_CORE_MODERN, PROFILE_RANDR_LOGICAL, PROFILE_XI2_MODERN,
};

use crate::core_wire::{self, WindowAttributes, INPUT_OUTPUT};
use crate::ensure;
use crate::session::{self, Client};
use crate::wirebytes::{Order, Raw};

const COOKIE: &[u8] = session::COOKIE;

const OWNER_GRAB_BUTTON: u32 = 1 << 24;
const KEY_PRESS: u32 = 1 << 0;
const KEY_RELEASE: u32 = 1 << 1;
const BUTTON_PRESS: u32 = 1 << 2;
const BUTTON_RELEASE: u32 = 1 << 3;
const POINTER_MOTION: u32 = 1 << 6;

fn pairing_server(enable_xi2_modern: bool) -> Server {
    pairing_server_with(enable_xi2_modern, 64)
}

fn pairing_server_with(enable_xi2_modern: bool, max_queued_input: usize) -> Server {
    pairing_server_sized(enable_xi2_modern, max_queued_input, 640, 480)
}

fn pairing_server_sized(
    enable_xi2_modern: bool,
    max_queued_input: usize,
    root_width: u16,
    root_height: u16,
) -> Server {
    pairing_server_with_profiles(
        enable_xi2_modern,
        max_queued_input,
        root_width,
        root_height,
        if enable_xi2_modern {
            PROFILE_CORE_MODERN | PROFILE_XI2_MODERN
        } else {
            PROFILE_CORE_MODERN
        },
    )
}

fn pairing_display_server() -> Server {
    pairing_server_with_profiles(
        true,
        64,
        640,
        480,
        PROFILE_CORE_MODERN | PROFILE_XI2_MODERN | PROFILE_RANDR_LOGICAL,
    )
}

fn xtest_pairing_server() -> Server {
    let mut registry = ExtensionRegistry::new();
    registry
        .register(big_requests_extension())
        .expect("BIG-REQUESTS descriptor");
    registry
        .register(xinput_modern_extension())
        .expect("XInputExtension descriptor");
    registry
        .register(generic_event_extension())
        .expect("Generic Event descriptor");
    registry
        .register(xserver_core::xtest_extension())
        .expect("XTEST descriptor");
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.profiles = PROFILE_CORE_MODERN | PROFILE_XI2_MODERN;
    config.embedded = true;
    config.limits.max_queued_input = 64;
    config.root_width = 640;
    config.root_height = 480;
    config.limits.max_pixmap_bytes = 640usize * 480 * 4 + 64 * 1024 * 1024;
    Server::new(config).expect("XTEST pairing server starts")
}

fn pairing_server_with_profiles(
    enable_xi2_modern: bool,
    max_queued_input: usize,
    root_width: u16,
    root_height: u16,
    profiles: u64,
) -> Server {
    let mut registry = ExtensionRegistry::new();
    registry
        .register(big_requests_extension())
        .expect("BIG-REQUESTS descriptor");
    if enable_xi2_modern {
        registry
            .register(xinput_modern_extension())
            .expect("XInputExtension descriptor");
        registry
            .register(generic_event_extension())
            .expect("Generic Event descriptor");
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.profiles = profiles;
    config.embedded = true;
    config.input_pairing = true;
    config.limits.max_queued_input = max_queued_input;
    config.root_width = root_width;
    config.root_height = root_height;
    config.limits.max_pixmap_bytes =
        usize::from(root_width) * usize::from(root_height) * 4 + 64 * 1024 * 1024;
    Server::new(config).expect("pairing server starts")
}

fn pump(server: &mut Server) {
    for _ in 0..16 {
        let _ = server.dispatch(4096);
    }
}

fn map_window(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    index: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    mask: u32,
) -> u32 {
    let window = client.xid(index);
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(0);
    attributes.event_mask = Some(mask);
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            window,
            client.root,
            x,
            y,
            width,
            height,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    );
    client.send_and_pump(server, &core_wire::map_window(order, window));
    window
}

fn create_unmapped(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    index: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    mask: u32,
) -> u32 {
    let window = client.xid(index);
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(0);
    attributes.event_mask = Some(mask);
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            window,
            client.root,
            x,
            y,
            width,
            height,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    );
    window
}

fn activate(server: &mut Server, x: i32, y: i32) {
    assert_eq!(
        server.inject_input(6, x, y, 0, 0, 1),
        xserver_core::Status::Ok
    );
    pump(server);
}

fn grab_keyboard(
    order: Order,
    window: u32,
    owner_events: u8,
    pointer_mode: u8,
    keyboard_mode: u8,
) -> Vec<u8> {
    Raw::new()
        .u8(31)
        .u8(owner_events)
        .u16(order, 4)
        .u32(order, window)
        .u32(order, 0)
        .u8(pointer_mode)
        .u8(keyboard_mode)
        .pad(2)
        .done()
}

fn grab_pointer(
    order: Order,
    window: u32,
    owner_events: u8,
    event_mask: u16,
    pointer_mode: u8,
    keyboard_mode: u8,
) -> Vec<u8> {
    grab_pointer_at(
        order,
        window,
        owner_events,
        event_mask,
        pointer_mode,
        keyboard_mode,
        0,
    )
}

fn grab_pointer_at(
    order: Order,
    window: u32,
    owner_events: u8,
    event_mask: u16,
    pointer_mode: u8,
    keyboard_mode: u8,
    time: u32,
) -> Vec<u8> {
    Raw::new()
        .u8(26)
        .u8(owner_events)
        .u16(order, 6)
        .u32(order, window)
        .u16(order, event_mask)
        .u8(pointer_mode)
        .u8(keyboard_mode)
        .u32(order, 0)
        .u32(order, 0)
        .u32(order, time)
        .done()
}

fn ungrab_pointer(order: Order) -> Vec<u8> {
    Raw::new().u8(27).u8(0).u16(order, 2).u32(order, 0).done()
}

fn ungrab_pointer_at(order: Order, time: u32) -> Vec<u8> {
    Raw::new()
        .u8(27)
        .u8(0)
        .u16(order, 2)
        .u32(order, time)
        .done()
}

fn ungrab_keyboard(order: Order) -> Vec<u8> {
    Raw::new().u8(32).u8(0).u16(order, 2).u32(order, 0).done()
}

fn allow_events(order: Order, mode: u8) -> Vec<u8> {
    allow_events_at(order, mode, 0)
}

fn allow_events_at(order: Order, mode: u8, time: u32) -> Vec<u8> {
    Raw::new()
        .u8(35)
        .u8(mode)
        .u16(order, 2)
        .u32(order, time)
        .done()
}

fn grab_button(
    order: Order,
    window: u32,
    owner_events: u8,
    event_mask: u16,
    button: u8,
    modifiers: u16,
    pointer_mode: u8,
    keyboard_mode: u8,
) -> Vec<u8> {
    Raw::new()
        .u8(28)
        .u8(owner_events)
        .u16(order, 6)
        .u32(order, window)
        .u16(order, event_mask)
        .u8(pointer_mode)
        .u8(keyboard_mode)
        .u32(order, 0)
        .u32(order, 0)
        .u8(button)
        .pad(1)
        .u16(order, modifiers)
        .done()
}

fn ungrab_button(order: Order, window: u32, button: u8, modifiers: u16) -> Vec<u8> {
    Raw::new()
        .u8(29)
        .u8(0)
        .u16(order, 3)
        .u32(order, window)
        .u8(button)
        .pad(1)
        .u16(order, modifiers)
        .done()
}

fn grab_key(
    order: Order,
    window: u32,
    owner_events: u8,
    keycode: u8,
    modifiers: u16,
    pointer_mode: u8,
    keyboard_mode: u8,
) -> Vec<u8> {
    Raw::new()
        .u8(33)
        .u8(owner_events)
        .u16(order, 4)
        .u32(order, window)
        .u16(order, modifiers)
        .u8(keycode)
        .u8(pointer_mode)
        .u8(keyboard_mode)
        .pad(3)
        .done()
}

fn query_pointer(order: Order, window: u32) -> Vec<u8> {
    Raw::new()
        .u8(38)
        .u8(0)
        .u16(order, 2)
        .u32(order, window)
        .done()
}

fn query_keymap(order: Order) -> Vec<u8> {
    Raw::new().u8(44).u8(0).u16(order, 1).done()
}

fn select_mask(client: &mut Client, server: &mut Server, order: Order, window: u32, mask: u32) {
    let mut attributes = WindowAttributes::default();
    attributes.event_mask = Some(mask);
    client.send_and_pump(
        server,
        &core_wire::change_window_attributes(order, window, &attributes),
    );
}

fn set_focus(client: &mut Client, server: &mut Server, order: Order, window: u32) {
    client.send_and_pump(server, &core_wire::set_input_focus(order, 1, window, 0));
}

/// TC-X02-PAIR-1 (button): an implicit pointer grab keeps motion on A while an
/// async keyboard grab stays in place, and finish releases only A.
pub fn button_pair_paired_release_keeps_original_recipient() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let order = Order::Le;
    let a_window = map_window(
        &mut a,
        &mut server,
        order,
        0x100,
        10,
        10,
        60,
        60,
        BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION | OWNER_GRAB_BUTTON,
    );
    let b_window = create_unmapped(
        &mut b,
        &mut server,
        order,
        0x200,
        10,
        10,
        60,
        60,
        BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION,
    );
    // Only an asynchronous keyboard grab exists before the tracked press.
    let b_other = map_window(&mut b, &mut server, order, 0x201, 120, 120, 20, 20, 0);
    let _ = b_window;
    activate(&mut server, 20, 20);
    b.send_and_pump(&mut server, &grab_keyboard(order, b_other, 0, 1, 1));
    pump(&mut server);
    let press_id = server
        .inject_tracked_press(2, 20, 20, 0, 1, 10)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(
        press[0] == 4 && press[1] == 1,
        "A did not receive the tracked ButtonPress: {:?}",
        press.get(0..4)
    );
    ensure!(
        order.u32(&press[12..16]) == a_window,
        "ButtonPress event window {} != A window {a_window}",
        order.u32(&press[12..16])
    );
    // B covers P after the press.
    b.send_and_pump(&mut server, &core_wire::map_window(order, b_window));
    pump(&mut server);
    assert_eq!(
        server.inject_input(1, 20, 20, 0, 0, 11),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let motion = a.next_event();
    ensure!(
        motion[0] == 6,
        "implicit grab did not route motion to A: type {}",
        motion[0]
    );
    ensure!(
        !b.has_pending(),
        "B received an event while the implicit grab was active"
    );
    let outcome = server
        .finish_tracked_press(press_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.reason == 0 && outcome.release_count == 1,
        "button result {outcome:?}"
    );
    pump(&mut server);
    let release = a.next_event();
    ensure!(
        release[0] == 5 && release[1] == 1,
        "A did not receive the paired ButtonRelease: {:?}",
        release.get(0..4)
    );
    ensure!(
        order.u32(&release[12..16]) == a_window,
        "ButtonRelease event window mismatch"
    );
    ensure!(!b.has_pending(), "B received a paired release");
    let pointer = a.roundtrip_reply(&mut server, &query_pointer(order, a.root));
    let mask = order.u16(&pointer[24..26]);
    ensure!(mask & (1 << 8) == 0, "QueryPointer held button bit remains");
    let keymap = a.roundtrip_reply(&mut server, &query_keymap(order));
    ensure!(
        keymap[8..40].iter().all(|byte| *byte == 0),
        "QueryKeymap is not empty"
    );
    // The pre-existing keyboard grab still rejects a competing grab.
    a.send_and_pump(&mut server, &grab_keyboard(order, a_window, 0, 1, 1));
    let error = session::parse_error(order, &a.packet());
    ensure!(
        error.code == 10,
        "keyboard grab was lost: error code {}",
        error.code
    );
    Ok(())
}

/// TC-X02-PAIR-1 (key): a paired key release follows the original recipient
/// after X focus moves to another window.
pub fn key_pair_paired_release_follows_original_focus_owner() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let a_window = map_window(
        &mut a,
        &mut server,
        order,
        0x100,
        0,
        0,
        60,
        60,
        KEY_PRESS | KEY_RELEASE,
    );
    let b_window = map_window(
        &mut b,
        &mut server,
        order,
        0x200,
        80,
        0,
        60,
        60,
        KEY_PRESS | KEY_RELEASE,
    );
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, a_window);
    pump(&mut server);
    let press_id = server
        .inject_tracked_press(4, 10, 10, 38, 0, 10)
        .map_err(|status| format!("tracked key failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(
        press[0] == 2 && press[1] == 38,
        "A did not receive KeyPress: {:?}",
        press.get(0..4)
    );
    set_focus(&mut b, &mut server, order, b_window);
    pump(&mut server);
    let outcome = server
        .finish_tracked_press(press_id, 25, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.reason == 0 && outcome.release_count == 1,
        "key result {outcome:?}"
    );
    pump(&mut server);
    let release = a.next_event();
    ensure!(
        release[0] == 3 && release[1] == 38,
        "A did not receive paired KeyRelease: {:?}",
        release.get(0..4)
    );
    ensure!(
        order.u32(&release[12..16]) == a_window,
        "paired KeyRelease window mismatch"
    );
    ensure!(!b.has_pending(), "B received a paired key release");
    let keymap = a.roundtrip_reply(&mut server, &query_keymap(order));
    ensure!(
        keymap[8..40].iter().all(|byte| *byte == 0),
        "QueryKeymap held key bit remains"
    );
    let _ = b_window;
    Ok(())
}

/// TC-X02-PAIR-2: unproven release, grab takeover, output limit, and old
/// credentials after a same-code press.
pub fn pairing_failures_cancel_with_reason_and_preserve_other_state() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let a_window = map_window(
        &mut a,
        &mut server,
        order,
        0x100,
        0,
        0,
        80,
        80,
        KEY_PRESS | KEY_RELEASE | BUTTON_PRESS | BUTTON_RELEASE,
    );
    let b_window = map_window(
        &mut b,
        &mut server,
        order,
        0x200,
        90,
        0,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, a_window);
    // Unmap invalidates the proven target -> CANCELLED/3.
    let unmap_id = server
        .inject_tracked_press(4, 10, 10, 38, 0, 10)
        .map_err(|status| format!("tracked key failed: {status:?}"))?;
    pump(&mut server);
    let _ = a.next_event();
    a.send_and_pump(&mut server, &core_wire::unmap_window(order, a_window));
    pump(&mut server);
    a.send_and_pump(&mut server, &core_wire::map_window(order, a_window));
    pump(&mut server);
    let outcome = server
        .finish_tracked_press(unmap_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 3 && outcome.release_count == 0,
        "unmap/remap result {outcome:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "unmap/remap emitted a release"
    );
    set_focus(&mut a, &mut server, order, a_window);
    let takeover_id = server
        .inject_tracked_press(4, 10, 10, 39, 0, 30)
        .map_err(|status| format!("tracked key failed: {status:?}"))?;
    pump(&mut server);
    let _ = a.next_event();
    b.send_and_pump(&mut server, &grab_keyboard(order, b_window, 0, 1, 1));
    pump(&mut server);
    let outcome = server
        .finish_tracked_press(takeover_id, 40, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 2 && outcome.release_count == 0,
        "takeover result {outcome:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "takeover emitted a release"
    );
    b.send_and_pump(&mut server, &ungrab_keyboard(order));
    // Mode 2 cancels a queued press without delivering it; a new same-code
    // press gets a distinct credential and the old credential stays gone.
    let first = server
        .inject_tracked_press(2, 10, 10, 0, 1, 50)
        .map_err(|status| format!("tracked button failed: {status:?}"))?;
    let second = server
        .inject_tracked_press(2, 10, 10, 0, 1, 51)
        .map_err(|status| format!("tracked button failed: {status:?}"))?;
    ensure!(
        first != second && first != 0 && second != 0,
        "credentials reused"
    );
    let outcome = server
        .finish_tracked_press(first, 60, 2)
        .map_err(|status| format!("mode 2 failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 1 && outcome.release_count == 0,
        "mode 2 result {outcome:?}"
    );
    pump(&mut server);
    let press = a.next_event();
    ensure!(
        press[0] == 4 && press[1] == 1,
        "second queued press was not delivered in order"
    );
    let outcome = server
        .finish_tracked_press(second, 70, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.release_count == 1,
        "second press result {outcome:?}"
    );
    pump(&mut server);
    let release = a.next_event();
    ensure!(
        release[0] == 5 && release[1] == 1,
        "second press paired release missing"
    );
    match server.finish_tracked_press(first, 80, 1) {
        Err(xserver_core::Status::NotFound) => {}
        other => return Err(format!("old credential did not return NotFound: {other:?}")),
    }
    Ok(())
}

/// AC-X05-PAIR: two cooked subscribers receive the release together, and
/// losing one view cancels the whole paired release.
pub fn cooked_subscribers_release_together_or_cancel() -> Result<(), String> {
    // Traces to AC-X05-PAIR in the frozen host input pairing design.
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let (major_a, _, _) =
        session::extension_identity(&mut a, &mut server, order, b"XInputExtension")
            .ok_or("XInputExtension missing")?;
    let (major_b, _, _) =
        session::extension_identity(&mut b, &mut server, order, b"XInputExtension")
            .ok_or("XInputExtension missing")?;
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major_a, 2, 3));
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 2 && order.u16(&reply[10..12]) == 3,
        "modern XI2 version did not negotiate 2.3"
    );
    let mask = xi2::Mask::of(
        xi2::MASTER_KEYBOARD,
        &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE],
    );
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_a, window, &[mask.clone()]),
    );
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[mask]),
    );
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    let press_id = server
        .inject_tracked_press(4, 10, 10, 38, 0, 10)
        .map_err(|status| format!("tracked key failed: {status:?}"))?;
    pump(&mut server);
    for (client, label) in [(&mut a, "A"), (&mut b, "B")] {
        let bytes = client.generic_event();
        let record = xi2::parse_record(order, &bytes)?;
        ensure!(
            record.evtype == xi2::EVTYPE_KEY_PRESS,
            "{label} did not receive cooked KeyPress"
        );
    }
    let outcome = server
        .finish_tracked_press(press_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.reason == 0 && outcome.release_count == 2,
        "cooked pair result {outcome:?}"
    );
    pump(&mut server);
    for (client, label) in [(&mut a, "A"), (&mut b, "B")] {
        let bytes = client.generic_event();
        let record = xi2::parse_record(order, &bytes)?;
        ensure!(
            record.evtype == xi2::EVTYPE_KEY_RELEASE,
            "{label} did not receive cooked KeyRelease"
        );
    }
    // Cancel a press when one cooked view was withdrawn.
    let press_id = server
        .inject_tracked_press(4, 10, 10, 39, 0, 30)
        .map_err(|status| format!("tracked key failed: {status:?}"))?;
    pump(&mut server);
    for client in [&mut a, &mut b] {
        let _ = client.generic_event();
    }
    b.send_and_pump(
        &mut server,
        &xi2::select_events(
            order,
            major_b,
            window,
            &[xi2::Mask::clear(xi2::MASTER_KEYBOARD)],
        ),
    );
    let outcome = server
        .finish_tracked_press(press_id, 40, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 3 && outcome.release_count == 0,
        "withdrawn view result {outcome:?}"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "a cancelled cooked pair emitted a release"
    );
    Ok(())
}

/// TC-X05-PAIR (c): a synchronous grab freezes a press; finish cancels it,
/// and thawing later delivers only the unrelated queued event.
pub fn freeze_cancel_drops_press_and_delivers_other_events() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION,
    );
    activate(&mut server, 10, 10);
    a.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION) as u16,
            0,
            1,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "GrabPointer sync failed");
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 10)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    assert_eq!(
        server.inject_input(1, 20, 20, 0, 0, 11),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let outcome = server
        .finish_tracked_press(press_id, 12, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 2 && outcome.release_count == 0,
        "frozen press result {outcome:?}"
    );
    a.send_and_pump(&mut server, &allow_events(order, 0));
    pump(&mut server);
    let event = a.next_event();
    ensure!(
        event[0] == 6,
        "thaw did not deliver unrelated motion: type {}",
        event[0]
    );
    ensure!(
        !a.has_pending(),
        "cancelled frozen press was delivered after thaw"
    );
    Ok(())
}

/// TC-X05-PAIR (d): a frozen press delivered after AllowEvents thaws can be
/// paired and released normally.
pub fn thaw_delivered_press_pairs_and_releases() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    a.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            0,
            1,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "GrabPointer sync failed");
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 10)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    a.send_and_pump(&mut server, &allow_events(order, 0));
    pump(&mut server);
    let press = a.next_event();
    ensure!(
        press[0] == 4,
        "thawed press was not delivered: type {}",
        press[0]
    );
    let outcome = server
        .finish_tracked_press(press_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.reason == 0 && outcome.release_count == 1,
        "thawed pair result {outcome:?}"
    );
    pump(&mut server);
    let release = a.next_event();
    ensure!(release[0] == 5, "paired release missing after thaw");
    Ok(())
}

/// TC-X05-PAIR (e): `AllowEvents` replay re-processes only a reported press
/// that froze a synchronous passive grab, at a valid request time.
pub fn replay_invalidates_press_receipt() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    // A synchronous passive button grab is activated by the press itself and
    // freezes the pointer after delivering that press.
    a.send_and_pump(
        &mut server,
        &grab_button(
            order,
            window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            0,
            0,
            1,
        ),
    );
    pump(&mut server);
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 10)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(press[0] == 4, "passive trigger press was not delivered");
    // A request time earlier than the grab does not replay or thaw.
    a.send_and_pump(&mut server, &allow_events_at(order, 2, 5));
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "an invalid AllowEvents time replayed the press"
    );
    a.send_and_pump(&mut server, &allow_events_at(order, 2, 10));
    pump(&mut server);
    let replayed = a.next_event();
    ensure!(
        replayed[0] == 4 && replayed[1] == 1,
        "replayed press was not routed to the grab window"
    );
    let outcome = server
        .finish_tracked_press(press_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 3 && outcome.release_count == 0,
        "replayed press result {outcome:?}"
    );
    pump(&mut server);
    ensure!(!a.has_pending(), "replayed press emitted a paired release");
    Ok(())
}

/// A freeze caused by an explicit synchronous grab has no reported trigger
/// event to replay; ReplayPointer leaves the grab, queue and wire untouched.
pub fn explicit_grab_replay_is_rejected_without_a_reported_trigger() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    a.send_and_pump(
        &mut server,
        &grab_pointer_at(
            order,
            window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            0,
            1,
            10,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "GrabPointer sync failed");
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 11)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "a press queued while the explicit grab is frozen was delivered"
    );
    a.send_and_pump(&mut server, &allow_events_at(order, 2, 11));
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "ReplayPointer replayed a press that was never reported"
    );
    let outcome = server
        .finish_tracked_press(press_id, 12, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 2 && outcome.release_count == 0,
        "frozen explicit grab result {outcome:?}"
    );
    a.send_and_pump(&mut server, &allow_events(order, 0));
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "cancelled queued press was delivered after thaw"
    );
    a.send_and_pump(&mut server, &ungrab_pointer(order));
    Ok(())
}

/// TC-X05-PAIR: explicit grab generation matching and mismatch on reacquire.
pub fn explicit_grab_matches_generation_and_rejects_reacquire() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    a.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            1,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "GrabPointer failed");
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 10)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    let _ = a.next_event();
    let outcome = server
        .finish_tracked_press(press_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.release_count == 1,
        "explicit grab result {outcome:?}"
    );
    pump(&mut server);
    let _ = a.next_event();
    // The explicit grab remains active, so another connection cannot take it.
    b.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            b.root,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            1,
        ),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 1,
        "explicit grab did not survive finish"
    );
    // Releasing and reacquiring the grab changes its generation; the old
    // press cannot be paired through it.
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 30)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    let _ = a.next_event();
    a.send_and_pump(&mut server, &ungrab_pointer(order));
    a.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            1,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "reacquire did not succeed");
    let outcome = server
        .finish_tracked_press(press_id, 40, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 2 && outcome.release_count == 0,
        "reacquired grab result {outcome:?}"
    );
    pump(&mut server);
    ensure!(!a.has_pending(), "mismatched grab emitted a release");
    let _ = window;
    Ok(())
}

/// TC-X05-PAIR (c): a synchronous keyboard grab freezes pointer presses too.
pub fn cross_device_freeze_keyboard_grab_freezes_pointer_press() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    a.send_and_pump(&mut server, &grab_keyboard(order, window, 0, 0, 1));
    pump(&mut server);
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 10)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    let outcome = server
        .finish_tracked_press(press_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 2 && outcome.release_count == 0,
        "cross-device frozen press result {outcome:?}"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "cross-device cancelled press emitted a release"
    );
    Ok(())
}

/// TC-X05-PAIR: core GrabButton/GrabKey passive matching across both profiles.
pub fn passive_grabs_match_children_and_route_to_grab_owner() -> Result<(), String> {
    for enable_xi2_modern in [false, true] {
        let order = Order::Le;
        let mut server = pairing_server(enable_xi2_modern);
        let mut a = Client::connect(&mut server, order);
        let mut b = Client::connect(&mut server, order);
        let parent = map_window(
            &mut a,
            &mut server,
            order,
            0x300,
            0,
            0,
            100,
            100,
            BUTTON_PRESS | BUTTON_RELEASE | KEY_PRESS | KEY_RELEASE,
        );
        let child = b.xid(0x400);
        let mut attributes = WindowAttributes::default();
        attributes.background_pixel = Some(0);
        attributes.event_mask = Some(BUTTON_PRESS | BUTTON_RELEASE | KEY_PRESS | KEY_RELEASE);
        b.send_and_pump(
            &mut server,
            &core_wire::create_window(
                order,
                child,
                parent,
                0,
                0,
                50,
                50,
                0,
                INPUT_OUTPUT,
                &attributes,
            ),
        );
        b.send_and_pump(&mut server, &core_wire::map_window(order, child));
        pump(&mut server);
        activate(&mut server, 10, 10);
        a.send_and_pump(
            &mut server,
            &grab_button(
                order,
                parent,
                0,
                (BUTTON_PRESS | BUTTON_RELEASE) as u16,
                1,
                0,
                1,
                1,
            ),
        );
        a.send_and_pump(&mut server, &grab_key(order, parent, 0, 38, 0, 1, 1));
        // Matching button press routes to the passive owner, not the child.
        let press_id = server
            .inject_tracked_press(2, 10, 10, 0, 1, 10)
            .map_err(|status| format!("{enable_xi2_modern} tracked button failed: {status:?}"))?;
        pump(&mut server);
        let press = a.next_event();
        ensure!(
            press[0] == 4 && order.u32(&press[12..16]) == parent,
            "enable_xi2_modern={enable_xi2_modern} passive GrabButton did not route to owner"
        );
        ensure!(
            !b.has_pending(),
            "enable_xi2_modern={enable_xi2_modern} passive GrabButton leaked to child"
        );
        let outcome = server
            .finish_tracked_press(press_id, 20, 1)
            .map_err(|status| format!("{enable_xi2_modern} finish failed: {status:?}"))?;
        ensure!(
            outcome.outcome == 1 && outcome.release_count == 1,
            "enable_xi2_modern={enable_xi2_modern} passive button result {outcome:?}"
        );
        pump(&mut server);
        let release = a.next_event();
        ensure!(
            release[0] == 5,
            "enable_xi2_modern={enable_xi2_modern} passive button release missing"
        );
        ensure!(
            !b.has_pending(),
            "enable_xi2_modern={enable_xi2_modern} passive button release leaked"
        );
        // A non-matching key follows ordinary focus routing to the child.
        set_focus(&mut a, &mut server, order, child);
        pump(&mut server);
        let mismatch = server
            .inject_tracked_press(4, 10, 10, 39, 0, 30)
            .map_err(|status| format!("{enable_xi2_modern} mismatch press failed: {status:?}"))?;
        pump(&mut server);
        let press = b.next_event();
        ensure!(
            press[0] == 2 && press[1] == 39,
            "enable_xi2_modern={enable_xi2_modern} non-matching key did not use normal routing"
        );
        ensure!(
            !a.has_pending(),
            "enable_xi2_modern={enable_xi2_modern} non-matching key reached grab owner"
        );
        let outcome = server
            .finish_tracked_press(mismatch, 40, 1)
            .map_err(|status| format!("{enable_xi2_modern} mismatch finish failed: {status:?}"))?;
        ensure!(
            outcome.outcome == 1 && outcome.release_count == 1,
            "enable_xi2_modern={enable_xi2_modern} mismatch result {outcome:?}"
        );
        pump(&mut server);
        let release = b.next_event();
        ensure!(
            release[0] == 3 && release[1] == 39,
            "enable_xi2_modern={enable_xi2_modern} mismatch release missing"
        );
        // The matching key activates the passive GrabKey on the parent.
        let matched = server
            .inject_tracked_press(4, 10, 10, 38, 0, 50)
            .map_err(|status| format!("{enable_xi2_modern} matching key failed: {status:?}"))?;
        pump(&mut server);
        let press = a.next_event();
        ensure!(
            press[0] == 2 && press[1] == 38 && order.u32(&press[12..16]) == parent,
            "enable_xi2_modern={enable_xi2_modern} passive GrabKey did not route to owner"
        );
        ensure!(
            !b.has_pending(),
            "enable_xi2_modern={enable_xi2_modern} passive GrabKey leaked to child"
        );
        let outcome = server
            .finish_tracked_press(matched, 60, 1)
            .map_err(|status| format!("{enable_xi2_modern} key finish failed: {status:?}"))?;
        ensure!(
            outcome.outcome == 1 && outcome.release_count == 1,
            "enable_xi2_modern={enable_xi2_modern} passive key result {outcome:?}"
        );
        pump(&mut server);
        let release = a.next_event();
        ensure!(
            release[0] == 3 && release[1] == 38,
            "enable_xi2_modern={enable_xi2_modern} passive key release missing"
        );
    }
    Ok(())
}

/// TC-XINPUT-REVOKE: DEACTIVATE returns OK, finish is BUSY until the dispatch
/// barrier, and old credentials expire with the new activation period.
pub fn revocation_deactivate_busy_and_period_isolation() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server_with(false, 4);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE | KEY_PRESS | KEY_RELEASE,
    );
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    a.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            1,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "grab pointer failed");
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 10)
        .map_err(|status| format!("tracked button failed: {status:?}"))?;
    assert_eq!(
        server.inject_input(4, 10, 10, 38, 0, 11),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let _ = a.next_event();
    let _ = a.next_event();
    for index in 0..4 {
        assert_eq!(
            server.inject_input(1, 10 + index, 10, 0, 0, 12),
            xserver_core::Status::Ok,
            "queued motion {index}"
        );
    }
    assert_eq!(
        server.inject_input(1, 20, 10, 0, 0, 13),
        xserver_core::Status::Limit,
        "fifth queued motion must hit the limit"
    );
    assert_eq!(
        server.inject_input(7, 0, 0, 0, 0, 14),
        xserver_core::Status::Ok,
        "DEACTIVATE at full queue"
    );
    match server.finish_tracked_press(press_id, 15, 1) {
        Err(xserver_core::Status::Busy) => {}
        other => return Err(format!("pre-dispatch finish was not Busy: {other:?}")),
    }
    pump(&mut server);
    let mut released = Vec::new();
    while a.has_pending() {
        released.push(a.next_event()[0]);
    }
    ensure!(
        released == vec![5, 3],
        "C-22 did not release button then key exactly once: {released:?}"
    );
    let pointer = a.roundtrip_reply(&mut server, &query_pointer(order, a.root));
    ensure!(
        order.u16(&pointer[24..26]) & (1 << 8) == 0,
        "QueryPointer still reports the cancelled button"
    );
    let keymap = a.roundtrip_reply(&mut server, &query_keymap(order));
    ensure!(
        keymap[8..40].iter().all(|byte| *byte == 0),
        "QueryKeymap still reports the cancelled key"
    );
    let focus_reply = a.roundtrip_reply(&mut server, &core_wire::get_input_focus(order));
    let (revert, focus_window) = core_wire::parse_input_focus(order, &focus_reply);
    ensure!(
        focus_window == 0 && revert == 0,
        "C-22 left focus {:?}, revert {}",
        focus_window,
        revert
    );
    match server.finish_tracked_press(press_id, 16, 1) {
        Err(xserver_core::Status::NotFound) => {}
        other => return Err(format!("old credential survived DEACTIVATE: {other:?}")),
    }
    activate(&mut server, 10, 10);
    ensure!(
        !a.has_pending(),
        "a dropped FIFO record leaked into the new period"
    );
    match server.finish_tracked_press(press_id, 17, 1) {
        Err(xserver_core::Status::NotFound) => {}
        other => return Err(format!("old credential survived reactivation: {other:?}")),
    }
    let fresh = server
        .inject_tracked_press(2, 10, 10, 0, 1, 18)
        .map_err(|status| format!("new period press failed: {status:?}"))?;
    pump(&mut server);
    let event = a.next_event();
    ensure!(
        event[0] == 4 && event[1] == 1,
        "new period did not trigger a fresh ButtonPress"
    );
    let outcome = server
        .finish_tracked_press(fresh, 19, 1)
        .map_err(|status| format!("new period finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.release_count == 1,
        "new period pairing result {outcome:?}"
    );
    let _ = window;
    Ok(())
}

/// Single-device revoke releases committed input once, retires a master grab
/// triggered by that source, keeps an independent master grab and unrelated
/// queued records, and leaves the seat usable.
pub fn single_device_revoke_preserves_grab_and_unrelated_fifo() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let a_window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    let b_window = map_window(
        &mut b,
        &mut server,
        order,
        0x400,
        100,
        100,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 1 | 8 | 16, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    server
        .submit_host_input(10, 5, 21, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard 5 failed: {status:?}"))?;
    pump(&mut server);

    let motion_mask = xi2::Mask::of(2, &[xi2::EVTYPE_MOTION]);
    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]);
    // A deliberately has no motion selection: only its explicit master grab
    // can deliver the queued records after the revoke barrier.
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, b_window, &[key_mask.clone()]),
    );
    let reply = a.roundtrip_reply(&mut server, &xi2::query_version(order, major_a, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "pointer selection failed: {:?}",
        reply.get(0..4)
    );
    let reply = b.roundtrip_reply(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "keyboard selection failed: {:?}",
        reply.get(0..4)
    );

    // A owns an explicit master pointer grab independent of the source that
    // will be revoked.
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, a_window, 2, false, &motion_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "explicit master pointer grab failed: {:?}",
        reply.get(0..12)
    );

    // B's passive master keyboard grab is activated by source device 5.
    let passive = xi2::passive_grab_device(
        order,
        major_b,
        0,
        b_window,
        0,
        38,
        3,
        1,
        1,
        1,
        false,
        &key_mask.words,
        &[0],
    );
    b.send_and_pump(&mut server, &passive);
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "passive master keyboard grab failed: {:?}",
        reply.get(0..40)
    );
    set_focus(&mut b, &mut server, order, b_window);
    pump(&mut server);
    server
        .submit_host_input(4, 5, 30, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("key press failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_KEY_PRESS
            && press.deviceid == 3
            && press.sourceid == 5
            && press.detail == 38
            && press.time == 30,
        "passive master keyboard grab did not receive the press: {press:?}"
    );
    ensure!(
        !a.has_pending(),
        "pointer grab owner received an unrelated key"
    );

    // Two unrelated pointer records queue behind the revoke barrier while the
    // revoked source's own press is discarded.
    server
        .submit_host_input(1, 4, 31, 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("first queued motion failed: {status:?}"))?;
    server
        .submit_host_input(1, 4, 32, 14, 14, 0, 0, 0, None)
        .map_err(|status| format!("second queued motion failed: {status:?}"))?;
    server
        .submit_host_input(4, 5, 33, 0, 0, 39, 0, 0, None)
        .map_err(|status| format!("queued revoked-source key failed: {status:?}"))?;
    server
        .submit_host_input(11, 5, 40, 0, 0, 0, 0, 0, None)
        .map_err(|status| format!("revoke keyboard 5 failed: {status:?}"))?;
    pump(&mut server);

    let release = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_KEY_RELEASE
            && release.deviceid == 3
            && release.sourceid == 5
            && release.detail == 38
            && release.time == 40,
        "revoke did not release the held key once: {release:?}"
    );
    ensure!(
        !b.has_pending(),
        "revoke emitted a duplicate or extra key event"
    );
    for expected_time in [31, 32] {
        ensure!(
            a.has_pending(),
            "independent master grab lost queued pointer record at {expected_time}"
        );
        let motion = xi2::parse_record(order, &a.generic_event())?;
        ensure!(
            motion.evtype == xi2::EVTYPE_MOTION
                && motion.deviceid == 2
                && motion.sourceid == 4
                && motion.time == expected_time,
            "independent master grab or queued FIFO did not survive: {motion:?}"
        );
    }
    ensure!(!a.has_pending(), "revoke produced an extra pointer event");

    // The grab triggered by the revoked source is retired: the next key goes
    // to the focused window instead of the old grab owner.
    server
        .submit_host_input(10, 7, 50, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard 7 failed: {status:?}"))?;
    pump(&mut server);
    set_focus(&mut a, &mut server, order, a_window);
    pump(&mut server);
    server
        .submit_host_input(4, 7, 60, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("post-revoke key press failed: {status:?}"))?;
    pump(&mut server);
    let key = a.next_event();
    ensure!(
        key[0] == 2 && key[1] == 38,
        "revoked-source grab was not retired: focused window got {:?}",
        key.get(0..2)
    );
    ensure!(
        !b.has_pending(),
        "retired grab owner still received a key event"
    );

    // A tracked X05 press cancelled without a release clears the held control
    // without emitting a KeyRelease, so the passive master grab it activated
    // can only be retired by source-directed cleanup when its source device
    // is revoked.
    server
        .submit_host_input(10, 8, 70, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard 8 failed: {status:?}"))?;
    // Drop B's ordinary selection so only an activated passive grab can
    // deliver key 39 to B.
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, b_window, &[xi2::Mask::of(3, &[])]),
    );
    pump(&mut server);
    let passive = xi2::passive_grab_device(
        order,
        major_b,
        0,
        b_window,
        0,
        39,
        3,
        1,
        1,
        1,
        false,
        &key_mask.words,
        &[0],
    );
    b.send_and_pump(&mut server, &passive);
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "second passive master keyboard grab failed: {:?}",
        reply.get(0..40)
    );
    set_focus(&mut b, &mut server, order, b_window);
    pump(&mut server);
    let tracked = server
        .submit_host_input(4, 8, 80, 0, 0, 39, 0, 0, Some(0))
        .map_err(|status| format!("tracked key press failed: {status:?}"))?
        .ok_or("tracked key press returned no credential")?;
    pump(&mut server);
    let press = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_KEY_PRESS
            && press.deviceid == 3
            && press.sourceid == 8
            && press.detail == 39
            && press.time == 80,
        "second passive keyboard grab did not receive the tracked press: {press:?}"
    );
    let outcome = server
        .finish_tracked_press(tracked, 81, 2)
        .map_err(|status| format!("tracked cancel failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 1 && outcome.release_count == 0,
        "tracked cancel result {outcome:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(11, 8, 82, 0, 0, 0, 0, 0, None)
        .map_err(|status| format!("revoke keyboard 8 failed: {status:?}"))?;
    pump(&mut server);
    set_focus(&mut a, &mut server, order, a_window);
    pump(&mut server);
    server
        .submit_host_input(4, 7, 83, 0, 0, 39, 0, 0, None)
        .map_err(|status| format!("post-revoke tracked-source key failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "cancelled-press source grab was not retired: focused window got no key"
    );
    let key = a.next_event();
    ensure!(
        key[0] == 2 && key[1] == 39,
        "cancelled-press source grab was not retired: focused window got {:?}",
        key.get(0..2)
    );
    ensure!(
        !b.has_pending(),
        "cancelled-press source grab owner still received a key"
    );
    Ok(())
}

/// AC-X05: Raw selections are refused with BadAccess and no side effect.
pub fn modern_selection_raw_mask_is_refused() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let (major, _, _) = session::extension_identity(&mut a, &mut server, order, b"XInputExtension")
        .ok_or("XInputExtension missing")?;
    let raw = xi2::Mask::of(xi2::ALL_DEVICES, &[15]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[raw]),
    );
    let packet = a.packet();
    let error = session::parse_error(order, &packet);
    ensure!(
        error.code == 10 && error.major == major && error.minor == 46,
        "Raw mask error was {:?}",
        (error.code, error.major, error.minor)
    );
    let cooked = xi2::Mask::of(xi2::MASTER_KEYBOARD, &[xi2::EVTYPE_KEY_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[cooked]),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(
        reply[0] == 1 && order.u16(&reply[10..12]) == 3,
        "stream did not recover after Raw rejection"
    );
    Ok(())
}

/// Extended-instance pointer routing honors `owner_events` and the grab mask
/// instead of enumerating every window subscriber.
pub fn pointer_grab_owner_events_and_mask_select_only_owner() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    // Both connections select on the same window; owner_events must still
    // restrict delivery to the grab owner.
    select_mask(
        &mut b,
        &mut server,
        order,
        window,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    a.send_and_pump(
        &mut server,
        &grab_pointer_at(
            order,
            window,
            1,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            1,
            10,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "owner_events grab failed");
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 11)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(press[0] == 4 && press[1] == 1, "owner missed ButtonPress");
    ensure!(
        !b.has_pending(),
        "owner_events hit branch delivered to a non-owner subscriber"
    );
    let outcome = server
        .finish_tracked_press(press_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.release_count == 1,
        "owner_events result {outcome:?}"
    );
    pump(&mut server);
    let release = a.next_event();
    ensure!(
        release[0] == 5 && release[1] == 1,
        "owner missed ButtonRelease"
    );
    ensure!(
        !b.has_pending(),
        "owner_events release reached a non-owner subscriber"
    );
    a.send_and_pump(&mut server, &ungrab_pointer(order));
    pump(&mut server);

    // A grab that does not select ButtonRelease delivers nothing, even when
    // the grab window has ordinary release subscribers.
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    select_mask(
        &mut b,
        &mut server,
        order,
        window,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    a.send_and_pump(
        &mut server,
        &grab_pointer_at(order, window, 0, BUTTON_PRESS as u16, 1, 1, 10),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "masked grab failed");
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 11)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(
        press[0] == 4 && press[1] == 1,
        "grab-window press did not reach the owner"
    );
    ensure!(
        !b.has_pending(),
        "grab-window branch enumerated non-owner subscribers"
    );
    let outcome = server
        .finish_tracked_press(press_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 2 && outcome.release_count == 0,
        "unselected release result {outcome:?}"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "a grab mask without ButtonRelease delivered a release"
    );
    a.send_and_pump(&mut server, &ungrab_pointer(order));
    Ok(())
}

/// A real up ends an implicit pointer grab even when its selection never
/// selected the release, so later motion follows normal hit testing.
pub fn release_without_release_mask_ends_implicit_pointer_grab() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        BUTTON_PRESS,
    );
    let b_window = map_window(
        &mut b,
        &mut server,
        order,
        0x200,
        90,
        0,
        80,
        80,
        POINTER_MOTION,
    );
    activate(&mut server, 10, 10);
    assert_eq!(
        server.inject_input(2, 10, 10, 0, 1, 10),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let press = a.next_event();
    ensure!(press[0] == 4 && press[1] == 1, "press missing");
    assert_eq!(
        server.inject_input(3, 10, 10, 0, 1, 11),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "unselected release emitted an event"
    );
    assert_eq!(
        server.inject_input(1, 100, 10, 0, 0, 12),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let motion = b.next_event();
    ensure!(
        motion[0] == 6 && order.u32(&motion[12..16]) == b_window,
        "implicit grab survived a real release without release delivery"
    );
    ensure!(!a.has_pending(), "old implicit owner still received motion");
    Ok(())
}

/// A real up ends a passive pointer grab that did not select the release.
pub fn release_without_release_mask_ends_passive_pointer_grab() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let win = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        BUTTON_PRESS,
    );
    let b_window = map_window(
        &mut b,
        &mut server,
        order,
        0x200,
        90,
        0,
        80,
        80,
        POINTER_MOTION,
    );
    activate(&mut server, 10, 10);
    a.send_and_pump(
        &mut server,
        &grab_button(order, win, 0, BUTTON_PRESS as u16, 1, 0, 1, 1),
    );
    pump(&mut server);
    assert_eq!(
        server.inject_input(2, 10, 10, 0, 1, 10),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let press = a.next_event();
    ensure!(press[0] == 4 && press[1] == 1, "passive press missing");
    assert_eq!(
        server.inject_input(3, 10, 10, 0, 1, 11),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "unselected passive release emitted an event"
    );
    assert_eq!(
        server.inject_input(1, 100, 10, 0, 0, 12),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let motion = b.next_event();
    ensure!(
        motion[0] == 6 && order.u32(&motion[12..16]) == b_window,
        "passive pointer grab survived trigger release without delivery"
    );
    ensure!(!a.has_pending(), "passive owner still received motion");
    Ok(())
}

/// A key release that has no focus target still ends its passive key grab.
pub fn key_release_without_focus_ends_passive_keyboard_grab() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let a_window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    let b_window = map_window(
        &mut b,
        &mut server,
        order,
        0x200,
        90,
        0,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    activate(&mut server, 0, 0);
    set_focus(&mut a, &mut server, order, a_window);
    pump(&mut server);
    a.send_and_pump(&mut server, &grab_key(order, a_window, 0, 38, 0, 1, 1));
    pump(&mut server);
    assert_eq!(
        server.inject_input(4, 0, 0, 38, 0, 10),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let press = a.next_event();
    ensure!(
        press[0] == 2 && press[1] == 38,
        "passive key press did not reach the owner"
    );
    b.send_and_pump(&mut server, &core_wire::set_input_focus(order, 0, 0, 0));
    pump(&mut server);
    assert_eq!(
        server.inject_input(5, 0, 0, 38, 0, 11),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "key release without focus emitted an event"
    );
    set_focus(&mut b, &mut server, order, b_window);
    pump(&mut server);
    assert_eq!(
        server.inject_input(4, 0, 0, 38, 0, 12),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let routed = b.next_event();
    ensure!(
        routed[0] == 2 && routed[1] == 38,
        "passive keyboard grab survived a real trigger release without focus"
    );
    ensure!(!a.has_pending(), "old passive owner still received the key");
    Ok(())
}

/// With no active grab, a finish pairs to the still-visible original window
/// even after pointer hit and focus moved elsewhere.
pub fn explicit_grab_released_before_finish_pairs_original_window() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    a.send_and_pump(
        &mut server,
        &grab_pointer_at(
            order,
            window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            1,
            10,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "GrabPointer failed");
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 11)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(press[0] == 4 && press[1] == 1, "grab press missing");
    a.send_and_pump(&mut server, &ungrab_pointer(order));
    pump(&mut server);
    let cover = map_window(
        &mut b,
        &mut server,
        order,
        0x200,
        10,
        10,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    pump(&mut server);
    let outcome = server
        .finish_tracked_press(press_id, 20, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.reason == 0 && outcome.release_count == 1,
        "released grab result {outcome:?}"
    );
    pump(&mut server);
    let release = a.next_event();
    ensure!(
        release[0] == 5 && order.u32(&release[12..16]) == window,
        "paired release left the original window"
    );
    ensure!(
        !b.has_pending(),
        "cover window received the original pair's release"
    );
    let _ = cover;
    Ok(())
}

/// Thaw state belongs to one grab lifetime and does not carry into a new grab.
pub fn thaw_state_does_not_leak_to_a_new_grab() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    for index in 0..4 {
        let time = 10 + index;
        a.send_and_pump(
            &mut server,
            &grab_pointer_at(
                order,
                window,
                0,
                (BUTTON_PRESS | BUTTON_RELEASE) as u16,
                0,
                1,
                time,
            ),
        );
        let reply = a.packet();
        ensure!(reply[0] == 1 && reply[1] == 0, "GrabPointer failed");
        a.send_and_pump(&mut server, &allow_events_at(order, 0, time));
        a.send_and_pump(&mut server, &ungrab_pointer_at(order, time));
        pump(&mut server);
    }
    a.send_and_pump(
        &mut server,
        &grab_pointer_at(
            order,
            window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            0,
            1,
            20,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "new GrabPointer failed");
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, 21)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "an earlier grab's thaw applied to a new synchronous grab"
    );
    a.send_and_pump(&mut server, &allow_events_at(order, 0, 20));
    pump(&mut server);
    let press = a.next_event();
    ensure!(press[0] == 4 && press[1] == 1, "new grab did not thaw");
    let outcome = server
        .finish_tracked_press(press_id, 22, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.release_count == 1,
        "new grab result {outcome:?}"
    );
    pump(&mut server);
    let release = a.next_event();
    ensure!(
        release[0] == 5 && release[1] == 1,
        "new grab release missing"
    );
    a.send_and_pump(&mut server, &ungrab_pointer(order));
    Ok(())
}

/// Every queued input keeps its own wire timestamp, and cancelling one queued
/// press leaves unrelated records and their times untouched.
pub fn queued_input_keeps_each_records_timestamp_and_cancel_is_isolated() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        POINTER_MOTION | BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    assert_eq!(
        server.inject_input(1, 11, 10, 0, 0, 11),
        xserver_core::Status::Ok
    );
    assert_eq!(
        server.inject_input(1, 12, 10, 0, 0, 12),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let first = a.next_event();
    let second = a.next_event();
    ensure!(
        first[0] == 6 && order.u32(&first[4..8]) == 11,
        "first queued motion time {:?}",
        order.u32(&first[4..8])
    );
    ensure!(
        second[0] == 6 && order.u32(&second[4..8]) == 12,
        "second queued motion time {:?}",
        order.u32(&second[4..8])
    );
    ensure!(!a.has_pending(), "extra motion delivered");
    let press_id = server
        .inject_tracked_press(2, 13, 10, 0, 1, 30)
        .map_err(|status| format!("tracked press failed: {status:?}"))?;
    assert_eq!(
        server.inject_input(1, 14, 10, 0, 0, 31),
        xserver_core::Status::Ok
    );
    let outcome = server
        .finish_tracked_press(press_id, 99, 2)
        .map_err(|status| format!("mode 2 failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 1 && outcome.release_count == 0,
        "queued cancel result {outcome:?}"
    );
    pump(&mut server);
    let motion = a.next_event();
    ensure!(
        motion[0] == 6 && order.u32(&motion[4..8]) == 31,
        "unrelated queued motion time changed: {:?}",
        order.u32(&motion[4..8])
    );
    ensure!(
        !a.has_pending(),
        "cancelled queued press or another record was delivered"
    );
    Ok(())
}

/// Recreating a window under the same XID changes its generation and cancels
/// the old press proof while preserving another held control and the FIFO.
pub fn pairing_failures_recreated_same_xid_keeps_other_state_and_expires_old_credential(
) -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    map_window(
        &mut b,
        &mut server,
        order,
        0x200,
        90,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION,
    );
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    assert_eq!(
        server.inject_input(2, 100, 10, 0, 1, 20),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let held = b.next_event();
    ensure!(held[0] == 4 && held[1] == 1, "other held press missing");
    let press_id = server
        .inject_tracked_press(4, 10, 10, 38, 0, 21)
        .map_err(|status| format!("tracked key failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(press[0] == 2 && press[1] == 38, "tracked key press missing");
    a.send_and_pump(&mut server, &core_wire::destroy_window(order, window));
    pump(&mut server);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    pump(&mut server);
    assert_eq!(
        server.inject_input(1, 101, 10, 0, 0, 22),
        xserver_core::Status::Ok
    );
    let outcome = server
        .finish_tracked_press(press_id, 23, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 3 && outcome.release_count == 0,
        "same-XID recreation result {outcome:?}"
    );
    pump(&mut server);
    let motion = b.next_event();
    ensure!(
        motion[0] == 6 && order.u32(&motion[4..8]) == 22,
        "unrelated FIFO motion was lost or retimed"
    );
    assert_eq!(
        server.inject_input(3, 100, 10, 0, 1, 24),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let released = b.next_event();
    ensure!(
        released[0] == 5 && released[1] == 1,
        "other held button was not preserved"
    );
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    let new_press = server
        .inject_tracked_press(4, 10, 10, 38, 0, 25)
        .map_err(|status| format!("new tracked key failed: {status:?}"))?;
    pump(&mut server);
    let fresh = a.next_event();
    ensure!(
        fresh[0] == 2 && fresh[1] == 38,
        "new same-code press missing"
    );
    match server.finish_tracked_press(press_id, 26, 1) {
        Err(xserver_core::Status::NotFound) => {}
        other => return Err(format!("old credential did not expire: {other:?}")),
    }
    let outcome = server
        .finish_tracked_press(new_press, 27, 1)
        .map_err(|status| format!("new finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.release_count == 1,
        "new press result {outcome:?}"
    );
    pump(&mut server);
    let release = a.next_event();
    ensure!(
        release[0] == 3 && release[1] == 38,
        "new paired key release missing"
    );
    Ok(())
}

/// A disconnect invalidates the press proof while another connection's held
/// control and queued FIFO record survive.
pub fn pairing_failures_disconnect_cancels_and_expires_old_credential() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    map_window(
        &mut b,
        &mut server,
        order,
        0x200,
        90,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION,
    );
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    assert_eq!(
        server.inject_input(2, 100, 10, 0, 1, 20),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let held = b.next_event();
    ensure!(held[0] == 4 && held[1] == 1, "other held press missing");
    let press_id = server
        .inject_tracked_press(4, 10, 10, 38, 0, 21)
        .map_err(|status| format!("tracked key failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(press[0] == 2 && press[1] == 38, "tracked key press missing");
    drop(a);
    pump(&mut server);
    assert_eq!(
        server.inject_input(1, 101, 10, 0, 0, 22),
        xserver_core::Status::Ok
    );
    let outcome = server
        .finish_tracked_press(press_id, 23, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 3 && outcome.release_count == 0,
        "disconnect result {outcome:?}"
    );
    pump(&mut server);
    let motion = b.next_event();
    ensure!(
        motion[0] == 6 && order.u32(&motion[4..8]) == 22,
        "unrelated FIFO motion was lost after disconnect cancel"
    );
    assert_eq!(
        server.inject_input(3, 100, 10, 0, 1, 24),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let released = b.next_event();
    ensure!(
        released[0] == 5 && released[1] == 1,
        "other held button was not preserved after disconnect"
    );
    match server.finish_tracked_press(press_id, 25, 1) {
        Err(xserver_core::Status::NotFound) => {}
        other => return Err(format!("cancelled credential did not expire: {other:?}")),
    }
    Ok(())
}

/// Withdrawing the release subscription without an active grab cancels the
/// press proof; another held control and later new press remain usable.
pub fn pairing_failures_withdrawn_release_subscription_cancels() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(false);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    map_window(
        &mut b,
        &mut server,
        order,
        0x200,
        90,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    assert_eq!(
        server.inject_input(2, 100, 10, 0, 1, 20),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let held = b.next_event();
    ensure!(held[0] == 4 && held[1] == 1, "other held press missing");
    let press_id = server
        .inject_tracked_press(4, 10, 10, 38, 0, 21)
        .map_err(|status| format!("tracked key failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(press[0] == 2 && press[1] == 38, "tracked key press missing");
    select_mask(&mut a, &mut server, order, window, KEY_PRESS);
    pump(&mut server);
    let outcome = server
        .finish_tracked_press(press_id, 22, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 3 && outcome.release_count == 0,
        "withdrawn subscription result {outcome:?}"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "withdrawn subscription emitted a release"
    );
    assert_eq!(
        server.inject_input(3, 100, 10, 0, 1, 24),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let released = b.next_event();
    ensure!(
        released[0] == 5 && released[1] == 1,
        "other held button was not preserved after subscription withdrawal"
    );
    select_mask(&mut a, &mut server, order, window, KEY_PRESS | KEY_RELEASE);
    pump(&mut server);
    let next = server
        .inject_tracked_press(4, 10, 10, 38, 0, 25)
        .map_err(|status| format!("next tracked key failed: {status:?}"))?;
    pump(&mut server);
    let fresh = a.next_event();
    ensure!(
        fresh[0] == 2 && fresh[1] == 38,
        "next same-code press missing"
    );
    match server.finish_tracked_press(press_id, 26, 1) {
        Err(xserver_core::Status::NotFound) => {}
        other => return Err(format!("old credential did not expire: {other:?}")),
    }
    let outcome = server
        .finish_tracked_press(next, 27, 1)
        .map_err(|status| format!("next finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.release_count == 1,
        "next press result {outcome:?}"
    );
    Ok(())
}

/// The modern XI2 profile exposes scroll/touch classes and real passive-grab,
/// allow-events, selection-readback and revocation behavior beyond a version
/// string.
pub fn modern_xi2_advertises_scroll_touch_and_handles_selection_and_passive_grab(
) -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    activate(&mut server, 10, 10);
    let (major, _, _) = session::extension_identity(&mut a, &mut server, order, b"XInputExtension")
        .ok_or("XInputExtension missing")?;
    let version = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(
        version[0] == 1 && order.u16(&version[10..12]) == 3,
        "modern XI2 did not negotiate 2.3"
    );
    let device = a.roundtrip_reply(
        &mut server,
        &xi2::query_device(order, major, xi2::MASTER_POINTER),
    );
    let parsed = xi2::parse_query_device(order, &device)?;
    let pointer = parsed
        .infos
        .iter()
        .find(|info| info.deviceid == xi2::MASTER_POINTER)
        .ok_or("master pointer missing")?;
    ensure!(
        pointer.classes.iter().any(|(kind, _)| *kind == 3)
            && pointer.classes.iter().any(|(kind, _)| *kind == 8)
            && pointer
                .classes
                .iter()
                .filter(|(kind, _)| *kind == 2)
                .count()
                >= 4,
        "modern pointer classes lack scroll/touch/valuators: {:?}",
        pointer.classes
    );
    let cooked = xi2::Mask::of(
        xi2::MASTER_KEYBOARD,
        &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE],
    );
    let hierarchy = xi2::Mask::of(xi2::ALL_DEVICES, &[11]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[cooked.clone(), hierarchy]),
    );
    a.send_and_pump(&mut server, &xi2::get_selected_events(order, major, window));
    let error = a.packet();
    ensure!(
        error[0] == 0 && error[1] == 1,
        "XIGetSelectedEvents did not fail with BadRequest: {:?}",
        error.get(0..2)
    );
    // Register a synchronous passive key grab and exercise AllowEvents.
    let grab = xi2::passive_grab_device(
        order,
        major,
        0,
        window,
        0,
        38,
        xi2::MASTER_KEYBOARD,
        1,
        0,
        1,
        false,
        &cooked.words,
        &[0],
    );
    a.send_and_pump(&mut server, &grab);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "XIPassiveGrabDevice reply was {:?}",
        (reply.get(8..10), reply.get(36))
    );
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    assert_eq!(
        server.inject_input(4, 10, 10, 38, 0, 10),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let bytes = a.generic_event();
    let record = xi2::parse_record(order, &bytes)?;
    ensure!(
        record.evtype == xi2::EVTYPE_KEY_PRESS && record.detail == 38,
        "passive XI2 grab did not deliver KeyPress"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major, 10, xi2::MASTER_KEYBOARD, 0, 0, 0),
    );
    pump(&mut server);
    assert_eq!(
        server.inject_input(5, 10, 10, 38, 0, 11),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let bytes = a.generic_event();
    let record = xi2::parse_record(order, &bytes)?;
    ensure!(
        record.evtype == xi2::EVTYPE_KEY_RELEASE && record.detail == 38,
        "passive XI2 release was not delivered through the grab"
    );
    // A second connection's active grab replaces the first; DEACTIVATE clears
    // the replacement so the first can acquire again after activation.
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(
            order,
            major,
            window,
            xi2::MASTER_POINTER,
            false,
            &cooked.words,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "XI2 grab failed");
    assert_eq!(
        server.inject_input(7, 0, 0, 0, 0, 12),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    assert_eq!(
        server.inject_input(6, 10, 10, 0, 0, 13),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(
            order,
            major,
            window,
            xi2::MASTER_POINTER,
            false,
            &cooked.words,
        ),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "XI2 grab survived seat revocation: status {}",
        reply.get(1).copied().unwrap_or(255)
    );
    Ok(())
}

/// TC-X05: each granted slave reports its wire type, classes, and role name
/// with the same decimal device ID.
pub fn authorized_slaves_report_role_names_with_same_id() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut client = Client::connect(&mut server, order);
    let (major, _, _) =
        session::extension_identity(&mut client, &mut server, order, b"XInputExtension")
            .ok_or("XInputExtension missing")?;
    let reply = client.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 2 && order.u16(&reply[10..12]) == 3,
        "modern XI2 version did not negotiate 2.3"
    );
    activate(&mut server, 10, 10);
    for (device, capabilities) in [(4u32, 1u32 | 8 | 16), (5, 2), (6, 4)] {
        server
            .submit_host_input(
                10,
                device,
                20 + u64::from(device),
                0,
                0,
                capabilities,
                0,
                0,
                None,
            )
            .map_err(|status| format!("grant slave {device} failed: {status:?}"))?;
    }
    let reply = client.roundtrip(
        &mut server,
        &xi2::query_device(order, major, xi2::ALL_DEVICES),
    );
    let parsed = xi2::parse_query_device(order, &reply)?;
    // XI2 use values: 3 = SlavePointer, 4 = SlaveKeyboard. Pointer and
    // direct-touch slaves share SlavePointer, so the class set separates them.
    for (device, device_use, attachment, expected_name, expected_classes) in [
        (
            4u16,
            3u16,
            xi2::MASTER_POINTER,
            "host pointer 4",
            &[1u16, 2, 2, 2, 2, 3, 3][..],
        ),
        (5, 4, xi2::MASTER_KEYBOARD, "host keyboard 5", &[0u16][..]),
        (6, 3, xi2::MASTER_POINTER, "host touch 6", &[2u16, 2, 8][..]),
    ] {
        let info = parsed
            .infos
            .iter()
            .find(|info| info.deviceid == device)
            .ok_or_else(|| format!("granted slave {device} missing from XIQueryDevice"))?;
        ensure!(
            info.device_use == device_use,
            "slave {device} wire use {}, want {device_use}",
            info.device_use
        );
        ensure!(
            info.attachment == attachment,
            "slave {device} attachment {}, want {attachment}",
            info.attachment
        );
        ensure!(
            info.name == expected_name,
            "slave {device} name {:?}, want {expected_name:?}",
            info.name
        );
        let mut actual_classes: Vec<u16> = info.classes.iter().map(|(kind, _)| *kind).collect();
        actual_classes.sort_unstable();
        ensure!(
            actual_classes.as_slice() == expected_classes,
            "slave {device} classes {:?}, want {expected_classes:?}",
            info.classes
        );
    }
    ensure!(
        parsed
            .infos
            .iter()
            .all(|info| !info.name.starts_with("X05 ")),
        "slave names still carry the old X05 prefix"
    );
    Ok(())
}

/// TC-X05-PAIR (extension records): one connection selecting the authorized
/// slave, master XI2 and core receives both cooked XI2 views and no core copy.
pub fn authorized_keyboard_slave_press_releases_slave_and_master_views() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let _b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    let (major, _, _) = session::extension_identity(&mut a, &mut server, order, b"XInputExtension")
        .ok_or("XInputExtension missing")?;
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 2 && order.u16(&reply[10..12]) == 3,
        "modern XI2 version did not negotiate 2.3"
    );
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    let reply = a.roundtrip(
        &mut server,
        &xi2::query_device(order, major, xi2::ALL_DEVICES),
    );
    let parsed = xi2::parse_query_device(order, &reply)?;
    ensure!(parsed.infos.len() == 3, "slave device not reported");
    let slave = parsed
        .infos
        .iter()
        .find(|info| info.deviceid == 4)
        .ok_or("authorized slave missing from XIQueryDevice")?;
    ensure!(
        slave.name == "host keyboard 4",
        "unexpected slave name {:?}",
        slave.name
    );
    let masks = [
        xi2::Mask::of(4, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]),
        xi2::Mask::of(
            xi2::MASTER_KEYBOARD,
            &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE],
        ),
    ];
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &masks),
    );
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    let press_id = server
        .submit_host_input(4, 4, 30, 0, 0, 38, 0, 0, Some(0))
        .map_err(|status| format!("tracked slave key press failed: {status:?}"))?
        .ok_or("tracked slave key press returned no credential")?;
    pump(&mut server);
    let mut devices = Vec::new();
    for _ in 0..2 {
        let bytes = a.generic_event();
        let record = xi2::parse_record(order, &bytes)?;
        ensure!(
            record.evtype == xi2::EVTYPE_KEY_PRESS && record.detail == 38 && record.sourceid == 4,
            "unexpected slave press record {record:?}"
        );
        devices.push(record.deviceid);
    }
    devices.sort();
    ensure!(devices == vec![3, 4], "cooked views {devices:?}");
    ensure!(
        !a.has_pending(),
        "master XI2 delivery also produced a core press copy"
    );
    let outcome = server
        .finish_tracked_press(press_id, 40, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.reason == 0 && outcome.release_count == 2,
        "paired slave result {outcome:?}"
    );
    pump(&mut server);
    let mut devices = Vec::new();
    for _ in 0..2 {
        let bytes = a.generic_event();
        let record = xi2::parse_record(order, &bytes)?;
        ensure!(
            record.evtype == xi2::EVTYPE_KEY_RELEASE && record.detail == 38 && record.sourceid == 4,
            "unexpected slave release record {record:?}"
        );
        devices.push(record.deviceid);
    }
    devices.sort();
    ensure!(devices == vec![3, 4], "release views {devices:?}");
    ensure!(
        !a.has_pending(),
        "paired release produced an extra core event"
    );
    server
        .submit_host_input(11, 4, 50, 0, 0, 0, 0, 0, None)
        .map_err(|status| format!("revoke failed: {status:?}"))?;
    let reply = a.roundtrip(
        &mut server,
        &xi2::query_device(order, major, xi2::ALL_DEVICES),
    );
    let parsed = xi2::parse_query_device(order, &reply)?;
    ensure!(
        parsed.infos.len() == 2 && parsed.infos.iter().all(|info| info.deviceid != 4),
        "revoked slave remained queryable"
    );
    Ok(())
}

/// TC-X05-PAIR extension records: without a master XI2 release selection the
/// master path falls back to core, while the authorized slave view still
/// pairs through its own XI2 selection.
pub fn slave_key_press_falls_back_to_core_for_master_view() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x310,
        0,
        0,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    let (major, _, _) = session::extension_identity(&mut a, &mut server, order, b"XInputExtension")
        .ok_or("XInputExtension missing")?;
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(
        reply[0] == 1 && order.u16(&reply[10..12]) == 3,
        "modern XI2 version did not negotiate 2.3"
    );
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    let mask = xi2::Mask::of(4, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[mask]),
    );
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    let press_id = server
        .submit_host_input(4, 4, 30, 0, 0, 38, 0, 0, Some(0))
        .map_err(|status| format!("tracked slave key press failed: {status:?}"))?
        .ok_or("tracked slave key press returned no credential")?;
    pump(&mut server);
    let slave = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        slave.evtype == xi2::EVTYPE_KEY_PRESS
            && slave.deviceid == 4
            && slave.sourceid == 4
            && slave.detail == 38,
        "unexpected slave press {slave:?}"
    );
    let core = a.next_event();
    ensure!(
        core[0] == 2 && core[1] == 38,
        "expected core key press fallback, got {:?}",
        &core[..8]
    );
    ensure!(!a.has_pending(), "extra event after press views");
    let outcome = server
        .finish_tracked_press(press_id, 40, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.reason == 0 && outcome.release_count == 2,
        "paired core fallback result {outcome:?}"
    );
    pump(&mut server);
    let slave = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        slave.evtype == xi2::EVTYPE_KEY_RELEASE
            && slave.deviceid == 4
            && slave.sourceid == 4
            && slave.detail == 38,
        "unexpected slave release {slave:?}"
    );
    let core = a.next_event();
    ensure!(
        core[0] == 3 && core[1] == 38,
        "expected core key release fallback, got {:?}",
        &core[..8]
    );
    ensure!(!a.has_pending(), "extra event after release views");
    Ok(())
}

/// TC-X05-PAIR extension records: every selected cooked receiver is released,
/// and losing one receiver cancels the whole finish without partial delivery.
pub fn paired_release_covers_every_receiver_or_none() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x320, 0, 0, 80, 80, 0);
    let (major_a, _, _) =
        session::extension_identity(&mut a, &mut server, order, b"XInputExtension")
            .ok_or("XInputExtension missing for A")?;
    let (major_b, _, _) =
        session::extension_identity(&mut b, &mut server, order, b"XInputExtension")
            .ok_or("XInputExtension missing for B")?;
    for (client, major) in [(&mut a, major_a), (&mut b, major_b)] {
        let reply = client.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
        ensure!(
            reply[0] == 1 && order.u16(&reply[10..12]) == 3,
            "XI2 2.3 negotiation failed"
        );
    }
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    let masks = [
        xi2::Mask::of(4, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]),
        xi2::Mask::of(
            xi2::MASTER_KEYBOARD,
            &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE],
        ),
    ];
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_a, window, &masks),
    );
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &masks),
    );
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);

    let press_id = server
        .submit_host_input(4, 4, 30, 0, 0, 38, 0, 0, Some(0))
        .map_err(|status| format!("tracked slave key press failed: {status:?}"))?
        .ok_or("tracked slave key press returned no credential")?;
    pump(&mut server);
    for (client, label) in [(&mut a, "A"), (&mut b, "B")] {
        let mut devices = Vec::new();
        for _ in 0..2 {
            let record = xi2::parse_record(order, &client.generic_event())?;
            ensure!(
                record.evtype == xi2::EVTYPE_KEY_PRESS && record.detail == 38,
                "{label} press {record:?}"
            );
            devices.push(record.deviceid);
        }
        devices.sort();
        ensure!(devices == vec![3, 4], "{label} press views {devices:?}");
        ensure!(!client.has_pending(), "{label} had extra press events");
    }
    let outcome = server
        .finish_tracked_press(press_id, 40, 1)
        .map_err(|status| format!("finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.reason == 0 && outcome.release_count == 4,
        "paired result {outcome:?}"
    );
    pump(&mut server);
    for (client, label) in [(&mut a, "A"), (&mut b, "B")] {
        let mut devices = Vec::new();
        for _ in 0..2 {
            let record = xi2::parse_record(order, &client.generic_event())?;
            ensure!(
                record.evtype == xi2::EVTYPE_KEY_RELEASE && record.detail == 38,
                "{label} release {record:?}"
            );
            devices.push(record.deviceid);
        }
        devices.sort();
        ensure!(devices == vec![3, 4], "{label} release views {devices:?}");
        ensure!(!client.has_pending(), "{label} had extra release events");
    }

    let press_id = server
        .submit_host_input(4, 4, 50, 0, 0, 38, 0, 0, Some(0))
        .map_err(|status| format!("second tracked slave key press failed: {status:?}"))?
        .ok_or("second tracked slave key press returned no credential")?;
    pump(&mut server);
    for (client, label) in [(&mut a, "A"), (&mut b, "B")] {
        for _ in 0..2 {
            let record = xi2::parse_record(order, &client.generic_event())?;
            ensure!(
                record.evtype == xi2::EVTYPE_KEY_PRESS && record.detail == 38,
                "{label} second press {record:?}"
            );
        }
        ensure!(!client.has_pending(), "{label} extra second press event");
    }
    drop(b);
    pump(&mut server);
    let outcome = server
        .finish_tracked_press(press_id, 60, 1)
        .map_err(|status| format!("second finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 2 && outcome.reason == 3 && outcome.release_count == 0,
        "cancelled paired result {outcome:?}"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "cancelled finish delivered a partial release"
    );
    Ok(())
}

/// C-X05-XKB: ordinary key and button views carry the state before the
/// transaction commits; the release view still carries the held modifier.
pub fn host_key_events_report_pre_change_modifier_state() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x330, 0, 0, 80, 80, 0);
    let (major, _, _) = session::extension_identity(&mut a, &mut server, order, b"XInputExtension")
        .ok_or("XInputExtension missing")?;
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(
        reply[0] == 1 && order.u16(&reply[10..12]) == 3,
        "modern XI2 version did not negotiate 2.3"
    );
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    let masks = [
        xi2::Mask::of(4, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]),
        xi2::Mask::of(
            xi2::MASTER_KEYBOARD,
            &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE],
        ),
    ];
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &masks),
    );
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(4, 4, 30, 0, 0, 50, 0, 0, None)
        .map_err(|status| format!("slave shift press failed: {status:?}"))?;
    pump(&mut server);
    for _ in 0..2 {
        let record = xi2::parse_record(order, &a.generic_event())?;
        ensure!(
            record.evtype == xi2::EVTYPE_KEY_PRESS && record.detail == 50 && record.sourceid == 4,
            "unexpected shift press {record:?}"
        );
        ensure!(
            order.u32(&record.raw[72..76]) == 0,
            "shift press carried post-transition modifiers"
        );
    }
    ensure!(!a.has_pending(), "extra shift press view");
    server
        .submit_host_input(5, 4, 40, 0, 0, 50, 0, 0, None)
        .map_err(|status| format!("slave shift release failed: {status:?}"))?;
    pump(&mut server);
    for _ in 0..2 {
        let record = xi2::parse_record(order, &a.generic_event())?;
        ensure!(
            record.evtype == xi2::EVTYPE_KEY_RELEASE && record.detail == 50 && record.sourceid == 4,
            "unexpected shift release {record:?}"
        );
        ensure!(
            order.u32(&record.raw[72..76]) & 1 == 1,
            "shift release dropped the held modifier before encoding"
        );
    }
    ensure!(!a.has_pending(), "extra shift release view");
    Ok(())
}

pub fn touch_selection_admission_gates_versions_and_mask_pairs() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut client = Client::connect(&mut server, order);
    let window = map_window(&mut client, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let (major, _, _) =
        session::extension_identity(&mut client, &mut server, order, b"XInputExtension")
            .ok_or("XInputExtension missing")?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
        ],
    );
    for version in [None, Some((2, 0)), Some((2, 1))] {
        if let Some((major_version, minor_version)) = version {
            let reply = client.roundtrip_reply(
                &mut server,
                &xi2::query_version(order, major, major_version, minor_version),
            );
            ensure!(
                reply[0] == 1 && order.u16(&reply[10..12]) == minor_version,
                "version negotiation failed: {:?}",
                reply.get(0..12)
            );
        }
        client.send_and_pump(
            &mut server,
            &xi2::select_events(order, major, window, &[full.clone()]),
        );
        let error = session::parse_error(order, &client.packet());
        ensure!(
            error.code == 10 && error.major == major && error.minor == 46,
            "touch selection version gate was {:?}",
            (error.code, error.major, error.minor)
        );
    }
    let bad_masks = [
        (
            "missing update",
            xi2::Mask::of(6, &[xi2::EVTYPE_TOUCH_BEGIN, xi2::EVTYPE_TOUCH_END]),
        ),
        ("only update", xi2::Mask::of(6, &[xi2::EVTYPE_TOUCH_UPDATE])),
        (
            "only ownership",
            xi2::Mask::of(6, &[xi2::EVTYPE_TOUCH_OWNERSHIP]),
        ),
        (
            "ownership without update",
            xi2::Mask::of(
                6,
                &[
                    xi2::EVTYPE_TOUCH_BEGIN,
                    xi2::EVTYPE_TOUCH_END,
                    xi2::EVTYPE_TOUCH_OWNERSHIP,
                ],
            ),
        ),
    ];
    for (major_version, minor_version) in [(2, 2), (2, 3)] {
        let reply = client.roundtrip_reply(
            &mut server,
            &xi2::query_version(order, major, major_version, minor_version),
        );
        ensure!(
            reply[0] == 1 && order.u16(&reply[10..12]) == minor_version,
            "{minor_version} negotiation failed"
        );
        client.send_and_pump(
            &mut server,
            &xi2::select_events(order, major, window, &[full.clone()]),
        );
        let reply = client.roundtrip_reply(&mut server, &xi2::query_version(order, major, 2, 3));
        ensure!(
            reply[0] == 1 && reply[1] == 0,
            "{minor_version} valid touch selection failed: {:?}",
            reply.get(0..2)
        );
        for (label, mask) in &bad_masks {
            client.send_and_pump(
                &mut server,
                &xi2::select_events(order, major, window, &[mask.clone()]),
            );
            let error = session::parse_error(order, &client.packet());
            ensure!(
                error.code == 2 && error.major == major && error.minor == 46,
                "{minor_version} {label} touch mask error was {:?}",
                (error.code, error.major, error.minor)
            );
        }
    }
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    pump(&mut server);
    let record = xi2::parse_record(order, &client.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_TOUCH_BEGIN
            && record.deviceid == 6
            && record.sourceid == 6
            && record.detail == 1
            && record.event == window,
        "unexpected touch begin record {record:?}"
    );
    ensure!(!client.has_pending(), "extra touch begin event");
    server
        .submit_host_input(9, 6, 40, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch end failed: {status:?}"))?;
    pump(&mut server);
    let record = xi2::parse_record(order, &client.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_TOUCH_END
            && record.deviceid == 6
            && record.sourceid == 6
            && record.detail == 1,
        "unexpected touch end record {record:?}"
    );
    Ok(())
}

/// A low-version connection is rejected for a mask that mixes plain and touch
/// bits as a whole request; its earlier plain selection still delivers, and no
/// touch event class reaches it until a 2.2/2.3 selection is accepted.
pub fn touch_selection_admission_rejects_mixed_masks_and_keeps_plain_selection(
) -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut client = Client::connect(&mut server, order);
    let window = map_window(&mut client, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let (major, _, _) =
        session::extension_identity(&mut client, &mut server, order, b"XInputExtension")
            .ok_or("XInputExtension missing")?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    pump(&mut server);
    let buttons = xi2::Mask::of(4, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    let press_only = xi2::Mask::of(4, &[xi2::EVTYPE_BUTTON_PRESS]);
    let touch = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
        ],
    );
    let mut touch_id = 1u32;
    // A legal plain selection is installed before any version is negotiated,
    // which is the state an older client would hold.
    client.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[buttons.clone()]),
    );
    let reply = client.roundtrip_reply(&mut server, &xi2::get_client_pointer(order, major, window));
    ensure!(
        reply[0] == 1,
        "plain button selection failed: {:?}",
        reply.get(0..4)
    );
    for version in [None, Some((2, 0)), Some((2, 1))] {
        if let Some((major_version, minor_version)) = version {
            let reply = client.roundtrip_reply(
                &mut server,
                &xi2::query_version(order, major, major_version, minor_version),
            );
            ensure!(
                reply[0] == 1 && order.u16(&reply[10..12]) == minor_version,
                "version negotiation failed: {:?}",
                reply.get(0..12)
            );
        }
        // A get_client_pointer reply is guaranteed, so a request that the
        // server accepts is visible instead of hanging on a void request.
        // The ordinary submask is narrower than the installed selection: a
        // server that applies it before rejecting the touch mask drops the
        // release bit and fails the release assertion below.
        client.send_and_pump(
            &mut server,
            &xi2::select_events(order, major, window, &[press_only.clone(), touch.clone()]),
        );
        client.send_and_pump(&mut server, &xi2::get_client_pointer(order, major, window));
        let first = client.packet();
        if first[0] == 0 {
            let error = session::parse_error(order, &first);
            ensure!(
                error.code == 10 && error.major == major && error.minor == 46,
                "mixed touch mask error was {:?}",
                (error.code, error.major, error.minor)
            );
            let reply = client.packet();
            ensure!(
                reply[0] == 1,
                "reply missing after rejected mixed touch selection: {:?}",
                reply.get(0..4)
            );
        } else {
            return Err(format!(
                "low-version mixed touch mask was accepted (packet {first:?})"
            ));
        }
        server
            .submit_host_input(2, 4, 30, 10, 10, 1, 0, 0, None)
            .map_err(|status| format!("button press failed: {status:?}"))?;
        pump(&mut server);
        let record = xi2::parse_record(order, &client.generic_event())?;
        ensure!(
            record.evtype == xi2::EVTYPE_BUTTON_PRESS && record.deviceid == 4 && record.detail == 1,
            "rejected mixed mask lost the plain button selection: {record:?}"
        );
        server
            .submit_host_input(3, 4, 31, 10, 10, 1, 0, 0, None)
            .map_err(|status| format!("button release failed: {status:?}"))?;
        pump(&mut server);
        ensure!(
            client.has_pending(),
            "rejected mixed mask lost the plain button release: no event"
        );
        let record = xi2::parse_record(order, &client.generic_event())?;
        ensure!(
            record.evtype == xi2::EVTYPE_BUTTON_RELEASE
                && record.deviceid == 4
                && record.detail == 1,
            "rejected mixed mask lost the plain button release: {record:?}"
        );
        let rejected_id = touch_id;
        touch_id += 1;
        server
            .submit_host_input(7, 6, 32, 10, 10, rejected_id, 0, 0, None)
            .map_err(|status| format!("touch begin failed: {status:?}"))?;
        pump(&mut server);
        server
            .submit_host_input(8, 6, 33, 11, 11, rejected_id, 0, 0, None)
            .map_err(|status| format!("touch update failed: {status:?}"))?;
        pump(&mut server);
        server
            .submit_host_input(9, 6, 34, 12, 12, rejected_id, 0, 0, None)
            .map_err(|status| format!("touch end failed: {status:?}"))?;
        pump(&mut server);
        ensure!(
            !client.has_pending(),
            "low-version mixed mask delivered a touch event"
        );
        // All four cooked touch bits, including TouchOwnership alone, are
        // refused as a whole request on a low-version connection.
        client.send_and_pump(
            &mut server,
            &xi2::select_events(
                order,
                major,
                window,
                &[xi2::Mask::of(6, &[xi2::EVTYPE_TOUCH_OWNERSHIP])],
            ),
        );
        client.send_and_pump(&mut server, &xi2::get_client_pointer(order, major, window));
        let first = client.packet();
        let error = session::parse_error(order, &first);
        ensure!(
            error.code == 10 && error.major == major && error.minor == 46,
            "low-version ownership selection error was {:?}",
            (error.code, error.major, error.minor)
        );
        let reply = client.packet();
        ensure!(
            reply[0] == 1,
            "reply missing after rejected ownership selection: {:?}",
            reply.get(0..4)
        );
    }
    for (major_version, minor_version) in [(2, 2), (2, 3)] {
        let reply = client.roundtrip_reply(
            &mut server,
            &xi2::query_version(order, major, major_version, minor_version),
        );
        ensure!(
            reply[0] == 1 && order.u16(&reply[10..12]) == minor_version,
            "{} negotiation failed: {:?}",
            minor_version,
            reply.get(0..12)
        );
        client.send_and_pump(
            &mut server,
            &xi2::select_events(order, major, window, &[buttons.clone(), touch.clone()]),
        );
        client.send_and_pump(&mut server, &xi2::get_client_pointer(order, major, window));
        let packet = client.packet();
        ensure!(
            packet[0] == 1,
            "{} mixed touch selection failed: {:?}",
            minor_version,
            packet.get(0..4)
        );
        let accepted_id = touch_id;
        touch_id += 1;
        server
            .submit_host_input(7, 6, 40, 10, 10, accepted_id, 0, 0, None)
            .map_err(|status| format!("touch begin failed: {status:?}"))?;
        pump(&mut server);
        let record = xi2::parse_record(order, &client.generic_event())?;
        ensure!(
            record.evtype == xi2::EVTYPE_TOUCH_BEGIN
                && record.deviceid == 6
                && record.detail == accepted_id,
            "{} valid mixed selection missed touch begin: {record:?}",
            minor_version
        );
        server
            .submit_host_input(8, 6, 41, 11, 11, accepted_id, 0, 0, None)
            .map_err(|status| format!("touch update failed: {status:?}"))?;
        pump(&mut server);
        let record = xi2::parse_record(order, &client.generic_event())?;
        ensure!(
            record.evtype == xi2::EVTYPE_TOUCH_UPDATE
                && record.deviceid == 6
                && record.detail == accepted_id,
            "{} valid mixed selection missed touch update: {record:?}",
            minor_version
        );
        server
            .submit_host_input(9, 6, 42, 12, 12, accepted_id, 0, 0, None)
            .map_err(|status| format!("touch end failed: {status:?}"))?;
        pump(&mut server);
        let record = xi2::parse_record(order, &client.generic_event())?;
        ensure!(
            record.evtype == xi2::EVTYPE_TOUCH_END
                && record.deviceid == 6
                && record.detail == accepted_id,
            "{} valid mixed selection missed touch end: {record:?}",
            minor_version
        );
        ensure!(!client.has_pending(), "{} extra touch event", minor_version);
    }
    Ok(())
}

/// Cross-protocol arbitration on the same master: a core pointer or keyboard
/// grab rejects a competing XI2 master grab and vice versa, the original grab
/// keeps delivering, and a slave with its own grab suppresses the master view
/// instead of borrowing it.
pub fn cross_protocol_master_grab_arbitration_and_slave_view_routing() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let mut c = Client::connect(&mut server, order);
    let a_window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        KEY_PRESS | KEY_RELEASE,
    );
    let b_window = map_window(&mut b, &mut server, order, 0x400, 100, 100, 60, 60, 0);
    map_window(
        &mut c,
        &mut server,
        order,
        0x500,
        0,
        0,
        16,
        16,
        POINTER_MOTION,
    );
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    let major_c = negotiate_xi2(&mut c, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer slave failed: {status:?}"))?;
    server
        .submit_host_input(10, 6, 21, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    pump(&mut server);

    let motion_mask = xi2::Mask::of(2, &[xi2::EVTYPE_MOTION]);
    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]);

    // Independent devices can be grabbed at the same time.
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, a_window, 4, false, &motion_mask.words),
    );
    let slave_grab = a.packet();
    ensure!(
        slave_grab[0] == 1 && slave_grab[8] == 0,
        "independent slave grab failed: {:?}",
        slave_grab.get(0..12)
    );
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_b, b_window, 3, false, &key_mask.words),
    );
    let master_keyboard_grab = b.packet();
    ensure!(
        master_keyboard_grab[0] == 1 && master_keyboard_grab[8] == 0,
        "independent master keyboard grab failed: {:?}",
        master_keyboard_grab.get(0..12)
    );
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 4));
    b.send_and_pump(&mut server, &xi2::ungrab_device(order, major_b, 3));

    // A core pointer grab rejects a competing XI2 master pointer grab; the
    // original grab keeps receiving and the rejector gets nothing.
    a.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            a_window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION) as u16,
            1,
            1,
        ),
    );
    let reply = a.packet();
    ensure!(reply[0] == 1 && reply[1] == 0, "core pointer grab failed");
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_b, b_window, 2, false, &motion_mask.words),
    );
    let rejected = b.packet();
    ensure!(
        rejected[0] == 1 && rejected[8] == 1,
        "XI2 master grab did not reject a live core pointer grab: {:?}",
        rejected.get(0..12)
    );
    server
        .submit_host_input(1, 4, 30, 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("motion failed: {status:?}"))?;
    pump(&mut server);
    let motion = a.next_event();
    ensure!(
        motion[0] == 6,
        "core grab owner missed motion: {:?}",
        motion.get(0..4)
    );
    ensure!(
        !b.has_pending(),
        "rejected XI2 master grab owner received motion"
    );
    a.send_and_pump(&mut server, &ungrab_pointer(order));
    pump(&mut server);
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_b, b_window, 2, false, &motion_mask.words),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "XI2 master grab did not succeed after core ungrab: {:?}",
        reply.get(0..12)
    );
    server
        .submit_host_input(1, 4, 31, 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("motion failed: {status:?}"))?;
    pump(&mut server);
    let record = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_MOTION && record.deviceid == 2 && record.sourceid == 4,
        "XI2 master grab owner missed motion: {record:?}"
    );
    ensure!(
        !a.has_pending(),
        "ungrabbed core grab owner received motion"
    );
    b.send_and_pump(&mut server, &xi2::ungrab_device(order, major_b, 2));

    // The reverse order rejects the core grab: XI2 master grab first, then a
    // core pointer grab is answered with AlreadyGrabbed.
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_b, b_window, 2, false, &motion_mask.words),
    );
    let reply = b.packet();
    ensure!(reply[0] == 1 && reply[8] == 0, "XI2 master grab failed");
    a.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            a_window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION) as u16,
            1,
            1,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 1,
        "core grab was not rejected by a live XI2 master grab: {:?}",
        reply.get(0..4)
    );
    server
        .submit_host_input(1, 4, 32, 14, 14, 0, 0, 0, None)
        .map_err(|status| format!("motion failed: {status:?}"))?;
    pump(&mut server);
    let record = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_MOTION && record.deviceid == 2,
        "XI2 master grab owner missed motion: {record:?}"
    );
    ensure!(!a.has_pending(), "rejected core grab owner received motion");
    b.send_and_pump(&mut server, &xi2::ungrab_device(order, major_b, 2));
    a.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            a_window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION) as u16,
            1,
            1,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "core grab after XI2 ungrab failed"
    );
    a.send_and_pump(&mut server, &ungrab_pointer(order));

    // Slave view routing: a slave with its own grab suppresses the master
    // view; without it the master grab owner receives the master view and a
    // slave subscriber receives the slave view, never both to the same
    // connection.
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_b, b_window, 2, false, &motion_mask.words),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "master grab failed for routing"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, a_window, 4, false, &motion_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "slave grab failed for routing"
    );
    server
        .submit_host_input(1, 4, 40, 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("motion failed: {status:?}"))?;
    pump(&mut server);
    let record = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_MOTION && record.deviceid == 4 && record.sourceid == 4,
        "slave grab owner missed the slave view: {record:?}"
    );
    ensure!(
        !b.has_pending(),
        "slave grab leaked the master view to the master grab owner"
    );
    ensure!(
        !c.has_pending(),
        "slave grab leaked the master view to a core subscriber"
    );
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 4));
    server
        .submit_host_input(1, 4, 41, 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("motion failed: {status:?}"))?;
    pump(&mut server);
    let master_record = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        master_record.evtype == xi2::EVTYPE_MOTION && master_record.deviceid == 2,
        "master grab owner missed the master view: {master_record:?}"
    );
    ensure!(
        !b.has_pending(),
        "master grab owner also received the borrowed slave view"
    );
    ensure!(!a.has_pending(), "slave grab owner received a second view");
    ensure!(
        !c.has_pending(),
        "core subscriber received a motion without a master-view fallback"
    );
    b.send_and_pump(&mut server, &xi2::ungrab_device(order, major_b, 2));

    // A slave with its own grab does not commit a new master down for a
    // concurrent master grab owner: the press stays on the slave view and the
    // committed master pointer button state is unchanged.
    let slave_button_mask = xi2::Mask::of(
        4,
        &[
            xi2::EVTYPE_MOTION,
            xi2::EVTYPE_BUTTON_PRESS,
            xi2::EVTYPE_BUTTON_RELEASE,
        ],
    );
    let master_button_mask = xi2::Mask::of(
        2,
        &[
            xi2::EVTYPE_MOTION,
            xi2::EVTYPE_BUTTON_PRESS,
            xi2::EVTYPE_BUTTON_RELEASE,
        ],
    );
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_a, a_window, &[slave_button_mask.clone()]),
    );
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, b_window, &[master_button_mask.clone()]),
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, a_window, 4, false, &slave_button_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "slave pointer grab failed for press routing: {:?}",
        reply.get(0..12)
    );
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(
            order,
            major_b,
            b_window,
            2,
            false,
            &master_button_mask.words,
        ),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "master pointer grab failed for press routing: {:?}",
        reply.get(0..12)
    );
    server
        .submit_host_input(2, 4, 42, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("slave button press failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS
            && press.deviceid == 4
            && press.sourceid == 4
            && press.detail == 1
            && press.time == 42,
        "slave grab owner missed the slave press: {press:?}"
    );
    ensure!(
        !b.has_pending(),
        "slave grab committed a new master down to the master grab owner"
    );
    let reply = c.roundtrip_reply(&mut server, &xi2::query_pointer(order, major_c, c.root, 2));
    ensure!(
        reply[0] == 1 && order.u32(&reply[56..60]) == 0,
        "slave grab changed the committed master button state: {:?}",
        reply.get(0..60)
    );
    server
        .submit_host_input(3, 4, 43, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("slave button release failed: {status:?}"))?;
    pump(&mut server);
    let release = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_BUTTON_RELEASE
            && release.deviceid == 4
            && release.sourceid == 4
            && release.detail == 1
            && release.time == 43,
        "slave grab owner missed the slave release: {release:?}"
    );
    ensure!(
        !b.has_pending(),
        "slave grab release reached the master grab owner"
    );
    let reply = c.roundtrip_reply(&mut server, &xi2::query_pointer(order, major_c, c.root, 2));
    ensure!(
        reply[0] == 1 && order.u32(&reply[56..60]) == 0,
        "slave grab release changed the committed master button state: {:?}",
        reply.get(0..60)
    );
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 4));
    b.send_and_pump(&mut server, &xi2::ungrab_device(order, major_b, 2));

    // Keyboard arbitration follows the same rule in both directions.
    set_focus(&mut a, &mut server, order, a_window);
    pump(&mut server);
    a.send_and_pump(&mut server, &grab_keyboard(order, a_window, 0, 1, 1));
    pump(&mut server);
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_b, b_window, 3, false, &key_mask.words),
    );
    let rejected = b.packet();
    ensure!(
        rejected[0] == 1 && rejected[8] == 1,
        "XI2 master keyboard grab did not reject a live core grab: {:?}",
        rejected.get(0..12)
    );
    server
        .submit_host_input(4, 6, 50, 0, 0, 50, 0, 0, None)
        .map_err(|status| format!("key press failed: {status:?}"))?;
    pump(&mut server);
    let key = a.next_event();
    ensure!(
        key[0] == 2 && key[1] == 50,
        "core keyboard grab owner missed the key: {:?}",
        key.get(0..4)
    );
    ensure!(
        !b.has_pending(),
        "rejected XI2 master keyboard grab owner received the key"
    );
    a.send_and_pump(&mut server, &ungrab_keyboard(order));
    pump(&mut server);
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_b, b_window, 3, false, &key_mask.words),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "XI2 master keyboard grab after core ungrab failed: {:?}",
        reply.get(0..12)
    );
    server
        .submit_host_input(4, 6, 51, 0, 0, 51, 0, 0, None)
        .map_err(|status| format!("key press failed: {status:?}"))?;
    pump(&mut server);
    let record = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_KEY_PRESS && record.deviceid == 3 && record.detail == 51,
        "XI2 master keyboard grab owner missed the key: {record:?}"
    );
    ensure!(
        !a.has_pending(),
        "ungrabbed core grab owner received the key"
    );
    b.send_and_pump(&mut server, &xi2::ungrab_device(order, major_b, 3));

    // Reverse order: the XI2 master keyboard grab rejects the core grab.
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_b, b_window, 3, false, &key_mask.words),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "XI2 master keyboard grab failed"
    );
    a.send_and_pump(&mut server, &grab_keyboard(order, a_window, 0, 1, 1));
    let error = session::parse_error(order, &a.packet());
    ensure!(
        error.code == 10,
        "core keyboard grab was not rejected with BadAccess: code {}",
        error.code
    );
    server
        .submit_host_input(4, 6, 52, 0, 0, 52, 0, 0, None)
        .map_err(|status| format!("key press failed: {status:?}"))?;
    pump(&mut server);
    let record = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_KEY_PRESS && record.deviceid == 3 && record.detail == 52,
        "XI2 master keyboard grab owner missed the key: {record:?}"
    );
    ensure!(
        !a.has_pending(),
        "rejected core grab owner received the key"
    );
    b.send_and_pump(&mut server, &xi2::ungrab_device(order, major_b, 3));
    a.send_and_pump(&mut server, &grab_keyboard(order, a_window, 0, 1, 1));
    pump(&mut server);
    Ok(())
}

/// An active core grab decides routing before a matching XI2 passive grab can
/// activate for a press, so the press follows the original grab and no second
/// grab is installed.
pub fn core_grab_routes_matching_passive_xi2_press_without_second_grab() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let a_window = map_window(
        &mut a,
        &mut server,
        order,
        0x360,
        0,
        0,
        80,
        80,
        KEY_PRESS | KEY_RELEASE | BUTTON_PRESS | BUTTON_RELEASE | POINTER_MOTION,
    );
    let b_window = map_window(&mut b, &mut server, order, 0x460, 100, 100, 60, 60, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 1 | 8 | 16, 0, 0, None)
        .map_err(|status| format!("grant pointer slave failed: {status:?}"))?;
    server
        .submit_host_input(10, 6, 21, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    pump(&mut server);

    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]);
    set_focus(&mut b, &mut server, order, b_window);
    a.send_and_pump(&mut server, &grab_keyboard(order, a_window, 0, 1, 1));
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "core keyboard grab was rejected before passive arbitration"
    );
    b.send_and_pump(
        &mut server,
        &xi2::passive_grab_device(
            order,
            major_b,
            0,
            b_window,
            0,
            44,
            3,
            1,
            1,
            1,
            false,
            &key_mask.words,
            &[0],
        ),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "passive keyboard grab failed: {:?}",
        reply.get(0..40)
    );
    server
        .submit_host_input(4, 6, 30, 0, 0, 44, 0, 0, None)
        .map_err(|status| format!("key press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "active core keyboard grab received no event for the matching passive press"
    );
    let key = a.next_event();
    ensure!(
        key[0] == 2 && key[1] == 44,
        "active core keyboard grab did not route the matching passive press: {:?}",
        key.get(0..4)
    );
    ensure!(
        !b.has_pending(),
        "matching passive keyboard grab activated beside the core grab"
    );
    server
        .submit_host_input(5, 6, 31, 0, 0, 44, 0, 0, None)
        .map_err(|status| format!("key release failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "active core keyboard grab received no event for the matching passive release"
    );
    let release = a.next_event();
    ensure!(
        release[0] == 3 && release[1] == 44,
        "active core keyboard grab did not route the matching passive release: {:?}",
        release.get(0..4)
    );
    ensure!(
        !b.has_pending(),
        "passive keyboard grab captured the release beside the core grab"
    );
    a.send_and_pump(&mut server, &ungrab_keyboard(order));
    pump(&mut server);
    server
        .submit_host_input(4, 6, 32, 0, 0, 44, 0, 0, None)
        .map_err(|status| format!("second key press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "passive keyboard grab received no event for the next press"
    );
    let press = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_KEY_PRESS
            && press.deviceid == 3
            && press.sourceid == 6
            && press.detail == 44
            && press.time == 32,
        "passive keyboard grab did not remain available for the next press: {press:?}"
    );
    ensure!(
        !a.has_pending(),
        "ungrabbed core owner received the passive keyboard press"
    );
    server
        .submit_host_input(5, 6, 33, 0, 0, 44, 0, 0, None)
        .map_err(|status| format!("second key release failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "passive keyboard grab received no event for its release"
    );
    let release = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_KEY_RELEASE
            && release.deviceid == 3
            && release.sourceid == 6
            && release.detail == 44
            && release.time == 33,
        "passive keyboard grab did not deliver its release: {release:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "keyboard arbitration produced extra events"
    );

    let button_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    server
        .submit_host_input(1, 4, 40, 110, 110, 0, 0, 0, None)
        .map_err(|status| format!("pointer motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "pointer motion over the passive window emitted an unexpected event"
    );
    a.send_and_pump(
        &mut server,
        &grab_pointer(
            order,
            a_window,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            1,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "core pointer grab failed: {:?}",
        reply.get(0..4)
    );
    b.send_and_pump(
        &mut server,
        &xi2::passive_grab_device(
            order,
            major_b,
            0,
            b_window,
            0,
            3,
            2,
            0,
            1,
            1,
            false,
            &button_mask.words,
            &[0],
        ),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "passive pointer grab failed: {:?}",
        reply.get(0..40)
    );
    server
        .submit_host_input(2, 4, 50, 110, 110, 3, 0, 0, None)
        .map_err(|status| format!("button press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "active core pointer grab received no event for the matching passive press"
    );
    let press = a.next_event();
    ensure!(
        press[0] == 4 && press[1] == 3,
        "active core pointer grab did not route the matching passive press: {:?}",
        press.get(0..4)
    );
    ensure!(
        !b.has_pending(),
        "matching passive pointer grab activated beside the core grab"
    );
    server
        .submit_host_input(3, 4, 51, 110, 110, 3, 0, 0, None)
        .map_err(|status| format!("button release failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "active core pointer grab received no event for the matching passive release"
    );
    let release = a.next_event();
    ensure!(
        release[0] == 5 && release[1] == 3,
        "active core pointer grab did not route the matching passive release: {:?}",
        release.get(0..4)
    );
    ensure!(
        !b.has_pending(),
        "passive pointer grab captured the release beside the core grab"
    );
    a.send_and_pump(&mut server, &ungrab_pointer(order));
    pump(&mut server);
    server
        .submit_host_input(2, 4, 52, 110, 110, 3, 0, 0, None)
        .map_err(|status| format!("second button press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "passive pointer grab received no event for the next press"
    );
    let press = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS
            && press.deviceid == 2
            && press.sourceid == 4
            && press.detail == 3
            && press.time == 52
            && press.event == b_window,
        "passive pointer grab did not remain available for the next press: {press:?}"
    );
    ensure!(
        !a.has_pending(),
        "ungrabbed core owner received the passive pointer press"
    );
    server
        .submit_host_input(3, 4, 53, 110, 110, 3, 0, 0, None)
        .map_err(|status| format!("second button release failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "passive pointer grab received no event for its release"
    );
    let release = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_BUTTON_RELEASE
            && release.deviceid == 2
            && release.sourceid == 4
            && release.detail == 3
            && release.time == 53
            && release.event == b_window,
        "passive pointer grab did not deliver its release: {release:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "pointer arbitration produced extra events"
    );
    Ok(())
}

fn nested_windows(client: &mut Client, server: &mut Server, order: Order, base: u32) -> (u32, u32) {
    let parent = client.xid(base);
    let child = client.xid(base + 1);
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(0);
    attributes.event_mask = Some(0);
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            parent,
            client.root,
            0,
            0,
            80,
            80,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    );
    client.send_and_pump(server, &core_wire::map_window(order, parent));
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            child,
            parent,
            0,
            0,
            80,
            80,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    );
    client.send_and_pump(server, &core_wire::map_window(order, child));
    (parent, child)
}

fn negotiate_xi2(client: &mut Client, server: &mut Server, order: Order) -> Result<u8, String> {
    let (major, _, _) = session::extension_identity(client, server, order, b"XInputExtension")
        .ok_or("XInputExtension missing")?;
    let reply = client.roundtrip(server, &crate::xi2_wire::query_version(order, major, 2, 3));
    ensure!(
        reply[0] == 1 && order.u16(&reply[10..12]) == 3,
        "XI2 2.3 negotiation failed"
    );
    Ok(major)
}

fn expect_device_record(
    client: &mut Client,
    order: Order,
    evtype: u16,
    deviceid: u16,
    sourceid: u16,
    detail: u32,
    time: u32,
) -> Result<(), String> {
    let record = crate::xi2_wire::parse_record(order, &client.generic_event())?;
    ensure!(
        record.evtype == evtype
            && record.deviceid == deviceid
            && record.sourceid == sourceid
            && record.detail == detail
            && record.time == time,
        "unexpected XI2 record {record:?}"
    );
    Ok(())
}

/// Per-device XI2 freeze stays scoped to the grabbed device and SyncDevice
/// refreezes after the single allowed event.
pub fn xi2_freeze_isolation_and_sync_refreezes() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    server
        .submit_host_input(10, 5, 21, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 5 failed: {status:?}"))?;
    let first_pointer_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    let second_pointer_mask = xi2::Mask::of(5, &[xi2::EVTYPE_MOTION]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(
            order,
            major,
            window,
            &[first_pointer_mask.clone(), second_pointer_mask],
        ),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(reply[0] == 1 && reply[1] == 0, "motion selection failed");
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(
            order,
            major,
            window,
            4,
            true,
            0,
            1,
            &first_pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "sync XI2 grab failed: {:?}",
        reply.get(0..2)
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, 30, 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("frozen motion 4 failed: {status:?}"))?;
    server
        .submit_host_input(1, 5, 31, 20, 20, 0, 0, 0, None)
        .map_err(|status| format!("free motion 5 failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "device 5 did not progress while device 4 was frozen"
    );
    expect_device_record(&mut a, order, xi2::EVTYPE_MOTION, 5, 5, 0, 31)?;
    ensure!(
        !a.has_pending(),
        "device 4 escaped its synchronous grab freeze"
    );
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 4, 1, 0, 0));
    pump(&mut server);
    ensure!(a.has_pending(), "SyncDevice did not release one motion");
    expect_device_record(&mut a, order, xi2::EVTYPE_MOTION, 4, 4, 0, 30)?;
    ensure!(!a.has_pending(), "SyncDevice released more than one motion");
    server
        .submit_host_input(1, 4, 32, 30, 30, 0, 0, 0, None)
        .map_err(|status| format!("second frozen motion 4 failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "SyncDevice did not refreeze device 4 after its allowed event"
    );
    server
        .submit_host_input(1, 5, 33, 25, 25, 0, 0, 0, None)
        .map_err(|status| format!("second free motion 5 failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "device 5 stopped progressing after device 4 refroze"
    );
    expect_device_record(&mut a, order, xi2::EVTYPE_MOTION, 5, 5, 0, 33)?;
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 4, 0, 0, 0));
    pump(&mut server);
    ensure!(a.has_pending(), "AsyncDevice did not thaw device 4");
    expect_device_record(&mut a, order, xi2::EVTYPE_MOTION, 4, 4, 0, 32)?;
    ensure!(!a.has_pending(), "extra event after thaw");
    Ok(())
}

/// XI2 Replay ignores the original grab window and its ancestors, and keeps
/// the master-to-core fallback for a target with only core subscribers.
pub fn xi2_replay_skips_original_grab_and_keeps_core_fallback() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x500);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    let _ = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    let grab_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    let grab = xi2::passive_grab_device(
        order,
        major,
        0,
        parent,
        0,
        1,
        2,
        0,
        0,
        1,
        false,
        &grab_mask.words,
        &[0],
    );
    a.send_and_pump(&mut server, &grab);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "passive grab failed: {:?}",
        reply.get(0..40)
    );
    select_mask(&mut b, &mut server, order, child, BUTTON_PRESS);
    pump(&mut server);
    server
        .submit_host_input(2, 4, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("slave press failed: {status:?}"))?;
    pump(&mut server);
    let record = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_BUTTON_PRESS
            && record.deviceid == 2
            && record.sourceid == 4
            && record.time == 30
            && record.detail == 1
            && record.event == parent,
        "initial passive grab record {record:?}"
    );
    ensure!(
        !b.has_pending(),
        "core subscriber received the press before Replay"
    );
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 2, 2, 0, 0));
    pump(&mut server);
    ensure!(!a.has_pending(), "replayed press reactivated the old grab");
    let core = b.next_event();
    ensure!(
        core[0] & 0x7f == 4
            && core[1] == 1
            && order.u32(&core[4..8]) == 30
            && order.u32(&core[12..16]) == child,
        "replayed press did not fall back to core: {:?}",
        &core[..16]
    );
    ensure!(!b.has_pending(), "extra event after core replay");
    Ok(())
}

/// Replay skips core passive grabs on the original grab window and its
/// ancestors, while a descendant core passive grab remains a legal successor.
pub fn xi2_replay_core_passive_skip_keeps_successor() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let mut c = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x500);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    let grab_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    let xi2_grab = xi2::passive_grab_device(
        order,
        major,
        0,
        parent,
        0,
        1,
        2,
        0,
        0,
        1,
        false,
        &grab_mask.words,
        &[0],
    );
    a.send_and_pump(&mut server, &xi2_grab);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "ancestor XI2 passive grab failed: {:?}",
        reply.get(0..40)
    );
    c.send_and_pump(
        &mut server,
        &grab_button(
            order,
            parent,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            0,
            1,
            1,
        ),
    );
    select_mask(
        &mut b,
        &mut server,
        order,
        child,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    pump(&mut server);
    server
        .submit_host_input(2, 4, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("initial button press failed: {status:?}"))?;
    pump(&mut server);
    let trigger = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        trigger.evtype == xi2::EVTYPE_BUTTON_PRESS && trigger.event == parent,
        "initial XI2 trigger {trigger:?}"
    );
    ensure!(
        !b.has_pending() && !c.has_pending(),
        "initial press leaked to a core candidate"
    );
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 2, 2, 0, 0));
    pump(&mut server);
    ensure!(
        !a.has_pending() && !c.has_pending(),
        "ancestor core grab received the replayed press"
    );
    let fallback = b.next_event();
    ensure!(
        fallback[0] & 0x7f == 4
            && fallback[1] == 1
            && order.u32(&fallback[4..8]) == 30
            && order.u32(&fallback[12..16]) == child,
        "ancestor skip did not fall back to the legal core subscriber: {:?}",
        &fallback[..16]
    );
    server
        .submit_host_input(3, 4, 40, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("release after replay failed: {status:?}"))?;
    pump(&mut server);
    let _ = b.next_event();
    c.send_and_pump(&mut server, &ungrab_button(order, parent, 1, 0));
    c.send_and_pump(
        &mut server,
        &grab_button(
            order,
            child,
            0,
            (BUTTON_PRESS | BUTTON_RELEASE) as u16,
            1,
            0,
            1,
            1,
        ),
    );
    server
        .submit_host_input(2, 4, 50, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("successor button press failed: {status:?}"))?;
    pump(&mut server);
    let trigger = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        trigger.evtype == xi2::EVTYPE_BUTTON_PRESS && trigger.event == parent,
        "successor trigger {trigger:?}"
    );
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 2, 2, 0, 0));
    pump(&mut server);
    let successor = c.next_event();
    ensure!(
        successor[0] & 0x7f == 4
            && successor[1] == 1
            && order.u32(&successor[4..8]) == 50
            && order.u32(&successor[12..16]) == child,
        "legal successor core grab missed replay: {:?}",
        &successor[..16]
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra event after successor core replay"
    );
    Ok(())
}

/// XI2 Replay to a master pointer may activate a legal passive grab on a
/// descendant window instead of falling back to core.
pub fn xi2_replay_routes_master_to_subordinate_grab() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x510);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    let _ = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    let grab_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    let ancestor = xi2::passive_grab_device(
        order,
        major,
        0,
        parent,
        0,
        1,
        2,
        0,
        0,
        1,
        false,
        &grab_mask.words,
        &[0],
    );
    a.send_and_pump(&mut server, &ancestor);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "ancestor passive grab failed: {:?}",
        reply.get(0..40)
    );
    let successor = xi2::passive_grab_device(
        order,
        major,
        0,
        child,
        0,
        1,
        2,
        0,
        1,
        1,
        false,
        &grab_mask.words,
        &[0],
    );
    b.send_and_pump(&mut server, &successor);
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "successor passive grab failed: {:?}",
        reply.get(0..40)
    );
    assert_eq!(
        server.inject_input(2, 10, 10, 0, 1, 10),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let record = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_BUTTON_PRESS && record.event == parent,
        "ancestor grab did not receive trigger {record:?}"
    );
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 2, 2, 0, 0));
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "ancestor grab received the replayed press"
    );
    let record = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_BUTTON_PRESS
            && record.deviceid == 2
            && record.sourceid == 2
            && record.detail == 1
            && record.event == child,
        "successor grab did not receive replayed press: {record:?}"
    );
    ensure!(!b.has_pending(), "extra event after successor replay");
    Ok(())
}

/// XI2 Replay on a slave device also preserves a legal subordinate passive
/// grab instead of being swallowed by the original ancestor grab.
pub fn xi2_replay_routes_slave_to_subordinate_grab() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x520);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    let _ = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    let grab_mask = xi2::Mask::of(4, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    let ancestor = xi2::passive_grab_device(
        order,
        major,
        0,
        parent,
        0,
        1,
        4,
        0,
        0,
        1,
        false,
        &grab_mask.words,
        &[0],
    );
    a.send_and_pump(&mut server, &ancestor);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "ancestor slave grab failed: {:?}",
        reply.get(0..40)
    );
    let successor = xi2::passive_grab_device(
        order,
        major,
        0,
        child,
        0,
        1,
        4,
        0,
        1,
        1,
        false,
        &grab_mask.words,
        &[0],
    );
    b.send_and_pump(&mut server, &successor);
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "successor slave grab failed: {:?}",
        reply.get(0..40)
    );
    server
        .submit_host_input(2, 4, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("slave press failed: {status:?}"))?;
    pump(&mut server);
    let record = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_BUTTON_PRESS
            && record.deviceid == 4
            && record.sourceid == 4
            && record.event == parent,
        "slave trigger record {record:?}"
    );
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 4, 2, 0, 0));
    pump(&mut server);
    ensure!(!a.has_pending(), "ancestor slave grab got replayed press");
    let record = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        record.evtype == xi2::EVTYPE_BUTTON_PRESS
            && record.deviceid == 4
            && record.sourceid == 4
            && record.detail == 1
            && record.event == child,
        "successor slave grab record {record:?}"
    );
    ensure!(!b.has_pending(), "extra event after slave replay");
    Ok(())
}

/// Pre-accepted candidates take over only when the current owner rejects;
/// an already-begun accepted view receives ownership before its pending End.
pub fn touch_preaccept_transfer_ends_views_on_reject_with_pending_end() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x500);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    let _ = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
            xi2::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, parent, &[full.clone()]),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "owner touch selection failed: {:?}",
        reply.get(0..4)
    );
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, child, &[full.clone()]),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "candidate touch selection failed: {:?}",
        reply.get(0..4)
    );
    let passive = xi2::passive_grab_device(
        order,
        major,
        0,
        parent,
        0,
        0,
        6,
        4,
        1,
        1,
        false,
        &full.words,
        &[0],
    );
    a.send_and_pump(&mut server, &passive);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "touch passive grab failed: {:?}",
        reply.get(0..40)
    );
    pump(&mut server);
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin_a.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_a.detail == 1,
        "owner did not receive Begin: {begin_a:?}"
    );
    let ownership_a = a.generic_event();
    ensure!(
        order.u16(&ownership_a[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "owner did not receive TouchOwnership"
    );
    let begin_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        begin_b.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_b.detail == 1,
        "early candidate did not receive Begin: {begin_b:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra event after touch begin"
    );
    server
        .submit_host_input(8, 6, 31, 11, 11, 1, 0, 0, None)
        .map_err(|status| format!("touch update failed: {status:?}"))?;
    pump(&mut server);
    let update_a = xi2::parse_record(order, &a.generic_event())?;
    let update_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        update_a.evtype == xi2::EVTYPE_TOUCH_UPDATE && update_b.evtype == xi2::EVTYPE_TOUCH_UPDATE,
        "early candidate missed Update: {update_a:?} {update_b:?}"
    );
    server
        .submit_host_input(9, 6, 32, 12, 12, 1, 0, 0, None)
        .map_err(|status| format!("touch end failed: {status:?}"))?;
    pump(&mut server);
    let end_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        end_a.evtype == xi2::EVTYPE_TOUCH_END && end_a.detail == 1,
        "owner did not receive physical End: {end_a:?}"
    );
    let pending_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        pending_b.evtype == xi2::EVTYPE_TOUCH_UPDATE
            && (order.u32(&pending_b.raw[56..60]) & (1 << 16)) != 0,
        "early candidate lacked TouchPendingEnd: {pending_b:?}"
    );
    ensure!(!a.has_pending(), "owner received extra event before Reject");
    b.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major, 0, 6, 6, 1, child),
    );
    pump(&mut server);
    ensure!(
        !b.has_pending() && !a.has_pending(),
        "pre-accept before owner rejection emitted an event"
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(reply[0] == 1 && reply[1] == 0, "pre-accept was rejected");
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major, 0, 6, 7, 1, parent),
    );
    pump(&mut server);
    ensure!(!a.has_pending(), "rejected owner received extra TouchEnd");
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(reply[0] == 1 && reply[1] == 0, "RejectTouch was rejected");
    let ownership_b = b.generic_event();
    ensure!(
        order.u16(&ownership_b[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "pre-accepted successor did not receive ownership"
    );
    let end_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        end_b.evtype == xi2::EVTYPE_TOUCH_END && end_b.detail == 1,
        "pre-accepted successor did not receive pending End: {end_b:?}"
    );
    ensure!(!b.has_pending(), "extra event after pre-accept transfer");
    ensure!(
        server
            .submit_host_input(8, 6, 33, 12, 12, 1, 0, 0, None)
            .is_err(),
        "ended touch sequence remained live"
    );
    Ok(())
}

/// A pre-accepted candidate does not jump an earlier undecided candidate when
/// the owner rejects: the ordered chain captured at Begin settles in order,
/// with PendingEnd on physical End and a final takeover by the last live view.
pub fn touch_chain_settles_in_order_and_preaccept_does_not_jump() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let mut c = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x500);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    let major_c = negotiate_xi2(&mut c, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
            xi2::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    // A holds an active touch grab on the hit window; B and C hold passive
    // grabs on the root and the parent window, in chain order.
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_a, child, &[full.clone()]),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major_a, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "owner touch selection failed: {:?}",
        reply.get(0..4)
    );
    let root = a.root;
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, root, &[full.clone()]),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "root touch selection failed: {:?}",
        reply.get(0..4)
    );
    c.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_c, parent, &[full.clone()]),
    );
    let reply = c.roundtrip(&mut server, &xi2::query_version(order, major_c, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "successor touch selection failed: {:?}",
        reply.get(0..4)
    );
    let passive_parent = xi2::passive_grab_device(
        order,
        major_b,
        0,
        root,
        0,
        0,
        6,
        4,
        0,
        0,
        false,
        &full.words,
        &[0],
    );
    b.send_and_pump(&mut server, &passive_parent);
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "root touch passive grab failed: {:?}",
        reply.get(0..40)
    );
    let passive_child = xi2::passive_grab_device(
        order,
        major_c,
        0,
        parent,
        0,
        0,
        6,
        4,
        0,
        0,
        false,
        &full.words,
        &[0],
    );
    c.send_and_pump(&mut server, &passive_child);
    let reply = c.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "parent touch passive grab failed: {:?}",
        reply.get(0..40)
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, child, 6, false, &full.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "owner touch grab failed: {:?}",
        reply.get(0..12)
    );
    pump(&mut server);
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin_a.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_a.detail == 1,
        "owner missed Begin: {begin_a:?}"
    );
    let ownership_a = a.generic_event();
    ensure!(
        order.u16(&ownership_a[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "owner missed TouchOwnership"
    );
    let begin_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        begin_b.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_b.detail == 1,
        "ancestor candidate missed early Begin: {begin_b:?}"
    );
    let begin_c = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        begin_c.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_c.detail == 1,
        "pre-accepted candidate missed early Begin: {begin_c:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra event after touch begin"
    );
    server
        .submit_host_input(8, 6, 31, 11, 11, 1, 0, 0, None)
        .map_err(|status| format!("touch update failed: {status:?}"))?;
    pump(&mut server);
    let update_a = xi2::parse_record(order, &a.generic_event())?;
    let update_b = xi2::parse_record(order, &b.generic_event())?;
    let update_c = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        update_a.evtype == xi2::EVTYPE_TOUCH_UPDATE
            && update_b.evtype == xi2::EVTYPE_TOUCH_UPDATE
            && update_c.evtype == xi2::EVTYPE_TOUCH_UPDATE,
        "early Update missing for a chain member: {update_a:?} {update_b:?} {update_c:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra event after touch update"
    );
    server
        .submit_host_input(9, 6, 32, 12, 12, 1, 0, 0, None)
        .map_err(|status| format!("touch end failed: {status:?}"))?;
    pump(&mut server);
    let end_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        end_a.evtype == xi2::EVTYPE_TOUCH_END && end_a.detail == 1,
        "owner missed physical End: {end_a:?}"
    );
    let pending_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        pending_b.evtype == xi2::EVTYPE_TOUCH_UPDATE
            && (order.u32(&pending_b.raw[56..60]) & (1 << 16)) != 0,
        "ancestor candidate lacked TouchPendingEnd: {pending_b:?}"
    );
    let pending_c = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        pending_c.evtype == xi2::EVTYPE_TOUCH_UPDATE
            && (order.u32(&pending_c.raw[56..60]) & (1 << 16)) != 0,
        "pre-accepted candidate lacked TouchPendingEnd: {pending_c:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra event after physical End"
    );
    // C pre-accepts while the owner still holds the chain.
    c.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_c, 0, 6, 6, 1, parent),
    );
    let reply = c.roundtrip(&mut server, &xi2::query_version(order, major_c, 2, 3));
    ensure!(reply[0] == 1 && reply[1] == 0, "pre-accept was rejected");
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "pre-accept emitted an event"
    );
    // The owner rejects: the chain settles to the earlier undecided ancestor,
    // not to the pre-accepted successor.
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 6, 7, 1, child),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major_a, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "owner RejectTouch was rejected"
    );
    ensure!(!a.has_pending(), "rejected owner received extra TouchEnd");
    let ownership_b = b.generic_event();
    ensure!(
        order.u16(&ownership_b[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "ancestor candidate did not take over after owner reject"
    );
    let end_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        end_b.evtype == xi2::EVTYPE_TOUCH_END && end_b.detail == 1,
        "ancestor candidate did not receive pending End: {end_b:?}"
    );
    ensure!(!b.has_pending(), "extra event after ancestor takeover");
    ensure!(
        !c.has_pending(),
        "pre-accepted candidate jumped the queue on owner reject"
    );
    // The ancestor rejects: the pre-accepted candidate finally takes over.
    b.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_b, 0, 6, 7, 1, root),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "ancestor RejectTouch was rejected"
    );
    ensure!(
        !b.has_pending(),
        "rejected ancestor received extra TouchEnd"
    );
    let ownership_c = c.generic_event();
    ensure!(
        order.u16(&ownership_c[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "pre-accepted candidate did not take over after ancestor reject"
    );
    let end_c = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        end_c.evtype == xi2::EVTYPE_TOUCH_END && end_c.detail == 1,
        "pre-accepted candidate did not receive pending End: {end_c:?}"
    );
    ensure!(!c.has_pending(), "extra event after final takeover");
    ensure!(
        server
            .submit_host_input(8, 6, 33, 12, 12, 1, 0, 0, None)
            .is_err(),
        "ended touch sequence remained live"
    );
    Ok(())
}

/// Ancestor unmap retires begun live views with a final End before dropping
/// the sequence, and the freed capacity accepts a new touch.
pub fn touch_unmap_ancestor_ends_live_views_before_retiring_candidates() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x500);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = crate::xi2_wire::Mask::of(
        6,
        &[
            crate::xi2_wire::EVTYPE_TOUCH_BEGIN,
            crate::xi2_wire::EVTYPE_TOUCH_UPDATE,
            crate::xi2_wire::EVTYPE_TOUCH_END,
            crate::xi2_wire::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    a.send_and_pump(
        &mut server,
        &crate::xi2_wire::select_events(order, major, child, &[full]),
    );
    let reply = a.roundtrip(
        &mut server,
        &crate::xi2_wire::query_version(order, major, 2, 3),
    );
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "touch selection failed: {:?}",
        reply.get(0..4)
    );
    pump(&mut server);
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin_a = crate::xi2_wire::parse_record(order, &a.generic_event())?;
    ensure!(
        begin_a.evtype == crate::xi2_wire::EVTYPE_TOUCH_BEGIN,
        "owner missed touch begin: {begin_a:?}"
    );
    let ownership_a = a.generic_event();
    ensure!(
        order.u16(&ownership_a[8..10]) == crate::xi2_wire::EVTYPE_TOUCH_OWNERSHIP,
        "owner missed early ownership"
    );
    ensure!(!a.has_pending(), "extra begin events");
    a.send_and_pump(&mut server, &core_wire::unmap_window(order, parent));
    pump(&mut server);
    let end_a = crate::xi2_wire::parse_record(order, &a.generic_event())?;
    ensure!(
        end_a.evtype == crate::xi2_wire::EVTYPE_TOUCH_END && end_a.detail == 1,
        "live owner view did not receive final TouchEnd: {end_a:?}"
    );
    ensure!(!a.has_pending(), "extra unmap events");
    ensure!(
        server
            .submit_host_input(8, 6, 35, 10, 10, 1, 0, 0, None)
            .is_err(),
        "unmapped touch sequence stayed live"
    );
    Ok(())
}

/// Owner disconnect transfers the live sequence to a begun surviving
/// candidate without a duplicate Begin or premature End; later input follows.
pub fn touch_owner_disconnect_transfers_live_view_without_duplicate_begin() -> Result<(), String> {
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let root = a.root;
    let window = map_window(&mut b, &mut server, order, 0x500, 0, 0, 80, 80, 0);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    let _ = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = crate::xi2_wire::Mask::of(
        6,
        &[
            crate::xi2_wire::EVTYPE_TOUCH_BEGIN,
            crate::xi2_wire::EVTYPE_TOUCH_UPDATE,
            crate::xi2_wire::EVTYPE_TOUCH_END,
            crate::xi2_wire::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    a.send_and_pump(
        &mut server,
        &crate::xi2_wire::select_events(order, major, root, &[full.clone()]),
    );
    let reply = a.roundtrip(
        &mut server,
        &crate::xi2_wire::query_version(order, major, 2, 3),
    );
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "owner touch selection failed: {:?}",
        reply.get(0..4)
    );
    b.send_and_pump(
        &mut server,
        &crate::xi2_wire::select_events(order, major, window, &[full.clone()]),
    );
    let reply = b.roundtrip(
        &mut server,
        &crate::xi2_wire::query_version(order, major, 2, 3),
    );
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "candidate touch selection failed: {:?}",
        reply.get(0..4)
    );
    let passive = crate::xi2_wire::passive_grab_device(
        order,
        major,
        0,
        root,
        0,
        0,
        6,
        4,
        1,
        1,
        false,
        &full.words,
        &[0],
    );
    a.send_and_pump(&mut server, &passive);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "touch passive grab failed: {:?}",
        reply.get(0..40)
    );
    pump(&mut server);
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin_a = crate::xi2_wire::parse_record(order, &a.generic_event())?;
    ensure!(
        begin_a.evtype == crate::xi2_wire::EVTYPE_TOUCH_BEGIN,
        "owner missed begin before disconnect"
    );
    let ownership_a = a.generic_event();
    ensure!(
        order.u16(&ownership_a[8..10]) == crate::xi2_wire::EVTYPE_TOUCH_OWNERSHIP,
        "owner missed ownership before disconnect"
    );
    let begin_b = crate::xi2_wire::parse_record(order, &b.generic_event())?;
    ensure!(
        begin_b.evtype == crate::xi2_wire::EVTYPE_TOUCH_BEGIN,
        "candidate missed begin before disconnect"
    );
    drop(a);
    pump(&mut server);
    ensure!(b.has_pending(), "surviving candidate received no events");
    let ownership = b.generic_event();
    ensure!(
        order.u16(&ownership[8..10]) == crate::xi2_wire::EVTYPE_TOUCH_OWNERSHIP,
        "disconnect transfer event was {:?} evtype {}",
        &ownership[..16],
        order.u16(&ownership[8..10])
    );
    ensure!(
        !b.has_pending(),
        "disconnect transfer emitted duplicate Begin or premature End"
    );
    server
        .submit_host_input(8, 6, 31, 12, 12, 1, 0, 0, None)
        .map_err(|status| format!("post-disconnect update failed: {status:?}"))?;
    pump(&mut server);
    let update = crate::xi2_wire::parse_record(order, &b.generic_event())?;
    ensure!(
        update.evtype == crate::xi2_wire::EVTYPE_TOUCH_UPDATE,
        "surviving owner missed Update: {update:?}"
    );
    server
        .submit_host_input(9, 6, 32, 12, 12, 1, 0, 0, None)
        .map_err(|status| format!("post-disconnect end failed: {status:?}"))?;
    pump(&mut server);
    let end = crate::xi2_wire::parse_record(order, &b.generic_event())?;
    ensure!(
        end.evtype == crate::xi2_wire::EVTYPE_TOUCH_END,
        "surviving owner missed End: {end:?}"
    );
    ensure!(!b.has_pending(), "extra events after disconnect transfer");
    Ok(())
}

/// Touch candidates bind the grab generation captured at Begin.  An explicit
/// ungrab or a same-window replacement retires the old view exactly once and
/// hands off without giving the replacement grab a new Begin.
pub fn touch_grab_invalidation_retires_old_candidates() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
            xi2::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[full.clone()]),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "subscriber selection failed"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, window, 6, false, &full.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "first touch grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(7, 6, 10, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("first touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin_a.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_a.detail == 1,
        "grab owner missed first Begin: {begin_a:?}"
    );
    let begin_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        begin_b.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_b.detail == 1,
        "subscriber missed first Begin: {begin_b:?}"
    );
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 6));
    pump(&mut server);
    let end_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        end_a.evtype == xi2::EVTYPE_TOUCH_END && end_a.detail == 1,
        "old grab view did not receive one End: {end_a:?}"
    );
    ensure!(
        !a.has_pending(),
        "old grab view received extra events after ungrab"
    );
    let ownership_b = b.generic_event();
    ensure!(
        order.u16(&ownership_b[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "successor did not receive ownership after ungrab"
    );
    let error = session::expect_error(
        &mut a,
        &mut server,
        &xi2::allow_events(order, major_a, 0, 6, 6, 1, window),
    );
    ensure!(
        error.code == 10 && error.major == major_a && error.minor == 53 && error.bad_value == 0,
        "retired grab owner AcceptTouch was not BadAccess: {error:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "rejected retired AcceptTouch changed ownership or emitted events"
    );
    server
        .submit_host_input(8, 6, 11, 11, 11, 1, 0, 0, None)
        .map_err(|status| format!("first touch update failed: {status:?}"))?;
    pump(&mut server);
    let update = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        update.evtype == xi2::EVTYPE_TOUCH_UPDATE && update.detail == 1,
        "successor missed update after ungrab: {update:?}"
    );
    ensure!(!a.has_pending(), "old grab received update after ungrab");
    server
        .submit_host_input(9, 6, 12, 12, 12, 1, 0, 0, None)
        .map_err(|status| format!("first touch end failed: {status:?}"))?;
    pump(&mut server);
    let end_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        end_b.evtype == xi2::EVTYPE_TOUCH_END && end_b.detail == 1,
        "successor missed End after ungrab: {end_b:?}"
    );
    ensure!(!a.has_pending(), "old grab received End twice");

    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, window, 6, false, &full.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "replacement touch grab failed: {reply:?}"
    );
    server
        .submit_host_input(7, 6, 20, 20, 20, 2, 0, 0, None)
        .map_err(|status| format!("replacement touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin_a.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_a.detail == 2,
        "replacement owner missed Begin: {begin_a:?}"
    );
    let begin_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        begin_b.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_b.detail == 2,
        "replacement subscriber missed Begin: {begin_b:?}"
    );
    let reply = a.roundtrip_reply(
        &mut server,
        &xi2::grab_device(order, major_a, window, 6, false, &full.words),
    );
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "same-window replacement grab failed: {reply:?}"
    );
    pump(&mut server);
    let end_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        end_a.evtype == xi2::EVTYPE_TOUCH_END && end_a.detail == 2,
        "replaced grab view did not receive one End: {end_a:?}"
    );
    ensure!(
        !a.has_pending(),
        "replacement grab received a new-generation Begin for the old touch"
    );
    let ownership_b = b.generic_event();
    ensure!(
        order.u16(&ownership_b[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "successor did not receive ownership after replacement"
    );
    let error = session::expect_error(
        &mut a,
        &mut server,
        &xi2::allow_events(order, major_a, 0, 6, 6, 2, window),
    );
    ensure!(
        error.code == 10 && error.major == major_a && error.minor == 53 && error.bad_value == 0,
        "replaced grab owner AcceptTouch was not BadAccess: {error:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "rejected replaced AcceptTouch changed ownership or emitted events"
    );
    server
        .submit_host_input(8, 6, 21, 21, 21, 2, 0, 0, None)
        .map_err(|status| format!("replacement touch update failed: {status:?}"))?;
    pump(&mut server);
    let update = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        update.evtype == xi2::EVTYPE_TOUCH_UPDATE && update.detail == 2,
        "successor missed update after replacement: {update:?}"
    );
    ensure!(
        !a.has_pending(),
        "replacement grab received update for the old touch"
    );
    Ok(())
}

/// AcceptTouch/RejectTouch select the candidate by client and window, not the
/// first candidate seen for that client.
pub fn touch_allow_matches_same_connection_candidate_window() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x500);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
            xi2::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major, child, 6, false, &full.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "active touch grab failed: {reply:?}"
    );
    let passive = xi2::passive_grab_device(
        order,
        major,
        0,
        parent,
        0,
        0,
        6,
        4,
        1,
        1,
        false,
        &full.words,
        &[0],
    );
    a.send_and_pump(&mut server, &passive);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "same-connection passive touch grab failed: {:?}",
        reply.get(0..40)
    );
    pump(&mut server);
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin.detail == 1 && begin.event == child,
        "owner did not begin on the active window: {begin:?}"
    );
    ensure!(!a.has_pending(), "extra event after active-window Begin");
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major, 0, 6, 6, 1, parent),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "pre-accept on the second same-connection window was rejected: {:?}",
        reply.get(0..4)
    );
    let root = a.root;
    let error = session::expect_error(
        &mut a,
        &mut server,
        &xi2::allow_events(order, major, 0, 6, 6, 1, root),
    );
    ensure!(
        error.code == 10 && error.major == major && error.minor == 53 && error.bad_value == 0,
        "AcceptTouch on an unrelated window was not BadAccess: {error:?}"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major, 0, 6, 7, 1, child),
    );
    pump(&mut server);
    let end_child = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        end_child.evtype == xi2::EVTYPE_TOUCH_END
            && end_child.detail == 1
            && end_child.event == child,
        "rejected owner missed End: {end_child:?}"
    );
    let begin_parent = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin_parent.evtype == xi2::EVTYPE_TOUCH_BEGIN
            && begin_parent.detail == 1
            && begin_parent.event == parent,
        "pre-accepted second window missed Begin: {begin_parent:?}"
    );
    ensure!(
        !a.has_pending(),
        "extra event after same-connection window handoff"
    );
    server
        .submit_host_input(9, 6, 31, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch end failed: {status:?}"))?;
    pump(&mut server);
    let end_parent = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        end_parent.evtype == xi2::EVTYPE_TOUCH_END
            && end_parent.detail == 1
            && end_parent.event == parent,
        "pre-accepted window missed physical End: {end_parent:?}"
    );
    ensure!(!a.has_pending(), "extra event after physical End");
    Ok(())
}

/// A slave grab installed after an attached press still releases the committed
/// master control; a slave-only press released after ungrab creates no master up.
pub fn host_button_release_uses_committed_master_route() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    // Attached press, then explicit slave grab: master release must still arrive.
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    let _ = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    let buttons = xi2::Mask::of(4, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    let master = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[buttons.clone(), master]),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(reply[0] == 1 && reply[1] == 0, "button selection failed");
    server
        .submit_host_input(2, 4, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("attached press failed: {status:?}"))?;
    pump(&mut server);
    let mut devices = Vec::new();
    for _ in 0..2 {
        let record = xi2::parse_record(order, &a.generic_event())?;
        ensure!(
            record.evtype == xi2::EVTYPE_BUTTON_PRESS && record.detail == 1,
            "unexpected press view {record:?}"
        );
        devices.push(record.deviceid);
    }
    devices.sort();
    ensure!(devices == vec![2, 4], "attached press views {devices:?}");
    ensure!(
        !a.has_pending(),
        "attached press produced an extra core copy"
    );
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major, window, 4, false, &buttons.words),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "slave grab failed: {:?}",
        reply.get(0..2)
    );
    server
        .submit_host_input(3, 4, 40, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("attached release failed: {status:?}"))?;
    pump(&mut server);
    ensure!(a.has_pending(), "committed master view missed release");
    expect_device_record(&mut a, order, xi2::EVTYPE_BUTTON_RELEASE, 2, 4, 1, 40)?;
    ensure!(
        !a.has_pending(),
        "attached release produced duplicate master/core event"
    );
    expect_device_record(&mut b, order, xi2::EVTYPE_BUTTON_RELEASE, 4, 4, 1, 40)?;
    ensure!(!b.has_pending(), "slave grab received extra release");

    // Slave-only press, then ungrab: release must not fabricate a master up.
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x310,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE,
    );
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    let _ = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    let buttons = xi2::Mask::of(4, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    let master = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[buttons.clone(), master]),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(reply[0] == 1 && reply[1] == 0, "button selection failed");
    b.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major, window, 4, false, &buttons.words),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "slave grab before press failed: {:?}",
        reply.get(0..2)
    );
    server
        .submit_host_input(2, 4, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("slave-only press failed: {status:?}"))?;
    pump(&mut server);
    expect_device_record(&mut b, order, xi2::EVTYPE_BUTTON_PRESS, 4, 4, 1, 30)?;
    ensure!(!b.has_pending(), "extra press to slave grab");
    ensure!(!a.has_pending(), "slave-only press leaked master view");
    b.send_and_pump(&mut server, &xi2::ungrab_device(order, major, 4));
    pump(&mut server);
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(reply[0] == 1 && reply[1] == 0, "slave ungrab failed");
    server
        .submit_host_input(3, 4, 40, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("detached release failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "slave release missing after the explicit grab ended"
    );
    expect_device_record(&mut a, order, xi2::EVTYPE_BUTTON_RELEASE, 4, 4, 1, 40)?;
    ensure!(
        !a.has_pending(),
        "slave-only release fabricated a master or core up"
    );
    ensure!(!b.has_pending(), "extra event after detached release");
    Ok(())
}

/// DEACTIVATE ends touches first, then committed controls, then StateNotify,
/// then DeviceChanged and finally one HierarchyChanged, with no duplicate up.
pub fn seat_deactivate_orders_touch_release_state_device_hierarchy() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    use crate::xkb_wire as xkb;
    let order = Order::Le;
    let mut registry = ExtensionRegistry::new();
    registry
        .register(big_requests_extension())
        .expect("BIG-REQUESTS descriptor");
    registry
        .register(xinput_modern_extension())
        .expect("XInputExtension descriptor");
    registry
        .register(generic_event_extension())
        .expect("Generic Event descriptor");
    registry
        .register(xserver_core::xkb_extension())
        .expect("XKEYBOARD descriptor");
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.profiles = PROFILE_CORE_MODERN | PROFILE_XI2_MODERN;
    config.embedded = true;
    config.input_pairing = true;
    let mut server = Server::new(config).expect("pairing XKB server starts");
    let mut a = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    let (xkb_major, xkb_event_base, _) =
        session::extension_identity(&mut a, &mut server, order, b"XKEYBOARD")
            .ok_or("XKEYBOARD missing")?;
    let reply = a.roundtrip(&mut server, &xkb::use_extension(order, xkb_major, 1, 0));
    ensure!(reply[0] == 1 && reply[1] == 1, "XKB UseExtension failed");
    let details = xkb::SP_CHANGED_MODIFIERS | xkb::SP_POINTER_BUTTONS;
    let select_xkb = xkb::select_events(
        order,
        xkb_major,
        xkb::CORE_KEYBOARD,
        xkb::EV_STATE,
        0,
        0,
        0,
        0,
        &[(xkb::EV_STATE, u32::from(details), u32::from(details))],
    );
    a.send_and_pump(&mut server, &select_xkb);
    let reply = a.roundtrip(&mut server, &xkb::get_state(order, xkb_major, 3));
    ensure!(reply[0] == 1, "XKB state selection failed");
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    server
        .submit_host_input(10, 5, 21, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard 5 failed: {status:?}"))?;
    server
        .submit_host_input(10, 6, 22, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch 6 failed: {status:?}"))?;
    let touch = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
            xi2::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    let button = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    let keyboard = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[touch, button, keyboard]),
    );
    let root_mask = a.root;
    let device_changed_pointer = xi2::Mask::of(2, &[1]);
    let device_changed_keyboard = xi2::Mask::of(3, &[1]);
    let hierarchy = xi2::Mask::of(xi2::ALL_DEVICES, &[11]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(
            order,
            major,
            root_mask,
            &[device_changed_pointer, device_changed_keyboard, hierarchy],
        ),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major, 2, 3));
    ensure!(reply[0] == 1 && reply[1] == 0, "selection failed");
    set_focus(&mut a, &mut server, order, window);
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    server
        .submit_host_input(2, 4, 31, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("pointer press failed: {status:?}"))?;
    server
        .submit_host_input(4, 5, 32, 0, 0, 50, 0, 0, None)
        .map_err(|status| format!("key press failed: {status:?}"))?;
    pump(&mut server);
    while a.has_pending() {
        let _ = a.packet();
    }
    assert_eq!(
        server.inject_input(7, 0, 0, 0, 0, 40),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let mut kinds: Vec<u8> = Vec::new();
    while a.has_pending() {
        let packet = a.packet();
        if packet[0] == 35 {
            let record = xi2::parse_record(order, &packet)?;
            kinds.push(record.evtype as u8);
        } else if packet[0] == xkb_event_base && packet[1] == 2 {
            kinds.push(0xFE);
        } else {
            kinds.push(packet[0] & 0x7f);
        }
    }
    let touch_end = kinds
        .iter()
        .position(|kind| *kind == xi2::EVTYPE_TOUCH_END as u8)
        .ok_or(format!("no TouchEnd in {kinds:?}"))?;
    let button_up = kinds
        .iter()
        .position(|kind| *kind == xi2::EVTYPE_BUTTON_RELEASE as u8)
        .ok_or(format!("no ButtonRelease in {kinds:?}"))?;
    let key_up = kinds
        .iter()
        .position(|kind| *kind == xi2::EVTYPE_KEY_RELEASE as u8)
        .ok_or(format!("no KeyRelease in {kinds:?}"))?;
    let state = kinds
        .iter()
        .position(|kind| *kind == 0xFE)
        .ok_or(format!("no StateNotify in {kinds:?}"))?;
    let first_device = kinds
        .iter()
        .position(|kind| *kind == 1)
        .ok_or(format!("no DeviceChanged in {kinds:?}"))?;
    let last_device = kinds.iter().rposition(|kind| *kind == 1).unwrap();
    let hierarchy_at = kinds
        .iter()
        .position(|kind| *kind == 11)
        .ok_or(format!("no HierarchyChanged in {kinds:?}"))?;
    ensure!(
        touch_end < button_up
            && button_up < key_up
            && key_up < state
            && state < first_device
            && last_device < hierarchy_at,
        "DEACTIVATE order was {kinds:?}"
    );
    ensure!(
        kinds
            .iter()
            .filter(|kind| **kind == xi2::EVTYPE_BUTTON_RELEASE as u8)
            .count()
            == 1
            && kinds
                .iter()
                .filter(|kind| **kind == xi2::EVTYPE_KEY_RELEASE as u8)
                .count()
                == 1
            && kinds.iter().filter(|kind| **kind == 11).count() == 1,
        "DEACTIVATE duplicated termination: {kinds:?}"
    );
    Ok(())
}

fn create_child_window_at(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    window: u32,
    parent: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) {
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(0);
    attributes.event_mask = Some(0);
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            window,
            parent,
            x,
            y,
            width,
            height,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    );
    client.send_and_pump(server, &core_wire::map_window(order, window));
}

fn host_two_group_keymap() -> xserver_core::HostInputKeymapData {
    let mut keymap = xserver_core::HostInputKeymapData {
        revision: 1,
        num_groups: 2,
        group_names: [[0u8; 32]; 4],
        keys: std::array::from_fn(|_| xserver_core::HostInputKeyData::default()),
    };
    keymap.group_names[0][..12].copy_from_slice(b"English (US)");
    keymap.group_names[1][..6].copy_from_slice(b"Second");
    let key = &mut keymap.keys[38 - 8];
    key.groups[0] = xserver_core::HostInputKeyGroupData {
        kind: 0,
        symbols: [u32::from(b'a'), 0, 0, 0],
    };
    key.groups[1] = xserver_core::HostInputKeyGroupData {
        kind: 0,
        symbols: [u32::from(b'q'), 0, 0, 0],
    };
    keymap
}

/// A synchronous master pointer grab freezes an attached slave's motion, while
/// a temporarily detached slave or the unrelated keyboard master progresses.
pub fn master_sync_grab_freezes_attached_slave_and_detached_slave_progresses() -> Result<(), String>
{
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let mut c = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    let major_c = negotiate_xi2(&mut c, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant attached pointer failed: {status:?}"))?;
    server
        .submit_host_input(10, 5, 21, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant detached pointer failed: {status:?}"))?;
    server
        .submit_host_input(10, 6, 22, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    let attached_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    let key_mask = xi2::Mask::of(6, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[attached_mask.clone(), key_mask]),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "selection failed: {reply:?}"
    );
    let detached_mask = xi2::Mask::of(5, &[xi2::EVTYPE_MOTION]);
    c.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_c, window, 5, false, &detached_mask.words),
    );
    let reply = c.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "detached slave grab failed: {reply:?}"
    );
    pump(&mut server);
    let master_mask = xi2::Mask::of(2, &[xi2::EVTYPE_MOTION]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(order, major_a, window, 2, false, 0, 1, &master_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "master pointer grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, 30, 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("attached motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "attached slave motion bypassed the frozen master pointer"
    );
    server
        .submit_host_input(1, 5, 32, 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("detached motion failed: {status:?}"))?;
    pump(&mut server);
    let detached = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        detached.evtype == xi2::EVTYPE_MOTION
            && detached.deviceid == 5
            && detached.sourceid == 5
            && detached.time == 32,
        "detached slave record {detached:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra events after detached slave motion"
    );
    set_focus(&mut b, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(4, 6, 31, 0, 0, 50, 0, 0, None)
        .map_err(|status| format!("unrelated key failed: {status:?}"))?;
    pump(&mut server);
    let key = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        key.evtype == xi2::EVTYPE_KEY_PRESS
            && key.deviceid == 6
            && key.sourceid == 6
            && key.detail == 50
            && key.time == 31,
        "unrelated keyboard record {key:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra events after unrelated key"
    );
    c.send_and_pump(&mut server, &xi2::ungrab_device(order, major_c, 5));
    pump(&mut server);
    server
        .submit_host_input(1, 5, 33, 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("reattached motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "reattached slave motion escaped the frozen master"
    );
    Ok(())
}

/// A synchronous master keyboard grab with paired sync freezes attached
/// pointer motion until AllowEvents thaws the paired device.
pub fn master_keyboard_sync_grab_paired_freeze_blocks_attached_pointer() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer slave failed: {status:?}"))?;
    let motion_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[motion_mask]),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "selection failed: {reply:?}"
    );
    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(order, major_a, window, 3, false, 0, 0, &key_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "master keyboard grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, 30, 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("frozen paired motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "master keyboard paired freeze did not block attached pointer motion"
    );
    server
        .submit_host_input(4, 3, 31, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("frozen keyboard report failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "paired pointer motion escaped before paired thaw"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 4, 3, 0, 0),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "AsyncPairedDevice on a slave device thawed a master"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, xi2::MASTER_KEYBOARD, 3, 0, 0),
    );
    pump(&mut server);
    let motion = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == 30,
        "thawed pointer record {motion:?}"
    );
    ensure!(
        !a.has_pending(),
        "paired thaw also thawed the original keyboard grab"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 3, 1, 0, 0),
    );
    pump(&mut server);
    let key = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        key.evtype == xi2::EVTYPE_KEY_PRESS
            && key.deviceid == 3
            && key.sourceid == 3
            && key.detail == 38
            && key.time == 31,
        "original keyboard did not remain frozen until SyncDevice: {key:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after split paired thaw"
    );
    Ok(())
}

/// AsyncPairedDevice thaws every frozen contribution of the requested
/// master's paired master while keeping the requested master frozen, ignores
/// slave devices and out-of-range times, and works in both directions.
pub fn paired_async_thaws_paired_master_both_directions_and_validates_time() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer slave failed: {status:?}"))?;
    server
        .submit_host_input(10, 5, 21, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    let motion_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    let key_mask = xi2::Mask::of(5, &[xi2::EVTYPE_KEY_PRESS]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[motion_mask, key_mask]),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "slave view selection failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, 20, 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("baseline motion failed: {status:?}"))?;
    pump(&mut server);
    let baseline = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        baseline.evtype == xi2::EVTYPE_MOTION
            && baseline.deviceid == 4
            && baseline.sourceid == 4
            && baseline.time == 20,
        "baseline motion record {baseline:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after baseline motion"
    );
    // Both grabs freeze both masters: each grab's own mode freezes its
    // device and its paired mode freezes the paired master.
    let key_grab_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(order, major_a, window, 3, false, 0, 0, &key_grab_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "master keyboard grab failed: {reply:?}"
    );
    let button_grab_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(
            order,
            major_a,
            window,
            2,
            false,
            0,
            0,
            &button_grab_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "master pointer grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, 30, 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("frozen pointer motion failed: {status:?}"))?;
    server
        .submit_host_input(4, 5, 31, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("frozen keyboard press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "synchronous paired grabs did not freeze both masters"
    );
    // Slave devices and slave device capabilities never thaw a master.
    for slave in [4u16, 5u16] {
        a.send_and_pump(
            &mut server,
            &xi2::allow_events(order, major_a, 0, slave, 3, 0, 0),
        );
        pump(&mut server);
        ensure!(
            !a.has_pending() && !b.has_pending(),
            "AsyncPairedDevice on slave {slave} thawed a master"
        );
    }
    // Early and future times leave every frozen contribution intact.
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 5, xi2::MASTER_KEYBOARD, 3, 0, 0),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "early AsyncPairedDevice time thawed a frozen record"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 25, xi2::MASTER_KEYBOARD, 3, 0, 0),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "future AsyncPairedDevice time thawed a frozen record"
    );
    // MASTER_KEYBOARD clears every pointer contribution of this client
    // (keyboard paired mode and pointer own mode) and keeps the keyboard
    // frozen (keyboard own mode and pointer paired mode).
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 20, xi2::MASTER_KEYBOARD, 3, 0, 0),
    );
    pump(&mut server);
    let motion = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == 30,
        "paired pointer thaw record {motion:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "paired pointer thaw also thawed the requested keyboard or leaked a master view"
    );
    // MASTER_POINTER clears every keyboard contribution and releases the
    // press to both its slave view and the grabbing master view.
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 20, xi2::MASTER_POINTER, 3, 0, 0),
    );
    pump(&mut server);
    let slave_key = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        slave_key.evtype == xi2::EVTYPE_KEY_PRESS
            && slave_key.deviceid == 5
            && slave_key.sourceid == 5
            && slave_key.detail == 38
            && slave_key.time == 31,
        "paired keyboard thaw slave record {slave_key:?}"
    );
    let master_key = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        master_key.evtype == xi2::EVTYPE_KEY_PRESS
            && master_key.deviceid == 3
            && master_key.sourceid == 5
            && master_key.detail == 38
            && master_key.time == 31,
        "paired keyboard thaw master record {master_key:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after paired keyboard thaw"
    );
    // Replace both grabs: the pointer grab alone freezes both masters, so
    // MASTER_POINTER must thaw only the keyboard and keep the pointer frozen.
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 3));
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 2));
    pump(&mut server);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(
            order,
            major_a,
            window,
            2,
            false,
            0,
            0,
            &button_grab_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "second master pointer grab failed: {reply:?}"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(order, major_a, window, 3, false, 1, 1, &key_grab_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "second master keyboard grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, 40, 20, 20, 0, 0, 0, None)
        .map_err(|status| format!("second frozen pointer motion failed: {status:?}"))?;
    server
        .submit_host_input(4, 5, 41, 0, 0, 39, 0, 0, None)
        .map_err(|status| format!("second frozen keyboard press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "second paired grabs did not freeze both masters"
    );
    // A slave request and an out-of-range time still do nothing.
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 4, 3, 0, 0),
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 10, xi2::MASTER_POINTER, 3, 0, 0),
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 40, xi2::MASTER_POINTER, 3, 0, 0),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "invalid AsyncPairedDevice thawed a second frozen record"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 31, xi2::MASTER_POINTER, 3, 0, 0),
    );
    pump(&mut server);
    let slave_key = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        slave_key.evtype == xi2::EVTYPE_KEY_PRESS
            && slave_key.deviceid == 5
            && slave_key.sourceid == 5
            && slave_key.detail == 39
            && slave_key.time == 41,
        "reverse paired keyboard thaw slave record {slave_key:?}"
    );
    let master_key = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        master_key.evtype == xi2::EVTYPE_KEY_PRESS
            && master_key.deviceid == 3
            && master_key.sourceid == 5
            && master_key.detail == 39
            && master_key.time == 41,
        "reverse paired keyboard thaw master record {master_key:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "MASTER_POINTER thaw also thawed the requested pointer"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 31, xi2::MASTER_KEYBOARD, 3, 0, 0),
    );
    pump(&mut server);
    let motion = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == 40,
        "reverse paired pointer thaw record {motion:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after reverse paired pointer thaw"
    );
    Ok(())
}

/// AsyncPairedDevice validates the request time against the latest active
/// grab of the connection and the real server clock, not only grabs that
/// contribute to the thaw.
pub fn paired_async_time_bound_uses_latest_active_grab() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x320, 0, 0, 80, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(10, 4, 11, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer slave failed: {status:?}"))?;
    server
        .submit_host_input(10, 7, 12, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant timing slave failed: {status:?}"))?;
    let motion_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[motion_mask]),
    );
    pump(&mut server);
    ensure!(
        !b.has_pending(),
        "selecting motion on the slave view returned an event"
    );
    // Advance the seat clock before creating grabs with explicit times so
    // both grab times are valid when the grabs are established.
    server
        .submit_host_input(11, 7, 25, 0, 0, 0, 0, 0, None)
        .map_err(|status| format!("revoke timing slave failed: {status:?}"))?;
    pump(&mut server);
    let pointer_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            0,
            10,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "master pointer grab at a valid time failed: {reply:?}"
    );
    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            3,
            false,
            1,
            1,
            20,
            &key_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "async keyboard grab at a valid time failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, 30, 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("frozen motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "sync pointer grab did not freeze paired motion"
    );
    for (invalid, description) in [
        (5u32, "early"),
        (
            15u32,
            "time between the contributing grab and the latest active grab",
        ),
        (40u32, "future time beyond the actual server clock"),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::allow_events(order, major_a, invalid, xi2::MASTER_KEYBOARD, 3, 0, 0),
        );
        pump(&mut server);
        ensure!(
            !a.has_pending() && !b.has_pending(),
            "{description} thawed frozen input"
        );
    }
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 20, xi2::MASTER_KEYBOARD, 3, 0, 0),
    );
    pump(&mut server);
    let motion = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == 30,
        "valid latest-grab time did not thaw the pointer record: {motion:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after latest-grab thaw"
    );
    // Invalid explicit grab times are rejected with InvalidTime and leave
    // the existing grabs and freeze state untouched. Current server time is
    // 30 while the pointer and keyboard grabs hold times 10 and 20.
    for (device, mask, time, description) in [
        (
            2u16,
            &pointer_mask.words,
            5u32,
            "pointer grab earlier than its last grab",
        ),
        (
            2u16,
            &pointer_mask.words,
            31u32,
            "pointer grab later than the server clock",
        ),
        (
            3u16,
            &key_mask.words,
            10u32,
            "keyboard grab earlier than its last grab",
        ),
        (
            3u16,
            &key_mask.words,
            60u32,
            "keyboard grab later than the server clock",
        ),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::grab_device_with_modes_at_time(
                order, major_a, window, device, false, 0, 0, time, mask,
            ),
        );
        let reply = a.packet();
        ensure!(
            reply[0] == 1 && reply[8] == 2,
            "{description} was not InvalidTime: {reply:?}"
        );
    }
    // The existing pointer grab was thawed by the latest-grab allowance, so
    // any accepted replacement would refreeze the motion; rejection keeps
    // the thaw in place.
    server
        .submit_host_input(1, 4, 31, 11, 11, 0, 0, 0, None)
        .map_err(|status| format!("motion after rejected grabs failed: {status:?}"))?;
    pump(&mut server);
    let motion = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == 31,
        "rejected grab changed the existing freeze state: {motion:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "motion after rejected grabs produced extra events"
    );
    // The original grab times remain the lower bounds: times just below
    // them still fail, while re-grabbing at the original times succeeds.
    for (device, mask, time, expected, description) in [
        (
            2u16,
            &pointer_mask.words,
            9u32,
            2u8,
            "pointer re-grab below the retained last-grab time",
        ),
        (
            2u16,
            &pointer_mask.words,
            10u32,
            0u8,
            "pointer re-grab at the retained last-grab time",
        ),
        (
            3u16,
            &key_mask.words,
            15u32,
            2u8,
            "keyboard re-grab below the retained last-grab time",
        ),
        (
            3u16,
            &key_mask.words,
            20u32,
            0u8,
            "keyboard re-grab at the retained last-grab time",
        ),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::grab_device_with_modes_at_time(
                order, major_a, window, device, false, 0, 0, time, mask,
            ),
        );
        let reply = a.packet();
        ensure!(
            reply[0] == 1 && reply[8] == expected,
            "{description}: {reply:?}"
        );
    }
    // With no active grab, a future request still fails and installs
    // nothing: another connection can then grab each device at server time.
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 2));
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 3));
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "ungrab emitted an event"
    );
    for (device, mask, time, description) in [
        (
            2u16,
            &pointer_mask.words,
            5u32,
            "pointer grab below the retained last-grab time",
        ),
        (
            2u16,
            &pointer_mask.words,
            60u32,
            "pointer grab later than the server clock",
        ),
        (
            3u16,
            &key_mask.words,
            10u32,
            "keyboard grab below the retained last-grab time",
        ),
        (
            3u16,
            &key_mask.words,
            60u32,
            "keyboard grab later than the server clock",
        ),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::grab_device_with_modes_at_time(
                order, major_a, window, device, false, 1, 1, time, mask,
            ),
        );
        let reply = a.packet();
        ensure!(
            reply[0] == 1 && reply[8] == 2,
            "{description} was not InvalidTime: {reply:?}"
        );
    }
    for (device, mask) in [(2u16, &pointer_mask.words), (3u16, &key_mask.words)] {
        b.send_and_pump(
            &mut server,
            &xi2::grab_device_with_modes_at_time(
                order, major_b, window, device, false, 1, 1, 0, mask,
            ),
        );
        let reply = b.packet();
        ensure!(
            reply[0] == 1 && reply[8] == 0,
            "rejected grab installed an active grab on device {device}: {reply:?}"
        );
    }
    Ok(())
}

/// XI2 grab and allowance time checks follow the monotonic host clock across
/// a 32-bit wire timestamp wrap while events keep CARD32 timestamps.
pub fn xi2_grab_and_allow_times_cross_wire_wrap() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    const PRE_WRAP: u32 = 0xffff_fff0;
    const POST_WRAP: u64 = 0x1_0000_0005;
    const POST_WIRE: u32 = 0x0000_0005;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x340, 0, 0, 80, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer slave failed: {status:?}"))?;
    server
        .submit_host_input(10, 6, 21, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant timing slave failed: {status:?}"))?;
    server
        .submit_host_input(10, 7, 22, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant wrap slave failed: {status:?}"))?;
    let motion_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[motion_mask]),
    );
    pump(&mut server);
    // Bring the host clock to the last millisecond before the wire wrap.
    server
        .submit_host_input(11, 6, u64::from(PRE_WRAP), 0, 0, 0, 0, 0, None)
        .map_err(|status| format!("pre-wrap clock advance failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "pre-wrap clock advance emitted an event"
    );
    server
        .submit_host_input(1, 4, u64::from(PRE_WRAP), 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("pre-wrap baseline motion failed: {status:?}"))?;
    pump(&mut server);
    let baseline = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        baseline.evtype == xi2::EVTYPE_MOTION
            && baseline.deviceid == 4
            && baseline.sourceid == 4
            && baseline.time == PRE_WRAP,
        "pre-wrap baseline motion record {baseline:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after pre-wrap baseline motion"
    );
    let pointer_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS]);
    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS]);
    // Retain a pre-wrap keyboard last-grab time, then release it.
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            3,
            false,
            1,
            1,
            PRE_WRAP,
            &key_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "pre-wrap keyboard grab failed: {reply:?}"
    );
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 3));
    pump(&mut server);
    // Keep a synchronous pointer grab active across the wire wrap.
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            PRE_WRAP,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "pre-wrap pointer grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, u64::from(PRE_WRAP + 11), 11, 11, 0, 0, 0, None)
        .map_err(|status| format!("pre-wrap frozen motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "synchronous pointer grab did not freeze pre-wrap motion"
    );
    // Revoking another source advances the committed host boundary past the
    // wrap without touching the active pointer grab or its frozen input.
    server
        .submit_host_input(11, 7, POST_WRAP, 0, 0, 0, 0, 0, None)
        .map_err(|status| format!("post-wrap clock advance failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "advancing the host clock emitted an event"
    );
    server
        .submit_host_input(1, 4, POST_WRAP, 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("post-wrap frozen motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "synchronous pointer grab did not freeze post-wrap motion"
    );
    // An earlier or future explicit time still leaves the grab frozen.
    for (invalid, description) in [
        (PRE_WRAP - 1, "pre-wrap time earlier than the grab"),
        (POST_WIRE + 1, "time later than the wrapped server clock"),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::allow_events(order, major_a, invalid, xi2::MASTER_POINTER, 0, 0, 0),
        );
        pump(&mut server);
        ensure!(
            !a.has_pending() && !b.has_pending(),
            "{description} thawed the active grab"
        );
    }
    // The post-wrap explicit time resolves to the true host clock and thaws
    // both frozen records in order.
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, POST_WIRE, xi2::MASTER_POINTER, 0, 0, 0),
    );
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "post-wrap AllowEvents time did not thaw the active grab's frozen input"
    );
    for expected_time in [PRE_WRAP + 11, POST_WIRE] {
        let motion = xi2::parse_record(order, &b.generic_event())?;
        ensure!(
            motion.evtype == xi2::EVTYPE_MOTION
                && motion.deviceid == 4
                && motion.sourceid == 4
                && motion.time == expected_time,
            "post-wrap AllowEvents motion {motion:?}"
        );
    }
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "post-wrap AllowEvents produced extra events"
    );
    // Ungrab keeps the pre-wrap last-grab history; CurrentTime and a valid
    // post-wrap explicit time must still succeed.
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 2));
    pump(&mut server);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            0,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "CurrentTime pointer grab after the wire wrap failed: {reply:?}"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            3,
            false,
            1,
            1,
            POST_WIRE,
            &key_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "post-wrap explicit keyboard grab failed: {reply:?}"
    );
    pump(&mut server);
    // Out-of-range explicit times still fail with InvalidTime and leave the
    // active grabs untouched.
    for (device, mask, time, description) in [
        (
            2u16,
            &pointer_mask.words,
            PRE_WRAP - 1,
            "pointer grab earlier than the wrapped last grab",
        ),
        (
            2u16,
            &pointer_mask.words,
            POST_WIRE + 1,
            "pointer grab later than the wrapped server clock",
        ),
        (
            3u16,
            &key_mask.words,
            PRE_WRAP - 1,
            "keyboard grab earlier than the wrapped last grab",
        ),
        (
            3u16,
            &key_mask.words,
            POST_WIRE + 1,
            "keyboard grab later than the wrapped server clock",
        ),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::grab_device_with_modes_at_time(
                order, major_a, window, device, false, 1, 1, time, mask,
            ),
        );
        let reply = a.packet();
        ensure!(
            reply[0] == 1 && reply[8] == 2,
            "{description} was not InvalidTime: {reply:?}"
        );
    }
    for (device, mask) in [(2u16, &pointer_mask.words), (3u16, &key_mask.words)] {
        b.send_and_pump(
            &mut server,
            &xi2::grab_device_with_modes_at_time(
                order, major_b, window, device, false, 1, 1, 0, mask,
            ),
        );
        let reply = b.packet();
        ensure!(
            reply[0] == 1 && reply[8] == 1,
            "rejected wrapped grab displaced the active grab on device {device}: {reply:?}"
        );
    }
    // The rejected requests did not change the existing grab's freeze state.
    server
        .submit_host_input(1, 4, POST_WRAP + 1, 13, 13, 0, 0, 0, None)
        .map_err(|status| format!("motion after rejected wrapped grabs failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "rejected wrapped grab changed the existing freeze state"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, POST_WIRE, xi2::MASTER_POINTER, 0, 0, 0),
    );
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "rejected wrapped grabs changed the existing grab's thaw"
    );
    let motion = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == POST_WIRE + 1,
        "motion after rejected wrapped grabs {motion:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "motion after rejected wrapped grabs produced extra events"
    );
    // With no active grab, rejected requests install nothing: another
    // connection can still grab both devices at CurrentTime.
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 2));
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 3));
    pump(&mut server);
    for (device, mask, time, description) in [
        (
            2u16,
            &pointer_mask.words,
            PRE_WRAP - 1,
            "pointer grab below the retained wrapped last-grab time",
        ),
        (
            2u16,
            &pointer_mask.words,
            POST_WIRE + 2,
            "pointer grab later than the wrapped server clock",
        ),
        (
            3u16,
            &key_mask.words,
            PRE_WRAP - 1,
            "keyboard grab below the retained wrapped last-grab time",
        ),
        (
            3u16,
            &key_mask.words,
            POST_WIRE + 2,
            "keyboard grab later than the wrapped server clock",
        ),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::grab_device_with_modes_at_time(
                order, major_a, window, device, false, 1, 1, time, mask,
            ),
        );
        let reply = a.packet();
        ensure!(
            reply[0] == 1 && reply[8] == 2,
            "{description} was not InvalidTime: {reply:?}"
        );
    }
    for (device, mask) in [(2u16, &pointer_mask.words), (3u16, &key_mask.words)] {
        b.send_and_pump(
            &mut server,
            &xi2::grab_device_with_modes_at_time(
                order, major_b, window, device, false, 1, 1, 0, mask,
            ),
        );
        let reply = b.packet();
        ensure!(
            reply[0] == 1 && reply[8] == 0,
            "rejected wrapped grab installed an active grab on device {device}: {reply:?}"
        );
    }
    Ok(())
}

/// AsyncPairedDevice selects the truly latest grab across a wire timestamp
/// wrap and thaws only the requested paired path.
pub fn paired_async_wrap_selects_latest_grab_and_thaws_target() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    const PRE_WRAP: u32 = 0xffff_fff0;
    const POST_WRAP: u64 = 0x1_0000_0005;
    const POST_WIRE: u32 = 0x0000_0005;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x360, 0, 0, 80, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer slave failed: {status:?}"))?;
    server
        .submit_host_input(10, 5, 21, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    server
        .submit_host_input(10, 6, 22, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant timing slave failed: {status:?}"))?;
    server
        .submit_host_input(10, 7, 23, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant wrap slave failed: {status:?}"))?;
    let motion_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    let key_mask = xi2::Mask::of(5, &[xi2::EVTYPE_KEY_PRESS]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[motion_mask, key_mask]),
    );
    pump(&mut server);
    server
        .submit_host_input(11, 6, u64::from(PRE_WRAP), 0, 0, 0, 0, 0, None)
        .map_err(|status| format!("pre-wrap clock advance failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "pre-wrap clock advance emitted an event"
    );
    server
        .submit_host_input(1, 4, u64::from(PRE_WRAP), 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("pre-wrap baseline motion failed: {status:?}"))?;
    pump(&mut server);
    let baseline = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        baseline.evtype == xi2::EVTYPE_MOTION && baseline.time == PRE_WRAP,
        "pre-wrap paired baseline record {baseline:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after pre-wrap paired baseline"
    );
    let pointer_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS]);
    let keyboard_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS]);
    // Pointer grab stays at the pre-wrap time; the keyboard grab is installed
    // after the host clock crosses the wrap.
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            PRE_WRAP,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "pre-wrap pointer grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(11, 7, POST_WRAP, 0, 0, 0, 0, 0, None)
        .map_err(|status| format!("post-wrap clock advance failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "advancing the host clock emitted an event"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            3,
            false,
            0,
            1,
            POST_WIRE,
            &keyboard_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "post-wrap keyboard grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, POST_WRAP, 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("frozen pointer motion failed: {status:?}"))?;
    server
        .submit_host_input(4, 5, POST_WRAP, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("frozen keyboard press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "wrapped paired grabs did not freeze both masters"
    );
    // A time earlier than both grabs, and a time that is after the pointer
    // grab but before the later keyboard grab, must both do nothing.
    for (invalid, description) in [
        (0xffff_ffef, "pair time earlier than both grabs"),
        (
            0xffff_ffff,
            "pair time between the pointer and keyboard grabs",
        ),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::allow_events(order, major_a, invalid, xi2::MASTER_KEYBOARD, 3, 0, 0),
        );
        pump(&mut server);
        ensure!(
            !a.has_pending() && !b.has_pending(),
            "{description} thawed a frozen record"
        );
    }
    // The post-wrap keyboard grab is the latest grab, so its explicit time
    // thaws the pointer path while the keyboard stays frozen.
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, POST_WIRE, xi2::MASTER_KEYBOARD, 3, 0, 0),
    );
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "wrapped paired pointer thaw did not release the frozen motion"
    );
    let motion = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == POST_WIRE,
        "wrapped paired pointer thaw record {motion:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "wrapped paired pointer thaw also released the keyboard path"
    );
    // The opposite direction thaws only the keyboard path.
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, POST_WIRE, xi2::MASTER_POINTER, 3, 0, 0),
    );
    pump(&mut server);
    ensure!(
        b.has_pending() && a.has_pending(),
        "wrapped paired keyboard thaw did not release the frozen key press"
    );
    let slave_key = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        slave_key.evtype == xi2::EVTYPE_KEY_PRESS
            && slave_key.deviceid == 5
            && slave_key.sourceid == 5
            && slave_key.detail == 38
            && slave_key.time == POST_WIRE,
        "wrapped paired keyboard thaw slave record {slave_key:?}"
    );
    let master_key = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        master_key.evtype == xi2::EVTYPE_KEY_PRESS
            && master_key.deviceid == 3
            && master_key.sourceid == 5
            && master_key.detail == 38
            && master_key.time == POST_WIRE,
        "wrapped paired keyboard thaw master record {master_key:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "wrapped paired keyboard thaw produced extra events"
    );
    Ok(())
}

/// Ordinary and tracked host input advance the validation clock with the
/// full monotonic timestamp across a half-range jump and the wire wrap;
/// grabs and XIAllowEvents follow it without rewriting event timestamps.
pub fn ordinary_and_tracked_input_time_crosses_half_range_and_wire_wrap() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    const BASE: u64 = 10;
    const HALF: u64 = 0x9000_0010;
    const PRE_WRAP: u32 = 0xffff_fff0;
    const POST_WRAP: u64 = 0x1_0000_0005;
    const POST_WIRE: u32 = 0x0000_0005;
    const TRACKED: u64 = 0x2_0000_0040;
    const TRACKED_EARLIER_WIRE: u32 = 0xffff_ff00;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x380, 0, 0, 80, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(10, 4, 1, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer slave failed: {status:?}"))?;
    let slave_motion = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    let master_events = xi2::Mask::of(2, &[xi2::EVTYPE_MOTION, xi2::EVTYPE_BUTTON_PRESS]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[slave_motion, master_events]),
    );
    pump(&mut server);
    let pointer_mask = xi2::Mask::of(2, &[xi2::EVTYPE_MOTION]);
    ensure!(
        server.inject_input(1, 10, 10, 0, 0, BASE) == xserver_core::Status::Ok,
        "baseline ordinary motion was rejected"
    );
    pump(&mut server);
    let baseline = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        baseline.evtype == xi2::EVTYPE_MOTION
            && baseline.deviceid == 2
            && baseline.time == BASE as u32,
        "baseline ordinary motion record {baseline:?}"
    );
    ensure!(
        server.inject_input(1, 11, 11, 0, 0, HALF) == xserver_core::Status::Ok,
        "half-range ordinary motion was rejected"
    );
    pump(&mut server);
    let half = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        half.evtype == xi2::EVTYPE_MOTION && half.deviceid == 2 && half.time == HALF as u32,
        "half-range ordinary motion record {half:?}"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            HALF as u32,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "half-range explicit pointer grab failed: {reply:?}"
    );
    pump(&mut server);
    ensure!(
        server.inject_input(4, 0, 0, 38, 0, HALF + 11) == xserver_core::Status::Ok,
        "half-range ordinary key press was rejected"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "half-range ordinary key press emitted an event"
    );
    ensure!(
        server.inject_input(1, 12, 12, 0, 0, HALF + 11) == xserver_core::Status::Ok,
        "half-range frozen motion was rejected"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "half-range synchronous grab did not freeze pointer motion"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(
            order,
            major_a,
            (HALF + 100) as u32,
            xi2::MASTER_POINTER,
            0,
            0,
            0,
        ),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "future half-range AllowEvents time thawed the grab"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(
            order,
            major_a,
            (HALF + 11) as u32,
            xi2::MASTER_POINTER,
            0,
            0,
            0,
        ),
    );
    pump(&mut server);
    let thawed = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        thawed.evtype == xi2::EVTYPE_MOTION
            && thawed.deviceid == 2
            && thawed.time == (HALF + 11) as u32,
        "half-range AllowEvents motion record {thawed:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "half-range AllowEvents produced extra events"
    );
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 2));
    pump(&mut server);
    ensure!(
        server.inject_input(1, 10, 10, 0, 0, u64::from(PRE_WRAP)) == xserver_core::Status::Ok,
        "pre-wrap ordinary motion was rejected"
    );
    pump(&mut server);
    let pre = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        pre.evtype == xi2::EVTYPE_MOTION && pre.deviceid == 2 && pre.time == PRE_WRAP,
        "pre-wrap ordinary motion record {pre:?}"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            PRE_WRAP,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "pre-wrap explicit pointer grab failed: {reply:?}"
    );
    pump(&mut server);
    ensure!(
        server.inject_input(5, 0, 0, 38, 0, POST_WRAP) == xserver_core::Status::Ok,
        "post-wrap ordinary key release was rejected"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "post-wrap ordinary key release emitted an event"
    );
    ensure!(
        server.inject_input(1, 12, 12, 0, 0, POST_WRAP) == xserver_core::Status::Ok,
        "post-wrap ordinary motion was rejected"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "wrapped synchronous grab did not freeze pointer motion"
    );
    for (invalid, description) in [
        (PRE_WRAP - 1, "time earlier than the wrapped grab"),
        (POST_WIRE + 1, "time later than the wrapped clock"),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::allow_events(order, major_a, invalid, xi2::MASTER_POINTER, 0, 0, 0),
        );
        pump(&mut server);
        ensure!(
            !a.has_pending() && !b.has_pending(),
            "{description} thawed the wrapped grab"
        );
    }
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, POST_WIRE, xi2::MASTER_POINTER, 0, 0, 0),
    );
    pump(&mut server);
    let post = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        post.evtype == xi2::EVTYPE_MOTION && post.deviceid == 2 && post.time == POST_WIRE,
        "post-wrap AllowEvents motion record {post:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "post-wrap AllowEvents produced extra events"
    );
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 2));
    pump(&mut server);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            0,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "CurrentTime pointer grab after wrapped ordinary input failed: {reply:?}"
    );
    pump(&mut server);
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 2));
    pump(&mut server);
    let press_id = server
        .inject_tracked_press(2, 10, 10, 0, 1, TRACKED)
        .map_err(|status| format!("tracked press across ranges failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS
            && press.detail == 1
            && press.time == TRACKED as u32,
        "tracked press record across ranges {press:?}"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            TRACKED_EARLIER_WIRE,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "explicit grab below the tracked clock wire value failed: {reply:?}"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            TRACKED as u32 + 16,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 2,
        "future grab after tracked input was not InvalidTime: {reply:?}"
    );
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 2));
    pump(&mut server);
    let _ = server
        .finish_tracked_press(press_id, TRACKED + 1, 1)
        .map_err(|status| format!("finish tracked press failed: {status:?}"))?;
    pump(&mut server);
    Ok(())
}

/// XTEST uses the current server event time rather than the request count,
/// so interleaved FakeInput at a high clock keeps grab and XIAllowEvents
/// boundaries on the true host epoch.
pub fn xtest_uses_server_event_time_at_high_clock() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    const H: u64 = 0x1_ffff_ff00;
    const H_WIRE: u32 = 0xffff_ff00;
    const FUTURE_WIRE: u32 = 0xffff_ff06;
    let order = Order::Le;
    let mut server = xtest_pairing_server();
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut b, &mut server, order, 0x300, 0, 0, 80, 80, KEY_PRESS);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    let (xtest_major, _, _) = session::extension_identity(&mut a, &mut server, order, b"XTEST")
        .ok_or("XTEST extension is not advertised")?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    for (device, detail) in [(4u32, 25u32), (5, 2), (6, 2)] {
        server
            .submit_host_input(10, device, 1, 0, 0, detail, 0, 0, None)
            .map_err(|status| format!("grant device {device} failed: {status:?}"))?;
    }
    let motion_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[motion_mask]),
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, H, 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("high-clock baseline motion failed: {status:?}"))?;
    pump(&mut server);
    let baseline = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        baseline.evtype == xi2::EVTYPE_MOTION && baseline.deviceid == 4 && baseline.time == H_WIRE,
        "high-clock baseline motion record {baseline:?}"
    );
    let pointer_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            0,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "high-clock CurrentTime pointer grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(4, 5, H + 1, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("high-clock ordinary key press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "high-clock ordinary key press was not delivered to the focus window"
    );
    let key = b.event();
    ensure!(
        key[0] == 2 && key[1] == 38 && order.u32(&key[4..8]) == H_WIRE + 1,
        "high-clock ordinary key press event time {} (type {}, detail {})",
        order.u32(&key[4..8]),
        key[0],
        key[1]
    );
    server
        .submit_host_input(1, 4, H + 1, 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("high-clock frozen motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "high-clock synchronous grab did not freeze pointer motion"
    );
    a.send_and_pump(
        &mut server,
        &crate::xtest_protocol::fake_input(order, xtest_major, 2, 39, 0, 0, 0, 0),
    );
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "XTEST KeyPress at a high clock was not delivered to the focus window"
    );
    let fake = b.event();
    ensure!(
        fake[0] == 2 && fake[1] == 39 && order.u32(&fake[4..8]) == H_WIRE + 1,
        "XTEST KeyPress event time {} (type {}, detail {}); expected server time {}",
        order.u32(&fake[4..8]),
        fake[0],
        fake[1],
        H_WIRE + 1
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "XTEST KeyPress at a high clock left extra events"
    );
    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            3,
            false,
            1,
            1,
            FUTURE_WIRE,
            &key_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 2,
        "future keyboard grab after high-clock FakeInput was not InvalidTime: {reply:?}"
    );
    for (invalid, description) in [
        (H_WIRE - 1, "time earlier than the high-clock grab"),
        (FUTURE_WIRE, "future time after high-clock FakeInput"),
    ] {
        a.send_and_pump(
            &mut server,
            &xi2::allow_events(order, major_a, invalid, xi2::MASTER_POINTER, 0, 0, 0),
        );
        pump(&mut server);
        ensure!(
            !a.has_pending() && !b.has_pending(),
            "{description} thawed the frozen motion"
        );
    }
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, H_WIRE + 1, xi2::MASTER_POINTER, 0, 0, 0),
    );
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "current high-clock AllowEvents time did not thaw the frozen motion"
    );
    let motion = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == H_WIRE + 1,
        "high-clock thawed motion record {motion:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "high-clock AllowEvents produced extra events"
    );
    server
        .submit_host_input(11, 6, H + 2, 0, 0, 0, 0, 0, None)
        .map_err(|status| format!("high-clock synchronous revoke failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "high-clock synchronous host submission emitted an event"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            3,
            false,
            1,
            1,
            H_WIRE + 2,
            &key_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "keyboard grab at the post-submission server time failed: {reply:?}"
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            3,
            false,
            1,
            1,
            H_WIRE + 3,
            &key_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 2,
        "post-submission synchronous host time let a future grab install: {reply:?}"
    );
    Ok(())
}

/// XTEST stamps new events with the current server time even after thawing an
/// older frozen record whose original wire timestamp is retained.
pub fn xtest_after_thaw_uses_current_server_time() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    const PRE_WRAP: u32 = 0xffff_fff0;
    const POST_WRAP: u64 = 0x1_0000_0005;
    const POST_WIRE: u32 = 0x0000_0005;
    let order = Order::Le;
    let mut server = xtest_pairing_server();
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut b, &mut server, order, 0x300, 0, 0, 80, 80, KEY_PRESS);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    let (xtest_major, _, _) = session::extension_identity(&mut a, &mut server, order, b"XTEST")
        .ok_or("XTEST extension is not advertised")?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    for (device, detail) in [(4u32, 25u32), (5, 2)] {
        server
            .submit_host_input(10, device, 1, 0, 0, detail, 0, 0, None)
            .map_err(|status| format!("grant device {device} failed: {status:?}"))?;
    }
    let motion_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[motion_mask]),
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, u64::from(PRE_WRAP), 10, 10, 0, 0, 0, None)
        .map_err(|status| format!("pre-wrap baseline motion failed: {status:?}"))?;
    pump(&mut server);
    let baseline = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        baseline.evtype == xi2::EVTYPE_MOTION && baseline.time == PRE_WRAP,
        "pre-wrap baseline motion record {baseline:?}"
    );
    let pointer_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes_at_time(
            order,
            major_a,
            window,
            2,
            false,
            0,
            1,
            PRE_WRAP,
            &pointer_mask.words,
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[8] == 0,
        "pre-wrap pointer grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(1, 4, u64::from(PRE_WRAP), 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("frozen pre-wrap motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "pre-wrap synchronous grab did not freeze the motion"
    );
    server
        .submit_host_input(4, 5, POST_WRAP, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("post-wrap keyboard commit failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "post-wrap keyboard commit was not delivered to the focus window"
    );
    let key = b.event();
    ensure!(
        key[0] == 2 && key[1] == 38 && order.u32(&key[4..8]) == POST_WIRE,
        "post-wrap keyboard commit event time {}; expected {}",
        order.u32(&key[4..8]),
        POST_WIRE
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "post-wrap keyboard commit left extra events"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, POST_WIRE, xi2::MASTER_POINTER, 0, 0, 0),
    );
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "AllowEvents at the current post-wrap time did not thaw the old motion"
    );
    let motion = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == PRE_WRAP,
        "thawed motion did not retain its original wire time: {motion:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "thawing the old motion produced extra events"
    );
    a.send_and_pump(
        &mut server,
        &crate::xtest_protocol::fake_input(order, xtest_major, 2, 39, 0, 0, 0, 0),
    );
    pump(&mut server);
    ensure!(
        b.has_pending(),
        "XTEST KeyPress after the thaw was not delivered to the focus window"
    );
    let fake = b.event();
    ensure!(
        fake[0] == 2 && fake[1] == 39 && order.u32(&fake[4..8]) == POST_WIRE,
        "XTEST KeyPress after thawing old motion used wire time {} (type {}, detail {}); expected current server time {}",
        order.u32(&fake[4..8]),
        fake[0],
        fake[1],
        POST_WIRE
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "XTEST KeyPress after the thaw left extra events"
    );
    a.send_and_pump(&mut server, &xi2::ungrab_device(order, major_a, 2));
    pump(&mut server);
    Ok(())
}

/// SyncDevice allowance survives a SET_GROUP command and a masked discard,
/// then refreezes after the next actually reported key event.
pub fn sync_device_group_and_discarded_events_keep_allowance() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    ensure!(
        server.set_host_input_keymap(host_two_group_keymap()) == xserver_core::Status::Ok,
        "preset keymap failed"
    );
    let mut a = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(order, major, window, 3, false, 0, 1, &key_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "master keyboard grab failed: {reply:?}"
    );
    pump(&mut server);
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 3, 1, 0, 0));
    pump(&mut server);
    server
        .submit_host_input(12, 3, 20, 0, 0, 1, 0, 0, None)
        .map_err(|status| format!("set group failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "SET_GROUP emitted a key event or consumed the allowance"
    );
    server
        .submit_host_input(4, 3, 30, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("key press after group failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_KEY_PRESS
            && press.detail == 38
            && press.deviceid == 3
            && press.sourceid == 3
            && press.time == 30,
        "group key record {press:?}"
    );
    ensure!(
        press.raw[79] == 1,
        "key press did not observe the locked group"
    );
    ensure!(!a.has_pending(), "extra event after allowed key press");
    server
        .submit_host_input(5, 3, 31, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("masked release failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "event queued while refrozen bypassed the synchronous grab"
    );
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 3, 1, 0, 0));
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "masked release was reported to the grab owner"
    );
    server
        .submit_host_input(4, 3, 32, 0, 0, 39, 0, 0, None)
        .map_err(|status| format!("key press after discard failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_KEY_PRESS && press.detail == 39 && press.time == 32,
        "key after discarded event {press:?}"
    );
    ensure!(press.raw[79] == 1, "later key press lost the locked group");
    ensure!(!a.has_pending(), "extra event after discard key");
    server
        .submit_host_input(4, 3, 33, 0, 0, 40, 0, 0, None)
        .map_err(|status| format!("second refreezed key failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "SyncDevice did not refreeze after the reported event"
    );
    Ok(())
}

/// Replay skips the original grab window and its ancestors even when the
/// frozen report window differs from the grab window under owner_events.
pub fn xi2_replay_owner_events_keeps_target_passive_grab() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x500);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    let press_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_a, child, &[press_mask.clone()]),
    );
    let reply = a.roundtrip(&mut server, &xi2::query_version(order, major_a, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "selection failed: {reply:?}"
    );
    let ancestor = xi2::passive_grab_device(
        order,
        major_a,
        0,
        parent,
        0,
        1,
        2,
        0,
        0,
        1,
        true,
        &press_mask.words,
        &[0],
    );
    a.send_and_pump(&mut server, &ancestor);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "ancestor passive grab failed: {:?}",
        reply.get(0..40)
    );
    let successor = xi2::passive_grab_device(
        order,
        major_b,
        0,
        child,
        0,
        1,
        2,
        0,
        1,
        1,
        false,
        &press_mask.words,
        &[0],
    );
    b.send_and_pump(&mut server, &successor);
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "successor passive grab failed: {:?}",
        reply.get(0..40)
    );
    pump(&mut server);
    assert_eq!(
        server.inject_input(2, 10, 10, 0, 1, 30),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS
            && press.deviceid == 2
            && press.detail == 1
            && press.event == child,
        "owner_events report record {press:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after original press"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 2, 2, 0, 0),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "original grab received the replayed press"
    );
    let replay = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        replay.evtype == xi2::EVTYPE_BUTTON_PRESS
            && replay.deviceid == 2
            && replay.sourceid == 2
            && replay.detail == 1
            && replay.event == child
            && replay.time == 30,
        "successor replay record {replay:?}"
    );
    ensure!(!b.has_pending(), "extra events after successor replay");
    Ok(())
}

/// Key replay core fallback keeps the original focus target, pre-transition
/// state, and pointer coordinates rather than the live values at replay time.
pub fn xi2_replay_key_core_fallback_uses_original_focus() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let mut c = Client::connect(&mut server, order);
    let first = map_window(&mut a, &mut server, order, 0x300, 10, 20, 80, 80, 0);
    let second = map_window(&mut a, &mut server, order, 0x310, 100, 0, 80, 80, 0);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 20, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    select_mask(&mut b, &mut server, order, first, KEY_PRESS);
    select_mask(&mut c, &mut server, order, second, KEY_PRESS);
    set_focus(&mut a, &mut server, order, first);
    pump(&mut server);
    server
        .submit_host_input(1, 2, 10, 20, 30, 0, 0, 0, None)
        .map_err(|status| format!("pre-press motion failed: {status:?}"))?;
    server
        .submit_host_input(2, 2, 15, 20, 30, 1, 0, 0, None)
        .map_err(|status| format!("pre-press button failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "pre-press pointer state leaked an event"
    );
    let grab_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]);
    let grab = xi2::passive_grab_device(
        order,
        major,
        0,
        a.root,
        0,
        0,
        3,
        1,
        0,
        1,
        false,
        &grab_mask.words,
        &[0],
    );
    a.send_and_pump(&mut server, &grab);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "root passive key grab failed: {:?}",
        reply.get(0..40)
    );
    pump(&mut server);
    server
        .submit_host_input(4, 4, 30, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("slave key press failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_KEY_PRESS
            && press.deviceid == 3
            && press.sourceid == 4
            && press.detail == 38
            && press.event == a.root
            && press.time == 30,
        "original key grab record {press:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra events after original key press"
    );
    server
        .submit_host_input(3, 2, 32, 60, 70, 1, 0, 0, None)
        .map_err(|status| format!("pointer release before replay failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "pointer state change before replay leaked an event"
    );
    set_focus(&mut a, &mut server, order, second);
    pump(&mut server);
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 3, 2, 0, 0));
    pump(&mut server);
    ensure!(!a.has_pending(), "old key grab received the replay");
    let core = b.next_event();
    ensure!(
        core[0] & 0x7f == 2
            && core[1] == 38
            && order.u32(&core[4..8]) == 30
            && order.u32(&core[12..16]) == first
            && order.u16(&core[20..22]) == 20
            && order.u16(&core[22..24]) == 30
            && order.u16(&core[24..26]) == 10
            && order.u16(&core[26..28]) == 10
            && order.u16(&core[28..30]) == 1 << 8,
        "core key replay record {:?}",
        &core[..32]
    );
    ensure!(
        !b.has_pending() && !c.has_pending(),
        "extra events after core key replay, or replay followed the new focus"
    );
    Ok(())
}

/// Replay passive-grab matching uses the original report's modifier state, not
/// the live modifiers after the frozen key was committed.  A Shift press with
/// passive modifiers `[0]` therefore activates the successor grab even though
/// live modifiers are already `1`.
pub fn xi2_replay_passive_grab_uses_original_modifiers() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let mut c = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x500);
    let _ = parent;
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 5, 20, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard slave failed: {status:?}"))?;
    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]);
    b.send_and_pump(
        &mut server,
        &xi2::passive_grab_device(
            order,
            major_b,
            0,
            child,
            0,
            0,
            3,
            1,
            1,
            1,
            false,
            &key_mask.words,
            &[0],
        ),
    );
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "child passive key grab failed: {:?}",
        reply.get(0..40)
    );
    select_mask(&mut c, &mut server, order, child, KEY_PRESS);
    set_focus(&mut a, &mut server, order, child);
    pump(&mut server);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(order, major_a, a.root, 3, false, 0, 1, &key_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "root explicit sync keyboard grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(4, 5, 30, 0, 0, 50, 0, 0, None)
        .map_err(|status| format!("frozen Shift press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "synchronous grab did not freeze the Shift press"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 3, 1, 0, 0),
    );
    pump(&mut server);
    let report = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        report.evtype == xi2::EVTYPE_KEY_PRESS
            && report.deviceid == 3
            && report.sourceid == 5
            && report.detail == 50
            && report.time == 30
            && report.event == a.root
            && order.u32(&report.raw[60..64]) == 0,
        "original Shift report {report:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra events after the original Shift report"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 3, 2, 0, 0),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "old sync grab received the replayed Shift press"
    );
    let replay = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        replay.evtype == xi2::EVTYPE_KEY_PRESS
            && replay.deviceid == 3
            && replay.sourceid == 5
            && replay.detail == 50
            && replay.time == 30
            && replay.event == child
            && order.u32(&replay.raw[60..64]) == 0,
        "passive replay record with live modifiers {replay:?}"
    );
    ensure!(
        !c.has_pending(),
        "core subscriber received the replayed press instead of the passive grab"
    );
    server
        .submit_host_input(5, 5, 40, 0, 0, 50, 0, 0, None)
        .map_err(|status| format!("Shift release failed: {status:?}"))?;
    pump(&mut server);
    let release = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_KEY_RELEASE
            && release.deviceid == 3
            && release.sourceid == 5
            && release.detail == 50
            && release.time == 40,
        "passive successor missed Shift release: {release:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra events after the Shift release"
    );
    Ok(())
}

/// Replay emits window-relative coordinates from the original pixels rather
/// than subtracting the encoded origin from a saturated root coordinate.
pub fn xi2_replay_saturated_coordinates_preserve_window_offset() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server_sized(true, 64, u16::MAX, u16::MAX);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 32767, 0, 32768, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 65534, 0);
    server
        .submit_host_input(10, 4, 20, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer slave failed: {status:?}"))?;
    let press_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS]);
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, window, &[press_mask.clone()]),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(reply[0] == 1 && reply[1] == 0, "pointer subscriber failed");
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(order, major_a, window, 2, false, 0, 1, &press_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "explicit sync pointer grab failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(2, 4, 30, 65534, 0, 1, 0, 0, None)
        .map_err(|status| format!("saturated frozen press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "sync pointer grab did not freeze the saturated press"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 2, 1, 0, 0),
    );
    pump(&mut server);
    let report = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        report.evtype == xi2::EVTYPE_BUTTON_PRESS
            && report.deviceid == 2
            && report.sourceid == 4
            && report.detail == 1
            && report.time == 30
            && report.event == window
            && order.u32(&report.raw[32..36]) as i32 == i32::MAX
            && order.u32(&report.raw[40..44]) as i32 == 32767 << 16,
        "original saturated press record {report:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after the original saturated press"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 2, 2, 0, 0),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "old pointer grab received the replayed saturated press"
    );
    let replay = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        replay.evtype == xi2::EVTYPE_BUTTON_PRESS
            && replay.deviceid == 2
            && replay.sourceid == 4
            && replay.detail == 1
            && replay.time == 30
            && replay.event == window
            && order.u32(&replay.raw[32..36]) as i32 == i32::MAX
            && order.u32(&replay.raw[40..44]) as i32 == 32767 << 16,
        "replayed saturated press coordinates {replay:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after the replayed saturated press"
    );
    Ok(())
}

/// An explicit sync grab becomes replayable only after SyncDevice reports an
/// event to its owner; neither the initial grab nor an undelivered report is.
/// Replay keeps the original pre-transition state and pointer coordinates.
pub fn explicit_sync_grab_replays_only_reported_report() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x300, 0, 0, 80, 80, 0);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let _ = negotiate_xi2(&mut b, &mut server, order)?;
    activate(&mut server, 10, 10);
    select_mask(&mut b, &mut server, order, window, KEY_PRESS | KEY_RELEASE);
    set_focus(&mut b, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(1, 2, 10, 15, 25, 0, 0, 0, None)
        .map_err(|status| format!("pre-press motion failed: {status:?}"))?;
    server
        .submit_host_input(2, 2, 11, 15, 25, 1, 0, 0, None)
        .map_err(|status| format!("pre-press button failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "pre-press pointer state leaked an event"
    );
    let key_mask = xi2::Mask::of(3, &[xi2::EVTYPE_KEY_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(order, major_a, window, 3, false, 0, 1, &key_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "explicit sync keyboard grab failed: {reply:?}"
    );
    pump(&mut server);
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 3, 2, 0, 0),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "ReplayDevice before any reported event delivered to the grab owner"
    );
    ensure!(
        !b.has_pending(),
        "ReplayDevice before any reported event delivered to the subscriber"
    );
    server
        .submit_host_input(4, 3, 30, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("frozen key press failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "undelivered key escaped the explicit sync grab"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 3, 2, 0, 0),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "ReplayDevice acted on an unreported key"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 3, 1, 0, 0),
    );
    pump(&mut server);
    let report = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        report.evtype == xi2::EVTYPE_KEY_PRESS
            && report.deviceid == 3
            && report.sourceid == 3
            && report.detail == 38
            && report.time == 30,
        "SyncDevice owner report {report:?}"
    );
    ensure!(!b.has_pending(), "subscriber saw the SyncDevice report");
    server
        .submit_host_input(3, 2, 33, 60, 65, 1, 0, 0, None)
        .map_err(|status| format!("pointer release before replay failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "live pointer change before replay leaked an event"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 3, 2, 0, 0),
    );
    pump(&mut server);
    let core = b.next_event();
    ensure!(
        core[0] & 0x7f == 2
            && core[1] == 38
            && order.u32(&core[4..8]) == 30
            && order.u32(&core[12..16]) == window
            && order.u16(&core[20..22]) == 15
            && order.u16(&core[22..24]) == 25
            && order.u16(&core[24..26]) == 15
            && order.u16(&core[26..28]) == 25
            && order.u16(&core[28..30]) == 1 << 8,
        "replayed key after SyncDevice {:?}",
        &core[..32]
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra event after explicit-grab replay"
    );
    Ok(())
}

/// A retired original pointer target cancels replay instead of rerouting the
/// event to the window now under the pointer.
pub fn xi2_replay_pointer_target_retired_does_not_reroute() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut a, &mut server, order, 0x500);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    select_mask(&mut b, &mut server, order, parent, BUTTON_PRESS);
    let grab_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    let grab = xi2::passive_grab_device(
        order,
        major,
        0,
        parent,
        0,
        1,
        2,
        0,
        0,
        1,
        false,
        &grab_mask.words,
        &[0],
    );
    a.send_and_pump(&mut server, &grab);
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "parent passive pointer grab failed: {:?}",
        reply.get(0..40)
    );
    pump(&mut server);
    assert_eq!(
        server.inject_input(2, 10, 10, 0, 1, 30),
        xserver_core::Status::Ok
    );
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS && press.event == parent,
        "original pointer grab record {press:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "extra events after original pointer press"
    );
    a.send_and_pump(&mut server, &core_wire::unmap_window(order, child));
    pump(&mut server);
    a.send_and_pump(&mut server, &xi2::allow_events(order, major, 0, 2, 2, 0, 0));
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "retired pointer target rerouted replay to its replacement"
    );
    Ok(())
}

/// A pre-accepted handoff retires every other candidate, including one that
/// was never begun, so acceptor loss cannot produce late Begin or held slots.
pub fn touch_preaccept_handoff_retires_unbegun_candidates_after_accept() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let mut c = Client::connect(&mut server, order);
    let parent = map_window(&mut c, &mut server, order, 0x500, 0, 0, 80, 80, 0);
    let child = c.xid(0x501);
    create_child_window_at(&mut c, &mut server, order, child, parent, 0, 0, 80, 80);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    let major_c = negotiate_xi2(&mut c, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
            xi2::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, child, 6, false, &full.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "active touch grab failed: {reply:?}"
    );
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, parent, &[full.clone()]),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "B selection failed: {reply:?}"
    );
    let passive_b = xi2::passive_grab_device(
        order,
        major_b,
        0,
        parent,
        0,
        0,
        6,
        4,
        1,
        1,
        false,
        &full.words,
        &[0],
    );
    b.send_and_pump(&mut server, &passive_b);
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "B passive touch grab failed: {:?}",
        reply.get(0..40)
    );
    let passive_c = xi2::passive_grab_device(
        order,
        major_c,
        0,
        child,
        0,
        0,
        6,
        4,
        1,
        1,
        false,
        &full.words,
        &[0],
    );
    c.send_and_pump(&mut server, &passive_c);
    let reply = c.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "C passive touch grab failed: {:?}",
        reply.get(0..40)
    );
    pump(&mut server);
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin_a.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_a.detail == 1,
        "owner missed Begin: {begin_a:?}"
    );
    let begin_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        begin_b.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_b.detail == 1,
        "ownership candidate missed early Begin: {begin_b:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra events after touch begin"
    );
    b.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_b, 0, 6, 6, 1, parent),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "pre-accept emitted an event"
    );
    a.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_a, 0, 6, 7, 1, child),
    );
    pump(&mut server);
    let end_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        end_a.evtype == xi2::EVTYPE_TOUCH_END && end_a.detail == 1,
        "rejected owner missed End: {end_a:?}"
    );
    let ownership_b = b.generic_event();
    ensure!(
        order.u16(&ownership_b[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "accepted candidate missed Ownership"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "unbegun candidate or acceptor received an unexpected event"
    );
    server
        .submit_host_input(9, 6, 31, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("physical touch end failed: {status:?}"))?;
    pump(&mut server);
    let end_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        end_b.evtype == xi2::EVTYPE_TOUCH_END && end_b.detail == 1,
        "acceptor missed physical End: {end_b:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "retired candidate received a late End after physical completion"
    );
    drop(b);
    pump(&mut server);
    ensure!(
        !a.has_pending() && !c.has_pending(),
        "retired candidate was promoted after the acceptor exited"
    );
    for touchid in 2u32..=33 {
        server
            .submit_host_input(7, 6, 40 + u64::from(touchid), 10, 10, touchid, 0, 0, None)
            .map_err(|status| {
                format!("new touch {touchid} was blocked by completed candidate: {status:?}")
            })?;
        pump(&mut server);
    }
    Ok(())
}

/// Unmapping a shared ancestor retires all of its candidates together and
/// hands off only to the candidate that is still viewable and active.
pub fn touch_ancestor_unmap_skips_invalid_candidates_for_valid_successor() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let mut c = Client::connect(&mut server, order);
    let root = a.root;
    let parent = a.xid(0x520);
    let child = a.xid(0x510);
    create_child_window_at(&mut a, &mut server, order, parent, root, 0, 0, 80, 80);
    create_child_window_at(&mut a, &mut server, order, child, parent, 0, 0, 80, 80);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    let major_c = negotiate_xi2(&mut c, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
            xi2::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    let without_ownership = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
        ],
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, child, 6, false, &full.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "active touch grab failed: {reply:?}"
    );
    let passive_b = xi2::passive_grab_device(
        order,
        major_b,
        0,
        parent,
        0,
        0,
        6,
        4,
        1,
        1,
        false,
        &full.words,
        &[0],
    );
    b.send_and_pump(&mut server, &passive_b);
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "B passive touch grab failed: {:?}",
        reply.get(0..40)
    );
    c.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_c, c.root, &[without_ownership]),
    );
    let reply = c.roundtrip(&mut server, &xi2::query_version(order, major_c, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "C selection failed: {reply:?}"
    );
    pump(&mut server);
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin_a.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_a.detail == 1,
        "owner missed Begin: {begin_a:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra events after touch begin"
    );
    a.send_and_pump(&mut server, &core_wire::unmap_window(order, parent));
    pump(&mut server);
    let end_a = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        end_a.evtype == xi2::EVTYPE_TOUCH_END && end_a.detail == 1,
        "live owner view missed the final End: {end_a:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending(),
        "an invalid candidate received a Begin or End during unmap retirement"
    );
    let begin_c = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        begin_c.evtype == xi2::EVTYPE_TOUCH_BEGIN && begin_c.event == c.root,
        "valid successor missed Begin: {begin_c:?}"
    );
    ensure!(
        !c.has_pending(),
        "extra events after ancestor unmap handoff"
    );
    Ok(())
}

/// Disconnecting the owner hands off to the next valid candidate without
/// ending other begun candidates, so a later reject can still reach them.
pub fn touch_owner_disconnect_preserves_later_ownership_candidates() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_server(true);
    let mut a = Client::connect(&mut server, order);
    let mut b = Client::connect(&mut server, order);
    let mut c = Client::connect(&mut server, order);
    let (parent, child) = nested_windows(&mut b, &mut server, order, 0x500);
    let major_a = negotiate_xi2(&mut a, &mut server, order)?;
    let major_b = negotiate_xi2(&mut b, &mut server, order)?;
    let major_c = negotiate_xi2(&mut c, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 20, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch slave failed: {status:?}"))?;
    let full = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
            xi2::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    a.send_and_pump(
        &mut server,
        &xi2::grab_device(order, major_a, child, 6, false, &full.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "active touch grab failed: {reply:?}"
    );
    b.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_b, parent, &[full.clone()]),
    );
    let reply = b.roundtrip(&mut server, &xi2::query_version(order, major_b, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "B selection failed: {reply:?}"
    );
    let passive_b = xi2::passive_grab_device(
        order,
        major_b,
        0,
        parent,
        0,
        0,
        6,
        4,
        1,
        1,
        false,
        &full.words,
        &[0],
    );
    b.send_and_pump(&mut server, &passive_b);
    let reply = b.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "B passive touch grab failed: {:?}",
        reply.get(0..40)
    );
    c.send_and_pump(
        &mut server,
        &xi2::select_events(order, major_c, child, &[full.clone()]),
    );
    let reply = c.roundtrip(&mut server, &xi2::query_version(order, major_c, 2, 3));
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "C selection failed: {reply:?}"
    );
    let passive_c = xi2::passive_grab_device(
        order,
        major_c,
        0,
        child,
        0,
        0,
        6,
        4,
        1,
        1,
        false,
        &full.words,
        &[0],
    );
    c.send_and_pump(&mut server, &passive_c);
    let reply = c.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "C passive touch grab failed: {:?}",
        reply.get(0..40)
    );
    pump(&mut server);
    server
        .submit_host_input(7, 6, 30, 10, 10, 1, 0, 0, None)
        .map_err(|status| format!("touch begin failed: {status:?}"))?;
    pump(&mut server);
    let begin_a = xi2::parse_record(order, &a.generic_event())?;
    let begin_b = xi2::parse_record(order, &b.generic_event())?;
    let begin_c = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        begin_a.evtype == xi2::EVTYPE_TOUCH_BEGIN
            && begin_b.evtype == xi2::EVTYPE_TOUCH_BEGIN
            && begin_c.evtype == xi2::EVTYPE_TOUCH_BEGIN,
        "begin views A/B/C: {begin_a:?} {begin_b:?} {begin_c:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra events after touch begin"
    );
    server
        .submit_host_input(8, 6, 31, 11, 11, 1, 0, 0, None)
        .map_err(|status| format!("touch update failed: {status:?}"))?;
    pump(&mut server);
    let update_a = xi2::parse_record(order, &a.generic_event())?;
    let update_b = xi2::parse_record(order, &b.generic_event())?;
    let update_c = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        update_a.evtype == xi2::EVTYPE_TOUCH_UPDATE
            && update_b.evtype == xi2::EVTYPE_TOUCH_UPDATE
            && update_c.evtype == xi2::EVTYPE_TOUCH_UPDATE,
        "update views A/B/C: {update_a:?} {update_b:?} {update_c:?}"
    );
    ensure!(
        !a.has_pending() && !b.has_pending() && !c.has_pending(),
        "extra events after touch update"
    );
    drop(a);
    pump(&mut server);
    let ownership_b = b.generic_event();
    ensure!(
        order.u16(&ownership_b[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "surviving first candidate missed Ownership"
    );
    ensure!(
        !b.has_pending() && !c.has_pending(),
        "owner disconnect ended a later candidate or duplicated events"
    );
    b.send_and_pump(
        &mut server,
        &xi2::allow_events(order, major_b, 0, 6, 7, 1, parent),
    );
    pump(&mut server);
    let end_b = xi2::parse_record(order, &b.generic_event())?;
    ensure!(
        end_b.evtype == xi2::EVTYPE_TOUCH_END && end_b.detail == 1,
        "rejecting owner missed End: {end_b:?}"
    );
    ensure!(!b.has_pending(), "extra events after owner reject");
    let ownership_c = c.generic_event();
    ensure!(
        order.u16(&ownership_c[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "later candidate missed Ownership after reject"
    );
    ensure!(
        !c.has_pending(),
        "later candidate received duplicate Begin or premature End"
    );
    server
        .submit_host_input(8, 6, 32, 12, 12, 1, 0, 0, None)
        .map_err(|status| format!("later touch update failed: {status:?}"))?;
    pump(&mut server);
    let update_c = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        update_c.evtype == xi2::EVTYPE_TOUCH_UPDATE && update_c.detail == 1,
        "valid successor missed Update: {update_c:?}"
    );
    ensure!(!c.has_pending(), "extra events before successor End");
    server
        .submit_host_input(9, 6, 33, 12, 12, 1, 0, 0, None)
        .map_err(|status| format!("successor touch end failed: {status:?}"))?;
    pump(&mut server);
    let end_c = xi2::parse_record(order, &c.generic_event())?;
    ensure!(
        end_c.evtype == xi2::EVTYPE_TOUCH_END && end_c.detail == 1,
        "valid successor missed End: {end_c:?}"
    );
    ensure!(!c.has_pending(), "extra events after successor End");
    Ok(())
}

/// Combined X06 topology barrier with X05/pairing: no-active outputs refuse
/// new ordinary input, mapping/no-active changes retire dropped credentials
/// and frozen records, and restoring outputs accepts fresh input.
pub fn topology_barrier_stops_input_and_retires_dropped_presses() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_display_server();
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x300,
        10,
        10,
        60,
        60,
        BUTTON_PRESS | BUTTON_RELEASE | KEY_PRESS | KEY_RELEASE,
    );
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(10, 4, 11, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    server
        .submit_host_input(10, 5, 12, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard 5 failed: {status:?}"))?;
    server
        .submit_host_input(10, 6, 13, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch 6 failed: {status:?}"))?;
    let motion_mask = xi2::Mask::of(4, &[xi2::EVTYPE_MOTION]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[motion_mask]),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "selecting the granted pointer device returned an error"
    );

    // A mapping change discards the queued press record and its credential
    // instead of leaving mode 1 permanently pending.
    let queued = server
        .inject_tracked_press(2, 10, 10, 0, 1, 20)
        .map_err(|status| format!("queued tracked press failed: {status:?}"))?;
    match server.finish_tracked_press(queued, 21, 1) {
        Err(xserver_core::Status::Again) => {}
        other => {
            return Err(format!(
                "queued credential did not report Again before the mapping change: {other:?}"
            ))
        }
    }
    let mapping = vec![Output {
        output_id: 1,
        generation: 2,
        flags: FLAG_CONNECTED | FLAG_ACTIVE | FLAG_PRIMARY,
        x: 0,
        y: 0,
        width: 640,
        height: 480,
        pixel_width: 1280,
        pixel_height: 960,
        refresh_millihz: 60_000,
        scale_num: 2,
        scale_den: 1,
        rotation: 0,
    }];
    ensure!(
        server.submit_topology_v2(2, [640, 480, 160, 120], mapping) == 0,
        "mapping-change topology commit failed"
    );
    match server.finish_tracked_press(queued, 22, 1) {
        Err(xserver_core::Status::NotFound) => {}
        other => {
            return Err(format!(
                "mapping change left the discarded credential pending: {other:?}"
            ))
        }
    }
    pump(&mut server);
    if a.has_pending() {
        let packet = a.packet();
        return Err(format!(
            "discarded mapping-change record was delivered: {packet:?}"
        ));
    }

    // Freeze a press and an X05 motion behind a synchronous grab, then enter
    // no-active outputs; neither the frozen records nor the credential may
    // survive the barrier.
    let pointer_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS]);
    a.send_and_pump(
        &mut server,
        &xi2::grab_device_with_modes(order, major, window, 2, false, 0, 0, &pointer_mask.words),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && reply[1] == 0,
        "synchronous pointer grab failed: {reply:?}"
    );
    let frozen_press = server
        .inject_tracked_press(2, 12, 12, 0, 1, 30)
        .map_err(|status| format!("frozen tracked press failed: {status:?}"))?;
    server
        .submit_host_input(1, 4, 31, 12, 12, 0, 0, 0, None)
        .map_err(|status| format!("frozen host input motion failed: {status:?}"))?;
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "sync grab did not freeze tracked and host input records"
    );
    let no_active = vec![Output {
        output_id: 1,
        generation: 3,
        flags: FLAG_CONNECTED,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        pixel_width: 1280,
        pixel_height: 960,
        refresh_millihz: 60_000,
        scale_num: 1,
        scale_den: 1,
        rotation: 0,
    }];
    ensure!(
        server.submit_topology_v2(3, [640, 480, 160, 120], no_active) == 0,
        "no-active topology commit failed"
    );
    match server.finish_tracked_press(frozen_press, 32, 1) {
        Err(xserver_core::Status::NotFound) => {}
        other => {
            return Err(format!(
                "no-active barrier left the frozen credential pending: {other:?}"
            ))
        }
    }
    ensure!(
        server.inject_input(1, 10, 10, 0, 0, 40) == xserver_core::Status::Busy,
        "ordinary input was accepted without an active output"
    );
    match server.inject_tracked_press(2, 10, 10, 0, 1, 41) {
        Err(xserver_core::Status::Busy) => {}
        other => {
            return Err(format!(
                "tracked press was accepted without an active output: {other:?}"
            ))
        }
    }
    for (kind, device, x, y, detail) in [
        (1u32, 4u32, 10, 10, 0u32),
        (2, 4, 10, 10, 1),
        (4, 5, 0, 0, 38),
        (7, 6, 10, 10, 1),
    ] {
        match server.submit_host_input(kind, device, 50, x, y, detail, 0, 0, None) {
            Err(xserver_core::Status::Busy) => {}
            other => {
                return Err(format!(
                    "host input kind {kind} was accepted without an active output: {other:?}"
                ))
            }
        }
    }
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "input was delivered while no output was active"
    );

    // Restoring an output must not replay the discarded/frozen records, and
    // new tracked and X05 input must work again.
    let restored = vec![Output {
        output_id: 1,
        generation: 4,
        flags: FLAG_CONNECTED | FLAG_ACTIVE | FLAG_PRIMARY,
        x: 0,
        y: 0,
        width: 640,
        height: 480,
        pixel_width: 640,
        pixel_height: 480,
        refresh_millihz: 60_000,
        scale_num: 1,
        scale_den: 1,
        rotation: 0,
    }];
    ensure!(
        server.submit_topology_v2(4, [640, 480, 160, 120], restored) == 0,
        "restoring topology commit failed"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "old records were delivered after the output returned"
    );
    server
        .submit_host_input(1, 4, 60, 20, 20, 0, 0, 0, None)
        .map_err(|status| format!("new host input motion after restore failed: {status:?}"))?;
    pump(&mut server);
    let motion = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == 60,
        "new host input motion after restore: {motion:?}"
    );
    let fresh = server
        .inject_tracked_press(2, 20, 20, 0, 1, 61)
        .map_err(|status| format!("new tracked press after restore failed: {status:?}"))?;
    pump(&mut server);
    let press = a.next_event();
    ensure!(
        press[0] == 4 && press[1] == 1,
        "new tracked press after restore was not delivered"
    );
    let outcome = server
        .finish_tracked_press(fresh, 70, 1)
        .map_err(|status| format!("fresh tracked finish failed: {status:?}"))?;
    ensure!(
        outcome.outcome == 1 && outcome.release_count == 1,
        "fresh tracked press result {outcome:?}"
    );
    pump(&mut server);
    let release = a.next_event();
    ensure!(
        release[0] == 5 && release[1] == 1,
        "fresh tracked press paired release missing"
    );
    ensure!(!a.has_pending(), "extra events after restored input");

    // A held X05 slave press is settled on its original view when outputs go
    // inactive and its credential is retired rather than left pending.
    let held_buttons = xi2::Mask::of(4, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[held_buttons]),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "selecting the held host input press views returned an error"
    );
    let held = server
        .submit_host_input(2, 4, 80, 20, 20, 1, 0, 0, Some(1))
        .map_err(|status| format!("held host input press failed: {status:?}"))?
        .ok_or("held host input press did not return a credential")?;
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "held host input press was not delivered on its slave view"
    );
    let packet = a.packet();
    ensure!(
        packet[0] == 35,
        "held host input press delivered a non-generic event: {packet:?}"
    );
    let press = xi2::parse_record(order, &packet)?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS
            && press.deviceid == 4
            && press.sourceid == 4
            && press.detail == 1,
        "held host input press was not delivered on its slave view: {press:?}"
    );
    // Only the slave view is selected, so the unselected master view falls
    // back to the core copy, as in the frozen extension subcase.
    let core_press = a.next_event();
    ensure!(
        core_press[0] == 4 && core_press[1] == 1,
        "held host input press core copy missing: {core_press:?}"
    );
    ensure!(
        !a.has_pending(),
        "held host input press produced extra events"
    );
    let no_active_again = vec![Output {
        output_id: 1,
        generation: 5,
        flags: FLAG_CONNECTED,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        pixel_width: 640,
        pixel_height: 480,
        refresh_millihz: 60_000,
        scale_num: 1,
        scale_den: 1,
        rotation: 0,
    }];
    ensure!(
        server.submit_topology_v2(5, [640, 480, 160, 120], no_active_again) == 0,
        "second no-active topology commit failed"
    );
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "held host input press was not settled when outputs became inactive"
    );
    let packet = a.packet();
    ensure!(
        packet[0] == 35,
        "held host input release delivered a non-generic event: {packet:?}"
    );
    let released = xi2::parse_record(order, &packet)?;
    ensure!(
        released.evtype == xi2::EVTYPE_BUTTON_RELEASE
            && released.deviceid == 4
            && released.sourceid == 4
            && released.detail == 1,
        "held host input press was not settled on no-active: {released:?}"
    );
    let core_release = a.next_event();
    ensure!(
        core_release[0] == 5 && core_release[1] == 1,
        "held host input release core copy missing: {core_release:?}"
    );
    ensure!(
        !a.has_pending(),
        "held host input settlement produced extra events"
    );
    match server.finish_tracked_press(held, 90, 1) {
        Err(xserver_core::Status::NotFound) => {}
        other => {
            return Err(format!(
                "no-active barrier left the held credential pending: {other:?}"
            ))
        }
    }
    while a.has_pending() {
        let _ = a.packet();
    }
    Ok(())
}

/// Active-to-active mapping changes free queued touch BEGIN slots and settle
/// queued END records for already-started touches with the last committed
/// coordinates while keeping touch numbers monotonic.
pub fn active_mapping_change_settles_queued_touch_begins_and_ends() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_display_server();
    let mut a = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x330, 0, 0, 80, 80, 0);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 6, 11, 0, 0, 4, 0, 0, None)
        .map_err(|status| format!("grant touch 6 failed: {status:?}"))?;
    let touch_mask = xi2::Mask::of(
        6,
        &[
            xi2::EVTYPE_TOUCH_BEGIN,
            xi2::EVTYPE_TOUCH_UPDATE,
            xi2::EVTYPE_TOUCH_END,
            xi2::EVTYPE_TOUCH_OWNERSHIP,
        ],
    );
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[touch_mask]),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "selecting touch events on the granted device returned an error"
    );
    let active_outputs = |generation: u64| {
        vec![Output {
            output_id: 1,
            generation,
            flags: FLAG_CONNECTED | FLAG_ACTIVE | FLAG_PRIMARY,
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            pixel_width: 640,
            pixel_height: 480,
            refresh_millihz: 60_000,
            scale_num: 1,
            scale_den: 1,
            rotation: 0,
        }]
    };

    // Fill the per-device touch slot table with queued BEGIN records that
    // have not been dispatched, then observe the limit.
    for touchid in 1u32..=32 {
        server
            .submit_host_input(7, 6, 20, 10, 10, touchid, 0, 0, None)
            .map_err(|status| format!("queued touch begin {touchid} failed: {status:?}"))?;
    }
    match server.submit_host_input(7, 6, 20, 10, 10, 33, 0, 0, None) {
        Err(xserver_core::Status::Limit) => {}
        other => {
            return Err(format!(
                "33rd queued touch begin did not hit the slot limit: {other:?}"
            ))
        }
    }
    ensure!(
        server.submit_topology_v2(2, [640, 480, 160, 120], active_outputs(2)) == 0,
        "first active-to-active mapping commit failed"
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "mapping change delivered a dropped queued touch begin"
    );

    // Dropped BEGINs freed their slots without lowering the monotonic touch
    // number floor, so the already-consumed 32 is still rejected before any
    // new legal BEGIN can raise the watermark.
    match server.submit_host_input(7, 6, 21, 8, 9, 32, 0, 0, None) {
        Err(xserver_core::Status::Invalid) => {}
        other => {
            return Err(format!(
                "mapping settlement lowered the monotonic touch number floor: {other:?}"
            ))
        }
    }
    server
        .submit_host_input(7, 6, 21, 8, 9, 33, 0, 0, None)
        .map_err(|status| {
            format!("touch begin after mapping change did not reuse the freed slot: {status:?}")
        })?;
    pump(&mut server);
    let begin = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin.evtype == xi2::EVTYPE_TOUCH_BEGIN
            && begin.deviceid == 6
            && begin.sourceid == 6
            && begin.detail == 33
            && begin.time == 21
            && begin.event == window
            && begin.root_xy() == (8, 9),
        "fresh touch begin after mapping change: {begin:?}"
    );
    let ownership = a.generic_event();
    ensure!(
        order.u16(&ownership[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "fresh touch begin missed TouchOwnership"
    );
    ensure!(!a.has_pending(), "fresh touch begin produced extra events");
    server
        .submit_host_input(8, 6, 22, 22, 23, 33, 0, 0, None)
        .map_err(|status| format!("touch update failed: {status:?}"))?;
    pump(&mut server);
    let update = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        update.evtype == xi2::EVTYPE_TOUCH_UPDATE
            && update.detail == 33
            && update.time == 22
            && update.root_xy() == (22, 23),
        "touch update before dropped end: {update:?}"
    );
    ensure!(!a.has_pending(), "touch update produced extra events");

    // Fill the remaining per-device slots with committed touches so the next
    // mapping change discards only the queued END at the capacity boundary.
    for touchid in 34u32..=64 {
        server
            .submit_host_input(7, 6, 24, 12, 12, touchid, 0, 0, None)
            .map_err(|status| format!("committed touch begin {touchid} failed: {status:?}"))?;
    }
    pump(&mut server);
    while a.has_pending() {
        let _ = a.packet();
    }
    match server.submit_host_input(7, 6, 24, 12, 12, 65, 0, 0, None) {
        Err(xserver_core::Status::Limit) => {}
        other => {
            return Err(format!(
                "touch begin past the per-device limit was accepted: {other:?}"
            ))
        }
    }

    // Queue END with different coordinates at the capacity boundary, then
    // change the active mapping before dispatch. The view ends at its last
    // committed coordinates and returns its slot.
    server
        .submit_host_input(9, 6, 25, 30, 30, 33, 0, 0, None)
        .map_err(|status| format!("queued touch end failed: {status:?}"))?;
    match server.submit_host_input(7, 6, 25, 12, 12, 65, 0, 0, None) {
        Err(xserver_core::Status::Limit) => {}
        other => {
            return Err(format!(
                "queued touch end freed its slot before mapping settlement: {other:?}"
            ))
        }
    }
    ensure!(
        server.submit_topology_v2(3, [640, 480, 160, 120], active_outputs(3)) == 0,
        "second active-to-active mapping commit failed"
    );
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "mapping change did not settle the queued touch end"
    );
    let end = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        end.evtype == xi2::EVTYPE_TOUCH_END
            && end.deviceid == 6
            && end.sourceid == 6
            && end.detail == 33
            && end.time == 25
            && end.event == window
            && end.root_xy() == (22, 23),
        "mapping change did not settle the queued touch end: {end:?}"
    );
    ensure!(!a.has_pending(), "settled touch end produced extra events");
    match server.submit_host_input(9, 6, 26, 30, 30, 33, 0, 0, None) {
        Err(xserver_core::Status::NotFound) => {}
        other => {
            return Err(format!(
                "retry touch end after mapping settlement did not report NotFound: {other:?}"
            ))
        }
    }
    // The settled END returned its slot at the boundary; the next number can
    // enter and fills the limit again.
    server
        .submit_host_input(7, 6, 26, 12, 12, 65, 0, 0, None)
        .map_err(|status| format!("touch after settled end did not free its slot: {status:?}"))?;
    match server.submit_host_input(7, 6, 27, 12, 12, 66, 0, 0, None) {
        Err(xserver_core::Status::Limit) => {}
        other => {
            return Err(format!(
                "touch begin after settled end exceeded the per-device limit: {other:?}"
            ))
        }
    }
    pump(&mut server);
    let begin = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        begin.evtype == xi2::EVTYPE_TOUCH_BEGIN
            && begin.deviceid == 6
            && begin.sourceid == 6
            && begin.detail == 65
            && begin.time == 26
            && begin.event == window
            && begin.root_xy() == (12, 12),
        "touch begin after settled end: {begin:?}"
    );
    let ownership = a.generic_event();
    ensure!(
        order.u16(&ownership[8..10]) == xi2::EVTYPE_TOUCH_OWNERSHIP,
        "touch begin after settled end missed TouchOwnership"
    );
    ensure!(
        !a.has_pending(),
        "touch begin after settled end produced extra events"
    );
    Ok(())
}

/// Active-to-active mapping changes settle pending ordinary X05 button and
/// key releases for committed down controls and keep the codes usable.
pub fn active_mapping_change_settles_pending_releases_and_keeps_controls_usable(
) -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_display_server();
    let mut a = Client::connect(&mut server, order);
    let window = map_window(
        &mut a,
        &mut server,
        order,
        0x340,
        0,
        0,
        80,
        80,
        BUTTON_PRESS | BUTTON_RELEASE | KEY_PRESS | KEY_RELEASE,
    );
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    set_focus(&mut a, &mut server, order, window);
    pump(&mut server);
    server
        .submit_host_input(10, 4, 11, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    server
        .submit_host_input(10, 5, 12, 0, 0, 2, 0, 0, None)
        .map_err(|status| format!("grant keyboard 5 failed: {status:?}"))?;
    let device_masks = [
        xi2::Mask::of(4, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]),
        xi2::Mask::of(5, &[xi2::EVTYPE_KEY_PRESS, xi2::EVTYPE_KEY_RELEASE]),
    ];
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &device_masks),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "selecting the granted pointer and keyboard returned an error"
    );
    let active_outputs = |generation: u64| {
        vec![Output {
            output_id: 1,
            generation,
            flags: FLAG_CONNECTED | FLAG_ACTIVE | FLAG_PRIMARY,
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            pixel_width: 640,
            pixel_height: 480,
            refresh_millihz: 60_000,
            scale_num: 1,
            scale_den: 1,
            rotation: 0,
        }]
    };

    server
        .submit_host_input(2, 4, 20, 15, 15, 1, 0, 0, None)
        .map_err(|status| format!("ordinary host input button press failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS
            && press.deviceid == 4
            && press.sourceid == 4
            && press.detail == 1
            && press.time == 20,
        "ordinary host input button press: {press:?}"
    );
    let core_press = a.next_event();
    ensure!(
        core_press[0] == 4 && core_press[1] == 1,
        "ordinary host input button press core copy missing: {core_press:?}"
    );
    ensure!(
        !a.has_pending(),
        "ordinary host input button press produced extra events"
    );
    server
        .submit_host_input(3, 4, 21, 16, 16, 1, 0, 0, None)
        .map_err(|status| format!("queued host input button release failed: {status:?}"))?;
    ensure!(
        server.submit_topology_v2(2, [640, 480, 160, 120], active_outputs(2)) == 0,
        "button mapping commit failed"
    );
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "mapping change dropped the pending host input button release"
    );
    let release = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_BUTTON_RELEASE
            && release.deviceid == 4
            && release.sourceid == 4
            && release.detail == 1
            && release.event == window
            && release.root_xy() == (15, 15)
            && release.event_xy() == (15, 15),
        "mapping-settled host input button release used the dropped coordinates: {release:?}"
    );
    let core_release = a.next_event();
    let core_root = (
        order.u16(&core_release[20..22]) as i16,
        order.u16(&core_release[22..24]) as i16,
    );
    let core_event_xy = (
        order.u16(&core_release[24..26]) as i16,
        order.u16(&core_release[26..28]) as i16,
    );
    ensure!(
        core_release[0] == 5
            && core_release[1] == 1
            && core_root == (15, 15)
            && core_event_xy == (15, 15),
        "mapping-settled button release core copy missing or moved: {core_release:?}"
    );
    ensure!(
        !a.has_pending(),
        "mapping-settled button release produced extra events"
    );
    server
        .submit_host_input(2, 4, 22, 17, 17, 1, 0, 0, None)
        .map_err(|status| format!("same button press after mapping change failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS
            && press.deviceid == 4
            && press.sourceid == 4
            && press.detail == 1,
        "same host input button was suppressed after mapping change: {press:?}"
    );
    let core_press = a.next_event();
    ensure!(
        core_press[0] == 4 && core_press[1] == 1,
        "same host input button press core copy missing: {core_press:?}"
    );
    server
        .submit_host_input(3, 4, 23, 18, 18, 1, 0, 0, None)
        .map_err(|status| format!("same button release after mapping change failed: {status:?}"))?;
    pump(&mut server);
    let release = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_BUTTON_RELEASE
            && release.deviceid == 4
            && release.detail == 1,
        "same host input button release after mapping change: {release:?}"
    );
    let core_release = a.next_event();
    ensure!(
        core_release[0] == 5 && core_release[1] == 1,
        "same host input button release core copy missing: {core_release:?}"
    );
    ensure!(
        !a.has_pending(),
        "same host input button roundtrip produced extra events"
    );

    server
        .submit_host_input(4, 5, 30, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("ordinary host input key press failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_KEY_PRESS
            && press.deviceid == 5
            && press.sourceid == 5
            && press.detail == 38
            && press.time == 30,
        "ordinary host input key press: {press:?}"
    );
    let core_press = a.next_event();
    ensure!(
        core_press[0] == 2 && core_press[1] == 38,
        "ordinary host input key press core copy missing: {core_press:?}"
    );
    ensure!(
        !a.has_pending(),
        "ordinary host input key press produced extra events"
    );
    server
        .submit_host_input(5, 5, 31, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("queued host input key release failed: {status:?}"))?;
    ensure!(
        server.submit_topology_v2(3, [640, 480, 160, 120], active_outputs(3)) == 0,
        "key mapping commit failed"
    );
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "mapping change dropped the pending host input key release"
    );
    let release = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_KEY_RELEASE
            && release.deviceid == 5
            && release.sourceid == 5
            && release.detail == 38,
        "mapping change dropped the pending host input key release: {release:?}"
    );
    let core_release = a.next_event();
    ensure!(
        core_release[0] == 3 && core_release[1] == 38,
        "mapping-settled key release core copy missing: {core_release:?}"
    );
    ensure!(
        !a.has_pending(),
        "mapping-settled key release produced extra events"
    );
    server
        .submit_host_input(4, 5, 32, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("same key press after mapping change failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_KEY_PRESS && press.deviceid == 5 && press.detail == 38,
        "same host input key was suppressed after mapping change: {press:?}"
    );
    let core_press = a.next_event();
    ensure!(
        core_press[0] == 2 && core_press[1] == 38,
        "same host input key press core copy missing: {core_press:?}"
    );
    server
        .submit_host_input(5, 5, 33, 0, 0, 38, 0, 0, None)
        .map_err(|status| format!("same key release after mapping change failed: {status:?}"))?;
    pump(&mut server);
    let release = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_KEY_RELEASE && release.deviceid == 5 && release.detail == 38,
        "same host input key release after mapping change: {release:?}"
    );
    let core_release = a.next_event();
    ensure!(
        core_release[0] == 3 && core_release[1] == 38,
        "same host input key release core copy missing: {core_release:?}"
    );
    ensure!(
        !a.has_pending(),
        "same host input key roundtrip produced extra events"
    );
    Ok(())
}

/// Active-to-active mapping changes settle a frozen derived scroll release
/// without replaying input or duplicating integration, and subsequent scroll
/// input remains usable.
pub fn active_mapping_change_settles_frozen_derived_scroll_release() -> Result<(), String> {
    use crate::xi2_wire as xi2;
    let order = Order::Le;
    let mut server = pairing_display_server();
    let mut a = Client::connect(&mut server, order);
    let window = map_window(&mut a, &mut server, order, 0x350, 0, 0, 80, 80, 0);
    let major = negotiate_xi2(&mut a, &mut server, order)?;
    activate(&mut server, 10, 10);
    server
        .submit_host_input(10, 4, 11, 0, 0, 25, 0, 0, None)
        .map_err(|status| format!("grant pointer 4 failed: {status:?}"))?;
    let grab_mask = xi2::Mask::of(2, &[xi2::EVTYPE_BUTTON_PRESS, xi2::EVTYPE_BUTTON_RELEASE]);
    a.send_and_pump(
        &mut server,
        &xi2::passive_grab_device(
            order,
            major,
            0,
            window,
            0,
            5,
            2,
            0,
            0,
            1,
            false,
            &grab_mask.words,
            &[0],
        ),
    );
    let reply = a.packet();
    ensure!(
        reply[0] == 1 && order.u16(&reply[8..10]) == 1 && reply[36] == 0,
        "passive scroll-button grab failed: {:?}",
        reply.get(0..40)
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "passive scroll-button grab emitted an event"
    );
    let active_outputs = |generation: u64| {
        vec![Output {
            output_id: 1,
            generation,
            flags: FLAG_CONNECTED | FLAG_ACTIVE | FLAG_PRIMARY,
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            pixel_width: 640,
            pixel_height: 480,
            refresh_millihz: 60_000,
            scale_num: 1,
            scale_den: 1,
            rotation: 0,
        }]
    };
    let scroll_unit = xserver_core::host_input::HOST_INPUT_SCROLL_UNIT;
    server
        .submit_host_input(6, 4, 20, 0, 0, 2, 0, scroll_unit, None)
        .map_err(|status| format!("vertical scroll failed: {status:?}"))?;
    pump(&mut server);
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS
            && press.deviceid == 2
            && press.sourceid == 4
            && press.detail == 5
            && press.time == 20
            && press.event == window,
        "derived scroll press did not trigger the passive grab: {press:?}"
    );
    ensure!(
        !a.has_pending(),
        "derived scroll release was not frozen behind the grab"
    );
    ensure!(
        server.submit_topology_v2(2, [640, 480, 160, 120], active_outputs(2)) == 0,
        "scroll mapping commit failed"
    );
    pump(&mut server);
    ensure!(
        a.has_pending(),
        "mapping change lost the frozen derived scroll release"
    );
    let release = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_BUTTON_RELEASE
            && release.deviceid == 2
            && release.sourceid == 4
            && release.detail == 5
            && release.event == window,
        "mapping change lost the frozen derived scroll release: {release:?}"
    );
    ensure!(
        !a.has_pending(),
        "mapping settlement of the derived scroll release produced extra events"
    );
    a.send_and_pump(
        &mut server,
        &xi2::passive_ungrab_device(order, major, window, 5, 2, 0, &[0]),
    );
    pump(&mut server);
    ensure!(!a.has_pending(), "passive ungrab emitted an event");
    let slave_mask = xi2::Mask::of(
        4,
        &[
            xi2::EVTYPE_MOTION,
            xi2::EVTYPE_BUTTON_PRESS,
            xi2::EVTYPE_BUTTON_RELEASE,
        ],
    );
    a.send_and_pump(
        &mut server,
        &xi2::select_events(order, major, window, &[slave_mask]),
    );
    pump(&mut server);
    ensure!(
        !a.has_pending(),
        "selecting slave motion and button events returned an error"
    );
    server
        .submit_host_input(6, 4, 22, 0, 0, 2, 0, scroll_unit, None)
        .map_err(|status| format!("subsequent scroll failed: {status:?}"))?;
    pump(&mut server);
    let motion = xi2::parse_record(order, &a.generic_event())?;
    let buttons_offset = 80 + usize::from(motion.buttons_len) * 4;
    let valuators_offset = buttons_offset + usize::from(motion.valuators_len) * 4;
    ensure!(
        motion.evtype == xi2::EVTYPE_MOTION
            && motion.deviceid == 4
            && motion.sourceid == 4
            && motion.time == 22
            && motion.event == window
            && motion.buttons_len == 1
            && motion.valuators_len == 1
            && motion.raw.len() >= valuators_offset + 8,
        "subsequent scroll axis motion: {motion:?}"
    );
    ensure!(
        order.u32(&motion.raw[buttons_offset..buttons_offset + 4]) == (1 << 2),
        "subsequent scroll axis mask: {motion:?}"
    );
    let integral = order.u32(&motion.raw[valuators_offset..valuators_offset + 4]) as i32;
    let frac = order.u32(&motion.raw[valuators_offset + 4..valuators_offset + 8]);
    let axis_value = (i64::from(integral) << 32) | i64::from(frac);
    ensure!(
        axis_value == 2 * scroll_unit,
        "mapping settlement re-integrated the scroll axis: {axis_value} instead of {}",
        2 * scroll_unit
    );
    let press = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        press.evtype == xi2::EVTYPE_BUTTON_PRESS
            && press.deviceid == 4
            && press.sourceid == 4
            && press.detail == 5,
        "subsequent scroll press after mapping change: {press:?}"
    );
    let release = xi2::parse_record(order, &a.generic_event())?;
    ensure!(
        release.evtype == xi2::EVTYPE_BUTTON_RELEASE
            && release.deviceid == 4
            && release.sourceid == 4
            && release.detail == 5,
        "subsequent scroll release was suppressed by leftover held state: {release:?}"
    );
    ensure!(
        !a.has_pending(),
        "subsequent scroll roundtrip produced extra events"
    );
    Ok(())
}
