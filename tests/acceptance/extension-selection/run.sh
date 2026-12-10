#!/usr/bin/env sh
# Executable acceptance carrier for TC-52. Builds the exported ABI, links the
# C host independently, and selects both extension profiles without Wayland.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
exec cargo run --quiet --offline -p acceptance -- extension-selection
