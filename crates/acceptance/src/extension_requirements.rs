//! TC-38 / AC-23: incomplete or unavailable selections fail before service.

use xserver_core::profile::{select, select_with_linked, ProfileError, ENABLED_XC_MISC};
use xserver_core::{
    ExtensionDescriptor, ExtensionKind, ExtensionRegistry, RegistryError, Server, ServerConfig,
};

use crate::ensure;
use crate::session::COOKIE;

fn server_with(descriptor: ExtensionDescriptor) -> Result<Server, String> {
    let mut registry = ExtensionRegistry::new();
    registry
        .register(descriptor)
        .map_err(|error| error.to_string())?;
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    Server::new(config).map_err(|error| error.to_string())
}

pub fn run() -> Result<(), String> {
    // A core-only selection enables nothing.
    ensure!(
        matches!(select(0), Ok(selected) if selected.is_empty()),
        "selection 0 was not core-only"
    );

    // A known selection this artifact links produces its complete descriptor.
    ensure!(
        matches!(
            select(ENABLED_XC_MISC),
            Ok(selected)
                if selected.len() == 1
                    && selected[0].name == "XC-MISC"
                    && selected[0].is_complete()
        ),
        "XC-MISC selection did not produce its complete implementation"
    );
    // The same selection against a build that omitted the implementation is
    // unavailable (C-32, C-33).
    ensure!(
        matches!(
            select_with_linked(ENABLED_XC_MISC, 0),
            Err(ProfileError::Unavailable("XC-MISC"))
        ),
        "unlinked XC-MISC selection was accepted"
    );
    ensure!(
        matches!(select(0x10), Err(ProfileError::Unavailable("Present"))),
        "the Present bit without its XFIXES/DAMAGE dependency was accepted"
    );

    // Metadata only: the descriptor names an extension but supplies no
    // handler, so creation must fail before service (C-9, C-33).
    let metadata = ExtensionDescriptor::new("META-ONLY", &[1], ExtensionKind::MetadataOnly);
    let metadata_result = server_with(metadata);
    ensure!(
        matches!(
            &metadata_result,
            Err(message) if message.contains("META-ONLY") && message.contains("handler")
        ),
        "metadata-only extension served a client session"
    );

    // A declared request minor with no handler is equally incomplete.
    let missing = ExtensionDescriptor::new("PARTIAL", &[1, 2], ExtensionKind::TestEcho32);
    let missing_result = server_with(missing);
    ensure!(
        matches!(
            &missing_result,
            Err(message) if message.contains("PARTIAL") && message.contains("handler")
        ),
        "extension with a missing handler served a client session"
    );

    // The complete test implementation still starts.
    ensure!(
        server_with(ExtensionDescriptor::new(
            "LIBXSERVER-TEST",
            &[1],
            ExtensionKind::TestEcho32
        ))
        .is_ok(),
        "complete test extension was rejected"
    );

    // Registration rules themselves keep their frozen verdicts (TC-19).
    let mut registry = ExtensionRegistry::new();
    registry
        .register(ExtensionDescriptor::new(
            "META-ONLY",
            &[1],
            ExtensionKind::MetadataOnly,
        ))
        .map_err(|error| error.to_string())?;
    ensure!(
        registry.seal().is_ok(),
        "metadata-only registration no longer keeps its allocation rules"
    );

    let _ = RegistryError::Sealed;
    println!("TC-38: incomplete or unavailable selections are rejected before service");
    Ok(())
}
