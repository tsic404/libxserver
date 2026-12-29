#!/usr/bin/env sh
# Real-compositor carrier for host window operations (C-167): the example
# compositor nested under weston resizes and closes a real X11 client through
# its own window chrome.  Needs the weston/wlroots development environment.
set -eu
cd "$(dirname "$0")/../../.."
cargo build --quiet --offline -p xserver-abi
make -s -C example check-deps xsv-compositor native-app x11-app input-driver ppm-check
example/uat/host-window-operations.sh
exec example/uat/host-chrome-reachability.sh
