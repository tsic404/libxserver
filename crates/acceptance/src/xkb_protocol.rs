//! XKEYBOARD 1.0 read subset acceptance carriers (C-85-C-99).
//!
//! Every case drives the protocol from independent fixtures in `xkb_wire`;
//! the static map and state are checked against the contract, not against the
//! library's own encoders.

use xserver_core::profile::{
    select_with_linked, ProfileError, ENABLED_RENDER, ENABLED_SHAPE, ENABLED_XC_MISC,
    ENABLED_XFIXES_DAMAGE, ENABLED_XKB, ENABLED_XTEST,
};
use xserver_core::{xkb_extension, ExtensionRegistry, Server, ServerConfig};

use crate::core_wire;
use crate::ensure;
use crate::session::{self, Client};
use crate::wirebytes::{Order, Raw};
use crate::xkb_wire::{self as xkb, MapFields};

// X11 error codes for the fixture (independent of the library constants).
const BAD_REQUEST: u8 = 1;
const BAD_VALUE: u8 = 2;
const BAD_ATOM: u8 = 5;
const BAD_MATCH: u8 = 8;
const BAD_ACCESS: u8 = 10;
const BAD_LENGTH: u8 = 16;

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

fn drive(server: &mut Server) {
    for _ in 0..8 {
        server.dispatch(4096);
    }
}

fn activate(server: &mut Server, x: i32, y: i32) {
    assert_eq!(
        server.inject_input(6, x, y, 0, 0, 1),
        xserver_core::Status::Ok,
        "seat activation"
    );
    drive(server);
}

fn press_key(server: &mut Server, keycode: u8, time: u64) {
    assert_eq!(
        server.inject_input(4, 0, 0, keycode as u32, 0, time),
        xserver_core::Status::Ok,
        "key press {keycode}"
    );
    drive(server);
}

fn release_key(server: &mut Server, keycode: u8, time: u64) {
    assert_eq!(
        server.inject_input(5, 0, 0, keycode as u32, 0, time),
        xserver_core::Status::Ok,
        "key release {keycode}"
    );
    drive(server);
}

fn press_button(server: &mut Server, button: u8, time: u64) {
    assert_eq!(
        server.inject_input(2, 0, 0, 0, button as u32, time),
        xserver_core::Status::Ok,
        "button press {button}"
    );
    drive(server);
}

fn deactivate(server: &mut Server) {
    assert_eq!(
        server.inject_input(7, 0, 0, 0, 0, 1),
        xserver_core::Status::Ok,
        "seat deactivation"
    );
    drive(server);
}

fn negotiate(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
) -> Result<(), String> {
    let reply = client.roundtrip(server, &xkb::use_extension(order, major, 1, 0));
    ensure!(
        reply[0] == 1 && reply[1] == 1,
        "{order:?} UseExtension(1.0) not supported"
    );
    ensure!(
        order.u16(&reply[8..10]) == 1 && order.u16(&reply[10..12]) == 0,
        "{order:?} UseExtension server version"
    );
    Ok(())
}

fn state(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    device: u16,
) -> xkb::StateReply {
    let reply = client.roundtrip(server, &xkb::get_state(order, major, device));
    xkb::get_state_result(order, &reply)
}

fn map(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    fields: MapFields,
) -> xkb::MapReply {
    let reply = client.roundtrip(server, &xkb::get_map(order, major, fields));
    xkb::map_result(order, &reply)
}

fn full_map() -> MapFields {
    MapFields {
        device_spec: xkb::CORE_KEYBOARD,
        full: 0xFF,
        ..MapFields::default()
    }
}

fn listed_names(reply: &[u8]) -> Vec<Vec<u8>> {
    let count = reply[1] as usize;
    let mut offset = 32;
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let len = reply[offset] as usize;
        names.push(reply[offset + 1..offset + 1 + len].to_vec());
        offset += 1 + len;
    }
    names
}

/// TC-145 / AC-87: selection, advertisement and disjoint allocations.
pub fn profile__advertises_xkb_only_when_selected() -> Result<(), String> {
    for order in ORDERS {
        // Core-only: no name, no allocation, and an unassigned major is a
        // well-framed BadRequest.
        let mut core = session::default_server();
        let mut client = Client::connect(&mut core, order);
        ensure!(
            session::extension_identity(&mut client, &mut core, order, b"XKEYBOARD").is_none(),
            "{order:?} core-only profile advertised XKEYBOARD"
        );
        let error = session::expect_error(
            &mut client,
            &mut core,
            &Raw::new().u8(200).u8(0).u16(order, 1).done(),
        );
        ensure!(
            error.code == BAD_REQUEST && error.bad_value == 200,
            "{order:?} unassigned major {} gave {:?}",
            error.bad_value,
            error.code
        );

        // xkb alone: exactly one name, one event code and one error code.
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let identity = xkb::identity(&mut client, &mut server, order)?;
        ensure!(
            (128..=255).contains(&identity.0) && identity.1 >= 64 && identity.2 >= 128,
            "{order:?} XKEYBOARD identity {identity:?}"
        );
        let list = client.roundtrip(&mut server, &session::list_extensions_request(order));
        ensure!(
            listed_names(&list) == vec![b"XKEYBOARD".to_vec()],
            "{order:?} xkb-only ListExtensions {:?}",
            listed_names(&list)
        );

        // All profile bits: bytewise name order and disjoint ranges.
        let mut combined = session::server_with_extensions(
            ENABLED_XKB | ENABLED_XC_MISC | ENABLED_SHAPE | ENABLED_RENDER | ENABLED_XFIXES_DAMAGE,
        );
        let mut client = Client::connect(&mut combined, order);
        let list = client.roundtrip(&mut combined, &session::list_extensions_request(order));
        let names = listed_names(&list);
        ensure!(
            names
                == vec![
                    b"DAMAGE".to_vec(),
                    b"RENDER".to_vec(),
                    b"SHAPE".to_vec(),
                    b"XC-MISC".to_vec(),
                    b"XFIXES".to_vec(),
                    b"XKEYBOARD".to_vec(),
                ],
            "{order:?} combined ListExtensions {names:?}"
        );
        let mut events = Vec::new();
        let mut errors = Vec::new();
        for name in [b"DAMAGE".as_slice(), b"SHAPE", b"XFIXES", b"XKEYBOARD"] {
            let identity = session::extension_identity(&mut client, &mut combined, order, name)
                .ok_or_else(|| format!("{order:?} {name:?} missing"))?;
            if identity.1 != 0 {
                events.push(identity.1);
            }
            if identity.2 != 0 {
                errors.push(identity.2);
            }
        }
        let event_count = events.len();
        let error_count = errors.len();
        events.sort_unstable();
        events.dedup();
        errors.sort_unstable();
        errors.dedup();
        ensure!(
            events.len() == event_count && events.iter().all(|base| *base >= 64),
            "{order:?} event ranges overlap: {events:?}"
        );
        ensure!(
            errors.len() == error_count && errors.iter().all(|base| *base >= 128),
            "{order:?} error ranges overlap: {errors:?}"
        );

        // A bit the artifact never linked stays unavailable.
        ensure!(
            matches!(
                select_with_linked(ENABLED_XKB, 0),
                Err(ProfileError::Unavailable("XKEYBOARD"))
            ),
            "{order:?} unlinked XKEYBOARD selection was accepted"
        );
        ensure!(
            matches!(
                select_with_linked(ENABLED_XTEST, 0),
                Err(ProfileError::Unavailable("XTEST"))
            ),
            "{order:?} unlinked XTEST selection was accepted"
        );
        ensure!(
            matches!(
                select_with_linked(0x400, 0x400),
                Err(ProfileError::UnknownBits(0x400))
            ),
            "{order:?} unknown selection bit was accepted"
        );
    }
    Ok(())
}

