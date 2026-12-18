use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use xcbproto_gen::lock::sha256_hex;
use xcbproto_gen::{generate, GenConfig};

use crate::ensure;
use crate::harness::{copy_tree, list_files, names, read, repo_root, reset_dir, write};

pub fn run() -> Result<(), String> {
    let root = repo_root();
    let work = root.join("target/acceptance/regeneration");
    reset_dir(&work);

    let a = work.join("a");
    let b = work.join("b");
    let a_config = prepare_inputs(&root, &a)?;
    let b_config = prepare_inputs(&root, &b)?;

    verify_lock_entries(&a_config.release_dir, &a_config.lock_file)?;
    let before = input_hashes(&a_config.release_dir);

    let a_report = generate(&a_config).map_err(|error| format!("generation A failed: {error}"))?;
    let b_report = generate(&b_config).map_err(|error| format!("generation B failed: {error}"))?;
    ensure!(
        a_report.verified == b_report.verified,
        "verified lock inputs differ between clean locations"
    );

    let after = input_hashes(&a_config.release_dir);
    ensure!(before == after, "generation modified its verified inputs");

    crate::harness::assert_file_sets_equal(&a_config.output_dir, &b_config.output_dir);

    let checked_in = root.join("crates/xserver-wire/src/generated");
    crate::harness::assert_file_sets_equal(&a_config.output_dir, &checked_in);

    // The extension file is a separate input: changing it changes only the
    // extension and dispatch artifacts, never the core codecs.
    let c = work.join("c");
    copy_tree(&a, &c);
    let extension_path = c.join("extensions/libxserver-test.xml");
    let original_extension = read(&extension_path);
    write(
        &extension_path,
        &original_extension.replace("opcode=\"1\"", "opcode=\"2\""),
    );
    let c_config = config_for(&c);
    generate(&c_config).map_err(|error| format!("generation C failed: {error}"))?;
    ensure!(
        fs::read(a_config.output_dir.join("core.rs")).unwrap()
            == fs::read(c_config.output_dir.join("core.rs")).unwrap(),
        "changing the extension input changed the core codec"
    );
    ensure!(
        fs::read(a_config.output_dir.join("extension.rs")).unwrap()
            != fs::read(c_config.output_dir.join("extension.rs")).unwrap(),
        "changing the extension input did not change the extension codec"
    );

    // An extension selection without a separate extension input must fail.
    let mut missing_extension = a_config.clone();
    missing_extension.extension_files.clear();
    let error = generate(&missing_extension).expect_err("missing extension input must fail");
    ensure!(
        error.to_string().contains("no extension XML"),
        "missing extension error did not name the separate input: {error}"
    );

    // Tampering with a locked input is detected before any artifact is written.
    let tampered_out = work.join("tampered-out");
    let proto = a_config.proto_file.clone();
    let mut bytes = fs::read(&proto).map_err(|error| error.to_string())?;
    bytes.extend_from_slice(b"\n");
    fs::write(&proto, bytes).map_err(|error| error.to_string())?;
    let mut tampered = a_config.clone();
    tampered.output_dir = tampered_out.clone();
    let error = generate(&tampered).expect_err("tampered input must fail");
    let message = error.to_string();
    ensure!(
        message.contains("sha256 mismatch"),
        "tamper error lacks hash mismatch: {message}"
    );
    ensure!(
        message.contains("xproto.xml"),
        "tamper error lacks the file name: {message}"
    );
    ensure!(!tampered_out.exists(), "failed generation wrote artifacts");

    assert_no_prohibited_dependencies(&root)?;
    assert_sources_have_no_network(&root)?;

    println!(
        "TC-01 artifacts={:?} verified_inputs={} tamper=detected",
        names(&a_config.output_dir),
        a_report.verified.len()
    );
    Ok(())
}

