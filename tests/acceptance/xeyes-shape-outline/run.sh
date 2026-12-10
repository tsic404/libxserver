#!/usr/bin/env sh
# Executable UAT carrier for TC-70/AC-43: real xeyes with the default SHAPE outline.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/xeyes-shape-outline.sh