/// The core startup requests and XKB share one dispatch table, so both
/// answer on an xkb-only profile without desynchronizing the stream.
pub fn core_startup_requests__coexist_with_xkb() -> Result<(), String> {
    for order in ORDERS {
        let mut server = session::server_with_extensions(ENABLED_XKB);
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;

        let attributes = client.roundtrip(
            &mut server,
            &core_wire::get_window_attributes(order, client.root),
        );
        let attributes = core_wire::parse_window_attributes(order, &attributes);
        ensure!(
            attributes.class == 1 && attributes.map_state == 2 && attributes.your_event_mask == 0,
            "{order:?} root attributes {attributes:?}"
        );

        let owner = client.roundtrip(&mut server, &core_wire::get_selection_owner(order, 1));
        ensure!(
            core_wire::parse_selection_owner(order, &owner) == 0,
            "{order:?} selection owner is not None"
        );

        client.send_and_pump(&mut server, &core_wire::grab_server(order));
        client.send_and_pump(&mut server, &core_wire::ungrab_server(order));
        client.send_and_pump(
            &mut server,
            &core_wire::delete_property(order, client.root, 1),
        );

        // The later core closure shares the same dispatch table.
        let atom_name = client.roundtrip(&mut server, &core_wire::get_atom_name(order, 1));
        ensure!(
            core_wire::parse_atom_name(order, &atom_name) == b"PRIMARY",
            "{order:?} atom name after XKB negotiation"
        );
        let translated = client.roundtrip(
            &mut server,
            &core_wire::translate_coordinates(order, client.root, client.root, 0, 0),
        );
        ensure!(
            translated[0] == 1 && translated.len() == 32,
            "{order:?} coordinate translation after XKB negotiation"
        );
        let colormap = client.xid(3);
        // Setup's root visual, the only visual the server defines.
        const ROOT_VISUAL: u32 = 0x21;
        client.send_and_pump(
            &mut server,
            &core_wire::create_colormap(order, 0, colormap, client.root, ROOT_VISUAL),
        );
        client.send_and_pump(&mut server, &core_wire::free_colormap(order, colormap));
        let message = core_wire::client_message_8(order, client.root, 1, &[0u8; 20]);
        client.send_and_pump(
            &mut server,
            &core_wire::send_event(order, 0, client.root, 0, &message),
        );

        // The core batch consumed exact frames: XKB still answers state and
        // map reads on the same connection.
        let state = state(&mut client, &mut server, order, major, 3);
        ensure!(
            state.device == 3 && state.mods == 0,
            "{order:?} XKB state after core batch {state:?}"
        );
        let map = map(&mut client, &mut server, order, major, full_map());
        ensure!(
            map.types.len() == 4 && map.syms[38 - 8].syms == vec![0x61, 0x41],
            "{order:?} XKB map after core batch"
        );
    }
    Ok(())
}

/// TC-146 / AC-87: a handler gap refuses the selection before service.
pub fn incomplete_handler_set__fails_before_service() -> Result<(), String> {
    let mut registry = ExtensionRegistry::new();
    let mut descriptor = xkb_extension();
    descriptor
        .request_minors
        .retain(|minor| *minor != xkb::GET_INDICATOR_MAP);
    ensure!(
        registry.register(descriptor).is_ok(),
        "incomplete descriptor registration failed"
    );
    let mut config = ServerConfig::new(session::COOKIE);
    config.registry = registry;
    ensure!(
        Server::new(config).is_err(),
        "server advertised an XKEYBOARD handler gap"
    );
    Ok(())
}

/// TC-147 / AC-88: negotiation is per connection and gates every other read.
pub fn negotiation__gates_each_connection() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;

        for (wanted_major, wanted_minor, supported) in
            [(1u16, 0u16, 1u8), (1, 1, 1), (2, 0, 0), (0, 65, 0)]
        {
            let reply = client.roundtrip(
                &mut server,
                &xkb::use_extension(order, major, wanted_major, wanted_minor),
            );
            ensure!(
                reply[1] == supported,
                "{order:?} UseExtension({wanted_major}.{wanted_minor}) supported {}",
                reply[1]
            );
            ensure!(
                order.u16(&reply[8..10]) == 1 && order.u16(&reply[10..12]) == 0,
                "{order:?} UseExtension server version"
            );
        }

        // A failed exchange on a fresh connection does not initialize it, and
        // a successful one only unlocks that connection.
        let mut fresh = Client::connect(&mut server, order);
        let failure = fresh.roundtrip(&mut server, &xkb::use_extension(order, major, 2, 0));
        ensure!(failure[1] == 0, "{order:?} 2.0 exchange claimed support");
        let error =
            session::expect_error(&mut fresh, &mut server, &xkb::get_state(order, major, 3));
        ensure!(
            error.code == BAD_ACCESS,
            "{order:?} unnegotiated GetState gave {}",
            error.code
        );
        negotiate(&mut fresh, &mut server, order, major)?;
        let _ = state(&mut fresh, &mut server, order, major, 3);

        // Repeating a successful exchange, even as a failure, keeps the
        // session and does not initialize a sibling.
        let repeat = client.roundtrip(&mut server, &xkb::use_extension(order, major, 2, 0));
        ensure!(repeat[1] == 0, "{order:?} repeat failure claimed support");
        let _ = state(&mut client, &mut server, order, major, 3);
        let mut sibling = Client::connect(&mut server, order);
        let sibling_error =
            session::expect_error(&mut sibling, &mut server, &xkb::get_state(order, major, 3));
        ensure!(
            sibling_error.code == BAD_ACCESS,
            "{order:?} a sibling connection inherited negotiation"
        );
    }
    Ok(())
}

/// TC-149 / AC-89: excluded minors answer BadRequest and keep the session.
pub fn excluded_minors__answer_bad_request_without_side_effects() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;

        let set_map =
            |order: Order, major: u8| Raw::new().u8(major).u8(9).u16(order, 12).pad(44).done();
        // Before negotiation the minor is outside the set, so the gate is
        // still BadRequest rather than BadAccess.
        let error = session::expect_error(&mut client, &mut server, &set_map(order, major));
        ensure!(
            error.code == BAD_REQUEST && error.bad_value == u32::from(major),
            "{order:?} pre-negotiation SetMap gave {} {:?}",
            error.code,
            error.bad_value
        );
        negotiate(&mut client, &mut server, order, major)?;
        let before = map(&mut client, &mut server, order, major, full_map());

        let mut last_sequence = 0u16;
        for minor in xkb::EXCLUDED_MINORS
            .iter()
            .copied()
            .chain(std::iter::once(200))
        {
            let request = Raw::new().u8(major).u8(minor).u16(order, 2).pad(4).done();
            let error = session::expect_error(&mut client, &mut server, &request);
            ensure!(
                error.code == BAD_REQUEST
                    && error.bad_value == u32::from(major)
                    && error.minor == u16::from(minor),
                "{order:?} minor {minor} gave code {} major {} minor {}",
                error.code,
                error.major,
                error.minor
            );
            ensure!(
                error.sequence > last_sequence,
                "{order:?} sequence did not advance at minor {minor}"
            );
            last_sequence = error.sequence;
        }

        // Core keyboard and modifier mapping reads are served in every
        // profile and leave the XKB map untouched (C-179, C-180).
        for request in [
            Raw::new()
                .u8(101)
                .u8(0)
                .u16(order, 2)
                .u8(8)
                .u8(1)
                .pad(2)
                .done(),
            Raw::new().u8(119).u8(0).u16(order, 1).done(),
        ] {
            let reply = client.roundtrip(&mut server, &request);
            ensure!(
                reply[0] == 1,
                "{order:?}: core mapping read failed with type {}",
                reply[0]
            );
        }

        let after = map(&mut client, &mut server, order, major, full_map());
        ensure!(
            before.types == after.types
                && before.syms == after.syms
                && before.modmap == after.modmap,
            "{order:?} rejected requests changed the map"
        );
    }
    Ok(())
}

