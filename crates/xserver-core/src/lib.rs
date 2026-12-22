//! Minimal X11 core sessions, explicit extension registration, and the
//! embedded host surface.
//!
//! Local sessions run clients in both byte orders against one root window: setup,
//! framing, envelopes, selected core requests, software fills and read-back,
//! disconnect cleanup, and explicit test-extension registration.
//!
//! The owner-driven host adds surfaces and versioned events, CPU frame
//! leases, seat input and focus, and a bounded dispatch loop behind the C ABI
//! exported by `xserver-abi`.

pub mod atoms;
pub mod bitmap;
pub mod color;
pub mod core_modern;
pub mod damage;
pub mod display;
pub mod draw;
pub(crate) mod dri3;
pub mod embed;
pub(crate) mod font;
mod font_data;
pub(crate) mod glyph;
pub mod gpu;
pub mod host;
pub mod host_input;
pub mod input;
pub mod pairing;
pub(crate) mod pixels;
pub mod poll;
pub mod present;
pub mod profile;
pub mod randr;
pub mod randr_logical;
pub mod region;
pub mod registry;
pub mod render;
pub mod selection;
pub mod server;
pub mod setup;
pub mod shape;
pub mod shm;
pub(crate) mod sync;
pub mod wm;
pub mod xfixes;
pub mod xinput;
pub mod xkb;
mod xresource;
pub mod xtest;
pub use bitmap::Bitmap;
pub use draw::{Arc, Gc, Rect};
pub use host::{Damage, HostEvent, Limits, Status, SurfaceId};
pub use host_input::{HostInputKeyData, HostInputKeyGroupData, HostInputKeymapData};
pub use input::{FocusTarget, InputRecord, RevertTo};
pub use profile::{
    admit_profiles, ProfileError, ENABLED_PRESENT, ENABLED_RANDR, ENABLED_RENDER, ENABLED_SHAPE,
    ENABLED_SHM, ENABLED_XC_MISC, ENABLED_XFIXES_DAMAGE, ENABLED_XI2, ENABLED_XKB, ENABLED_XTEST,
    PROFILE_CORE_MODERN, PROFILE_DRI3_DMABUF, PROFILE_KNOWN, PROFILE_PRESENT_SOFTWARE,
    PROFILE_PRESENT_TIMELINE, PROFILE_RANDR_LOGICAL, PROFILE_RENDER_ARGB, PROFILE_SHM_FD,
    PROFILE_SUPPORTED, PROFILE_XI2_MODERN, PROFILE_XWM_ICCCM_EWMH,
};
pub use region::{Region, RegionRect};
pub use registry::{
    big_requests_extension, damage_extension, generic_event_extension, present_extension,
    randr_extension, randr_logical_extension, render_extension, shape_extension, shm_extension,
    test_extension, test_registry, xc_misc_extension, xfixes_extension, xinerama_extension,
    xinput_extension, xinput_modern_extension, xkb_extension, xkb_extension_with_latch_lock_state,
    xresource_extension, xtest_extension, ExtensionDescriptor, ExtensionKind, ExtensionRegistry,
    RegistryError,
};
pub use server::{ClientId, Server, ServerConfig, ServerError};
pub use setup::{ROOT_COLORMAP, ROOT_VISUAL, ROOT_WINDOW};
