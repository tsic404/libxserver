//! RANDR 1.6 static read subset acceptance carriers (C-114-C-125).
//!
//! Every case drives the protocol from the independent fixtures in
//! `randr_wire`; expected layout and topology come from the frozen design,
//! never from the library's own codecs.

use xserver_core::profile::{select, select_with_linked, ProfileError, ENABLED_RANDR, ENABLED_XKB};
use xserver_core::{ExtensionRegistry, Server, ServerConfig};

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::randr_wire as randr;
use crate::session::{self, Client, COOKIE};
use crate::wirebytes::{Order, Raw};
use xserver_core::ENABLED_SHAPE;

// X11 error codes for the fixture (independent of the library constants).
const BAD_REQUEST: u8 = 1;
const BAD_VALUE: u8 = 2;
const BAD_WINDOW: u8 = 3;
const BAD_ATOM: u8 = 5;
const BAD_NAME: u8 = 15;
const BAD_LENGTH: u8 = 16;

const ORDERS: [Order; 2] = [Order::Le, Order::Be];

fn server_with_size(width: u16, height: u16) -> Server {
    let descriptors = select(ENABLED_RANDR).expect("linked RANDR selection is available");
    let mut registry = ExtensionRegistry::new();
    for descriptor in descriptors {
        registry
            .register(descriptor)
            .expect("selected descriptor is complete");
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.root_width = width;
    config.root_height = height;
    Server::new(config).expect("RANDR profile starts")
}

fn negotiate(client: &mut Client, server: &mut Server, order: Order, major: u8) -> (u32, u32) {
    negotiate_offer(client, server, order, major, 1, 6)
}

fn negotiate_offer(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    major: u8,
    offered_major: u32,
    offered_minor: u32,
) -> (u32, u32) {
    let reply = client.roundtrip(
        server,
        &randr::query_version(order, major, offered_major, offered_minor),
    );
    assert_eq!(reply[0], 1, "{order:?} QueryVersion reply type");
    (order.u32(&reply[8..12]), order.u32(&reply[12..16]))
}

fn child_window(client: &mut Client, server: &mut Server, order: Order, index: u32) -> u32 {
    let window = client.xid(index);
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            window,
            client.root,
            0,
            0,
            16,
            16,
            0,
            core_wire::INPUT_OUTPUT,
            &WindowAttributes::default(),
        ),
    );
    // A child window needs no map for ID validity (C-117).
    window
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

fn assert_reply(order: Order, packet: &[u8], label: &str) -> Result<(), String> {
    ensure!(
        packet[0] == 1,
        "{order:?} {label} was not a reply (type {})",
        packet[0]
    );
    ensure!(
        randr::reply_length(order, packet) == packet.len(),
        "{order:?} {label} length {} vs {} bytes",
        randr::reply_length(order, packet),
        packet.len()
    );
    Ok(())
}

/// Process one activation, motion, button pair and key pair through the seat
/// (TC-202 "Process ordinary input").
fn process_ordinary_input(server: &mut Server) {
    assert_eq!(
        server.inject_input(6, 8, 8, 0, 0, 1),
        xserver_core::Status::Ok,
        "seat activation"
    );
    for _ in 0..8 {
        server.dispatch(4096);
    }
    let steps = [
        (1u32, 0u32, 0u32),
        (2, 0, 1),
        (3, 0, 1),
        (4, 65, 0),
        (5, 65, 0),
    ];
    for (kind, keycode, button) in steps {
        assert_eq!(
            server.inject_input(kind, 12, 12, keycode, button, 2),
            xserver_core::Status::Ok,
            "input kind {kind}"
        );
        for _ in 0..8 {
            server.dispatch(4096);
        }
    }
}

