#!/usr/bin/env sh
# Executable acceptance carrier for TC-09. Run from anywhere; resolves the
# repository root from this script.
set -eu
cd "$(dirname "$0")/../../.."
exec cargo run --quiet --offline -p acceptance -- TC-09
