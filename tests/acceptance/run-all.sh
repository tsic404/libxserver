#!/usr/bin/env sh
# Runs the headless suite: G1/G2 framework tests through `cargo test`, then the
# G3 C-host installation carriers.  The real-compositor UAT carriers (TC-34,
# TC-35) need a nested Wayland session and run separately from run-uat.sh.
set -eu
cd "$(dirname "$0")/../.."
cargo build --quiet --offline --workspace
cargo test --offline --workspace
tests/acceptance/run-abi.sh
echo "all headless cases passed"
