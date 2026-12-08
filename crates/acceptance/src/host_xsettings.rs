//! Headless unit carrier for the host XSettings service (C-166, AC-170,
//! TC-275).
//!
//! Builds the shipped `example/src/host-x11.c` and
//! `example/src/host-xsettings.c` modules into a headless host, then drives
//! one session with an independently written X11 client: resolve the live
//! `_XSETTINGS_S0` owner, read the empty settings property, query window None,
//! and stop the owner to observe the selection clear.  No Wayland session and
//! no wlroots are involved.

use std::fs;
use std::process::Command;

use crate::ensure;
use crate::harness::{repo_root, reset_dir};

pub const SCENARIO: &str = "xsettings-owner";

/// Every case the carrier runs.  Each name is the observable result the case's
/// assertions prove; a missing line means that case never ran.
const CASES: [&str; 4] = [
    "owner__resolves_to_a_live_window",
    "empty_settings__are_readable_through_the_owner",
    "window_none__reports_bad_window",
    "owner_exit__clears_the_selection",
];

pub fn run() -> Result<(), String> {
    let root = repo_root();
    let lib = root.join("target/debug/libxserver.so");
    ensure!(
        lib.is_file(),
        "{SCENARIO}: {} is missing; build `-p xserver-abi` first",
        lib.display()
    );
    let work = root.join("target/acceptance").join(SCENARIO);
    reset_dir(&work);
    fs::copy(&lib, work.join("libxserver.so"))
        .map_err(|error| format!("{SCENARIO}: install library: {error}"))?;

    // The carrier links the library and compiles the shipped modules, so a
    // defect in the settings client fails here rather than in the UAT.
    let host = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-I"])
        .arg(root.join("include"))
        .args(["-I"])
        .arg(root.join("example/src"))
        .arg(root.join("tests/c/xsv_host_xsettings.c"))
        .arg(root.join("example/src/host-x11.c"))
        .arg(root.join("example/src/host-xsettings.c"))
        .args(["-L"])
        .arg(&work)
        .args(["-lxserver", "-Wl,-rpath,$ORIGIN", "-o"])
        .arg(work.join("xsv_host_xsettings"))
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{SCENARIO}: cc host: {error}"))?;
    ensure!(
        host.status.success(),
        "{SCENARIO}: host carrier failed to build: {}",
        String::from_utf8_lossy(&host.stderr)
    );

    let output = Command::new(work.join("xsv_host_xsettings"))
        .current_dir(&work)
        .env("LD_LIBRARY_PATH", &work)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .output()
        .map_err(|error| format!("{SCENARIO}: run host: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{SCENARIO}: host failed: {stdout}{stderr}"
    );
    ensure!(
        stdout.contains("PASS xsettings-owner"),
        "{SCENARIO}: host did not report a pass: {stdout}{stderr}"
    );
    for case in CASES {
        ensure!(
            stdout.contains(&format!("CASE {case}\n")),
            "{SCENARIO}: case `{case}` did not run: {stdout}{stderr}"
        );
    }
    print!("{stdout}");
    Ok(())
}