/// TC-150 / AC-89: rejections preserve the session and report the contract's
/// error classes.
pub fn invalid_requests__preserve_the_session() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, keyboard) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;

        // A short admitted request is BadLength under C-33.
        let short = Raw::new().u8(major).u8(xkb::GET_STATE).u16(order, 1).done();
        let error = session::expect_error(&mut client, &mut server, &short);
        ensure!(
            error.code == BAD_LENGTH,
            "{order:?} short GetState gave {}",
            error.code
        );

        // Unknown device selectors report Keyboard/BadDevice.
        for spec in [0u16, 0x0200, 0x0101] {
            let error = session::expect_error(
                &mut client,
                &mut server,
                &xkb::get_state(order, major, spec),
            );
            ensure!(
                error.code == keyboard && error.bad_value == u32::from(spec),
                "{order:?} device {spec:#x} gave code {} value {:?}",
                error.code,
                error.bad_value
            );
        }

        // Overlapping masks and nonzero fields outside `partial` are Match.
        let overlapping = MapFields {
            device_spec: xkb::CORE_KEYBOARD,
            full: xkb::MAP_KEY_TYPES,
            partial: xkb::MAP_KEY_TYPES,
            ..MapFields::default()
        };
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_map(order, major, overlapping),
        );
        ensure!(
            error.code == BAD_MATCH,
            "{order:?} overlapping masks gave {}",
            error.code
        );
        let stray_range = MapFields {
            device_spec: xkb::CORE_KEYBOARD,
            full: xkb::MAP_KEY_TYPES,
            first_type: 1,
            ..MapFields::default()
        };
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_map(order, major, stray_range),
        );
        ensure!(
            error.code == BAD_MATCH,
            "{order:?} nonzero firstType gave {}",
            error.code
        );

        // Undefined bits and invalid slices are Value.
        let undefined = MapFields {
            device_spec: xkb::CORE_KEYBOARD,
            full: 0x0100,
            ..MapFields::default()
        };
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_map(order, major, undefined),
        );
        ensure!(
            error.code == BAD_VALUE,
            "{order:?} undefined map bits gave {}",
            error.code
        );
        let bad_slice = MapFields {
            device_spec: xkb::CORE_KEYBOARD,
            partial: xkb::MAP_KEY_SYMS,
            first_key_sym: 255,
            n_key_syms: 2,
            ..MapFields::default()
        };
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_map(order, major, bad_slice),
        );
        ensure!(
            error.code == BAD_VALUE,
            "{order:?} out-of-range symbol slice gave {}",
            error.code
        );

        // Rejections generate no event and the session still answers.
        ensure!(
            !client.has_pending(),
            "{order:?} rejected requests generated a packet"
        );
        let by_name = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
        let by_id = state(&mut client, &mut server, order, major, 3);
        ensure!(
            by_name == by_id,
            "{order:?} the two selectors disagree: {by_name:?} vs {by_id:?}"
        );
        ensure!(
            by_name.device == 3
                && by_name.mods == 0
                && by_name.latched_mods == 0
                && by_name.locked_mods == 0
                && by_name.group == 0
                && by_name.locked_group == 0,
            "{order:?} rejected requests changed the state: {by_name:?}"
        );
    }
    Ok(())
}

fn verify_static_map(order: Order, reply: &xkb::MapReply) -> Result<(), String> {
    ensure!(
        reply.device == 3 && reply.min_key_code == 8 && reply.max_key_code == 255,
        "{order:?} map bounds {}-{} device {}",
        reply.min_key_code,
        reply.max_key_code,
        reply.device
    );
    ensure!(reply.length_ok, "{order:?} GetMap reply length");
    ensure!(
        reply.n_key_syms == 248 && reply.total_syms == 89,
        "{order:?} full symbols {} / {}",
        reply.n_key_syms,
        reply.total_syms
    );
    // libX11 never looks at the wire's nSyms: it derives the count as
    // width * (group_info & 0x0f), so a group byte of zero hides every symbol.
    for (index, entry) in reply.syms.iter().enumerate() {
        ensure!(
            entry.width as usize * usize::from(entry.group_info & 0x0f) == entry.syms.len(),
            "{order:?} key {} hides its symbols: width {} groups {} syms {}",
            index + 8,
            entry.width,
            entry.group_info & 0x0f,
            entry.syms.len()
        );
    }
    ensure!(
        reply.syms[38 - 8].kt_index[0] == 2
            && reply.syms[38 - 8].width == 2
            && reply.syms[38 - 8].group_info == 1,
        "{order:?} key 38 type metadata {:?}",
        reply.syms[38 - 8]
    );
    ensure!(
        reply.syms[38 - 8].syms == vec![0x61, 0x41],
        "{order:?} key 38 maps {:?}",
        reply.syms[38 - 8].syms
    );
    ensure!(
        reply.syms[0].syms.is_empty() && reply.syms[0].width == 0,
        "{order:?} unmapped key 8 has symbols"
    );
    ensure!(
        reply.syms[255 - 8].syms.is_empty(),
        "{order:?} unmapped key 255 has symbols"
    );
    ensure!(
        reply.types.len() == 4
            && reply.types[0].num_levels == 1
            && reply.types[1].num_levels == 2
            && reply.types[2].num_levels == 2
            && reply.types[3].num_levels == 2,
        "{order:?} key types {:?}",
        reply.types
    );
    // Canonical entries: active, required mask, resulting level, real mods.
    ensure!(
        reply.types[0].mods_mask == 0 && reply.types[0].entries.is_empty(),
        "{order:?} ONE_LEVEL type {:?}",
        reply.types[0]
    );
    ensure!(
        reply.types[1].mods_mask == xkb::SHIFT
            && reply.types[1].entries == vec![(1, xkb::SHIFT, 1, xkb::SHIFT)]
            && reply.types[1].preserve.is_empty(),
        "{order:?} TWO_LEVEL type {:?}",
        reply.types[1]
    );
    ensure!(
        reply.types[2].mods_mask == (xkb::SHIFT | xkb::LOCK)
            && reply.types[2].entries
                == vec![(1, xkb::SHIFT, 1, xkb::SHIFT), (1, xkb::LOCK, 0, xkb::LOCK),]
            && reply.types[2].preserve == vec![(0, 0, 0), (xkb::LOCK, xkb::LOCK, 0)],
        "{order:?} ALPHABETIC type {:?}",
        reply.types[2]
    );
    ensure!(
        reply.types[3].mods_mask == (xkb::SHIFT | xkb::MOD2)
            && reply.types[3].entries
                == vec![(1, xkb::SHIFT, 1, xkb::SHIFT), (1, xkb::MOD2, 1, xkb::MOD2),]
            && reply.types[3].preserve.is_empty(),
        "{order:?} KEYPAD type {:?}",
        reply.types[3]
    );
    let expected_modmap = vec![
        (37u8, xkb::CONTROL),
        (50, xkb::SHIFT),
        (62, xkb::SHIFT),
        (64, xkb::MOD1),
        (66, xkb::LOCK),
        (77, xkb::MOD2),
        (78, xkb::MOD3),
        (79, xkb::MOD5),
        (105, xkb::CONTROL),
        (113, xkb::MOD1),
        (133, xkb::MOD4),
        (134, xkb::MOD4),
    ];
    ensure!(
        reply.modmap == expected_modmap,
        "{order:?} modifier map {:?}",
        reply.modmap
    );
    Ok(())
}

