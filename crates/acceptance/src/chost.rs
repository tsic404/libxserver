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

/// Fixed public header baseline used to build the old host and its symbol names.
const OLD_HOST_PUBLIC_HEADER_REVISION: &str = "17d1c5f08cb2a0b1e555bad6301f36a24a400f2c";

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
    check_host_input_symbols(&root, case)?;
    let baseline_include = work.join("baseline-include");
    fs::create_dir_all(&baseline_include)
        .map_err(|error| format!("{case}: create baseline include dir: {error}"))?;
    extract_baseline_header(&root, &baseline_include.join("libxserver.h"), case)?;
    let old_compat_host = candidate_dir.join("host_input_compat_old");
    compile_host_input_compat(
        &root,
        &candidate_dir,
        &baseline_include,
        &old_compat_host,
        "xsv_submit_x05_input_v2",
        "xsv_set_x05_keymap_v2",
        case,
        "old-header",
    )?;
    let new_compat_host = candidate_dir.join("host_input_compat_new");
    compile_host_input_compat(
        &root,
        &candidate_dir,
        &root.join("include"),
        &new_compat_host,
        "xsv_submit_host_input_v2",
        "xsv_set_host_keymap_v2",
        case,
        "rebuilt",
    )?;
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
    let candidate_library = candidate_dir.join("libxserver.so");
    let old_compat_output = Command::new(&old_compat_host)
        .arg(&candidate_library)
        .current_dir(&candidate_dir)
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", work.join("runtime"))
        .output()
        .map_err(|error| format!("{case}: run old-header compatibility host: {error}"))?;
    let old_stdout = String::from_utf8_lossy(&old_compat_output.stdout);
    let old_stderr = String::from_utf8_lossy(&old_compat_output.stderr);
    ensure!(
        old_compat_output.status.success(),
        "{case}: old-header compatibility host failed: {old_stdout}{old_stderr}"
    );
    for expected in [
        "resolve=xsv_submit_x05_input_v2:missing,xsv_set_x05_keymap_v2:missing",
        "host_input_capability=UNSUPPORTED reason=symbol",
        "ready=none",
        "PASS host-input-symbol-compat unsupported",
    ] {
        ensure!(
            old_stdout.contains(expected),
            "{case}: old-header host output missing `{expected}`: {old_stdout}{old_stderr}"
        );
    }
    ensure!(
        !old_stdout.contains("ready=xi2_modern") && !old_stdout.contains("stage=resolved"),
        "{case}: old-header host published xi2_modern or resolved retired symbols: {old_stdout}"
    );
    print!("{old_stdout}");

    let new_compat_output = Command::new(&new_compat_host)
        .arg(&candidate_library)
        .current_dir(&candidate_dir)
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", work.join("runtime"))
        .output()
        .map_err(|error| format!("{case}: run rebuilt compatibility host: {error}"))?;
    let new_stdout = String::from_utf8_lossy(&new_compat_output.stdout);
    let new_stderr = String::from_utf8_lossy(&new_compat_output.stderr);
    ensure!(
        new_compat_output.status.success(),
        "{case}: rebuilt compatibility host failed: {new_stdout}{new_stderr}"
    );
    let new_lines: Vec<&str> = new_stdout.lines().collect();
    let mut stage_cursor = 0usize;
    for expected in [
        "resolve=xsv_submit_host_input_v2:present,xsv_set_host_keymap_v2:present",
        "stage=resolved",
        "stage=admission",
        "stage=keymap",
        "stage=seat",
        "stage=slave-granted",
    ] {
        let Some(offset) = new_lines[stage_cursor..]
            .iter()
            .position(|line| *line == expected)
        else {
            return Err(format!(
                "{case}: rebuilt host output missing `{expected}` in order: {new_stdout}{new_stderr}"
            ));
        };
        stage_cursor += offset + 1;
    }
    let ready_lines: Vec<usize> = new_lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| (*line == "ready=xi2_modern").then_some(index))
        .collect();
    ensure!(
        ready_lines.len() == 1,
        "{case}: rebuilt host reported ready=xi2_modern {} times, want once: {new_stdout}{new_stderr}",
        ready_lines.len()
    );
    let ready_index = ready_lines[0];
    ensure!(
        ready_index >= stage_cursor,
        "{case}: rebuilt host reported ready=xi2_modern before all prerequisite stages: {new_stdout}{new_stderr}"
    );
    ensure!(
        new_lines[ready_index + 1..]
            .iter()
            .any(|line| *line == "PASS host-input-symbol-compat xi2_modern"),
        "{case}: rebuilt host did not pass after ready=xi2_modern: {new_stdout}{new_stderr}"
    );
    print!("{new_stdout}");
    write_host_input_evidence(
        &root,
        &candidate_dir,
        &baseline_include,
        &old_stdout,
        &new_stdout,
        case,
    )?;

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

