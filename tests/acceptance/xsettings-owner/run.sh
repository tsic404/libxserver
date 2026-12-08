#!/usr/bin/env sh
# Executable acceptance carrier for the host XSettings service (C-166, AC-170,
# TC-275).  Builds the exported ABI, compiles the shipped host-x11 and
# host-xsettings modules into a headless host, and drives an independent X11
# client through owner resolution, the settings property, window None and owner
# retirement without Wayland.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
exec cargo run --quiet --offline -p acceptance -- xsettings-owner
