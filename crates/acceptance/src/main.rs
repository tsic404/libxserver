//! Headless C-host acceptance driver. One scenario per invocation; each carrier
//! script under `tests/acceptance/<scenario>/` calls this binary with its own
//! scenario name.

use std::process::ExitCode;

const C_HOST_SCENARIOS: [&str; 15] = [
    "core-session",
    "abi-entry-points",
    "bounded-dispatch",
    "event-buffer-limits",
    "exact-capacity-frame",
    "stop-keeps-delivered-pixels",
    "fatal-teardown",
    "replacement-surface-tokens",
    "frame-format-and-damage",
    "stacking-and-grab-routing",
    "popup-retirement-revert",
    "full-queue-deactivation",
    "deactivation-period-isolation",
    "bounded-resources",
    "extension-selection",
];

fn main() -> ExitCode {
    let Some(case) = std::env::args().nth(1) else {
        eprintln!(
            "usage: acceptance <scenario>\n  C host: {}\n  demos: shape-demo|render-demo\n  \
             fixed: xfixes-damage-uat|host-window-operations|xsettings-owner|pairing-xcb",
            C_HOST_SCENARIOS.join("|")
        );
        return ExitCode::FAILURE;
    };
    let result = if C_HOST_SCENARIOS.contains(&case.as_str()) {
        acceptance::chost::scenario(&case)
    } else {
        match case.as_str() {
            "shape-demo" => acceptance::chost::run_shape_demo(),
            "render-demo" => acceptance::chost::run_render_demo(),
            "pairing-xcb" => acceptance::chost::run_pairing_xcb(),
            "xfixes-damage-uat" => acceptance::xfixes_damage_uat::run(),
            "host-window-operations" => acceptance::host_window_operations::run(),
            "xsettings-owner" => acceptance::host_xsettings::run(),
            other => {
                eprintln!("unknown case `{other}`");
                return ExitCode::FAILURE;
            }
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
