#!/usr/bin/env sh
# Executable UAT carrier for TC-148/AC-88 native libX11 XKB discovery on the
# xkb-only profile.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
exec example/uat/xkb-discovery-native-client.sh
