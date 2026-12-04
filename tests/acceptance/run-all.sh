#!/usr/bin/env sh
# Runs every headless acceptance case in order.  The real-compositor UAT
# carriers (TC-34, TC-35) need a nested Wayland session and run separately from
# tests/acceptance/run-uat.sh.
set -eu
cd "$(dirname "$0")/../.."
cargo build --quiet --offline --workspace
for script in tests/acceptance/TC-*/run.sh; do
    case "$script" in
    *TC-34*|*TC-35*) continue ;;
    esac
    echo "== $script =="
    "$script"
done
echo "all acceptance cases passed"