/// TC-186 / AC-113: selection, advertisement and disjoint allocations.
pub fn profile__advertises_randr_only_when_selected() -> Result<(), String> {
    for order in ORDERS {
        // Core-only: no name and an unassigned major is a well-framed
        // BadRequest.
        let mut core = session::default_server();
        let mut client = Client::connect(&mut core, order);
        ensure!(
            session::extension_identity(&mut client, &mut core, order, b"RANDR").is_none(),
            "{order:?} core-only profile advertised RANDR"
        );
        let error = session::expect_error(
            &mut client,
            &mut core,
            &Raw::new().u8(200).u8(0).u16(order, 1).done(),
        );
        ensure!(
            error.code == BAD_REQUEST && error.bad_value == 200,
            "{order:?} unassigned major gave {:?}",
            error.code
        );

        // RANDR alone: exactly one name with two event slots and four error
        // slots, and neither XKB nor RENDER is implied (C-114, C-116).
        let mut server = randr::server();
        let mut client = Client::connect(&mut server, order);
        let (major, event_base, error_base) = randr::identity(&mut client, &mut server, order)?;
        ensure!(
            (128..=255).contains(&major) && event_base >= 64 && error_base >= 128,
            "{order:?} RANDR identity {:?}",
            (major, event_base, error_base)
        );
        ensure!(
            event_base as u16 + 2 <= 128 && error_base as u16 + 4 <= 256,
            "{order:?} RANDR ranges leave their slot: event {event_base}, error {error_base}"
        );
        let list = client.roundtrip(&mut server, &session::list_extensions_request(order));
        ensure!(
            listed_names(&list) == vec![b"RANDR".to_vec()],
            "{order:?} RANDR-only ListExtensions {:?}",
            listed_names(&list)
        );
        ensure!(
            session::extension_identity(&mut client, &mut server, order, b"XKEYBOARD").is_none()
                && session::extension_identity(&mut client, &mut server, order, b"RENDER")
                    .is_none(),
            "{order:?} RANDR alone implied another extension"
        );

        // A union selection reports bytewise name order and keeps every
        // opcode, event range and error range disjoint (C-9, C-10).
        let mut combined = session::server_with_extensions(
            ENABLED_RANDR | ENABLED_XKB | ENABLED_SHAPE | xserver_core::ENABLED_XC_MISC,
        );
        let mut client = Client::connect(&mut combined, order);
        let list = client.roundtrip(&mut combined, &session::list_extensions_request(order));
        ensure!(
            listed_names(&list)
                == vec![
                    b"RANDR".to_vec(),
                    b"SHAPE".to_vec(),
                    b"XC-MISC".to_vec(),
                    b"XKEYBOARD".to_vec(),
                ],
            "{order:?} combined ListExtensions {:?}",
            listed_names(&list)
        );
        let mut events = Vec::new();
        let mut errors = Vec::new();
        let mut opcodes = Vec::new();
        let mut randr_bases = None;
        for name in [b"RANDR".as_slice(), b"SHAPE", b"XC-MISC", b"XKEYBOARD"] {
            let identity = session::extension_identity(&mut client, &mut combined, order, name)
                .ok_or_else(|| format!("{order:?} {name:?} was not advertised"))?;
            opcodes.push(identity.0);
            if name == b"RANDR" {
                randr_bases = Some((identity.1, identity.2));
            }
            if identity.1 != 0 {
                events.push(identity.1);
            }
            if identity.2 != 0 {
                errors.push(identity.2);
            }
        }
        let (randr_event, randr_error) =
            randr_bases.ok_or_else(|| format!("{order:?} RANDR identity missing"))?;
        let event_count = events.len();
        events.sort_unstable();
        events.dedup();
        let error_count = errors.len();
        errors.sort_unstable();
        errors.dedup();
        opcodes.sort_unstable();
        opcodes.dedup();
        ensure!(
            events.len() == event_count && errors.len() == error_count,
            "{order:?} combined event/error bases overlap"
        );
        ensure!(
            events.iter().all(|base| *base >= 64),
            "{order:?} combined event bases {events:?}"
        );
        ensure!(
            events
                .iter()
                .filter(|base| **base != randr_event)
                .all(|base| *base < randr_event || u16::from(*base) >= u16::from(randr_event) + 2),
            "{order:?} event base inside the two RANDR slots: {events:?}"
        );
        ensure!(
            errors
                .iter()
                .filter(|base| **base != randr_error)
                .all(|base| *base < randr_error || u16::from(*base) >= u16::from(randr_error) + 4),
            "{order:?} error base inside the four RANDR slots: {errors:?}"
        );
        ensure!(opcodes.len() == 4, "{order:?} combined opcodes {opcodes:?}");
    }
    Ok(())
}

/// TC-187 / AC-113: an incomplete request set never reaches service.
pub fn incomplete_request_set__fails_before_service() -> Result<(), String> {
    ensure!(
        matches!(
            select_with_linked(ENABLED_RANDR, 0),
            Err(ProfileError::Unavailable("RANDR"))
        ),
        "unlinked RANDR selection was accepted"
    );

    let mut incomplete = xserver_core::randr_extension();
    incomplete
        .request_minors
        .retain(|minor| *minor != randr::GET_CRTC_TRANSFORM);
    ensure!(
        !incomplete.is_complete(),
        "a RANDR set missing GetCrtcTransform still reported complete"
    );
    let mut registry = ExtensionRegistry::new();
    registry
        .register(incomplete)
        .map_err(|error| error.to_string())?;
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    ensure!(
        Server::new(config).is_err(),
        "an incomplete RANDR set created an instance"
    );

    // With the bit clear, creation succeeds and advertises no RANDR.
    let mut server = session::server_with_extensions(ENABLED_XKB);
    let mut client = Client::connect(&mut server, Order::Le);
    ensure!(
        session::extension_identity(&mut client, &mut server, Order::Le, b"RANDR").is_none(),
        "clear RANDR bit still advertised the extension"
    );
    ensure!(
        select(0)
            .map(|selected| selected.is_empty())
            .unwrap_or(false),
        "zero mask was not core-only"
    );
    Ok(())
}

/// TC-188 / AC-114: offers cap at 1.6 on the wire in both byte orders.
pub fn query_version__caps_each_offer_at_1_6() -> Result<(), String> {
    for order in ORDERS {
        let mut server = randr::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = randr::identity(&mut client, &mut server, order)?;
        let offers = [(1u32, 0u32), (1, 1), (1, 6), (1, 7), (2, 0)];
        let expected = [(1u32, 0u32), (1, 1), (1, 6), (1, 6), (1, 6)];
        let mut first_sequence = None;
        for (index, (offer, answer)) in offers.iter().zip(expected).enumerate() {
            let reply = client.roundtrip(
                &mut server,
                &randr::query_version(order, major, offer.0, offer.1),
            );
            assert_reply(order, &reply, "QueryVersion")?;
            ensure!(
                reply.len() == 32 && order.u32(&reply[4..8]) == 0 && reply[1] == 0,
                "{order:?} QueryVersion offer {offer:?} framing {}",
                reply.len()
            );
            ensure!(
                (order.u32(&reply[8..12]), order.u32(&reply[12..16])) == answer,
                "{order:?} QueryVersion offer {offer:?} gave ({}, {})",
                order.u32(&reply[8..12]),
                order.u32(&reply[12..16])
            );
            let sequence = order.u16(&reply[2..4]);
            let base = *first_sequence.get_or_insert(sequence);
            ensure!(
                sequence as usize == base as usize + index,
                "{order:?} QueryVersion sequence {sequence} for offer index {index}"
            );
            ensure!(
                reply[16..32].iter().all(|byte| *byte == 0),
                "{order:?} QueryVersion padding is not zero"
            );
        }
    }
    Ok(())
}