/// TC-151 / AC-90: full and sliced reads describe the same static map, before
/// and after seat transitions.
pub fn get_map__full_and_sliced_reads_agree() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;

        let full = map(&mut client, &mut server, order, major, full_map());
        ensure!(
            full.present == 0xFF
                && full.first_type == 0
                && full.n_types == 4
                && full.total_types == 4
                && full.first_key_sym == 8
                && full.first_mod_map_key == 8
                && full.n_mod_map_keys == 248
                && full.total_mod_map_keys == 12,
            "{order:?} full map header {:?}",
            (
                full.present,
                full.first_type,
                full.n_types,
                full.total_types,
                full.first_key_sym
            )
        );
        verify_static_map(order, &full)?;

        // Sliced reads cover the same data and the same keycode bounds.
        let sliced = MapFields {
            device_spec: xkb::CORE_KEYBOARD,
            partial: xkb::MAP_KEY_SYMS,
            first_key_sym: 38,
            n_key_syms: 2,
            ..MapFields::default()
        };
        let slice = map(&mut client, &mut server, order, major, sliced);
        ensure!(
            slice.present == xkb::MAP_KEY_SYMS
                && slice.first_key_sym == 38
                && slice.n_key_syms == 2
                && slice.total_syms == 4
                && slice.length_ok,
            "{order:?} symbol slice header {:?}",
            (
                slice.present,
                slice.first_key_sym,
                slice.n_key_syms,
                slice.total_syms
            )
        );
        ensure!(
            slice.syms == full.syms[38 - 8..40 - 8],
            "{order:?} sliced symbols differ from the full map"
        );

        let types = MapFields {
            device_spec: xkb::CORE_KEYBOARD,
            partial: xkb::MAP_KEY_TYPES,
            first_type: 2,
            n_types: 1,
            ..MapFields::default()
        };
        let type_slice = map(&mut client, &mut server, order, major, types);
        ensure!(
            type_slice.present == xkb::MAP_KEY_TYPES
                && type_slice.first_type == 2
                && type_slice.n_types == 1
                && type_slice.total_types == 4
                && type_slice.types == vec![full.types[2].clone()],
            "{order:?} type slice {:?}",
            type_slice.types
        );

        let modmap = MapFields {
            device_spec: xkb::CORE_KEYBOARD,
            partial: xkb::MAP_MODIFIER_MAP,
            first_mod_map_key: 50,
            n_mod_map_keys: 15,
            ..MapFields::default()
        };
        let modmap_slice = map(&mut client, &mut server, order, major, modmap);
        ensure!(
            modmap_slice.present == xkb::MAP_MODIFIER_MAP
                && modmap_slice.total_mod_map_keys == 3
                && modmap_slice.modmap == vec![(50, xkb::SHIFT), (62, xkb::SHIFT), (64, xkb::MOD1)],
            "{order:?} modifier slice {:?}",
            modmap_slice.modmap
        );

        // Components with no data report their counts and empty lists.
        let empty = MapFields {
            device_spec: xkb::CORE_KEYBOARD,
            full: xkb::MAP_KEY_ACTIONS
                | xkb::MAP_KEY_BEHAVIORS
                | xkb::MAP_EXPLICIT_COMPONENTS
                | xkb::MAP_VIRTUAL_MOD_MAP,
            ..MapFields::default()
        };
        let empty_reply = map(&mut client, &mut server, order, major, empty);
        ensure!(
            empty_reply.total_actions == 0
                && empty_reply.actions_count.len() == 248
                && empty_reply.actions_count.iter().all(|value| *value == 0)
                && empty_reply.total_key_behaviors == 0
                && empty_reply.total_key_explicit == 0
                && empty_reply.total_vmod_map_keys == 0
                && empty_reply.length_ok,
            "{order:?} empty components {:?}",
            (
                empty_reply.total_actions,
                empty_reply.actions_count.len(),
                empty_reply.total_key_behaviors
            )
        );
    }

    // The map is constant through input, deactivation and reactivation.
    let mut server = xkb::embedded_server();
    let mut client = Client::connect(&mut server, Order::Le);
    let (major, _, _) = xkb::identity(&mut client, &mut server, Order::Le)?;
    negotiate(&mut client, &mut server, Order::Le, major)?;
    let before = map(&mut client, &mut server, Order::Le, major, full_map());
    activate(&mut server, 0, 0);
    press_key(&mut server, 38, 10);
    release_key(&mut server, 38, 20);
    deactivate(&mut server);
    activate(&mut server, 0, 0);
    let after = map(&mut client, &mut server, Order::Le, major, full_map());
    ensure!(
        before.types == after.types && before.syms == after.syms && before.modmap == after.modmap,
        "seat transitions changed the key map"
    );
    Ok(())
}

/// TC-152 / AC-91: names share atoms across connections and name the same map.
pub fn get_names__shares_atoms_across_connections() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;

        let keys = client.roundtrip(
            &mut server,
            &xkb::get_names(order, major, xkb::CORE_KEYBOARD, xkb::NAME_KEY_NAMES),
        );
        let keys = xkb::names_result(order, &keys);
        ensure!(
            keys.which == xkb::NAME_KEY_NAMES
                && keys.n_keys == 248
                && keys.first_key == 8
                && keys.min_key_code == 8
                && keys.max_key_code == 255
                && keys.type_names.is_empty(),
            "{order:?} key-only names header {:?}",
            (keys.which, keys.n_keys, keys.first_key)
        );
        ensure!(
            keys.key_names[38 - 8] == *b"K038",
            "{order:?} K038 is {:?}",
            keys.key_names[38 - 8]
        );
        ensure!(
            keys.key_names[0] == [0; 4] && keys.key_names[255 - 8] == [0; 4],
            "{order:?} unmapped keys carry names"
        );

        let groups = client.roundtrip(
            &mut server,
            &xkb::get_names(order, major, xkb::CORE_KEYBOARD, xkb::NAME_GROUP_NAMES),
        );
        let groups = xkb::names_result(order, &groups);
        ensure!(
            groups.which == xkb::NAME_GROUP_NAMES
                && groups.group_names == 1
                && groups.group_names_atoms.len() == 1
                && groups.key_names.is_empty(),
            "{order:?} group-only names {:?}",
            (groups.which, groups.group_names)
        );

        let all = xkb::NAME_KEY_TYPE_NAMES | xkb::NAME_GROUP_NAMES | xkb::NAME_KEY_NAMES;
        let reply = client.roundtrip(
            &mut server,
            &xkb::get_names(order, major, xkb::CORE_KEYBOARD, all),
        );
        let names = xkb::names_result(order, &reply);
        ensure!(
            names.which == all
                && names.n_types == 4
                && names.type_names.len() == 4
                && names.group_names_atoms.len() == 1,
            "{order:?} all names {:?}",
            (names.which, names.n_types)
        );

        // A second connection resolves the returned atoms only-if-exists.
        let mut other = Client::connect(&mut server, order);
        for (index, name) in [
            b"ONE_LEVEL".as_slice(),
            b"TWO_LEVEL",
            b"ALPHABETIC",
            b"KEYPAD",
        ]
        .iter()
        .enumerate()
        {
            let atom = core_wire::parse_intern_atom_reply(
                order,
                &other.roundtrip(&mut server, &core_wire::intern_atom(order, true, name)),
            );
            ensure!(
                atom == names.type_names[index],
                "{order:?} type name {name:?} resolved {atom} != {}",
                names.type_names[index]
            );
        }
        let group_atom = core_wire::parse_intern_atom_reply(
            order,
            &other.roundtrip(
                &mut server,
                &core_wire::intern_atom(order, true, b"English (US)"),
            ),
        );
        ensure!(
            group_atom == names.group_names_atoms[0] && group_atom != 0,
            "{order:?} group name atom {group_atom}"
        );

        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_names(order, major, xkb::CORE_KEYBOARD, 1 << 20),
        );
        ensure!(
            error.code == BAD_VALUE,
            "{order:?} undefined name bit gave {}",
            error.code
        );
    }
    Ok(())
}

/// TC-153 / AC-92: controls and compatibility describe the static group.
pub fn controls_and_compat__describe_the_static_group() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;

        let reply = client.roundtrip(
            &mut server,
            &xkb::get_controls(order, major, xkb::CORE_KEYBOARD),
        );
        ensure!(
            reply.len() == 92,
            "{order:?} GetControls length {}",
            reply.len()
        );
        let controls = xkb::controls_result(order, &reply);
        ensure!(
            controls.device == 3
                && controls.mouse_keys_dflt_btn == 1
                && controls.num_groups == 1
                && controls.groups_wrap == 0
                && controls.masks == [0; 4]
                && controls.vmods == [0; 2]
                && controls.per_key_repeat.len() == 32
                && controls.per_key_repeat.iter().all(|value| *value == 0),
            "{order:?} controls {:?}",
            (
                controls.device,
                controls.mouse_keys_dflt_btn,
                controls.num_groups,
                controls.masks
            )
        );
        ensure!(
            controls.repeat_delay == 0
                && controls.repeat_interval == 0
                && controls.delays.iter().all(|value| *value == 0)
                && controls.mouse_keys_curve == 0
                && controls.access_x.iter().all(|value| *value == 0)
                && controls.access_x_masks.iter().all(|value| *value == 0),
            "{order:?} controls have non-zero values"
        );

        // All interpretations plus two groups: two zero records.
        let reply = client.roundtrip(
            &mut server,
            &xkb::get_compat_map(order, major, xkb::CORE_KEYBOARD, 0x03, 1, 9, 4),
        );
        let (groups, first, n_si, total, records, length_ok) = xkb::compat_result(order, &reply);
        ensure!(
            groups == 3 && first == 0 && n_si == 0 && total == 0 && length_ok,
            "{order:?} compatibility header {:?}",
            (groups, first, n_si, total)
        );
        ensure!(
            records == vec![[0; 4], [0; 4]],
            "{order:?} group records {records:?}"
        );

        for (get_all, first_si, n_si) in [(0u8, 0u16, 0u16), (0, 4, 3)] {
            let error = session::expect_error(
                &mut client,
                &mut server,
                &xkb::get_compat_map(
                    order,
                    major,
                    xkb::CORE_KEYBOARD,
                    0x01,
                    get_all,
                    first_si,
                    n_si,
                ),
            );
            ensure!(
                error.code == BAD_VALUE,
                "{order:?} explicit compatibility range gave {}",
                error.code
            );
        }
        for (groups, get_all) in [(0x10u8, 1u8), (0x01, 2)] {
            let error = session::expect_error(
                &mut client,
                &mut server,
                &xkb::get_compat_map(order, major, xkb::CORE_KEYBOARD, groups, get_all, 0, 0),
            );
            ensure!(
                error.code == BAD_VALUE,
                "{order:?} invalid compatibility selector gave {}",
                error.code
            );
        }

        let again = client.roundtrip(
            &mut server,
            &xkb::get_controls(order, major, xkb::CORE_KEYBOARD),
        );
        ensure!(
            xkb::controls_result(order, &again).masks == controls.masks,
            "{order:?} compatibility reads changed the controls"
        );
    }
    Ok(())
}

