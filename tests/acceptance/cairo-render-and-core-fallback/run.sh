#!/usr/bin/env sh
# Executable UAT carrier for TC-226/TC-227 cairo RENDER/SHM comparison and core PutImage fallback.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/cairo-render-and-core-fallback.sh