/// TC-189 / AC-115: excluded minors only answer BadRequest and change nothing.
pub fn excluded_minors__answer_bad_request_without_side_effects() -> Result<(), String> {
    for order in ORDERS {
        let mut server = randr::server();
        let mut client = Client::connect(&mut server, order);
        let (major, event_base, _) = randr::identity(&mut client, &mut server, order)?;
        // The QueryExtension probe was request 1, so this error is 2.
        let mut expected_sequence = 2u16;
        let error = session::expect_error(
            &mut client,
            &mut server,
            &randr::excluded_request(order, major, 2),
        );
        ensure!(
            error.code == BAD_REQUEST && error.minor == 2 && error.sequence == expected_sequence,
            "{order:?} SetScreenConfig before negotiation gave {error:?}"
        );
        expected_sequence += 1;
        negotiate(&mut client, &mut server, order, major);
        expected_sequence += 1;

        for minor in randr::EXCLUDED_MINORS {
            let error = session::expect_error(
                &mut client,
                &mut server,
                &randr::excluded_request(order, major, minor),
            );
            ensure!(
                error.code == BAD_REQUEST && error.bad_value == u32::from(major),
                "{order:?} excluded minor {minor} gave code {} value {}",
                error.code,
                error.bad_value
            );
            ensure!(
                error.major == major && error.minor == u16::from(minor),
                "{order:?} excluded minor {minor} reported {:?}",
                (error.major, error.minor)
            );
            ensure!(
                error.sequence == expected_sequence,
                "{order:?} excluded minor {minor} sequence {} vs {expected_sequence}",
                error.sequence
            );
            expected_sequence += 1;
        }
        for minor in [1u8, 3, 47, 90, 255] {
            let error = session::expect_error(
                &mut client,
                &mut server,
                &randr::excluded_request(order, major, minor),
            );
            ensure!(
                error.code == BAD_REQUEST && error.bad_value == u32::from(major),
                "{order:?} unknown minor {minor} gave {}",
                error.code
            );
            ensure!(
                error.sequence == expected_sequence,
                "{order:?} unknown minor {minor} sequence {} vs {expected_sequence}",
                error.sequence
            );
            expected_sequence += 1;
        }

        // Topology and the output property view are unchanged, no RANDR
        // event arrived, and a core request still completes.
        let info = client.roundtrip(
            &mut server,
            &randr::get_screen_info(order, major, client.root),
        );
        let info = randr::screen_info(order, &info);
        ensure!(
            info.sizes
                == vec![(
                    client.width,
                    client.height,
                    client.width / 4,
                    client.height / 4
                )],
            "{order:?} topology after excluded minors {:?}",
            info.sizes
        );
        let resources = client.roundtrip(
            &mut server,
            &randr::get_screen_resources(order, major, client.root),
        );
        let resources = randr::resources(order, &resources);
        ensure!(
            resources.modes.len() == 1
                && resources.modes[0].width == client.width
                && resources.modes[0].height == client.height,
            "{order:?} resources after excluded minors"
        );

        // The output property view stays empty and keeps the absence shape.
        let output = resources.outputs[0];
        let list = client.roundtrip(
            &mut server,
            &randr::list_output_properties(order, major, output),
        );
        ensure!(
            list[0] == 1 && randr::output_property_atoms(order, &list).is_empty(),
            "{order:?} output properties changed after excluded minors"
        );
        let edid = client.roundtrip(&mut server, &core_wire::intern_atom(order, false, b"EDID"));
        let edid = core_wire::parse_intern_atom_reply(order, &edid);
        let absence = client.roundtrip(
            &mut server,
            &randr::get_output_property(order, major, output, edid, 0, 0, 0, 0, 0),
        );
        let absence = randr::output_property(order, &absence);
        ensure!(
            absence.format == 0
                && absence.type_ == 0
                && absence.bytes_after == 0
                && absence.num_items == 0
                && absence.data.is_empty(),
            "{order:?} output property absence changed after excluded minors"
        );
        let geometry = client.roundtrip(&mut server, &core_wire::get_geometry(order, client.root));
        ensure!(
            geometry[0] == 1 && order.u16(&geometry[16..18]) == client.width,
            "{order:?} core request failed after excluded minors"
        );
        ensure!(
            !client.has_pending(),
            "{order:?} excluded minors produced an event at base {event_base}"
        );
    }
    Ok(())
}