fn prepare_inputs(root: &Path, base: &Path) -> Result<GenConfig, String> {
    reset_dir(base);
    copy_tree(
        &root.join("vendor/xcb-proto-1.17.0"),
        &base.join("vendor/xcb-proto-1.17.0"),
    );
    copy_tree(&root.join("extensions"), &base.join("extensions"));
    fs::create_dir_all(base.join("lock")).map_err(|error| error.to_string())?;
    fs::copy(
        root.join("lock/xcb-proto-1.17.0.sha256"),
        base.join("lock/xcb-proto-1.17.0.sha256"),
    )
    .map_err(|error| format!("copy lock: {error}"))?;
    fs::copy(
        root.join("codegen/selection.txt"),
        base.join("selection.txt"),
    )
    .map_err(|error| format!("copy selection: {error}"))?;
    Ok(config_for(base))
}

fn config_for(base: &Path) -> GenConfig {
    GenConfig {
        release_dir: base.join("vendor/xcb-proto-1.17.0"),
        proto_file: base.join("vendor/xcb-proto-1.17.0/src/xproto.xml"),
        extension_files: vec![
            base.join("extensions/libxserver-test.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/xc_misc.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/shape.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/render.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/xfixes.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/damage.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/xkb.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/ge.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/present.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/randr.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/xinerama.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/shm.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/xinput.xml"),
            base.join("vendor/xcb-proto-1.17.0/src/xtest.xml"),
        ],
        selection_file: base.join("selection.txt"),
        lock_file: base.join("lock/xcb-proto-1.17.0.sha256"),
        output_dir: base.join("generated"),
    }
}

fn verify_lock_entries(release: &Path, lock: &Path) -> Result<(), String> {
    let text = read(lock);
    let mut entries = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(expected), Some(relative), None) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("malformed lock line `{line}`"));
        };
        let bytes = fs::read(release.join(relative)).map_err(|error| error.to_string())?;
        ensure!(
            sha256_hex(&bytes) == expected,
            "lock mismatch for `{relative}`"
        );
        entries += 1;
    }
    ensure!(entries > 0, "lock has no entries");
    Ok(())
}

fn input_hashes(release: &Path) -> Vec<(PathBuf, String)> {
    list_files(release)
        .into_iter()
        .map(|path| {
            let bytes = fs::read(&path).expect("read input");
            (path, sha256_hex(&bytes))
        })
        .collect()
}

fn assert_no_prohibited_dependencies(root: &Path) -> Result<(), String> {
    let lock = read(&root.join("Cargo.lock"));
    let packages = lock
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("name = \"")
                .and_then(|rest| rest.strip_suffix('"'))
                .map(str::to_owned)
        })
        .collect::<BTreeSet<_>>();
    let expected = [
        "acceptance",
        "xcbproto-gen",
        "xserver-abi",
        "xserver-core",
        "xserver-wire",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<BTreeSet<_>>();
    ensure!(
        packages == expected,
        "workspace pulls external packages, so an X11/Wayland dependency cannot be excluded: {packages:?}"
    );

    for directory in ["crates", "vendor", "extensions", "codegen", "tests"] {
        for path in list_files(&root.join(directory)) {
            ensure!(
                path.file_name().and_then(|name| name.to_str()) != Some("build.rs"),
                "unexpected build script {}",
                path.display()
            );
        }
    }

    if let Ok(output) = Command::new("ldd").arg("/proc/self/exe").output() {
        let text = String::from_utf8_lossy(&output.stdout);
        for forbidden in ["libxcb", "libX11", "libwayland", "libXorg"] {
            ensure!(
                !text.contains(forbidden),
                "runtime links {forbidden}: {text}"
            );
        }
    }
    Ok(())
}

fn assert_sources_have_no_network(root: &Path) -> Result<(), String> {
    for path in list_files(&root.join("crates/xcbproto-gen/src")) {
        let text = read(&path);
        for forbidden in ["std::net", "TcpStream", "UdpSocket", "curl", "wget"] {
            ensure!(
                !text.contains(forbidden),
                "generator source {} contains network access `{forbidden}`",
                path.display()
            );
        }
    }
    Ok(())
}
