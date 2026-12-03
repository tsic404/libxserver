mod harness;
mod tc01;
mod tc02;
mod tc03;
mod tc04;
mod tc05;
mod tc06;
mod tc07;
mod tc08;
mod tc09;
mod tc10;
mod wirebytes;

use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(case) = std::env::args().nth(1) else {
        eprintln!("usage: acceptance TC-01 ... TC-10");
        return ExitCode::FAILURE;
    };
    let result = match case.as_str() {
        "TC-01" => tc01::run(),
        "TC-02" => tc02::run(),
        "TC-03" => tc03::run(),
        "TC-04" => tc04::run(),
        "TC-05" => tc05::run(),
        "TC-06" => tc06::run(),
        "TC-07" => tc07::run(),
        "TC-08" => tc08::run(),
        "TC-09" => tc09::run(),
        "TC-10" => tc10::run(),
        other => {
            eprintln!("unknown case `{other}`");
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => {
            println!("PASS {case}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("FAIL {case}: {message}");
            ExitCode::FAILURE
        }
    }
}