/// TC-190 / AC-116: legacy screen reads follow each configured root size.
pub fn screen_info_and_size_range__follow_the_host_geometry() -> Result<(), String> {
    for (width, height) in [(300u16, 200u16), (641, 481)] {
        for order in ORDERS {
            let mut server = server_with_size(width, height);
            let mut client = Client::connect(&mut server, order);
            let (major, _, _) = randr::identity(&mut client, &mut server, order)?;
            let child = child_window(&mut client, &mut server, order, 0x100);
            let expected = vec![(width, height, width / 4, height / 4)];

            for window in [client.root, child] {
                let range = client.roundtrip(
                    &mut server,
                    &randr::get_screen_size_range(order, major, window),
                );
                assert_reply(order, &range, "GetScreenSizeRange")?;
                ensure!(
                    order.u16(&range[8..10]) == width
                        && order.u16(&range[10..12]) == height
                        && order.u16(&range[12..14]) == width
                        && order.u16(&range[14..16]) == height,
                    "{order:?} {width}x{height} size range"
                );

                // Fresh connection: before negotiation the refresh list is
                // omitted (nInfo=1, 40 bytes).
                let info =
                    client.roundtrip(&mut server, &randr::get_screen_info(order, major, window));
                assert_reply(order, &info, "GetScreenInfo fresh")?;
                let parsed = randr::screen_info(order, &info);
                ensure!(
                    info.len() == 40 && parsed.n_info == 1 && parsed.rates.is_empty(),
                    "{order:?} fresh GetScreenInfo nInfo {} length {}",
                    parsed.n_info,
                    info.len()
                );
                ensure!(
                    parsed.rotations == 1
                        && parsed.rotation == 1
                        && parsed.rate == 0
                        && parsed.size_id == 0
                        && parsed.n_sizes == 1
                        && parsed.sizes == expected
                        && parsed.root == client.root
                        && parsed.timestamp != 0
                        && parsed.config_timestamp == parsed.timestamp,
                    "{order:?} fresh GetScreenInfo {parsed:?}"
                );

                // 1.0 keeps the omitted list; 1.6 appends one zero refresh
                // record and grows to 44 bytes (C-118).
                let mut one = Client::connect(&mut server, order);
                let (major_one, _, _) = randr::identity(&mut one, &mut server, order)?;
                ensure!(
                    negotiate_offer(&mut one, &mut server, order, major_one, 1, 0) == (1, 0),
                    "{order:?} 1.0 negotiation"
                );
                let info = one.roundtrip(
                    &mut server,
                    &randr::get_screen_info(order, major_one, window),
                );
                let parsed = randr::screen_info(order, &info);
                ensure!(
                    info.len() == 40 && parsed.n_info == 1,
                    "{order:?} 1.0 GetScreenInfo length {}",
                    info.len()
                );

                let mut modern = Client::connect(&mut server, order);
                let (major_modern, _, _) = randr::identity(&mut modern, &mut server, order)?;
                ensure!(
                    negotiate(&mut modern, &mut server, order, major_modern) == (1, 6),
                    "{order:?} 1.6 negotiation"
                );
                let info = modern.roundtrip(
                    &mut server,
                    &randr::get_screen_info(order, major_modern, window),
                );
                assert_reply(order, &info, "GetScreenInfo 1.6")?;
                let parsed = randr::screen_info(order, &info);
                ensure!(
                    info.len() == 44 && parsed.n_info == 2 && parsed.rates == vec![0],
                    "{order:?} 1.6 GetScreenInfo nInfo {} rates {:?}",
                    parsed.n_info,
                    parsed.rates
                );
                ensure!(
                    parsed.sizes == expected && parsed.timestamp != 0,
                    "{order:?} 1.6 GetScreenInfo sizes {:?}",
                    parsed.sizes
                );

                // The last exchange on this connection sets the framing again
                // (C-116): 1.6 then 1.0 returns to the omitted refresh list.
                ensure!(
                    negotiate_offer(&mut modern, &mut server, order, major_modern, 1, 0) == (1, 0),
                    "{order:?} second negotiation"
                );
                let info = modern.roundtrip(
                    &mut server,
                    &randr::get_screen_info(order, major_modern, window),
                );
                let parsed = randr::screen_info(order, &info);
                ensure!(
                    info.len() == 40 && parsed.n_info == 1 && parsed.rates.is_empty(),
                    "{order:?} last-reply framing nInfo {} length {}",
                    parsed.n_info,
                    info.len()
                );
            }
        }
    }
    Ok(())
}

/// TC-191 / AC-116: full and current resource reads are the same snapshot.
pub fn resources__full_and_current_reads_agree() -> Result<(), String> {
    for (width, height) in [(300u16, 200u16), (641, 481)] {
        for order in ORDERS {
            let mut server = server_with_size(width, height);
            let mut client = Client::connect(&mut server, order);
            let (major, _, _) = randr::identity(&mut client, &mut server, order)?;
            negotiate(&mut client, &mut server, order, major);
            let full = client.roundtrip(
                &mut server,
                &randr::get_screen_resources(order, major, client.root),
            );
            let current = client.roundtrip(
                &mut server,
                &randr::get_screen_resources_current(order, major, client.root),
            );
            assert_reply(order, &full, "GetScreenResources")?;
            ensure!(
                full.len() == current.len()
                    && full[0] == 1
                    && current[0] == 1
                    && full[4..] == current[4..],
                "{order:?} {width}x{height} full and current resources differ"
            );
            let parsed = randr::resources(order, &full);
            let name = format!("{width}x{height}").into_bytes();
            ensure!(
                parsed.timestamp != 0 && parsed.config_timestamp == parsed.timestamp,
                "{order:?} resource timestamps {:?}",
                (parsed.timestamp, parsed.config_timestamp)
            );
            ensure!(
                parsed.crtcs.len() == 1 && parsed.outputs.len() == 1 && parsed.modes.len() == 1,
                "{order:?} resource counts {}/{}/{}",
                parsed.crtcs.len(),
                parsed.outputs.len(),
                parsed.modes.len()
            );
            let mode = &parsed.modes[0];
            ensure!(
                mode.width == width
                    && mode.height == height
                    && mode.name_len as usize == name.len()
                    && mode.dot_clock == 0
                    && mode.hsync_start == 0
                    && mode.hsync_end == 0
                    && mode.htotal == 0
                    && mode.hskew == 0
                    && mode.vsync_start == 0
                    && mode.vsync_end == 0
                    && mode.vtotal == 0
                    && mode.mode_flags == 0,
                "{order:?} mode {mode:?}"
            );
            ensure!(
                parsed.names == name,
                "{order:?} mode name {:?} vs {name:?}",
                parsed.names
            );
            ensure!(
                mode.id != 0 && parsed.crtcs[0] != 0 && parsed.outputs[0] != 0,
                "{order:?} resource IDs are zero"
            );
        }
    }
    Ok(())
}

