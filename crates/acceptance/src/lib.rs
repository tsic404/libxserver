//! Headless assertions for G1/G2 plus the G3 C-host driver.
//!
//! G1 and G2 are in-process protocol checks and are exposed to `cargo test`
//! through `tests/`. G3 installs `libxserver.so` and runs an independently
//! built C host, so its per-case executable carriers stay under
//! `tests/acceptance/` and this crate only provides the driver.

pub mod allocation_exhaustion;
pub mod allocation_reuse;
pub mod chost;
pub mod core_only_profile;
pub mod core_wire;
pub mod damage_protocol;
pub mod depth_one_bitmaps;
pub mod echo32_dispatch;
pub mod extension_discovery;
pub mod extension_errors;
pub mod extension_requirements;
pub mod g9_probe_core;
pub mod g9_startup;
pub mod grant_exhaustion;
pub mod grant_isolation;
pub mod grant_reply_limits;
pub mod granted_ids;
pub mod harness;
pub mod host_window_operations;
pub mod host_xsettings;
pub mod native_startup;
pub mod output_admission;
pub mod pixel_budget;
pub mod present;
pub mod probe_depths;
pub mod profile_selection;
pub mod query_best_size;
pub mod query_tree;
pub mod randr_protocol;
pub mod randr_wire;
pub mod region_oracle;
pub mod render_protocol;
pub mod render_wire;
pub mod same_depth_copy;
pub mod selection_conversion;
pub mod selection_ownership;
pub mod session;
pub mod shape_protocol;
pub mod shape_rendering;
pub mod shape_wire;
pub mod shm_wire;
pub mod tc01;
pub mod tc02;
pub mod tc03;
pub mod tc04;
pub mod tc05;
pub mod tc06;
pub mod tc07;
pub mod tc08;
pub mod tc09;
pub mod tc10;
pub mod tc11;
pub mod tc12;
pub mod tc13;
pub mod tc14;
pub mod tc15;
pub mod tc16;
pub mod tc17;
pub mod tc18;
pub mod tc19;
pub mod wirebytes;
pub mod xc_misc;
pub mod xc_misc_versions;
pub mod xcb_grant_fixture;
pub mod xfixes_damage_codec;
pub mod xfixes_damage_uat;
pub mod xfixes_damage_wire;
pub mod xfixes_region;
pub mod xfixes_selection;
pub mod xkb_protocol;
pub mod xkb_wire;
