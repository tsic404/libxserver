//! Build and run the headless C host against the exported ABI (G3).
//!
//! The library and host are installed into a clean per-case directory; the
//! host is compiled independently against `include/libxserver.h` and linked
//! with `-lxserver`.  No Wayland session is involved (AC-12).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ensure;
use crate::harness::{repo_root, reset_dir};

/// Fixed previous ABI v2 revision used to build the real old library and
/// compile the old-header host.
const LEGACY_V2_REVISION: &str = "676c577b6e0086c5ec4df98e546cc0c12c2fbb9a";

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
    let legacy_source = work.join("legacy-src");
    fs::create_dir_all(&legacy_source)
        .map_err(|error| format!("{case}: create legacy source dir: {error}"))?;
    extract_legacy_source(&root, &legacy_source)?;
    let legacy_lib = build_legacy_library(&legacy_source)?;
    let legacy_include = legacy_source.join("include");
    let legacy_dir = work.join("legacy");
    let candidate_dir = work.join("candidate");
    fs::create_dir_all(&legacy_dir)
        .map_err(|error| format!("{case}: create legacy dir: {error}"))?;
    fs::create_dir_all(&candidate_dir)
        .map_err(|error| format!("{case}: create candidate dir: {error}"))?;
    fs::copy(&legacy_lib, legacy_dir.join("libxserver.so"))
        .map_err(|error| format!("{case}: install legacy library: {error}"))?;
    fs::copy(&lib, candidate_dir.join("libxserver.so"))
        .map_err(|error| format!("{case}: install candidate library: {error}"))?;
    for dir in [&legacy_dir, &candidate_dir] {
        let legacy_host = dir.join("legacy_v2_host");
        let build = Command::new("cc")
            .args(["-std=c11", "-Wall", "-Wextra", "-I"])
            .arg(&legacy_include)
            .arg(root.join("tests/c/legacy_v2_host.c"))
            .arg("-L")
            .arg(dir)
            .args(["-lxserver", "-ldl", "-Wl,-rpath,$ORIGIN", "-o"])
            .arg(&legacy_host)
            .current_dir(&root)
            .output()
            .map_err(|error| format!("{case}: compile legacy host: {error}"))?;
        ensure!(
            build.status.success(),
            "{case}: legacy host failed to build: {}",
            String::from_utf8_lossy(&build.stderr)
        );
    }
    for (dir, expectation, label) in [
        (&legacy_dir, "absent", "old library"),
        (&candidate_dir, "present", "candidate library"),
    ] {
        let legacy_host = dir.join("legacy_v2_host");
        let output = Command::new(&legacy_host)
            .arg(&client)
            .arg(dir.join("libxserver.so"))
            .arg(expectation)
            .current_dir(dir)
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env("XDG_RUNTIME_DIR", work.join("runtime"))
            .output()
            .map_err(|error| format!("{case}: run legacy host on {label}: {error}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        ensure!(
            output.status.success(),
            "{case}: legacy v2 entry failed on {label}: {stdout}{stderr}"
        );
        ensure!(
            stdout.contains(&format!("PASS legacy-v2-host {expectation}")),
            "{case}: legacy host did not report a pass on {label}: {stdout}{stderr}"
        );
        print!("{stdout}");
    }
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

fn extract_legacy_source(root: &Path, dest: &Path) -> Result<(), String> {
    let case = "pairing-xcb";
    ensure_legacy_revision(root)?;
    let mut git = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["archive", LEGACY_V2_REVISION])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{case}: git archive: {error}"))?;
    let stdout = git
        .stdout
        .take()
        .ok_or_else(|| format!("{case}: git archive produced no stdout"))?;
    let tar_status = Command::new("tar")
        .arg("-x")
        .arg("-C")
        .arg(dest)
        .stdin(Stdio::from(stdout))
        .status()
        .map_err(|error| format!("{case}: tar extract: {error}"))?;
    let git_status = git
        .wait()
        .map_err(|error| format!("{case}: wait git archive: {error}"))?;
    ensure!(
        git_status.success(),
        "{case}: git archive {LEGACY_V2_REVISION} failed"
    );
    ensure!(tar_status.success(), "{case}: tar extract failed");
    Ok(())
}

fn ensure_legacy_revision(root: &Path) -> Result<(), String> {
    let case = "pairing-xcb";
    let present = |root: &Path| -> Result<bool, String> {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "cat-file",
                "-e",
                &format!("{LEGACY_V2_REVISION}^{{commit}}"),
            ])
            .status()
            .map(|status| status.success())
            .map_err(|error| format!("{case}: check legacy revision: {error}"))
    };
    if present(root)? {
        return Ok(());
    }
    // Shallow CI checkouts do not carry the fixed previous revision, so fetch
    // it (or the branch that contains it) before archiving the old tree.
    let _ = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "fetch",
            "--no-tags",
            "--depth=1",
            "origin",
            LEGACY_V2_REVISION,
        ])
        .output();
    if present(root)? {
        return Ok(());
    }
    let fetch = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "fetch",
            "--no-tags",
            "--depth=2",
            "origin",
            "multica/TSI-5336",
        ])
        .output()
        .map_err(|error| format!("{case}: fetch legacy revision: {error}"))?;
    ensure!(
        fetch.status.success() && present(root)?,
        "{case}: cannot fetch fixed legacy revision {LEGACY_V2_REVISION}: {}",
        String::from_utf8_lossy(&fetch.stderr)
    );
    Ok(())
}

fn build_legacy_library(source: &Path) -> Result<PathBuf, String> {
    let case = "pairing-xcb";
    let target = source.join("target");
    let build = Command::new("cargo")
        .args(["build", "--offline", "--locked", "-p", "xserver-abi"])
        .current_dir(source)
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .map_err(|error| format!("{case}: build legacy library: {error}"))?;
    ensure!(
        build.status.success(),
        "{case}: legacy library build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let lib = target.join("debug/libxserver.so");
    ensure!(
        lib.is_file(),
        "{case}: legacy build did not produce {}",
        lib.display()
    );
    Ok(lib)
}
