//! Build and run the headless C host against the exported ABI.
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

fn case_dir(root: &Path, case: &str) -> PathBuf {
    root.join("target/acceptance").join(case)
}

fn build_host(root: &Path, case: &str) -> Result<PathBuf, String> {
    let lib = library_path(root);
    ensure!(
        lib.is_file(),
        "{case}: {} is missing; build `-p xserver-abi` first",
        lib.display()
    );
    let work = case_dir(root, case);
    reset_dir(&work);
    fs::copy(&lib, work.join("libxserver.so"))
        .map_err(|error| format!("{case}: install library: {error}"))?;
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
        .map_err(|error| format!("{case}: cc: {error}"))?;
    ensure!(
        output.status.success(),
        "{case}: C host failed to build: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(host)
}

/// Verify every C-27 entry point is exported and no prohibited library is a
/// runtime dependency (F1, C-27).
fn check_exports_and_dependencies(root: &Path, case: &str) -> Result<(), String> {
    let lib = library_path(root);
    let nm = Command::new("nm")
        .args(["-D", "--defined-only"])
        .arg(&lib)
        .output()
        .map_err(|error| format!("{case}: nm: {error}"))?;
    ensure!(nm.status.success(), "{case}: nm failed");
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
        "xsv_adopt_application_ref_v2",
        "xsv_client_ref_state_v2",
        "xsv_next_event_origin_v2",
        "xsv_inject_input",
        "xsv_frame_done",
    ] {
        ensure!(
            symbols
                .lines()
                .any(|line| line.split_whitespace().last() == Some(entry)),
            "{case}: missing exported entry point `{entry}`"
        );
    }
    let header_path = root.join("include/libxserver.h");
    let header = fs::read_to_string(&header_path)
        .map_err(|error| format!("{case}: read {}: {error}", header_path.display()))?;
    for type_name in ["xsv_client_ref_v2", "xsv_event_origin_v2"] {
        ensure!(
            header.contains(&format!("typedef struct {type_name}")),
            "{case}: public header does not declare `{type_name}`"
        );
    }
    for function in [
        "xsv_adopt_application_ref_v2",
        "xsv_client_ref_state_v2",
        "xsv_next_event_origin_v2",
    ] {
        ensure!(
            header.contains(&format!("xsv_status_v2 {function}(")),
            "{case}: public header does not declare `{function}`"
        );
    }
    let readelf = Command::new("readelf")
        .args(["-d"])
        .arg(&lib)
        .output()
        .map_err(|error| format!("{case}: readelf: {error}"))?;
    ensure!(readelf.status.success(), "{case}: readelf failed");
    let dynamic = String::from_utf8_lossy(&readelf.stdout).to_lowercase();
    for forbidden in ["libx11", "libxcb", "libwayland", "libxorg", "xwayland"] {
        ensure!(
            !dynamic.contains(forbidden),
            "{case}: prohibited runtime dependency `{forbidden}`"
        );
    }
    check_host_input_symbols(root, case)?;
    Ok(())
}

/// Verify the candidate public header and export table use the host input
/// names required by C-X05-ABI, with no retired aliases.
fn check_host_input_symbols(root: &Path, case: &str) -> Result<(), String> {
    let header_path = root.join("include/libxserver.h");
    let header = fs::read_to_string(&header_path)
        .map_err(|error| format!("{case}: read {}: {error}", header_path.display()))?;
    for type_name in [
        "xsv_host_input_v2",
        "xsv_host_input_keymap_v2",
        "xsv_host_input_key_v2",
        "xsv_host_input_key_group_v2",
    ] {
        ensure!(
            header.contains(&format!("typedef struct {type_name}")),
            "{case}: public header does not declare `{type_name}`"
        );
    }
    for function in ["xsv_submit_host_input_v2", "xsv_set_host_keymap_v2"] {
        ensure!(
            header.contains(&format!("xsv_status {function}(")),
            "{case}: public header does not declare `{function}`"
        );
    }
    for retired in [
        "xsv_submit_x05_input_v2",
        "xsv_set_x05_keymap_v2",
        "xsv_x05_",
    ] {
        ensure!(
            !header.contains(retired),
            "{case}: public header still contains retired name `{retired}`"
        );
    }

    let lib = library_path(root);
    let nm = Command::new("nm")
        .args(["-D", "--defined-only"])
        .arg(&lib)
        .output()
        .map_err(|error| format!("{case}: nm: {error}"))?;
    ensure!(nm.status.success(), "{case}: nm failed");
    let symbols = String::from_utf8_lossy(&nm.stdout);
    let exported: Vec<&str> = symbols
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .collect();
    for required in ["xsv_submit_host_input_v2", "xsv_set_host_keymap_v2"] {
        ensure!(
            exported.contains(&required),
            "{case}: missing exported host input symbol `{required}`"
        );
    }
    for retired in ["xsv_submit_x05_input_v2", "xsv_set_x05_keymap_v2"] {
        ensure!(
            !exported.contains(&retired),
            "{case}: retired host input symbol `{retired}` is still exported"
        );
    }
    Ok(())
}

