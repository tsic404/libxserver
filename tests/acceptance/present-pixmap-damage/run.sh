#!/usr/bin/env sh
# Executable UAT carrier for TC-185/AC-112: Present with pixmap DAMAGE and a held frame.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/present-pixmap-damage.sh
