//! Headless assertions for G1/G2 plus the G3 C-host driver.
//!
//! G1 and G2 are in-process protocol checks and are exposed to `cargo test`
//! through `tests/`. G3 installs `libxserver.so` and runs an independently
//! built C host, so its per-case executable carriers stay under
//! `tests/acceptance/` and this crate only provides the driver.

pub mod chost;
pub mod harness;
pub mod session;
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
pub mod tc37;
pub mod tc38;
pub mod tc39;
pub mod tc40;
pub mod tc51;
pub mod wirebytes;
