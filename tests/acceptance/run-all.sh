#!/usr/bin/env sh
# Runs every G1 executable acceptance case in order.
set -eu
cd "$(dirname "$0")/../.."
cargo build --quiet --offline --workspace
for script in tests/acceptance/TC-*/run.sh; do
    echo "== $script =="
    "$script"
done
echo "all acceptance cases passed"