/// TC-154 / AC-93: indicator reads never claim a host LED.
pub fn indicators__report_no_host_state() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;

        let reply = client.roundtrip(
            &mut server,
            &xkb::get_indicator_state(order, major, xkb::CORE_KEYBOARD),
        );
        ensure!(
            reply[1] == 3 && order.u32(&reply[8..12]) == 0,
            "{order:?} indicator state was not zero"
        );

        let none = client.roundtrip(
            &mut server,
            &xkb::get_indicator_map(order, major, xkb::CORE_KEYBOARD, 0),
        );
        let (which, real, count, maps) = xkb::indicator_map_result(order, &none);
        ensure!(
            which == 0 && real == 0 && count == 0 && maps.is_empty(),
            "{order:?} empty indicator maps {:?}",
            (which, real, count)
        );

        let (which, real, count, maps) = xkb::indicator_map_result(
            order,
            &client.roundtrip(
                &mut server,
                &xkb::get_indicator_map(order, major, xkb::CORE_KEYBOARD, 0x05),
            ),
        );
        ensure!(
            which == 0x05 && real == 0 && count == 2 && maps == vec![[0; 12], [0; 12]],
            "{order:?} two indicator maps {:?}",
            (which, real, count)
        );

        let atom = core_wire::parse_intern_atom_reply(
            order,
            &client.roundtrip(
                &mut server,
                &core_wire::intern_atom(order, false, b"XKB_TEST_LED"),
            ),
        );
        ensure!(atom != 0, "{order:?} indicator atom was not interned");
        let reply = client.roundtrip(
            &mut server,
            &xkb::get_named_indicator(order, major, xkb::CORE_KEYBOARD, 0, 0, atom),
        );
        ensure!(
            reply[1] == 3
                && order.u32(&reply[8..12]) == atom
                && reply[12] == 0
                && reply[13] == 0
                && reply[14] == 0
                && reply[15] == 0xFF
                && reply[28] == 1
                && reply[16..28].iter().all(|value| *value == 0),
            "{order:?} named indicator reply {:?}",
            &reply[8..29]
        );

        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_named_indicator(order, major, xkb::CORE_KEYBOARD, 0, 0, 0),
        );
        ensure!(
            error.code == BAD_ATOM && error.bad_value == 0,
            "{order:?} None indicator gave {} {:?}",
            error.code,
            error.bad_value
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_named_indicator(order, major, xkb::CORE_KEYBOARD, 0, 0, 0x7FFF),
        );
        ensure!(
            error.code == BAD_ATOM && error.bad_value == 0x7FFF,
            "{order:?} unknown indicator gave {}",
            error.code
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_named_indicator(order, major, xkb::CORE_KEYBOARD, 2, 0, atom),
        );
        ensure!(
            error.code == BAD_VALUE,
            "{order:?} unknown LED class gave {}",
            error.code
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_named_indicator(order, major, xkb::CORE_KEYBOARD, 4, 0, atom),
        );
        ensure!(
            error.code == BAD_MATCH,
            "{order:?} LED feedback class gave {}",
            error.code
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_named_indicator(order, major, xkb::CORE_KEYBOARD, 0, 5, atom),
        );
        ensure!(
            error.code == BAD_MATCH,
            "{order:?} unmatched LED id gave {}",
            error.code
        );
    }
    Ok(())
}

/// TC-155 / AC-94: GetState follows committed input independently of focus.
pub fn get_state__follows_committed_input() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::embedded_server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;
        activate(&mut server, 0, 0);

        press_key(&mut server, 50, 10);
        let both = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
        ensure!(
            both.mods == xkb::SHIFT
                && both.base_mods == xkb::SHIFT
                && both.compat_state == xkb::SHIFT
                && both.grab_mods == xkb::SHIFT
                && both.compat_grab_mods == xkb::SHIFT
                && both.lookup_mods == xkb::SHIFT
                && both.compat_lookup_mods == xkb::SHIFT
                && both.ptr_btn_state == 0,
            "{order:?} first Shift state {both:?}"
        );

        press_key(&mut server, 62, 20);
        let two_shifts = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
        ensure!(
            two_shifts.mods == xkb::SHIFT,
            "{order:?} both Shift keys {two_shifts:?}"
        );

        release_key(&mut server, 50, 30);
        let one_shift = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
        ensure!(
            one_shift.mods == xkb::SHIFT,
            "{order:?} Shift cleared after one release"
        );

        press_button(&mut server, 1, 40);
        let with_button = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
        ensure!(
            with_button.mods == xkb::SHIFT && with_button.ptr_btn_state == 0x0100,
            "{order:?} button state {with_button:?}"
        );

        release_key(&mut server, 62, 50);
        let released = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
        ensure!(
            released.mods == 0
                && released.ptr_btn_state == 0x0100
                && released.latched_mods == 0
                && released.locked_mods == 0
                && released.group == 0
                && released.base_group == 0
                && released.latched_group == 0
                && released.locked_group == 0,
            "{order:?} final state {released:?}"
        );

        // The core keymap agrees about the down keys.
        let keymap = client.roundtrip(&mut server, &Raw::new().u8(44).u8(0).u16(order, 1).done());
        ensure!(
            keymap.len() == 40 && keymap[8..40].iter().all(|value| *value == 0),
            "{order:?} core keymap still reports down keys"
        );
    }
    Ok(())
}

/// TC-156 / AC-94: deactivation commits before a queued key and leaves no
/// modifiers or buttons behind.
pub fn deactivation__clears_state_before_queued_input() -> Result<(), String> {
    let order = Order::Le;
    let mut server = xkb::embedded_server();
    let mut client = Client::connect(&mut server, order);
    let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
    negotiate(&mut client, &mut server, order, major)?;
    activate(&mut server, 0, 0);
    press_key(&mut server, 50, 10);
    press_button(&mut server, 1, 20);
    // Queue a key and deactivate before the queue commits it.
    assert_eq!(
        server.inject_input(4, 0, 0, 65, 0, 30),
        xserver_core::Status::Ok
    );
    deactivate(&mut server);

    let inactive = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
    ensure!(
        inactive.mods == 0 && inactive.ptr_btn_state == 0 && inactive.device == 3,
        "inactive seat reports {inactive:?}"
    );
    activate(&mut server, 0, 0);
    let active = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
    ensure!(
        active.mods == 0 && active.ptr_btn_state == 0,
        "old state returned on activation: {active:?}"
    );
    let keymap = client.roundtrip(&mut server, &Raw::new().u8(44).u8(0).u16(order, 1).done());
    ensure!(
        keymap[8..40].iter().all(|value| *value == 0),
        "queued key committed after deactivation"
    );
    Ok(())
}

fn select_state(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    affects: u16,
    values: u16,
) {
    let request = xkb::select_events(
        order,
        major,
        xkb::CORE_KEYBOARD,
        xkb::EV_STATE,
        0,
        0,
        0,
        0,
        &[(xkb::EV_STATE, u32::from(affects), u32::from(values))],
    );
    client.send_and_pump(server, &request);
}

