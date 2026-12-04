#!/usr/bin/env sh
# Executable acceptance carrier for the XFIXES region + DAMAGE 1.1 UAT.
# Builds the exported ABI, compiles the independent C client and host, and
# drives a clipped core fill through notification, repair, and cleanup without
# Wayland or Present.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
exec cargo run --quiet --offline -p acceptance -- xfixes-damage-uat
