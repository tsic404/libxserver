#!/usr/bin/env sh
# Isolated unit tests that need no library, server, socket or host loop.
#
# `tests/c/unit_host_wait.c` supplies every host-X11 wait round itself and
# checks the shipped `example/src/host-wait.h` policy directly; the C host
# carriers under `tests/acceptance/` remain the end-to-end lane.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/unit
cc -std=c11 -Wall -Wextra -Werror -Iexample/src \
    -o target/unit/unit_host_wait tests/c/unit_host_wait.c
exec ./target/unit/unit_host_wait
