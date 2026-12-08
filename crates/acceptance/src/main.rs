//! G3 C-host acceptance driver. One scenario per invocation; the carrier
//! scripts in `tests/acceptance/TC-2*/` and `TC-3*/` call this binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(case) = std::env::args().nth(1) else {
        eprintln!(
            "usage: acceptance TC-20 ... TC-33|TC-52|TC-78|TC-119|xfixes-damage-uat|\
host-window-operations|xsettings-owner"
        );
        return ExitCode::FAILURE;
    };
    let result = match case.as_str() {
        "TC-20" | "TC-21" | "TC-22" | "TC-23" | "TC-24" | "TC-25" | "TC-26" | "TC-27" | "TC-28"
        | "TC-29" | "TC-30" | "TC-31" | "TC-32" | "TC-33" | "TC-52" => acceptance::chost::tc(&case),
        "TC-78" => acceptance::chost::run_shape_demo(),
        "TC-119" => acceptance::chost::run_render_demo(),
        "xfixes-damage-uat" => acceptance::xfixes_damage_uat::run(),
        "host-window-operations" => acceptance::host_window_operations::run(),
        "xsettings-owner" => acceptance::host_xsettings::run(),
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
