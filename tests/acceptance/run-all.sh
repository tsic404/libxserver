#!/usr/bin/env sh
# Runs the headless suite: the in-process unit tests, then the carriers marked
# `#[ignore = "integration: ..."]` (real SysV shared memory, the independent
# pixman oracle process, the C host over the installed library and a real XCB
# client), then the headless C-host installation carriers.  The real-compositor UAT
# carriers (TC-34, TC-35) need a nested Wayland session and run separately from
# run-uat.sh.  Every stage must pass before the final line prints.
set -eu
cd "$(dirname "$0")/../.."
cargo build --quiet --offline --workspace
cargo test --offline --workspace
tests/unit/run.sh
cargo test --offline --workspace -- --ignored
tests/acceptance/run-abi.sh
echo "all headless cases passed"
