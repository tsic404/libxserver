#!/usr/bin/env sh
# Executable UAT carrier for TC-35: delayed presentation, lease reclamation and
# reconnection in the same real compositor example.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/delayed-presentation-recovery.sh
