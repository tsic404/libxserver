//! Build and run the headless C host against the exported ABI (G3).
//!
//! The library and host are installed into a clean per-case directory; the
//! host is compiled independently against `include/libxserver.h` and linked
//! with `-lxserver`.  No Wayland session is involved (AC-12).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ensure;
use crate::harness::{repo_root, reset_dir};

fn target_dir(root: &Path) -> PathBuf {
    root.join("target/debug")
}

fn library_path(root: &Path) -> PathBuf {
    target_dir(root).join("libxserver.so")
}

fn case_dir(root: &Path, tc: &str) -> PathBuf {
    root.join("target/acceptance").join(tc)
}

fn build_host(root: &Path, tc: &str) -> Result<PathBuf, String> {
    let lib = library_path(root);
    ensure!(
        lib.is_file(),
        "{tc}: {} is missing; build `-p xserver-abi` first",
        lib.display()
    );
    let work = case_dir(root, tc);
    reset_dir(&work);
    fs::copy(&lib, work.join("libxserver.so"))
        .map_err(|error| format!("{tc}: install library: {error}"))?;
    let host = work.join("xsv_host");
    let output = Command::new("cc")
        .arg("-std=c11")
        .arg("-Wall")
        .arg("-Wextra")
        .arg("-I")
        .arg(root.join("include"))
        .arg(root.join("tests/c/xsv_host.c"))
        .arg("-L")
        .arg(&work)
        .arg("-lxserver")
        .arg("-Wl,-rpath,$ORIGIN")
        .arg("-o")
        .arg(&host)
        .current_dir(root)
        .output()
        .map_err(|error| format!("{tc}: cc: {error}"))?;
    ensure!(
        output.status.success(),
        "{tc}: C host failed to build: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(host)
}

/// Verify every C-27 entry point is exported and no prohibited library is a
/// runtime dependency (F1, C-27).
fn check_exports_and_dependencies(root: &Path, tc: &str) -> Result<(), String> {
    let lib = library_path(root);
    let nm = Command::new("nm")
        .args(["-D", "--defined-only"])
        .arg(&lib)
        .output()
        .map_err(|error| format!("{tc}: nm: {error}"))?;
    ensure!(nm.status.success(), "{tc}: nm failed");
    let symbols = String::from_utf8_lossy(&nm.stdout);
    for entry in [
        "xsv_abi_version",
        "xsv_create",
        "xsv_stop",
        "xsv_destroy",
        "xsv_adopt_client",
        "xsv_poll_fd",
        "xsv_dispatch",
        "xsv_next_event",
        "xsv_inject_input",
        "xsv_frame_done",
    ] {
        ensure!(
            symbols
                .lines()
                .any(|line| line.split_whitespace().last() == Some(entry)),
            "{tc}: missing exported entry point `{entry}`"
        );
    }
    let readelf = Command::new("readelf")
        .args(["-d"])
        .arg(&lib)
        .output()
        .map_err(|error| format!("{tc}: readelf: {error}"))?;
    ensure!(readelf.status.success(), "{tc}: readelf failed");
    let dynamic = String::from_utf8_lossy(&readelf.stdout).to_lowercase();
    for forbidden in ["libx11", "libxcb", "libwayland", "libxorg", "xwayland"] {
        ensure!(
            !dynamic.contains(forbidden),
            "{tc}: prohibited runtime dependency `{forbidden}`"
        );
    }
    Ok(())
}

/// Compile, deploy, and run one C scenario.  `scenario` is normally the same
/// as `tc`; TC-21 additionally audits exports and dependencies.
pub fn run(tc: &str, scenario: &str) -> Result<(), String> {
    let root = repo_root();
    let host = build_host(&root, tc)?;
    if tc == "TC-21" {
        check_exports_and_dependencies(&root, tc)?;
    }
    let work = case_dir(&root, tc);
    let output = Command::new(&host)
        .arg(scenario)
        .current_dir(&work)
        .env("LD_LIBRARY_PATH", &work)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", work.join("runtime"))
        .output()
        .map_err(|error| format!("{tc}: run host: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{tc}: C host failed: {}{}",
        stdout,
        stderr
    );
    ensure!(
        stdout.contains(&format!("PASS {scenario}")),
        "{tc}: host did not report a pass: {stdout}{stderr}"
    );
    print!("{stdout}");
    Ok(())
}

pub fn tc(tc: &str) -> Result<(), String> {
    run(tc, tc)
}

/// Build and run the TC-78 shape-demo carrier: an independent C host with the
/// installed library, the exported ABI, and `x11-app --shape-demo`.
pub fn run_shape_demo() -> Result<(), String> {
    let root = repo_root();
    let tc = "TC-78";
    let lib = library_path(&root);
    ensure!(
        lib.is_file(),
        "{tc}: {} is missing; build `-p xserver-abi` first",
        lib.display()
    );
    let work = case_dir(&root, tc);
    reset_dir(&work);
    fs::copy(&lib, work.join("libxserver.so"))
        .map_err(|error| format!("{tc}: install library: {error}"))?;
    let host = work.join("xsv_shape_demo");
    let host_output = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-I"])
        .arg(root.join("include"))
        .arg(root.join("tests/c/xsv_shape_demo.c"))
        .args(["-L"])
        .arg(&work)
        .args(["-lxserver", "-Wl,-rpath,$ORIGIN", "-o"])
        .arg(&host)
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{tc}: cc host: {error}"))?;
    ensure!(
        host_output.status.success(),
        "{tc}: demo host failed to build: {}",
        String::from_utf8_lossy(&host_output.stderr)
    );
    let app = work.join("x11-app");
    let app_output = Command::new("cc")
        .args(["-std=c11", "-Wall", "-o"])
        .arg(&app)
        .arg(root.join("example/src/x11-app.c"))
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{tc}: cc x11-app: {error}"))?;
    ensure!(
        app_output.status.success(),
        "{tc}: x11-app failed to build: {}",
        String::from_utf8_lossy(&app_output.stderr)
    );
    let output = Command::new(&host)
        .arg(&app)
        .current_dir(&work)
        .env("LD_LIBRARY_PATH", &work)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", work.join("runtime"))
        .output()
        .map_err(|error| format!("{tc}: run host: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{tc}: demo host failed: {stdout}{stderr}"
    );
    ensure!(
        stdout.contains("PASS TC-78"),
        "{tc}: host did not report a pass: {stdout}{stderr}"
    );
    print!("{stdout}");
    Ok(())
}

/// Build and run the TC-119 render-demo carrier: an independent C host with
/// the installed library, the exported ABI, and `x11-app --render-demo`.
pub fn run_render_demo() -> Result<(), String> {
    let root = repo_root();
    let tc = "TC-119";
    let lib = library_path(&root);
    ensure!(
        lib.is_file(),
        "{tc}: {} is missing; build `-p xserver-abi` first",
        lib.display()
    );
    let work = case_dir(&root, tc);
    reset_dir(&work);
    fs::copy(&lib, work.join("libxserver.so"))
        .map_err(|error| format!("{tc}: install library: {error}"))?;
    let host = work.join("xsv_render_demo");
    let host_output = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-I"])
        .arg(root.join("include"))
        .arg(root.join("tests/c/xsv_render_demo.c"))
        .args(["-L"])
        .arg(&work)
        .args(["-lxserver", "-Wl,-rpath,$ORIGIN", "-o"])
        .arg(&host)
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{tc}: cc host: {error}"))?;
    ensure!(
        host_output.status.success(),
        "{tc}: demo host failed to build: {}",
        String::from_utf8_lossy(&host_output.stderr)
    );
    let app = work.join("x11-app");
    let app_output = Command::new("cc")
        .args(["-std=c11", "-Wall", "-o"])
        .arg(&app)
        .arg(root.join("example/src/x11-app.c"))
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{tc}: cc x11-app: {error}"))?;
    ensure!(
        app_output.status.success(),
        "{tc}: x11-app failed to build: {}",
        String::from_utf8_lossy(&app_output.stderr)
    );
    let output = Command::new(&host)
        .arg(&app)
        .current_dir(&work)
        .env("LD_LIBRARY_PATH", &work)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", work.join("runtime"))
        .output()
        .map_err(|error| format!("{tc}: run host: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{tc}: demo host failed: {stdout}{stderr}"
    );
    ensure!(
        stdout.contains("PASS TC-119"),
        "{tc}: host did not report a pass: {stdout}{stderr}"
    );
    print!("{stdout}");
    Ok(())
}