/// TC-157 / AC-95: selection filters client and changed fields, and clearing
/// silences later changes.
pub fn selection__filters_state_notifications() -> Result<(), String> {
    let mut server = xkb::embedded_server();
    let mut modifiers = Client::connect(&mut server, Order::Le);
    let mut buttons = Client::connect(&mut server, Order::Be);
    let (major_le, _, _) = xkb::identity(&mut modifiers, &mut server, Order::Le)?;
    negotiate(&mut modifiers, &mut server, Order::Le, major_le)?;
    let (major_be, _, _) = xkb::identity(&mut buttons, &mut server, Order::Be)?;
    negotiate(&mut buttons, &mut server, Order::Be, major_be)?;

    select_state(
        &mut modifiers,
        &mut server,
        Order::Le,
        major_le,
        xkb::SP_CHANGED_MODIFIERS,
        xkb::SP_CHANGED_MODIFIERS,
    );
    select_state(
        &mut buttons,
        &mut server,
        Order::Be,
        major_be,
        xkb::SP_POINTER_BUTTONS,
        xkb::SP_POINTER_BUTTONS,
    );

    let (_, event_base, _) = xkb::identity(&mut modifiers, &mut server, Order::Le)?;
    activate(&mut server, 0, 0);

    // The event carries the recipient's last processed sequence and the
    // committed input time.
    let ack = modifiers.roundtrip(&mut server, &xkb::get_state(Order::Le, major_le, 3));
    ensure!(ack[0] == 1, "modifier state read failed");
    let modifier_sequence = Order::Le.u16(&ack[2..4]);
    press_key(&mut server, 50, 10);
    let modifier_event = modifiers.wait_event(&mut server);
    let event = xkb::state_notify(Order::Le, &modifier_event);
    ensure!(
        event.response_type == event_base
            && event.subtype == 2
            && event.sequence == modifier_sequence
            && event.time == 10
            && event.device == 3
            && event.mods == xkb::SHIFT
            && event.changed == xkb::SP_CHANGED_MODIFIERS
            && event.keycode == 50
            && event.event_type == 2
            && event.request_major == 0
            && event.request_minor == 0,
        "modifier StateNotify {event:?} sequence {modifier_sequence}"
    );
    ensure!(
        !buttons.has_pending(),
        "button-only selection received a modifier change"
    );

    let ack = buttons.roundtrip(&mut server, &xkb::get_state(Order::Be, major_be, 3));
    ensure!(ack[0] == 1, "button state read failed");
    let button_sequence = Order::Be.u16(&ack[2..4]);
    press_button(&mut server, 1, 20);
    let button_event = buttons.wait_event(&mut server);
    let event = xkb::state_notify(Order::Be, &button_event);
    ensure!(
        event.response_type == event_base
            && event.subtype == 2
            && event.sequence == button_sequence
            && event.time == 20
            && event.changed == xkb::SP_POINTER_BUTTONS
            && event.ptr_btn_state == 0x0100
            && event.keycode == 1
            && event.event_type == 4,
        "button StateNotify {event:?} sequence {button_sequence}"
    );
    ensure!(
        !modifiers.has_pending(),
        "modifier selection received a button change"
    );

    // Clearing removes the details without touching the sibling.
    let clear = xkb::select_events(
        Order::Le,
        major_le,
        xkb::CORE_KEYBOARD,
        xkb::EV_STATE,
        xkb::EV_STATE,
        0,
        0,
        0,
        &[],
    );
    modifiers.send_and_pump(&mut server, &clear);
    release_key(&mut server, 50, 30);
    ensure!(
        !modifiers.has_pending(),
        "cleared selection still received a state change"
    );
    release_key(&mut server, 62, 40);
    ensure!(
        !modifiers.has_pending(),
        "cleared selection received the second release"
    );
    Ok(())
}

/// TC-158 / AC-98: the GTK3 selection shapes are legal, malformed details are
/// not.
pub fn selection__accepts_gtk3_shapes_and_rejects_bad_details() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;

        // GTK3 selects the three keyboard subtypes with selectAll.
        let subtypes = xkb::EV_NEW_KEYBOARD | xkb::EV_MAP | xkb::EV_STATE;
        let request = xkb::select_events(
            order,
            major,
            xkb::CORE_KEYBOARD,
            subtypes,
            0,
            subtypes,
            0,
            0,
            &[],
        );
        client.send_and_pump(&mut server, &request);
        negotiate(&mut client, &mut server, order, major)?;

        // Narrow the state details to modifier and group fields.
        let narrowing = xkb::SP_MODIFIER_STATE | xkb::SP_GROUP_STATE;
        let request = xkb::select_events(
            order,
            major,
            xkb::CORE_KEYBOARD,
            xkb::EV_STATE,
            0,
            0,
            0,
            0,
            &[(xkb::EV_STATE, u32::from(narrowing), u32::from(narrowing))],
        );
        client.send_and_pump(&mut server, &request);
        negotiate(&mut client, &mut server, order, major)?;

        // A state selection that declares no detail pair is short.
        let short = Raw::new()
            .u8(major)
            .u8(xkb::SELECT_EVENTS)
            .u16(order, 4)
            .u16(order, xkb::CORE_KEYBOARD)
            .u16(order, xkb::EV_STATE)
            .u16(order, 0)
            .u16(order, 0)
            .u16(order, 0)
            .u16(order, 0)
            .done();
        let error = session::expect_error(&mut client, &mut server, &short);
        ensure!(
            error.code == BAD_LENGTH,
            "{order:?} short details gave {}",
            error.code
        );

        // ControlsNotify details use Control bits 27-31; a legal mask is
        // accepted and an undefined bit is Value.
        let legal_controls = xkb::select_events(
            order,
            major,
            xkb::CORE_KEYBOARD,
            xkb::EV_CONTROLS,
            0,
            0,
            0,
            0,
            &[(xkb::EV_CONTROLS, 0xF800_0000, 0xF800_0000)],
        );
        client.send_and_pump(&mut server, &legal_controls);
        let ack = client.roundtrip(&mut server, &xkb::get_state(order, major, 3));
        ensure!(
            ack[0] == 1,
            "{order:?} legal Control detail bits produced an error"
        );
        let undefined_controls = xkb::select_events(
            order,
            major,
            xkb::CORE_KEYBOARD,
            xkb::EV_CONTROLS,
            0,
            0,
            0,
            0,
            &[(xkb::EV_CONTROLS, 0x0100_0000, 0x0100_0000)],
        );
        let error = session::expect_error(&mut client, &mut server, &undefined_controls);
        ensure!(
            error.code == BAD_VALUE,
            "{order:?} undefined Control detail bit gave {}",
            error.code
        );

        // A detail bit outside its affect mask is Match.
        let request = xkb::select_events(
            order,
            major,
            xkb::CORE_KEYBOARD,
            xkb::EV_STATE,
            0,
            0,
            0,
            0,
            &[(xkb::EV_STATE, 1, 3)],
        );
        let error = session::expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == BAD_MATCH,
            "{order:?} values outside affects gave {}",
            error.code
        );

        // Clearing a type outside affect is Match; an explicit map value
        // outside affectMap is Match as well.
        let request = xkb::select_events(
            order,
            major,
            xkb::CORE_KEYBOARD,
            xkb::EV_STATE,
            xkb::EV_CONTROLS,
            0,
            0,
            0,
            &[],
        );
        let error = session::expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == BAD_MATCH,
            "{order:?} clear outside affect gave {}",
            error.code
        );
        let request =
            xkb::select_events(order, major, xkb::CORE_KEYBOARD, 0, 0, 0, 0x01, 0x02, &[]);
        let error = session::expect_error(&mut client, &mut server, &request);
        ensure!(
            error.code == BAD_MATCH,
            "{order:?} map outside affectMap gave {}",
            error.code
        );
    }
    Ok(())
}

/// TC-159 / AC-98: the fixed map never emits device or map changes, and a
/// cancellation has a zero cause.
pub fn selection__emits_no_map_or_device_events() -> Result<(), String> {
    let order = Order::Le;
    let mut server = xkb::embedded_server();
    let mut subscriber = Client::connect(&mut server, order);
    let (major, event_base, _) = xkb::identity(&mut subscriber, &mut server, order)?;
    negotiate(&mut subscriber, &mut server, order, major)?;
    let subtypes = xkb::EV_NEW_KEYBOARD | xkb::EV_MAP | xkb::EV_STATE;
    let request = xkb::select_events(
        order,
        major,
        xkb::CORE_KEYBOARD,
        subtypes,
        0,
        subtypes,
        0,
        0,
        &[],
    );
    subscriber.send_and_pump(&mut server, &request);

    let mut observer = Client::connect(&mut server, order);
    activate(&mut server, 0, 0);

    // A nonmodifier key changes no state component.
    press_key(&mut server, 65, 10);
    ensure!(
        !subscriber.has_pending(),
        "nonmodifier key produced a state notification"
    );

    press_key(&mut server, 50, 20);
    let event = xkb::state_notify(order, &subscriber.wait_event(&mut server));
    ensure!(
        event.response_type == event_base
            && event.subtype == 2
            && event.mods == xkb::SHIFT
            && event.changed == xkb::SP_CHANGED_MODIFIERS
            && event.keycode == 50,
        "modifier notification {event:?}"
    );

    // The second Shift key sets the same mask bit, so it changes no state
    // component and generates no notification.
    press_key(&mut server, 62, 30);
    ensure!(
        !subscriber.has_pending(),
        "a repeated Shift mask produced a notification"
    );

    deactivate(&mut server);
    let event = xkb::state_notify(order, &subscriber.wait_event(&mut server));
    ensure!(
        event.mods == 0
            && event.changed == xkb::SP_CHANGED_MODIFIERS
            && event.keycode == 0
            && event.event_type == 0
            && event.request_major == 0
            && event.request_minor == 0,
        "cancellation notification {event:?}"
    );
    ensure!(
        !subscriber.has_pending(),
        "subscriber received a map or device notification"
    );
    ensure!(
        !observer.has_pending(),
        "an unselected connection received a notification"
    );

    // A reconnected client inherits no selection.
    let mut reconnected = Client::connect(&mut server, order);
    negotiate(&mut reconnected, &mut server, order, major)?;
    activate(&mut server, 0, 0);
    press_key(&mut server, 50, 40);
    ensure!(
        !reconnected.has_pending(),
        "a reconnected client inherited a selection"
    );
    Ok(())
}