fn write_host_input_evidence(
    root: &Path,
    candidate_dir: &Path,
    baseline_include: &Path,
    old_stdout: &str,
    new_stdout: &str,
    case: &str,
) -> Result<(), String> {
    let public_include = candidate_dir.join("public-include");
    fs::create_dir_all(&public_include)
        .map_err(|error| format!("{case}: create candidate header dir: {error}"))?;
    let candidate_header = public_include.join("libxserver.h");
    fs::copy(root.join("include/libxserver.h"), &candidate_header)
        .map_err(|error| format!("{case}: retain candidate header: {error}"))?;
    let candidate_library = candidate_dir.join("libxserver.so");
    let exports = Command::new("nm")
        .args(["-D", "--defined-only"])
        .arg(&candidate_library)
        .output()
        .map_err(|error| format!("{case}: capture export table: {error}"))?;
    ensure!(
        exports.status.success(),
        "{case}: export table capture failed"
    );
    let exports_path = candidate_dir.join("exports.txt");
    fs::write(&exports_path, &exports.stdout)
        .map_err(|error| format!("{case}: write export table: {error}"))?;
    let baseline_header = baseline_include.join("libxserver.h");
    let evidence = format!(
        "baseline_revision={OLD_HOST_PUBLIC_HEADER_REVISION}\n\
         baseline_header={}\n\
         candidate_header={}\n\
         candidate_library={}\n\
         export_table={}\n\
         old_host_source={}\n\
         old_host_output:\n{old_stdout}\
         rebuilt_host_output:\n{new_stdout}",
        baseline_header.display(),
        candidate_header.display(),
        candidate_library.display(),
        exports_path.display(),
        root.join("tests/c/host_input_symbol_compat.c").display(),
    );
    let evidence_path = candidate_dir.join("host-input-compat.txt");
    fs::write(&evidence_path, evidence)
        .map_err(|error| format!("{case}: write host input evidence: {error}"))?;
    println!("HOST_INPUT_BASELINE {OLD_HOST_PUBLIC_HEADER_REVISION}");
    println!(
        "HOST_INPUT_CANDIDATE_LIBRARY {}",
        candidate_library.display()
    );
    println!("HOST_INPUT_EVIDENCE {}", evidence_path.display());
    Ok(())
}

fn extract_baseline_header(root: &Path, dest: &Path, case: &str) -> Result<(), String> {
    ensure_old_host_public_header_revision(root, case)?;
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "show",
            &format!("{OLD_HOST_PUBLIC_HEADER_REVISION}:include/libxserver.h"),
        ])
        .output()
        .map_err(|error| format!("{case}: git show baseline header: {error}"))?;
    ensure!(
        output.status.success(),
        "{case}: git show baseline header failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let header = String::from_utf8_lossy(&output.stdout);
    ensure!(
        header.contains("xsv_submit_x05_input_v2") && header.contains("xsv_set_x05_keymap_v2"),
        "{case}: baseline header does not contain the retired host input symbols"
    );
    fs::write(dest, &output.stdout)
        .map_err(|error| format!("{case}: write baseline header {}: {error}", dest.display()))
}

fn ensure_old_host_public_header_revision(root: &Path, case: &str) -> Result<(), String> {
    let present = |root: &Path| -> Result<bool, String> {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "cat-file",
                "-e",
                &format!("{OLD_HOST_PUBLIC_HEADER_REVISION}^{{commit}}"),
            ])
            .status()
            .map(|status| status.success())
            .map_err(|error| format!("{case}: check baseline revision: {error}"))
    };
    if present(root)? {
        return Ok(());
    }
    // Shallow CI checkouts do not carry the fixed baseline commit, so fetch it
    // before extracting the public header used to build the old host.
    let _ = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "fetch",
            "--no-tags",
            "--depth=1",
            "origin",
            OLD_HOST_PUBLIC_HEADER_REVISION,
        ])
        .output();
    if present(root)? {
        return Ok(());
    }
    let fetch = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["fetch", "--no-tags", "--depth=2", "origin", "master"])
        .output()
        .map_err(|error| format!("{case}: fetch baseline revision: {error}"))?;
    ensure!(
        fetch.status.success() && present(root)?,
        "{case}: cannot fetch baseline revision {OLD_HOST_PUBLIC_HEADER_REVISION}: {}",
        String::from_utf8_lossy(&fetch.stderr)
    );
    Ok(())
}

fn compile_host_input_compat(
    root: &Path,
    candidate_dir: &Path,
    include: &Path,
    output: &Path,
    submit_symbol: &str,
    keymap_symbol: &str,
    case: &str,
    label: &str,
) -> Result<(), String> {
    let build = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-I"])
        .arg(include)
        .arg(root.join("tests/c/host_input_symbol_compat.c"))
        .arg(format!("-DHOST_INPUT_SUBMIT_SYMBOL=\"{submit_symbol}\""))
        .arg(format!("-DHOST_INPUT_KEYMAP_SYMBOL=\"{keymap_symbol}\""))
        .arg("-L")
        .arg(candidate_dir)
        .args(["-lxserver", "-ldl", "-Wl,-rpath,$ORIGIN", "-o"])
        .arg(output)
        .current_dir(root)
        .output()
        .map_err(|error| format!("{case}: compile {label} host: {error}"))?;
    ensure!(
        build.status.success(),
        "{case}: {label} host failed to build: {}",
        String::from_utf8_lossy(&build.stderr)
    );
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
