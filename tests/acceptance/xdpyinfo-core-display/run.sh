#!/usr/bin/env sh
# Executable UAT carrier for TC-264/AC-160 unmodified xdpyinfo and root
# QueryBestSize on a core-only 1024x768 screen.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/xdpyinfo-core-display.sh
