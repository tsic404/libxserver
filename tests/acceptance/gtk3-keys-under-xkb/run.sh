#!/usr/bin/env sh
# Executable UAT carrier for TC-161/AC-97 GTK3 X11 probe negotiation, keys, frame and retirement with only xkb.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/gtk3-keys-under-xkb.sh
