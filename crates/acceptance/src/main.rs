mod chost;
mod harness;
mod session;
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
mod tc11;
mod tc12;
mod tc13;
mod tc14;
mod tc15;
mod tc16;
mod tc17;
mod tc18;
mod tc19;
mod tc20;
mod tc21;
mod tc22;
mod tc23;
mod tc24;
mod tc25;
mod tc26;
mod tc27;
mod tc28;
mod tc29;
mod tc30;
mod tc31;
mod tc32;
mod tc33;
mod wirebytes;

use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(case) = std::env::args().nth(1) else {
        eprintln!("usage: acceptance TC-01 ... TC-33");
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
        "TC-11" => tc11::run(),
        "TC-12" => tc12::run(),
        "TC-13" => tc13::run(),
        "TC-14" => tc14::run(),
        "TC-15" => tc15::run(),
        "TC-16" => tc16::run(),
        "TC-17" => tc17::run(),
        "TC-18" => tc18::run(),
        "TC-19" => tc19::run(),
        "TC-20" => tc20::run(),
        "TC-21" => tc21::run(),
        "TC-22" => tc22::run(),
        "TC-23" => tc23::run(),
        "TC-24" => tc24::run(),
        "TC-25" => tc25::run(),
        "TC-26" => tc26::run(),
        "TC-27" => tc27::run(),
        "TC-28" => tc28::run(),
        "TC-29" => tc29::run(),
        "TC-30" => tc30::run(),
        "TC-31" => tc31::run(),
        "TC-32" => tc32::run(),
        "TC-33" => tc33::run(),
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