/// TC-192 / TC-193 / AC-117: output and CRTC reads resolve one fixed
/// resource, and a stale stamp only changes the status.
pub fn output_and_crtc_reads__share_one_fixed_resource() -> Result<(), String> {
    for order in ORDERS {
        let mut server = randr::server();
        let mut first = Client::connect(&mut server, order);
        let (major, _, _) = randr::identity(&mut first, &mut server, order)?;
        negotiate(&mut first, &mut server, order, major);
        let resources = first.roundtrip(
            &mut server,
            &randr::get_screen_resources(order, major, first.root),
        );
        let resources = randr::resources(order, &resources);
        let output = resources.outputs[0];
        let crtc = resources.crtcs[0];
        let mode = resources.modes[0].id;
        let stamp = resources.timestamp;
        ensure!(
            output != crtc && crtc != mode && output != mode,
            "{order:?} resource IDs not distinct: {output} {crtc} {mode}"
        );
        ensure!(
            output != 0
                && crtc != 0
                && mode != 0
                && output < first.base
                && crtc < first.base
                && mode < first.base,
            "{order:?} resource IDs {output}/{crtc}/{mode} inside client allocation"
        );

        // The same IDs on a second connection.
        let mut second = Client::connect(&mut server, order);
        let (major_two, _, _) = randr::identity(&mut second, &mut server, order)?;
        negotiate(&mut second, &mut server, order, major_two);
        let again = second.roundtrip(
            &mut server,
            &randr::get_screen_resources(order, major_two, second.root),
        );
        let again = randr::resources(order, &again);
        ensure!(
            again.outputs == vec![output] && again.crtcs == vec![crtc] && again.modes[0].id == mode,
            "{order:?} resource IDs changed across connections"
        );

        let info_bytes = first.roundtrip(
            &mut server,
            &randr::get_output_info(order, major, output, stamp),
        );
        assert_reply(order, &info_bytes, "GetOutputInfo")?;
        let info = randr::output_info(order, &info_bytes);
        ensure!(
            info.status == randr::SUCCESS,
            "{order:?} output status {}",
            info.status
        );
        ensure!(
            info.timestamp == stamp,
            "{order:?} output timestamp {} vs {stamp}",
            info.timestamp
        );
        ensure!(
            info.crtc == crtc
                && info.mm_width == u32::from(first.width) / 4
                && info.mm_height == u32::from(first.height) / 4
                && info.connection == 0
                && info.subpixel_order == 0
                && info.num_preferred == 1
                && info.crtcs == vec![crtc]
                && info.modes == vec![mode]
                && info.clones.is_empty()
                && info.name == b"X11-1".to_vec(),
            "{order:?} output info {info:?}"
        );

        let crtc_bytes = first.roundtrip(
            &mut server,
            &randr::get_crtc_info(order, major, crtc, stamp),
        );
        assert_reply(order, &crtc_bytes, "GetCrtcInfo")?;
        let crtc_info = randr::crtc_info(order, &crtc_bytes);
        ensure!(
            crtc_info.status == randr::SUCCESS
                && crtc_info.timestamp == stamp
                && crtc_info.x == 0
                && crtc_info.y == 0
                && crtc_info.width == first.width
                && crtc_info.height == first.height
                && crtc_info.mode == mode
                && crtc_info.rotation == randr::ROTATE_0
                && crtc_info.rotations == randr::ROTATE_0
                && crtc_info.outputs == vec![output]
                && crtc_info.possible == vec![output],
            "{order:?} CRTC info {crtc_info:?}"
        );

        // The second connection resolves the same output and CRTC with the
        // advertised stamp, with the full payload matching (TC-192).
        let second_info = second.roundtrip(
            &mut server,
            &randr::get_output_info(order, major_two, output, stamp),
        );
        ensure!(
            second_info.len() == info_bytes.len() && second_info[4..] == info_bytes[4..],
            "{order:?} output reply differs on the second connection"
        );
        let second_crtc = second.roundtrip(
            &mut server,
            &randr::get_crtc_info(order, major_two, crtc, stamp),
        );
        ensure!(
            second_crtc.len() == crtc_bytes.len() && second_crtc[4..] == crtc_bytes[4..],
            "{order:?} CRTC reply differs on the second connection"
        );

        // A valid ID with a different stamp reports InvalidConfigTime with no
        // list or name data (C-120).
        let stale = stamp.wrapping_add(1);
        let info = first.roundtrip(
            &mut server,
            &randr::get_output_info(order, major, output, stale),
        );
        let info = randr::output_info(order, &info);
        ensure!(
            info.status == randr::INVALID_CONFIG_TIME
                && info.crtcs.is_empty()
                && info.modes.is_empty()
                && info.clones.is_empty()
                && info.name.is_empty()
                && info.num_preferred == 0,
            "{order:?} stale output info {info:?}"
        );
        let stale_crtc = first.roundtrip(
            &mut server,
            &randr::get_crtc_info(order, major, crtc, stale),
        );
        let stale_crtc = randr::crtc_info(order, &stale_crtc);
        ensure!(
            stale_crtc.status == randr::INVALID_CONFIG_TIME
                && stale_crtc.outputs.is_empty()
                && stale_crtc.possible.is_empty(),
            "{order:?} stale CRTC info {stale_crtc:?}"
        );

        // Retrying with the advertised stamp returns the full reply again.
        let retry = first.roundtrip(
            &mut server,
            &randr::get_output_info(order, major, output, stamp),
        );
        ensure!(
            retry.len() == info_bytes.len() && retry[4..] == info_bytes[4..],
            "{order:?} retried output reply changed"
        );

        // The CRTC retry must also repeat the full reply (TC-193).
        let retry_crtc = first.roundtrip(
            &mut server,
            &randr::get_crtc_info(order, major, crtc, stamp),
        );
        ensure!(
            retry_crtc.len() == crtc_bytes.len() && retry_crtc[4..] == crtc_bytes[4..],
            "{order:?} retried CRTC reply changed"
        );
    }
    Ok(())
}