/// TC-160 / AC-96: the one supported per-client flag round trips and stays
/// local, with no automatic-control effect.
pub fn per_client_flags__round_trip_without_extra_events() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;

        let read = |client: &mut Client, server: &mut Server| {
            let reply = client.roundtrip(
                server,
                &xkb::per_client_flags(order, major, xkb::CORE_KEYBOARD, 0, 0, 0, 0, 0),
            );
            xkb::per_client_result(order, &reply)
        };
        let initial = read(&mut client, &mut server);
        ensure!(
            initial == (3, 1, 0, 0, 0),
            "{order:?} initial flags {initial:?}"
        );

        let set = |client: &mut Client,
                   server: &mut Server,
                   change: u32,
                   value: u32,
                   ctrls: u32,
                   autos: u32,
                   auto_values: u32| {
            let reply = client.roundtrip(
                server,
                &xkb::per_client_flags(
                    order,
                    major,
                    xkb::CORE_KEYBOARD,
                    change,
                    value,
                    ctrls,
                    autos,
                    auto_values,
                ),
            );
            xkb::per_client_result(order, &reply)
        };
        ensure!(
            set(&mut client, &mut server, 0x1, 0x1, 0, 0, 0) == (3, 1, 1, 0, 0),
            "{order:?} setting bit 0"
        );
        ensure!(
            set(&mut client, &mut server, 0x1, 0x0, 0, 0, 0) == (3, 1, 0, 0, 0),
            "{order:?} clearing bit 0"
        );

        // GTK3's request sets the supported flag and names no control.
        ensure!(
            set(&mut client, &mut server, 0x7, 0x1, 0, 0, 0) == (3, 1, 1, 0, 0),
            "{order:?} GTK3 flags"
        );
        // The auto-reset flag is accepted with valid control masks, but no
        // control changes or values survive the request.
        ensure!(
            set(
                &mut client,
                &mut server,
                0x1 | 0x4,
                0x1 | 0x4,
                0x1,
                0x1,
                0x1
            ) == (3, 1, 1, 0, 0),
            "{order:?} auto-reset flags"
        );

        for (change, value, ctrls, autos, auto_values) in [
            (0x20u32, 0u32, 0u32, 0u32, 0u32),
            (0, 0x2, 0, 0, 0),
            (0, 0, 0x2000, 0, 0),
            (0, 0, 0, 0x1, 0),
            (0, 0, 0, 0x1, 0x2),
        ] {
            let reply = client.roundtrip(
                &mut server,
                &xkb::per_client_flags(
                    order,
                    major,
                    xkb::CORE_KEYBOARD,
                    change,
                    value,
                    ctrls,
                    autos,
                    auto_values,
                ),
            );
            let error = session::parse_error(order, &reply);
            ensure!(
                error.code == if change == 0x20 || ctrls == 0x2000 {
                    BAD_VALUE
                } else {
                    BAD_MATCH
                },
                "{order:?} invalid flags ({change:#x},{value:#x},{ctrls:#x},{autos:#x},{auto_values:#x}) gave {}",
                error.code
            );
        }
        ensure!(
            read(&mut client, &mut server) == (3, 1, 1, 0, 0),
            "{order:?} rejected flags changed the value"
        );

        let mut sibling = Client::connect(&mut server, order);
        negotiate(&mut sibling, &mut server, order, major)?;
        let sibling_flags = {
            let reply = sibling.roundtrip(
                &mut server,
                &xkb::per_client_flags(order, major, xkb::CORE_KEYBOARD, 0, 0, 0, 0, 0),
            );
            xkb::per_client_result(order, &reply)
        };
        ensure!(
            sibling_flags == (3, 1, 0, 0, 0),
            "{order:?} sibling inherited flags {sibling_flags:?}"
        );
        ensure!(!client.has_pending(), "{order:?} flags produced an event");
    }
    Ok(())
}

/// TC-276 / AC-171: `GetDeviceInfo` reports the core keyboard identity with no
/// records, no event and no state change; other devices and feature masks stay
/// outside the admitted read.
pub fn device_info__reports_core_keyboard_identity() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, keyboard) = xkb::identity(&mut client, &mut server, order)?;

        // The identity read is gated like every other admitted minor.
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_device_info(order, major, xkb::CORE_KEYBOARD, 0, 0, 0, 0),
        );
        ensure!(
            error.code == BAD_ACCESS,
            "{order:?} unnegotiated GetDeviceInfo gave {}",
            error.code
        );
        negotiate(&mut client, &mut server, order, major)?;

        let before = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
        for spec in [xkb::CORE_KEYBOARD, u16::from(xkb::DEVICE_ID)] {
            let reply = client.roundtrip(
                &mut server,
                &xkb::get_device_info(order, major, spec, 0, 0, 0, 0),
            );
            let info = xkb::device_info_result(order, &reply);
            ensure!(
                reply[0] == 1
                    && order.u32(&reply[4..8]) == ((reply.len() - 32) / 4) as u32
                    && reply.len() == (34 + info.name.len()).div_ceil(4) * 4,
                "{order:?} selector {spec:#x} reply framing {}",
                reply.len()
            );
            ensure!(
                info.device == 3,
                "{order:?} selector {spec:#x} reported device {}",
                info.device
            );
            ensure!(
                info.present == 0
                    && info.supported == 0
                    && info.unsupported == 0
                    && info.n_device_led_fbs == 0
                    && info.first_btn_rtrn == 0
                    && info.n_btns_rtrn == 0
                    && info.total_btns == 0
                    && info.has_own_state == 0
                    && info.dflt_kbd_fb == 0
                    && info.dflt_led_fb == 0
                    && info.dev_type == 0,
                "{order:?} selector {spec:#x} reported records {info:?}"
            );
            ensure!(
                info.name.as_slice() == b"libxserver keyboard".as_slice(),
                "{order:?} selector {spec:#x} name {:?}",
                info.name
            );
        }
        ensure!(
            !client.has_pending(),
            "{order:?} GetDeviceInfo produced an event"
        );
        let after = state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD);
        ensure!(
            before == after,
            "{order:?} identity read changed the state: {before:?} vs {after:?}"
        );

        // Other devices and any nonempty feature mask stay out.
        for spec in [4u16, 0x0200, 0x0101] {
            let error = session::expect_error(
                &mut client,
                &mut server,
                &xkb::get_device_info(order, major, spec, 0, 0, 0, 0),
            );
            ensure!(
                error.code == keyboard && error.bad_value == u32::from(spec),
                "{order:?} device {spec:#x} gave code {} value {:?}",
                error.code,
                error.bad_value
            );
        }
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_device_info(order, major, xkb::CORE_KEYBOARD, 1 << 1, 0, 0, 0),
        );
        ensure!(
            error.code == BAD_VALUE && error.bad_value == 0x2,
            "{order:?} button-action feature mask gave {} {:?}",
            error.code,
            error.bad_value
        );
        let error = session::expect_error(
            &mut client,
            &mut server,
            &xkb::get_device_info(order, major, xkb::CORE_KEYBOARD, 0, 2, 0, 0),
        );
        ensure!(
            error.code == BAD_VALUE && error.bad_value == 0x2,
            "{order:?} invalid allButtons gave {} {:?}",
            error.code,
            error.bad_value
        );
        ensure!(
            !client.has_pending(),
            "{order:?} rejected identity reads produced an event"
        );
        ensure!(
            state(&mut client, &mut server, order, major, xkb::CORE_KEYBOARD) == before,
            "{order:?} rejected identity reads changed the state"
        );
    }
    Ok(())
}

