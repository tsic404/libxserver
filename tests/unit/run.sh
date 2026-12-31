#!/usr/bin/env sh
# Isolated unit tests that need no library, server, socket or host loop.
#
# `tests/c/unit_host_wait.c` exercises the shipped `example/src/host-wait.h`
# wait policy; `unit_host_display.c` covers the logical-display host policy
# (`host-display.h`); `unit_host_control.c` covers control-FIFO ownership
# (`host-control.h`); `unit_host_chrome.c` covers chrome placement near output
# edges (`host-chrome.h`); `unit_host_x11.c` includes the shipped host-X11
# connection and drives its reply framing over a socketpair.  The C host
# carriers under `tests/acceptance/` remain the end-to-end lane.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/unit
cc -std=c11 -Wall -Wextra -Werror -Iexample/src \
    -o target/unit/unit_host_wait tests/c/unit_host_wait.c
./target/unit/unit_host_wait
cc -std=c11 -Wall -Wextra -Werror -Iexample/src -Iinclude \
    -o target/unit/unit_host_display tests/c/unit_host_display.c
./target/unit/unit_host_display
cc -std=c11 -Wall -Wextra -Werror -Iexample/src \
    -o target/unit/unit_host_chrome tests/c/unit_host_chrome.c
./target/unit/unit_host_chrome
cc -std=c11 -Wall -Wextra -Werror -Iexample/src \
    -o target/unit/unit_host_control tests/c/unit_host_control.c
./target/unit/unit_host_control
cc -std=c11 -Wall -Wextra -Werror -Iexample/src \
    -o target/unit/unit_host_x11 tests/c/unit_host_x11.c
./target/unit/unit_host_x11
cc -std=c11 -Wall -Wextra -Werror -Iexample/src \
    -o target/unit/unit_host_input example/uat/unit-host-input.c -lm
./target/unit/unit_host_input
