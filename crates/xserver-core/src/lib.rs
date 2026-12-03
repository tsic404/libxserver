//! Minimal X11 core sessions and explicit extension registration for libxserver G2.
//!
//! G2 runs local clients in both byte orders against one root window: setup,
//! framing, envelopes, selected core requests, software fills and read-back,
//! disconnect cleanup, and explicit test-extension registration. It exports no
//! host C ABI (that is G3).

pub mod draw;
pub mod registry;
pub mod server;
pub mod setup;

pub use draw::{Gc, Rect};
pub use registry::{
    test_extension, test_registry, ExtensionDescriptor, ExtensionKind, ExtensionRegistry,
    RegisteredExtension, RegistryError,
};
pub use server::{ClientId, Server, ServerConfig, ServerError};
pub use setup::{ROOT_COLORMAP, ROOT_VISUAL, ROOT_WINDOW};
