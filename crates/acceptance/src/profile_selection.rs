use xserver_core::profile::{select, select_with_linked, ProfileError, ENABLED_XC_MISC};
use xserver_core::{ExtensionRegistry, Server, ServerConfig};

use crate::ensure;
use crate::session::COOKIE;

pub fn run() -> Result<(), String> {
    ensure!(
        matches!(select(0), Ok(selected) if selected.is_empty()),
        "selection 0 was not core-only"
    );

    // The linked artifact turns the XC-MISC bit into its complete descriptor.
    let selected =
        select(ENABLED_XC_MISC).map_err(|error| format!("XC-MISC selection: {error:?}"))?;
    ensure!(
        selected.len() == 1
            && selected[0].name == "XC-MISC"
            && selected[0].is_complete()
            && selected[0].major_version == 1
            && selected[0].minor_version == 1,
        "linked XC-MISC selection is not the complete 1.1 descriptor"
    );

    // A build that did not link the implementation refuses the selection.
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

    // The descriptor-registration path accepts the selected implementation
    // and advertises exactly it before service.
    let mut registry = ExtensionRegistry::new();
    for descriptor in selected {
        registry
            .register(descriptor)
            .map_err(|error| error.to_string())?;
    }
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    let server = Server::new(config).map_err(|error| error.to_string())?;
    let names: Vec<&str> = server
        .registry()
        .extensions()
        .iter()
        .map(|extension| extension.descriptor.name.as_str())
        .collect();
    ensure!(
        names == ["XC-MISC"],
        "selected profile advertised {names:?}"
    );

    println!("TC-50: profile selection links only the available XC-MISC implementation");
    Ok(())
}
