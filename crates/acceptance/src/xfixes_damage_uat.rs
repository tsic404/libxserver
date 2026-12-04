//! Headless UAT driver: an independent C client clips a core fill with an
//! XFIXES region, acknowledges DAMAGE notifications, and exits cleanly (AC-84).

use std::fs;
use std::process::Command;

use crate::ensure;
use crate::harness::{repo_root, reset_dir};

pub const SCENARIO: &str = "xfixes-damage-uat";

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
    for (source, target) in [
        ("tests/c/xfixes_damage_client.c", "xfixes_damage_client"),
        ("tests/c/xsv_xfixes_damage_host.c", "xsv_xfixes_damage_host"),
    ] {
        let output = Command::new("cc")
            .args(["-std=c11", "-Wall", "-Wextra", "-I"])
            .arg(root.join("include"))
            .arg(root.join(source))
            .args(["-L"])
            .arg(&work)
            .args(["-lxserver", "-Wl,-rpath,$ORIGIN", "-o"])
            .arg(work.join(target))
            .current_dir(&root)
            .output()
            .map_err(|error| format!("{SCENARIO}: cc {source}: {error}"))?;
        ensure!(
            output.status.success(),
            "{SCENARIO}: {source} failed to build: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let output = Command::new(work.join("xsv_xfixes_damage_host"))
        .arg(work.join("xfixes_damage_client"))
        .current_dir(&work)
        .env("LD_LIBRARY_PATH", &work)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", work.join("runtime"))
        .output()
        .map_err(|error| format!("{SCENARIO}: run host: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{SCENARIO}: host failed: {stdout}{stderr}"
    );
    ensure!(
        stdout.contains("PASS xfixes-damage-uat"),
        "{SCENARIO}: host did not report a pass: {stdout}{stderr}"
    );
    ensure!(
        stdout.contains("CLIENT clipped draw, damage, repair and cleanup passed"),
        "{SCENARIO}: client evidence missing: {stdout}{stderr}"
    );
    print!("{stdout}");
    Ok(())
}