/// Compile, deploy, and run one C scenario.  `scenario` is normally the same
/// as the carrier name; `abi-entry-points` additionally audits exports and
/// dependencies.
pub fn run(case: &str, scenario: &str) -> Result<(), String> {
    let root = repo_root();
    let host = build_host(&root, case)?;
    if case == "abi-entry-points" {
        check_exports_and_dependencies(&root, case)?;
    }
    let work = case_dir(&root, case);
    let output = Command::new(&host)
        .arg(scenario)
        .current_dir(&work)
        .env("LD_LIBRARY_PATH", &work)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", work.join("runtime"))
        .output()
        .map_err(|error| format!("{case}: run host: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{case}: C host failed: {}{}",
        stdout,
        stderr
    );
    ensure!(
        stdout.contains(&format!("PASS {scenario}")),
        "{case}: host did not report a pass: {stdout}{stderr}"
    );
    print!("{stdout}");
    Ok(())
}

pub fn scenario(case: &str) -> Result<(), String> {
    run(case, case)
}

/// Build and run the shape-demo carrier: an independent C host with the
/// installed library, the exported ABI, and `x11-app --shape-demo`.
pub fn run_shape_demo() -> Result<(), String> {
    let root = repo_root();
    let case = "shape-demo";
    let lib = library_path(&root);
    ensure!(
        lib.is_file(),
        "{case}: {} is missing; build `-p xserver-abi` first",
        lib.display()
    );
    let work = case_dir(&root, case);
    reset_dir(&work);
    fs::copy(&lib, work.join("libxserver.so"))
        .map_err(|error| format!("{case}: install library: {error}"))?;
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
        .map_err(|error| format!("{case}: cc host: {error}"))?;
    ensure!(
        host_output.status.success(),
        "{case}: demo host failed to build: {}",
        String::from_utf8_lossy(&host_output.stderr)
    );
    let app = work.join("x11-app");
    let app_output = Command::new("cc")
        .args(["-std=c11", "-Wall", "-o"])
        .arg(&app)
        .arg(root.join("example/src/x11-app.c"))
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{case}: cc x11-app: {error}"))?;
    ensure!(
        app_output.status.success(),
        "{case}: x11-app failed to build: {}",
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
        .map_err(|error| format!("{case}: run host: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{case}: demo host failed: {stdout}{stderr}"
    );
    ensure!(
        stdout.contains("PASS shape-demo"),
        "{case}: host did not report a pass: {stdout}{stderr}"
    );
    print!("{stdout}");
    Ok(())
}

/// Build and run the render-demo carrier: an independent C host with
/// the installed library, the exported ABI, and `x11-app --render-demo`.
pub fn run_render_demo() -> Result<(), String> {
    let root = repo_root();
    let case = "render-demo";
    let lib = library_path(&root);
    ensure!(
        lib.is_file(),
        "{case}: {} is missing; build `-p xserver-abi` first",
        lib.display()
    );
    let work = case_dir(&root, case);
    reset_dir(&work);
    fs::copy(&lib, work.join("libxserver.so"))
        .map_err(|error| format!("{case}: install library: {error}"))?;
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
        .map_err(|error| format!("{case}: cc host: {error}"))?;
    ensure!(
        host_output.status.success(),
        "{case}: demo host failed to build: {}",
        String::from_utf8_lossy(&host_output.stderr)
    );
    let app = work.join("x11-app");
    let app_output = Command::new("cc")
        .args(["-std=c11", "-Wall", "-o"])
        .arg(&app)
        .arg(root.join("example/src/x11-app.c"))
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{case}: cc x11-app: {error}"))?;
    ensure!(
        app_output.status.success(),
        "{case}: x11-app failed to build: {}",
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
        .map_err(|error| format!("{case}: run host: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{case}: demo host failed: {stdout}{stderr}"
    );
    ensure!(
        stdout.contains("PASS render-demo"),
        "{case}: host did not report a pass: {stdout}{stderr}"
    );
    print!("{stdout}");
    Ok(())
}

/// Build and run the shared-library pairing host with an independently
/// compiled XCB client over the adopted client socket.
pub fn run_pairing_xcb() -> Result<(), String> {
    let root = repo_root();
    let case = "pairing-xcb";
    let lib = library_path(&root);
    ensure!(
        lib.is_file(),
        "{case}: {} is missing; build `-p xserver-abi` first",
        lib.display()
    );
    let work = case_dir(&root, case);
    reset_dir(&work);
    fs::copy(&lib, work.join("libxserver.so"))
        .map_err(|error| format!("{case}: install library: {error}"))?;
    let client = work.join("xcb_pairing_client");
    let client_build = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "cc -std=c11 -Wall -Wextra -o '{}' '{}' $(pkg-config --cflags --libs xcb)",
            client.display(),
            root.join("tests/c/xcb_pairing_client.c").display()
        ))
        .current_dir(&work)
        .output()
        .map_err(|error| format!("{case}: compile XCB client: {error}"))?;
    ensure!(
        client_build.status.success(),
        "{case}: XCB client failed to build: {}",
        String::from_utf8_lossy(&client_build.stderr)
    );
    let host = work.join("xsv_pairing_host");
    let host_build = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-I"])
        .arg(root.join("include"))
        .arg(root.join("tests/c/xsv_pairing_host.c"))
        .args(["-L"])
        .arg(&work)
        .args(["-lxserver", "-ldl", "-Wl,-rpath,$ORIGIN", "-o"])
        .arg(&host)
        .current_dir(&root)
        .output()
        .map_err(|error| format!("{case}: compile C host: {error}"))?;
    ensure!(
        host_build.status.success(),
        "{case}: C host failed to build: {}",
        String::from_utf8_lossy(&host_build.stderr)
    );
    let output = Command::new(&host)
        .arg(&client)
        .current_dir(&work)
        .env("LD_LIBRARY_PATH", &work)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", work.join("runtime"))
        .output()
        .map_err(|error| format!("{case}: run host: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{case}: C host failed: {stdout}{stderr}"
    );
    ensure!(
        stdout.contains("PASS pairing-xcb"),
        "{case}: host did not report a pass: {stdout}{stderr}"
    );
    print!("{stdout}");
    Ok(())
}