/// TC-194 / AC-118: both monitor selectors name the same primary output.
pub fn monitors_and_primary__name_the_same_output() -> Result<(), String> {
    for order in ORDERS {
        let mut server = randr::server();
        let mut first = Client::connect(&mut server, order);
        let (major, _, _) = randr::identity(&mut first, &mut server, order)?;
        negotiate(&mut first, &mut server, order, major);
        let resources = first.roundtrip(
            &mut server,
            &randr::get_screen_resources(order, major, first.root),
        );
        let resources = randr::resources(order, &resources);
        let output = resources.outputs[0];
        let stamp = resources.timestamp;

        let primary = first.roundtrip(
            &mut server,
            &randr::get_output_primary(order, major, first.root),
        );
        assert_reply(order, &primary, "GetOutputPrimary")?;
        ensure!(
            order.u32(&primary[8..12]) == output,
            "{order:?} primary output {:#x} vs {output:#x}",
            order.u32(&primary[8..12])
        );

        let mut name_atom = 0;
        for get_active in [0u8, 1] {
            let reply = first.roundtrip(
                &mut server,
                &randr::get_monitors(order, major, first.root, get_active),
            );
            assert_reply(order, &reply, "GetMonitors")?;
            let monitors = randr::monitors(order, &reply);
            ensure!(
                monitors.n_monitors == 1 && monitors.n_outputs == 1 && monitors.monitors.len() == 1,
                "{order:?} monitor counts {monitors:?}"
            );
            let monitor = &monitors.monitors[0];
            ensure!(monitors.timestamp == stamp, "{order:?} monitor timestamp");
            ensure!(
                monitor.primary == 1
                    && monitor.automatic == 1
                    && monitor.outputs == vec![output]
                    && monitor.x == 0
                    && monitor.y == 0
                    && monitor.width == first.width
                    && monitor.height == first.height
                    && monitor.mm_width == u32::from(first.width) / 4
                    && monitor.mm_height == u32::from(first.height) / 4,
                "{order:?} monitor {monitor:?}"
            );
            name_atom = monitor.name;
        }
        ensure!(name_atom != 0, "{order:?} monitor name atom is zero");

        let name = first.roundtrip(&mut server, &core_wire::get_atom_name(order, name_atom));
        ensure!(
            core_wire::parse_atom_name(order, &name) == b"X11-1".to_vec(),
            "{order:?} monitor name atom {name_atom}"
        );

        // Another connection finds the same atom without creating it, and
        // creating it agrees as well.
        let mut second = Client::connect(&mut server, order);
        let same = second.roundtrip(&mut server, &core_wire::intern_atom(order, true, b"X11-1"));
        ensure!(
            core_wire::parse_intern_atom_reply(order, &same) == name_atom,
            "{order:?} another connection missed the monitor atom"
        );
        let created =
            second.roundtrip(&mut server, &core_wire::intern_atom(order, false, b"X11-1"));
        ensure!(
            core_wire::parse_intern_atom_reply(order, &created) == name_atom,
            "{order:?} interning the monitor name made a second atom"
        );
        ensure!(
            !first.has_pending() && !second.has_pending(),
            "{order:?} monitor reads produced an event"
        );
    }
    Ok(())
}

/// TC-195 / TC-196 / AC-119: the output has no properties and shares only the
/// atom namespace with window properties.
pub fn output_properties__stay_absent_and_emit_no_events() -> Result<(), String> {
    for order in ORDERS {
        let mut server = randr::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = randr::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major);
        let resources = client.roundtrip(
            &mut server,
            &randr::get_screen_resources(order, major, client.root),
        );
        let resources = randr::resources(order, &resources);
        let output = resources.outputs[0];

        let edid = client.roundtrip(&mut server, &core_wire::intern_atom(order, false, b"EDID"));
        let edid = core_wire::parse_intern_atom_reply(order, &edid);
        ensure!(edid != 0, "{order:?} EDID interned as zero");

        // A core window property with the same atom still notifies its
        // subscriber; the atom namespace is shared, the property set is not.
        let child = child_window(&mut client, &mut server, order, 0x180);
        client.send_and_pump(
            &mut server,
            &core_wire::change_window_attributes(
                order,
                child,
                &WindowAttributes {
                    event_mask: Some(core_wire::EVENT_MASK_PROPERTY_CHANGE),
                    ..WindowAttributes::default()
                },
            ),
        );
        client.send_and_pump(
            &mut server,
            &core_wire::change_property(order, 0, child, edid, 31, 8, b"abc"),
        );
        let event = client.event();
        ensure!(
            event[0] == 28 && order.u32(&event[4..8]) == child,
            "{order:?} window PropertyNotify on shared atom missing (type {})",
            event[0]
        );
        let value = client.roundtrip(
            &mut server,
            &core_wire::get_property(order, false, child, edid, 0, 0, 64),
        );
        ensure!(
            core_wire::parse_get_property_reply(order, &value).value == b"abc".to_vec(),
            "{order:?} window property read-back"
        );

        let list = client.roundtrip(
            &mut server,
            &randr::list_output_properties(order, major, output),
        );
        assert_reply(order, &list, "ListOutputProperties")?;
        ensure!(
            randr::output_property_atoms(order, &list).is_empty(),
            "{order:?} output properties are not empty"
        );

        let query = randr::expect_error(
            &mut client,
            &mut server,
            &randr::query_output_property(order, major, output, edid),
        );
        ensure!(
            query.code == BAD_NAME && query.bad_value == edid,
            "{order:?} QueryOutputProperty gave code {} value {}",
            query.code,
            query.bad_value
        );

        for (type_, offset, length) in [
            (0u32, 0u32, 0u32),
            (edid, 0, 0),
            (31, 1, 2),
            (31, u32::MAX, u32::MAX),
        ] {
            for (delete, pending) in [(0u8, 0u8), (1, 1)] {
                let reply = client.roundtrip(
                    &mut server,
                    &randr::get_output_property(
                        order, major, output, edid, type_, offset, length, delete, pending,
                    ),
                );
                assert_reply(order, &reply, "GetOutputProperty")?;
                let property = randr::output_property(order, &reply);
                ensure!(
                    reply.len() == 32
                        && property.format == 0
                        && property.type_ == 0
                        && property.bytes_after == 0
                        && property.num_items == 0
                        && property.data.is_empty(),
                    "{order:?} absent output property {property:?} length {}",
                    reply.len()
                );
            }
        }
        ensure!(
            !client.has_pending(),
            "{order:?} output property reads emitted an event"
        );

        // Undefined atoms and invalid booleans are rejected (C-122).
        let unknown = edid + 500;
        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_output_property(order, major, output, unknown, 0, 0, 0, 0, 0),
        );
        ensure!(
            error.code == BAD_ATOM && error.bad_value == unknown,
            "{order:?} undefined property atom gave {}",
            error.code
        );
        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_output_property(order, major, output, edid, unknown, 0, 0, 0, 0),
        );
        ensure!(
            error.code == BAD_ATOM && error.bad_value == unknown,
            "{order:?} undefined type atom gave {}",
            error.code
        );
        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_output_property(order, major, output, edid, 0, 0, 0, 2, 0),
        );
        ensure!(
            error.code == BAD_VALUE,
            "{order:?} delete=2 gave {}",
            error.code
        );
        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_output_property(order, major, output, edid, 0, 0, 0, 0, 2),
        );
        ensure!(
            error.code == BAD_VALUE,
            "{order:?} pending=2 gave {}",
            error.code
        );
    }
    Ok(())
}

