#!/usr/bin/env sh
# Executable UAT carrier for TC-205/AC-124 GTK3 probe over the RANDR read path.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/gtk3-randr-read-path.sh
