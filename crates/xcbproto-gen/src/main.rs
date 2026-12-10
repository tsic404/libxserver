use std::process::ExitCode;

use xcbproto_gen::{apply_arguments, generate, Arguments, GenConfig};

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
    if apply_arguments(&mut config, std::env::args().skip(1))? == Arguments::Help {
        println!(
            "usage: xcbproto-gen [--release DIR] [--proto XML] [--extension XML ...|--no-extension]\n\
             \x20      [--selection FILE] [--lock FILE] [--out DIR]"
        );
        return Ok(());
    }
    let report = generate(&config).map_err(|error| error.to_string())?;
    for (name, hash) in report.artifacts {
        println!("{hash}  {name}");
    }
    Ok(())
}
