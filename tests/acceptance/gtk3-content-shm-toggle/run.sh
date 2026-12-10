#!/usr/bin/env sh
# Executable UAT carrier for TC-225/AC-135 GTK3 content preserved with and without MIT-SHM.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/gtk3-content-shm-toggle.sh
