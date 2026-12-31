//! Headless unit carrier for host window operations (C-167, AC-173, AC-184,
//! TC-280, TC-291).
//!
//! Builds the shipped `example/src/host-xwm.c` module together with a headless
//! host carrier and a real X11 client, then drives one session: resolve the
//! visible root child, resize it, route WM_DELETE_WINDOW, and observe the
//! client's ConfigureNotify, synthetic ClientMessage, self-retirement and the
//! unchanged root.  No Wayland session and no wlroots are involved.

use std::fs;
use std::process::Command;

use crate::ensure;
use crate::harness::{repo_root, reset_dir};

pub const SCENARIO: &str = "host-window-operations";

/// Every case the carrier runs, in order.  Each name is the observable result
/// the case's assertions prove; a missing line means that case never ran.
const CASES: [&str; 9] = [
    "visible_windows__reach_the_host_with_their_declared_geometry",
    "root_child_resolution__names_the_visible_window_not_the_transient",
    "nested_seat__delivers_one_event_per_injected_transition",
    "occlusion__resolves_the_owned_window_when_another_window_covers_it",
    "host_resize__delivers_configure_notify_to_the_visible_client",
    "shaped_window__resolves_by_geometry_when_no_probe_point_hits",
    "bounded_backlog__keeps_host_operations_and_the_loop_alive",
    "host_close__routes_wm_delete_window_to_the_declaring_client",
    "retirement__leaves_a_stable_root_and_no_retained_grab",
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

    // The host carrier links the library and compiles the shipped module, so a
    // defect in the module itself fails here rather than in the UAT.
    let host = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-I"])
        .arg(root.join("include"))
        .args(["-I"])
        .arg(root.join("example/src"))
        .arg(root.join("tests/c/xsv_host_xwm.c"))
        .arg(root.join("example/src/host-x11.c"))
        .arg(root.join("example/src/host-xwm.c"))
        .args(["-L"])
        .arg(&work)
        .args(["-lxserver", "-Wl,-rpath,$ORIGIN", "-o"])
        .arg(work.join("xsv_host_xwm"))
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{SCENARIO}: cc host: {error}"))?;
    ensure!(
        host.status.success(),
        "{SCENARIO}: host carrier failed to build: {}",
        String::from_utf8_lossy(&host.stderr)
    );

    // The application is the real x11-app client, not a wire script.
    let client = Command::new("cc")
        .args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Wno-unused-parameter",
            "-o",
        ])
        .arg(work.join("x11-app"))
        .arg(root.join("example/src/x11-app.c"))
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{SCENARIO}: cc x11-app: {error}"))?;
    ensure!(
        client.status.success(),
        "{SCENARIO}: x11-app failed to build: {}",
        String::from_utf8_lossy(&client.stderr)
    );

    let output = Command::new(work.join("xsv_host_xwm"))
        .arg(work.join("x11-app"))
        .arg(work.join("x11.jsonl"))
        .arg(work.join("x11-cover.jsonl"))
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
        stdout.contains("PASS host-window-operations"),
        "{SCENARIO}: host did not report a pass: {stdout}{stderr}"
    );
    // A carrier that skipped a case still prints PASS; require every named case
    // to have run and been reported before the verdict.
    for case in CASES {
        ensure!(
            stdout.contains(&format!("CASE {case}\n")),
            "{SCENARIO}: case `{case}` did not run: {stdout}{stderr}"
        );
    }
    print!("{stdout}");
    Ok(())
}