/// TC-197 / TC-198 / TC-199 / AC-120: control reads describe an unadjusted
/// virtual CRTC.
pub fn control_reads__report_an_unadjusted_crtc() -> Result<(), String> {
    for order in ORDERS {
        let mut server = randr::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) = randr::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major);
        let resources = client.roundtrip(
            &mut server,
            &randr::get_screen_resources(order, major, client.root),
        );
        let resources = randr::resources(order, &resources);
        let crtc = resources.crtcs[0];
        let stamp = resources.timestamp;

        let size = client.roundtrip(&mut server, &randr::get_crtc_gamma_size(order, major, crtc));
        assert_reply(order, &size, "GetCrtcGammaSize")?;
        ensure!(
            size.len() == 32 && order.u16(&size[8..10]) == 256,
            "{order:?} gamma size reply"
        );

        let gamma = client.roundtrip(&mut server, &randr::get_crtc_gamma(order, major, crtc));
        assert_reply(order, &gamma, "GetCrtcGamma")?;
        ensure!(
            gamma.len() == 32 + 256 * 6 && order.u16(&gamma[8..10]) == 256,
            "{order:?} gamma reply length {}",
            gamma.len()
        );
        for channel in 0..3 {
            let start = 32 + channel * 512;
            for index in 0..256 {
                let sample = order.u16(&gamma[start + index * 2..start + index * 2 + 2]);
                ensure!(
                    sample == (index as u16) * 257,
                    "{order:?} gamma channel {channel} sample {index} = {sample}"
                );
            }
        }

        let transform_bytes =
            client.roundtrip(&mut server, &randr::get_crtc_transform(order, major, crtc));
        assert_reply(order, &transform_bytes, "GetCrtcTransform")?;
        ensure!(
            transform_bytes.len() == 96,
            "{order:?} transform reply length {}",
            transform_bytes.len()
        );
        let transform = randr::transform(order, &transform_bytes);
        ensure!(
            transform.pending == [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x10000]
                && transform.current == transform.pending
                && transform.has_transforms == 0
                && transform.pending_len == 0
                && transform.pending_nparams == 0
                && transform.current_len == 0
                && transform.current_nparams == 0,
            "{order:?} CRTC transform {transform:?}"
        );

        // The request body is only the CRTC.  A body that carries extra
        // bytes is a malformed frame, and the next valid read still works
        // (C-5, C-124).
        let malformed = Raw::new()
            .u8(major)
            .u8(randr::GET_CRTC_TRANSFORM)
            .u16(order, 11)
            .u32(order, crtc)
            .pad(36)
            .done();
        let error = randr::expect_error(&mut client, &mut server, &malformed);
        ensure!(
            error.code == BAD_LENGTH && error.minor == u16::from(randr::GET_CRTC_TRANSFORM),
            "{order:?} oversized GetCrtcTransform gave {error:?}"
        );
        let retry = client.roundtrip(&mut server, &randr::get_crtc_transform(order, major, crtc));
        ensure!(
            retry.len() == transform_bytes.len() && retry[4..] == transform_bytes[4..],
            "{order:?} transform read failed after the malformed frame"
        );

        let panning_bytes = client.roundtrip(&mut server, &randr::get_panning(order, major, crtc));
        assert_reply(order, &panning_bytes, "GetPanning")?;
        ensure!(
            panning_bytes.len() == 36,
            "{order:?} panning reply length {}",
            panning_bytes.len()
        );
        let panning = randr::panning(order, &panning_bytes);
        ensure!(
            panning.status == randr::SUCCESS
                && panning.timestamp == stamp
                && panning.fields == [0; 8]
                && panning.borders == [0; 4],
            "{order:?} panning {panning:?}"
        );
    }
    Ok(())
}

