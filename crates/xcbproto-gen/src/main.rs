use std::path::PathBuf;
use std::process::ExitCode;

use xcbproto_gen::{generate, GenConfig};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("xcbproto-gen: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut config =
        GenConfig::from_workspace(&std::env::current_dir().map_err(|error| error.to_string())?);
    let mut args = std::env::args().skip(1);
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
            "--help" | "-h" => {
                println!(
                    "usage: xcbproto-gen [--release DIR] [--proto XML] [--extension XML ...|--no-extension]\n\
                     \x20      [--selection FILE] [--lock FILE] [--out DIR]"
                );
                return Ok(());
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    let report = generate(&config).map_err(|error| error.to_string())?;
    for (name, hash) in report.artifacts {
        println!("{hash}  {name}");
    }
    Ok(())
}
