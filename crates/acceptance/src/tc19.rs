use xserver_core::{
    ExtensionDescriptor, ExtensionKind, ExtensionRegistry, RegistryError, Server, ServerConfig,
};

use crate::ensure;
use crate::session::COOKIE;

fn descriptor(
    name: impl Into<String>,
    minors: &[u8],
    event_range: u8,
    error_range: u8,
) -> ExtensionDescriptor {
    ExtensionDescriptor {
        name: name.into(),
        major_version: 1,
        minor_version: 0,
        request_minors: minors.to_vec(),
        event_range,
        error_range,
        kind: ExtensionKind::MetadataOnly,
    }
}

pub fn run() -> Result<(), String> {
    // Duplicate names and duplicate request minors are invalid descriptors.
    let mut registry = ExtensionRegistry::new();
    registry
        .register(descriptor("ALPHA", &[1, 5], 0, 0))
        .map_err(|error| error.to_string())?;
    ensure!(
        matches!(
            registry.register(descriptor("ALPHA", &[2], 0, 0)),
            Err(RegistryError::DuplicateName(_))
        ),
        "duplicate name was accepted"
    );
    let mut registry = ExtensionRegistry::new();
    ensure!(
        registry.register(descriptor("BETA", &[1, 1], 0, 0))
            == Err(RegistryError::DuplicateRequestMinor {
                name: "BETA".into(),
                minor: 1
            }),
        "duplicate request minor was accepted"
    );

    // Bytewise name order fixes major opcodes; sparse ranges keep their holes.
    let mut registry = ExtensionRegistry::new();
    registry
        .register(descriptor("Zeta", &[1, 5], 3, 2))
        .map_err(|error| error.to_string())?;
    registry
        .register(descriptor("Alpha", &[1], 1, 1))
        .map_err(|error| error.to_string())?;
    registry.seal().map_err(|error| error.to_string())?;
    let extensions = registry.extensions();
    ensure!(extensions.len() == 2, "sealed extension count");
    ensure!(
        extensions[0].descriptor.name == "Alpha" && extensions[0].major_opcode == 128,
        "bytewise name order did not assign Alpha the first major opcode"
    );
    ensure!(
        extensions[0].event_base == Some(64) && extensions[0].error_base == Some(128),
        "Alpha ranges"
    );
    ensure!(
        extensions[1].descriptor.name == "Zeta" && extensions[1].major_opcode == 129,
        "Zeta major opcode"
    );
    ensure!(
        extensions[1].event_base == Some(65) && extensions[1].error_base == Some(129),
        "Zeta did not reserve sparse holes after Alpha: {:?}/{:?}",
        extensions[1].event_base,
        extensions[1].error_base
    );
    ensure!(
        u16::from(extensions[1].event_base.unwrap()) + 3 <= 128
            && u16::from(extensions[1].error_base.unwrap()) + 2 <= 256,
        "reserved ranges overflow"
    );
    ensure!(
        registry.register(descriptor("LATE", &[1], 0, 0)) == Err(RegistryError::Sealed),
        "a sealed registry accepted another extension"
    );

    // Exhausted ranges and major opcodes are rejected before serving.
    let mut registry = ExtensionRegistry::new();
    registry
        .register(descriptor("BIG1", &[1], 40, 0))
        .map_err(|error| error.to_string())?;
    registry
        .register(descriptor("BIG2", &[1], 40, 0))
        .map_err(|error| error.to_string())?;
    ensure!(
        matches!(
            registry.seal(),
            Err(RegistryError::EventRangesExhausted { .. })
        ),
        "exhausted event ranges were accepted"
    );

    let mut registry = ExtensionRegistry::new();
    registry
        .register(descriptor("ERR1", &[1], 0, 100))
        .map_err(|error| error.to_string())?;
    registry
        .register(descriptor("ERR2", &[1], 0, 100))
        .map_err(|error| error.to_string())?;
    ensure!(
        matches!(
            registry.seal(),
            Err(RegistryError::ErrorRangesExhausted { .. })
        ),
        "exhausted error ranges were accepted"
    );

    let mut registry = ExtensionRegistry::new();
    for index in 0..129u16 {
        registry
            .register(descriptor(format!("EXT{index}"), &[1], 0, 0))
            .map_err(|error| error.to_string())?;
    }
    ensure!(
        registry.seal() == Err(RegistryError::MajorOpcodesExhausted),
        "exhausted major opcodes were accepted"
    );

    let mut registry = ExtensionRegistry::new();
    registry
        .register(descriptor("BIG1", &[1], 40, 0))
        .map_err(|error| error.to_string())?;
    registry
        .register(descriptor("BIG2", &[1], 40, 0))
        .map_err(|error| error.to_string())?;
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    ensure!(
        matches!(
            Server::new(config),
            Err(xserver_core::ServerError::Registry(
                RegistryError::EventRangesExhausted { .. }
            ))
        ),
        "server served an invalid registry"
    );

    println!("TC-19: registration rejects duplicates and exhaustion, reserves sparse holes");
    Ok(())
}
