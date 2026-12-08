#!/usr/bin/env sh
# Runs the G3 headless C-host acceptance carriers.  Each carrier installs the
# built libxserver.so into a clean directory, compiles tests/c/xsv_host.c
# against the public header, and runs one scenario without a Wayland session.
set -eu
cd "$(dirname "$0")/../.."
cargo build --quiet --offline -p xserver-abi
for script in tests/acceptance/TC-2[0-9]/run.sh tests/acceptance/TC-3[0-3]/run.sh \
    tests/acceptance/TC-52/run.sh tests/acceptance/TC-78/run.sh \
    tests/acceptance/TC-119/run.sh tests/acceptance/xfixes-damage-uat/run.sh \
    tests/acceptance/host-window-operations/run.sh \
    tests/acceptance/xsettings-owner/run.sh; do
    echo "== $script =="
    "$script"
done
echo "all C-host acceptance cases passed"
