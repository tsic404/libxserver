#!/usr/bin/env sh
# Executable acceptance carrier for TC-78. Builds the exported ABI, compiles
# the independent C demo host and `x11-app --shape-demo`, and drives the SHAPE
# mask, frame, pointer-routing, and retirement trace without Wayland.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
exec cargo run --quiet --offline -p acceptance -- shape-demo
