#!/usr/bin/env sh
# Executable acceptance carrier for TC-119. Builds the exported ABI, compiles
# the independent RENDER demo host and `x11-app --render-demo`, and drives the
# blue frame, smooth trapezoid edge, read-back agreement, and default-profile
# miss without Wayland.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
exec cargo run --quiet --offline -p acceptance -- render-demo
