#!/usr/bin/env sh
# Executable UAT carrier for TC-34: a real compositor (example/) embeds the
# built libxserver.so and runs a native Wayland client plus an X11 client in
# the same scene inside a clean nested session.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/native-and-x11-scene.sh
