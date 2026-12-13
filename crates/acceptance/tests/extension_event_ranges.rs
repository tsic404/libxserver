//! AC-222: every supported profile's ordinary event ranges cover the relative
//! event codes their protocols assign, stay inside 64-127, never overlap, and
//! match the `QueryExtension` advertisement on the wire (C-9, C-72).
//!
//! TC-342 stays in the comment; the test name states the observable result.

use acceptance::session::{self, Client};
use acceptance::wirebytes::Order;
use xserver_core::{
    profile, ExtensionRegistry, ENABLED_PRESENT, ENABLED_RANDR, ENABLED_RENDER, ENABLED_SHAPE,
    ENABLED_SHM, ENABLED_XC_MISC, ENABLED_XFIXES_DAMAGE, ENABLED_XI2, ENABLED_XKB, ENABLED_XTEST,
};

/// Every relative ordinary event code each protocol assigns, including holes.
fn assigned_event_codes(name: &str) -> Option<&'static [u8]> {
    match name {
        "DAMAGE" => Some(&[0]),
        "MIT-SHM" => Some(&[0]),
        "RANDR" => Some(&[0, 1]),
        "SHAPE" => Some(&[0]),
        "XFIXES" => Some(&[0, 1]),
        "XKEYBOARD" => Some(&[0]),
        "Generic Event Extension"
        | "Present"
        | "RENDER"
        | "XInputExtension"
        | "XC-MISC"
        | "XTEST" => Some(&[]),
        _ => None,
    }
}

fn profile_extensions(enabled: u32) -> Result<ExtensionRegistry, String> {
    let descriptors =
        profile::select(enabled).map_err(|error| format!("profile {enabled:#x}: {error:?}"))?;
    let mut registry = ExtensionRegistry::new();
    for descriptor in descriptors {
        registry
            .register(descriptor)
            .map_err(|error| format!("profile {enabled:#x}: {error:?}"))?;
    }
    registry
        .seal()
        .map_err(|error| format!("profile {enabled:#x}: {error:?}"))?;
    Ok(registry)
}

/// Checks one selectable profile against its protocols and the wire.
fn check_profile(enabled: u32) -> Result<(), String> {
    let registry = profile_extensions(enabled)?;

    let mut ranges: Vec<(u8, u8, String)> = Vec::new();
    for extension in registry.extensions() {
        let name = extension.descriptor.name.clone();
        let codes = assigned_event_codes(&name).ok_or_else(|| {
            format!("profile {enabled:#x}: {name} has no recorded protocol event codes")
        })?;
        let required = codes
            .iter()
            .map(|code| u16::from(*code) + 1)
            .max()
            .unwrap_or(0);
        let range = u16::from(extension.descriptor.event_range);
        if required == 0 {
            assert_eq!(
                range, 0,
                "profile {enabled:#x}: {name} reserves event slots its protocol never assigns"
            );
            continue;
        }
        assert!(
            range >= required,
            "profile {enabled:#x}: {name} range {range} misses its assigned code {}",
            required - 1
        );
        let base = extension
            .event_base
            .ok_or_else(|| format!("profile {enabled:#x}: {name} reserves no event base"))?;
        assert!(
            base >= 64,
            "profile {enabled:#x}: {name} event base {base} is below 64"
        );
        assert!(
            u16::from(base) + range <= 128,
            "profile {enabled:#x}: {name} range leaves 64-127"
        );
        ranges.push((base, extension.descriptor.event_range, name));
    }
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        let (left_base, left_range, left_name) = &pair[0];
        let (right_base, _, right_name) = &pair[1];
        assert!(
            u16::from(*left_base) + u16::from(*left_range) <= u16::from(*right_base),
            "profile {enabled:#x}: {left_name} and {right_name} event ranges overlap"
        );
    }

    for order in [Order::Le, Order::Be] {
        let mut server = session::server_with_extensions(enabled);
        let mut client = Client::connect(&mut server, order);
        for extension in registry.extensions() {
            let name = extension.descriptor.name.clone();
            let (_, first_event, first_error) =
                session::extension_identity(&mut client, &mut server, order, name.as_bytes())
                    .ok_or_else(|| {
                        format!("profile {enabled:#x} {order:?}: {name} is not advertised")
                    })?;
            assert_eq!(
                first_event,
                extension.event_base.unwrap_or(0),
                "profile {enabled:#x} {order:?}: {name} advertised first_event"
            );
            assert_eq!(
                first_error,
                extension.error_base.unwrap_or(0),
                "profile {enabled:#x} {order:?}: {name} advertised first_error"
            );
        }
    }
    Ok(())
}

#[test]
fn supported_profiles__cover_protocol_codes_and_advertise_registered_ranges() -> Result<(), String>
{
    // TC-342 / AC-222.

    // The supported set itself is part of the criterion: every selectable bit
    // must stand alone (Present needs the XFIXES/DAMAGE pair), and the
    // combinations the design names must stay selectable. A descriptor that
    // drops a protocol code makes its selection unavailable and fails here.
    let singletons = [
        ENABLED_XC_MISC,
        ENABLED_SHAPE,
        ENABLED_RENDER,
        ENABLED_XFIXES_DAMAGE,
        ENABLED_XKB,
        ENABLED_RANDR,
        ENABLED_SHM,
        ENABLED_XI2,
        ENABLED_XTEST,
    ];
    for enabled in singletons {
        assert!(
            profile::select(enabled).is_ok(),
            "singleton profile {enabled:#x} is not selectable"
        );
    }
    assert!(
        profile::select(ENABLED_PRESENT).is_err(),
        "Present without its XFIXES/DAMAGE dependency must be refused"
    );
    let combinations = [
        ENABLED_XFIXES_DAMAGE | ENABLED_XKB,
        ENABLED_PRESENT | ENABLED_XFIXES_DAMAGE,
        ENABLED_XI2 | ENABLED_XFIXES_DAMAGE,
        ENABLED_XTEST | ENABLED_XKB,
        0x3ff,
    ];
    for enabled in combinations {
        assert!(
            profile::select(enabled).is_ok(),
            "combination profile {enabled:#x} is not selectable"
        );
    }

    // Then every accepted combination, not just the fixed ones above.
    let mut checked = 0usize;
    let mut accepted = Vec::new();
    for enabled in 0..=0x3ffu32 {
        if profile::select(enabled).is_err() {
            continue;
        }
        check_profile(enabled)?;
        accepted.push(enabled);
        checked += 1;
    }
    for enabled in singletons.into_iter().chain(combinations) {
        assert!(
            accepted.contains(&enabled),
            "supported profile {enabled:#x} was not checked"
        );
    }
    assert!(checked > 0, "no supported profile was checked");

    // The XFIXES + XKEYBOARD pairing is the one the crash came from: both
    // codes stay reserved and XKEYBOARD starts after them (C-72).
    let registry = profile_extensions(ENABLED_XFIXES_DAMAGE | ENABLED_XKB)?;
    let xfixes = registry
        .find_name(b"XFIXES")
        .and_then(|extension| extension.event_base)
        .ok_or("XFIXES reserves no event base")?;
    let xkb = registry
        .find_name(b"XKEYBOARD")
        .and_then(|extension| extension.event_base)
        .ok_or("XKEYBOARD reserves no event base")?;
    assert!(
        u16::from(xfixes) + 2 <= u16::from(xkb),
        "XKEYBOARD base {xkb} collides with XFIXES code 1 at {}",
        u16::from(xfixes) + 1
    );

    Ok(())
}