/// TC-200 / TC-201 / AC-121: invalid inputs answer the specific error and the
/// next valid read still completes.
pub fn invalid_inputs__fail_without_stopping_reads() -> Result<(), String> {
    for order in ORDERS {
        let mut server = randr::server();
        let mut client = Client::connect(&mut server, order);
        let (major, _, error_base) = randr::identity(&mut client, &mut server, order)?;
        negotiate(&mut client, &mut server, order, major);
        let resources = client.roundtrip(
            &mut server,
            &randr::get_screen_resources(order, major, client.root),
        );
        let resources = randr::resources(order, &resources);
        let output = resources.outputs[0];
        let crtc = resources.crtcs[0];
        let stamp = resources.timestamp;

        // QueryExtension, QueryVersion and GetScreenResources were requests
        // 1-3, so the first error is request 4 (TC-200).
        let mut expected_sequence = 4u16;

        let root = client.root;
        let unknown_output = client.xid(0x900);
        let unknown_crtc = client.xid(0x901);
        let unknown_window = 0x003F_FFFE;
        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_screen_info(order, major, unknown_window),
        );
        ensure!(
            error.code == BAD_WINDOW
                && error.bad_value == unknown_window
                && error.sequence == expected_sequence,
            "{order:?} unknown window gave {error:?}"
        );
        expected_sequence += 1;

        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_output_info(order, major, unknown_output, stamp),
        );
        ensure!(
            error.code == error_base
                && error.bad_value == unknown_output
                && error.major == major
                && error.minor == u16::from(randr::GET_OUTPUT_INFO)
                && error.sequence == expected_sequence,
            "{order:?} unknown output gave {error:?} base {error_base}"
        );
        expected_sequence += 1;
        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_output_info(order, major, root, stamp),
        );
        ensure!(
            error.code == error_base && error.sequence == expected_sequence,
            "{order:?} wrong-type output gave {error:?}"
        );
        expected_sequence += 1;

        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_crtc_info(order, major, unknown_crtc, stamp),
        );
        ensure!(
            error.code == error_base + 1
                && error.bad_value == unknown_crtc
                && error.major == major
                && error.minor == u16::from(randr::GET_CRTC_INFO)
                && error.sequence == expected_sequence,
            "{order:?} unknown CRTC gave {error:?}"
        );
        expected_sequence += 1;
        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_crtc_info(order, major, root, stamp),
        );
        ensure!(
            error.code == error_base + 1 && error.sequence == expected_sequence,
            "{order:?} wrong-type CRTC gave {error:?}"
        );
        expected_sequence += 1;

        let error = randr::expect_error(
            &mut client,
            &mut server,
            &randr::get_monitors(order, major, root, 2),
        );
        ensure!(
            error.code == BAD_VALUE && error.bad_value == 2 && error.sequence == expected_sequence,
            "{order:?} non-boolean selector gave {error:?}"
        );
        expected_sequence += 1;

        // A well-framed admitted minor with a short payload is BadLength.
        let short = Raw::new()
            .u8(major)
            .u8(randr::GET_CRTC_INFO)
            .u16(order, 1)
            .done();
        let error = randr::expect_error(&mut client, &mut server, &short);
        ensure!(
            error.code == BAD_LENGTH && error.sequence == expected_sequence,
            "{order:?} short payload gave {error:?}"
        );

        // The valid snapshot is unchanged in both orders after every error.
        let info = client.roundtrip(
            &mut server,
            &randr::get_output_info(order, major, output, stamp),
        );
        let info = randr::output_info(order, &info);
        ensure!(
            info.status == randr::SUCCESS && info.name == b"X11-1".to_vec(),
            "{order:?} output snapshot after errors"
        );
        let info = client.roundtrip(
            &mut server,
            &randr::get_crtc_info(order, major, crtc, stamp),
        );
        ensure!(
            randr::crtc_info(order, &info).status == randr::SUCCESS,
            "{order:?} CRTC snapshot after errors"
        );
    }
    Ok(())
}

/// TC-202 / AC-122: valid selections stay silent on the static screen.
pub fn selection__stays_silent_on_the_static_screen() -> Result<(), String> {
    for order in ORDERS {
        let mut server = randr::server();
        let mut first = Client::connect(&mut server, order);
        let (major, event_base, _) = randr::identity(&mut first, &mut server, order)?;
        negotiate(&mut first, &mut server, order, major);
        let child = child_window(&mut first, &mut server, order, 0x200);

        let mut second = Client::connect(&mut server, order);
        let (major_two, _, _) = randr::identity(&mut second, &mut server, order)?;
        negotiate(&mut second, &mut server, order, major_two);

        // Select, replace with all defined bits, and clear.
        let root = first.root;
        for mask in [0x0001u16, 0x00FF, 0x0000] {
            first.send_and_pump(&mut server, &randr::select_input(order, major, root, mask));
        }
        second.send_and_pump(
            &mut server,
            &randr::select_input(order, major_two, child, 0x0002),
        );
        second.send_and_pump(
            &mut server,
            &randr::select_input(order, major_two, child, 0x00FF),
        );
        second.send_and_pump(
            &mut server,
            &randr::select_input(order, major_two, child, 0x0000),
        );

        // An undefined bit is BadValue and leaves the session usable.
        let error = randr::expect_error(
            &mut first,
            &mut server,
            &randr::select_input(order, major, root, 0x0100),
        );
        ensure!(
            error.code == BAD_VALUE && error.bad_value == 0x0100,
            "{order:?} undefined mask bit gave {} value {}",
            error.code,
            error.bad_value
        );

        // Ordinary input after the selections must not surface a RANDR event.
        process_ordinary_input(&mut server);
        // Ordered reply barriers prove no RANDR event at the reserved bases.
        let geometry = first.roundtrip(&mut server, &core_wire::get_geometry(order, root));
        ensure!(
            geometry[0] == 1 && !first.has_pending(),
            "{order:?} RANDR selection produced an event at base {event_base}"
        );
        let geometry = second.roundtrip(&mut server, &core_wire::get_geometry(order, child));
        ensure!(
            geometry[0] == 1 && !second.has_pending(),
            "{order:?} child selection produced an event"
        );

        // Retiring the child ends its selection, and a destroyed window is
        // no longer a valid selector target.
        first.send_and_pump(&mut server, &core_wire::destroy_window(order, child));
        let error = randr::expect_error(
            &mut second,
            &mut server,
            &randr::select_input(order, major_two, child, 0x00FF),
        );
        ensure!(
            error.code == BAD_WINDOW,
            "{order:?} selection on a retired window gave {}",
            error.code
        );

        let mut third = Client::connect(&mut server, order);
        let (major_three, _, _) = randr::identity(&mut third, &mut server, order)?;
        negotiate(&mut third, &mut server, order, major_three);
        third.send_and_pump(
            &mut server,
            &randr::select_input(order, major_three, third.root, 0x00FF),
        );
        let geometry = third.roundtrip(&mut server, &core_wire::get_geometry(order, third.root));
        ensure!(
            geometry[0] == 1 && !third.has_pending(),
            "{order:?} reconnected selection produced an event"
        );
    }
    Ok(())
}
