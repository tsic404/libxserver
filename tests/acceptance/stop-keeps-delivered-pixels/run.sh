#!/usr/bin/env sh
# Executable acceptance carrier for TC-25.  Builds the exported ABI, links the
# C host independently, and runs it without a Wayland session.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
exec cargo run --quiet --offline -p acceptance -- stop-keeps-delivered-pixels
