#!/usr/bin/env sh
# Shared-library C host + independent XCB client for input_pairing_v2.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
exec cargo run --quiet --offline -p acceptance -- pairing-xcb