/// C-92: the reply uses the XKB wire offsets from the locked `xkb.xml`, not
/// the core reply layout.  Two unused bytes follow the length, then the
/// keycode bounds, and `present` sits at 12..14.  Reading the encoder and the
/// decoder through one shared offset assumption would certify the wrong
/// layout, so this case checks the raw bytes.
pub fn get_map__reply_uses_the_xkb_wire_offsets() -> Result<(), String> {
    for order in ORDERS {
        let mut server = xkb::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major)?;

        let reply = client.roundtrip(&mut server, &xkb::get_map(order, major, full_map()));
        ensure!(
            reply.len() == 32 + order.u32(&reply[4..8]) as usize * 4,
            "{order:?} reply length {} disagrees with the header",
            reply.len()
        );
        ensure!(
            order.u16(&reply[8..10]) == 0,
            "{order:?} the unused word after the length is not zero"
        );
        ensure!(
            reply[10] == 8 && reply[11] == 255,
            "{order:?} keycode bounds are {}/{}",
            reply[10],
            reply[11]
        );
        ensure!(
            order.u16(&reply[12..14]) == 0x00FF,
            "{order:?} present at 12..14 is {:#06x}",
            order.u16(&reply[12..14])
        );
        ensure!(
            reply[14] == 0 && reply[15] == 4 && reply[16] == 4,
            "{order:?} type counts are {}/{}/{}",
            reply[14],
            reply[15],
            reply[16]
        );
        ensure!(
            reply[17] == 8 && order.u16(&reply[18..20]) == 89 && reply[20] == 248,
            "{order:?} symbol counts are {}/{}/{}",
            reply[17],
            order.u16(&reply[18..20]),
            reply[20]
        );
    }
    Ok(())
}

/// TC-305 / AC-194: the fixed key types report their level names only when
/// requested, and the counts agree with the `GetMap` type widths.
pub fn level_names__follow_the_fixed_key_types() -> Result<(), String> {
    const EXPECTED: [&[u8]; 7] = [
        b"Any", b"Base", b"Shift", b"Base", b"Caps", b"Base", b"Number",
    ];
    for (label, enabled) in [
        ("xkb", ENABLED_XKB),
        ("xkb+xtest", ENABLED_XKB | ENABLED_XTEST),
    ] {
        for order in ORDERS {
            let mut server = session::server_with_extensions(enabled);
            let mut client = Client::connect(&mut server, order);
            let (major, _, _) = xkb::identity(&mut client, &mut server, order)?;
            negotiate(&mut client, &mut server, order, major)?;
            let lead = format!("{label} {order:?}");

            // Level names alone: four count bytes and seven atoms, length 8.
            let reply = client.roundtrip(
                &mut server,
                &xkb::get_names(order, major, xkb::CORE_KEYBOARD, xkb::NAME_KT_LEVEL_NAMES),
            );
            ensure!(
                reply[0] == 1 && reply.len() == 64,
                "{lead}: level-only reply {} bytes",
                reply.len()
            );
            ensure!(
                order.u32(&reply[4..8]) == 8,
                "{lead}: level-only length {}",
                order.u32(&reply[4..8])
            );
            let names = xkb::names_result(order, &reply);
            ensure!(
                names.which == xkb::NAME_KT_LEVEL_NAMES,
                "{lead}: level-only which {:#x}",
                names.which
            );
            ensure!(
                names.n_types == 4 && names.n_kt_levels == 7,
                "{lead}: level-only header nTypes {} nKTLevels {}",
                names.n_types,
                names.n_kt_levels
            );
            ensure!(
                names.level_counts == [1u8, 2, 2, 2],
                "{lead}: level counts {:?}",
                names.level_counts
            );
            ensure!(
                names.level_names.len() == 7,
                "{lead}: {} level atoms",
                names.level_names.len()
            );
            ensure!(
                names.type_names.is_empty()
                    && names.group_names_atoms.is_empty()
                    && names.key_names.is_empty(),
                "{lead}: level-only reply carried other name data"
            );

            // The counts agree with the type widths in GetMap.
            let types = map(
                &mut client,
                &mut server,
                order,
                major,
                MapFields {
                    device_spec: xkb::CORE_KEYBOARD,
                    full: xkb::MAP_KEY_TYPES,
                    ..MapFields::default()
                },
            );
            ensure!(
                types.present == xkb::MAP_KEY_TYPES && types.types.len() == 4 && types.length_ok,
                "{lead}: GetMap types {:?}",
                types.present
            );
            ensure!(
                types
                    .types
                    .iter()
                    .map(|key_type| key_type.num_levels)
                    .collect::<Vec<_>>()
                    == [1u8, 2, 2, 2],
                "{lead}: GetMap widths {:?}",
                types
                    .types
                    .iter()
                    .map(|key_type| key_type.num_levels)
                    .collect::<Vec<_>>()
            );

            // Each atom resolves on a second connection.
            let mut second = Client::connect(&mut server, order);
            let mut resolved = Vec::new();
            for atom in &names.level_names {
                let reply = second.roundtrip(&mut server, &core_wire::get_atom_name(order, *atom));
                ensure!(
                    reply[0] == 1,
                    "{lead}: GetAtomName {atom} failed with code {}",
                    reply[1]
                );
                resolved.push(core_wire::parse_atom_name(order, &reply));
            }
            ensure!(
                resolved
                    == EXPECTED
                        .iter()
                        .map(|name| name.to_vec())
                        .collect::<Vec<_>>(),
                "{lead}: level name atoms {resolved:?}"
            );

            // Requesting every defined NameDetail bit leaves the reply mask
            // unchanged: unsupported bits are cleared, and only the level
            // payload follows the request that keeps the level bit.
            let supported = xkb::NAME_KEY_TYPE_NAMES
                | xkb::NAME_KT_LEVEL_NAMES
                | xkb::NAME_GROUP_NAMES
                | xkb::NAME_KEY_NAMES;
            let defined = 0x3fff_u32;
            let reply = client.roundtrip(
                &mut server,
                &xkb::get_names(order, major, xkb::CORE_KEYBOARD, defined),
            );
            let full = xkb::names_result(order, &reply);
            let full_len = 32
                + full.type_names.len() * 4
                + 4
                + full.level_names.len() * 4
                + full.group_names_atoms.len() * 4
                + full.key_names.len() * 4;
            ensure!(
                reply.len() == full_len && order.u32(&reply[4..8]) as usize == (full_len - 32) / 4,
                "{lead}: all-bits reply {} bytes, length {}, parsed {full_len}",
                reply.len(),
                order.u32(&reply[4..8])
            );
            ensure!(
                full.which == supported
                    && full.n_types == 4
                    && full.n_kt_levels == 7
                    && full.level_counts == [1u8, 2, 2, 2]
                    && full.level_names == names.level_names
                    && full.type_names.len() == 4
                    && full.group_names_atoms.len() == 1
                    && full.key_names.len() == 248,
                "{lead}: all-bits reply {:?}",
                (
                    full.which,
                    full.n_types,
                    full.n_kt_levels,
                    full.type_names.len(),
                    full.group_names_atoms.len(),
                    full.key_names.len()
                )
            );
            let without = defined & !xkb::NAME_KT_LEVEL_NAMES;
            let reply = client.roundtrip(
                &mut server,
                &xkb::get_names(order, major, xkb::CORE_KEYBOARD, without),
            );
            let rest = xkb::names_result(order, &reply);
            ensure!(
                reply.len() == full_len - 4 - full.level_names.len() * 4
                    && order.u32(&reply[4..8]) as usize == (reply.len() - 32) / 4,
                "{lead}: no-level reply {} bytes",
                reply.len()
            );
            ensure!(
                rest.which == supported & !xkb::NAME_KT_LEVEL_NAMES
                    && rest.n_kt_levels == 0
                    && rest.level_counts.is_empty()
                    && rest.level_names.is_empty(),
                "{lead}: cleared level bit returned level data (nKTLevels {}, which {:#x})",
                rest.n_kt_levels,
                rest.which
            );
            ensure!(
                rest.type_names == full.type_names
                    && rest.group_names_atoms == full.group_names_atoms
                    && rest.key_names == full.key_names,
                "{lead}: clearing the level bit changed other names"
            );
        }
    }
    Ok(())
}
