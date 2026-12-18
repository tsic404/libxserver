//! Deterministic server-codec generation for the locked xcb-proto input.

pub mod codegen;
pub mod error;
pub mod lock;
pub mod model;
pub mod xml;

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{GenError, GenResult};

#[derive(Debug, Clone)]
pub struct GenConfig {
    /// Root of the vendored release (`COPYING`, `src/`).
    pub release_dir: PathBuf,
    /// XML input, normally `<release_dir>/src/xproto.xml`.
    pub proto_file: PathBuf,
    /// Separate extension XML inputs, each using the same upstream schema.
    pub extension_files: Vec<PathBuf>,
    pub selection_file: PathBuf,
    pub lock_file: PathBuf,
    pub output_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct GenReport {
    /// Verified lock entries, relative to the release directory.
    pub verified: Vec<String>,
    /// `(file name, sha256)` for every emitted artifact.
    pub artifacts: Vec<(String, String)>,
}

impl GenConfig {
    pub fn from_workspace(root: &Path) -> Self {
        Self {
            release_dir: root.join("vendor/xcb-proto-1.17.0"),
            proto_file: root.join("vendor/xcb-proto-1.17.0/src/xproto.xml"),
            extension_files: vec![
                root.join("extensions/libxserver-test.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/xc_misc.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/shape.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/render.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/xfixes.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/damage.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/xkb.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/ge.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/present.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/randr.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/xinerama.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/shm.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/xinput.xml"),
                root.join("vendor/xcb-proto-1.17.0/src/xtest.xml"),
            ],
            selection_file: root.join("codegen/selection.txt"),
            lock_file: root.join("lock/xcb-proto-1.17.0.sha256"),
            output_dir: root.join("crates/xserver-wire/src/generated"),
        }
    }
}

pub fn generate(config: &GenConfig) -> GenResult<GenReport> {
    let verified = lock::verify_lock(&config.release_dir, &config.lock_file)?;
    let selection = codegen::read_selection(&config.selection_file)?;

    let import_root = config.release_dir.join("src");
    let core = model::load(&config.proto_file, &import_root)
        .map_err(|error| GenError::new(&error.file, error.line, &error.element, error.message))?;

    let mut extensions = Vec::with_capacity(config.extension_files.len());
    for path in &config.extension_files {
        extensions.push(model::load(path, &import_root)?);
    }
    if !selection.extension.is_empty() && extensions.is_empty() {
        return Err(GenError::new(
            &config.selection_file.to_string_lossy(),
            0,
            "selection",
            "extension requests are selected but no extension XML input was provided",
        ));
    }

    let extension_refs = extensions.iter().collect::<Vec<_>>();
    let files = codegen::emit(
        &core,
        &extension_refs,
        &selection,
        &config.proto_file.to_string_lossy(),
    )?;

    let mut artifacts = Vec::new();
    for (name, contents) in files {
        let path = config.output_dir.join(&name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                GenError::new(
                    &path.to_string_lossy(),
                    0,
                    "output",
                    format!("cannot create output: {error}"),
                )
            })?;
        }
        fs::write(&path, contents.as_bytes()).map_err(|error| {
            GenError::new(
                &path.to_string_lossy(),
                0,
                "output",
                format!("cannot write output: {error}"),
            )
        })?;
        artifacts.push((name, lock::sha256_hex(contents.as_bytes())));
    }
    artifacts.sort();
    Ok(GenReport {
        verified,
        artifacts,
    })
}

/// Outcome of parsing the generator's arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arguments {
    /// All arguments were applied; the caller runs generation.
    Run,
    /// `--help` was requested; the caller prints usage and stops.
    Help,
}

/// Apply command-line arguments to a workspace-derived configuration.
///
/// Pure over the supplied iterator: the binary passes `std::env::args`, and
/// unit tests pass literal vectors. A rejected argument names itself so the
/// build script can point at the offending flag.
pub fn apply_arguments<I>(config: &mut GenConfig, arguments: I) -> Result<Arguments, String>
where
    I: Iterator<Item = String>,
{
    let mut args = arguments;
    while let Some(argument) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("missing value for `{argument}`"))
        };
        match argument.as_str() {
            "--release" => config.release_dir = PathBuf::from(value()?),
            "--proto" => config.proto_file = PathBuf::from(value()?),
            "--extension" => config.extension_files.push(PathBuf::from(value()?)),
            "--no-extension" => config.extension_files.clear(),
            "--selection" => config.selection_file = PathBuf::from(value()?),
            "--lock" => config.lock_file = PathBuf::from(value()?),
            "--out" => config.output_dir = PathBuf::from(value()?),
            "--help" | "-h" => return Ok(Arguments::Help),
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    Ok(Arguments::Run)
}
