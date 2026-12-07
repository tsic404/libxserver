#!/usr/bin/env sh
# Executable acceptance carrier for host window operations (C-167, AC-173,
# TC-280).  Builds the exported ABI, compiles the shipped example/src/host-xwm.c
# module into a headless host, and drives one real X11 client through host
# resize, ICCCM WM_DELETE_WINDOW close and normal retirement without Wayland.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
exec cargo run --quiet --offline -p acceptance -- host-window-operations
