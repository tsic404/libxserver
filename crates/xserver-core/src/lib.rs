//! Minimal X11 core sessions, explicit extension registration, and the
//! embedded host surface (G2, G3).
//!
//! G2 runs local clients in both byte orders against one root window: setup,
//! framing, envelopes, selected core requests, software fills and read-back,
//! disconnect cleanup, and explicit test-extension registration.
//!
//! G3 adds the owner-driven host: surfaces and versioned events, CPU frame
//! leases, seat input and focus, and a bounded dispatch loop behind the C ABI
//! exported by `xserver-abi`.

pub mod draw;
pub mod embed;
pub mod host;
pub mod input;
pub mod poll;
pub mod profile;
pub mod registry;
pub mod server;
pub mod setup;

pub use draw::{Gc, Rect};
pub use host::{Damage, HostEvent, Limits, Status, SurfaceId};
pub use input::{FocusTarget, InputRecord, RevertTo};
pub use profile::{ProfileError, ENABLED_XC_MISC};
pub use registry::{
    test_extension, test_registry, xc_misc_extension, ExtensionDescriptor, ExtensionKind,
    ExtensionRegistry, RegisteredExtension, RegistryError,
};
pub use server::{ClientId, Server, ServerConfig, ServerError};
pub use setup::{ROOT_COLORMAP, ROOT_VISUAL, ROOT_WINDOW};
