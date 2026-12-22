#!/usr/bin/env sh
# TC-148 (AC-88): with `xkb` alone, a native libX11 client opens and
# closes a display against the libxserver host.  Capture the XKB discovery
# (QueryExtension "XKEYBOARD"), the UseExtension(1,0) exchange answered with
# supported=true, and a clean exit without errors.
#
# Run from the repo root: example/uat/xkb-discovery-native-client.sh
set -eu

. "$(dirname "$0")/lib.sh"

setup_work xkb-discovery-native-client
start_parent
start_compositor --extensions=xkb
start_wire

has_extension XKEYBOARD || fail "XKEYBOARD is not advertised with the xkb profile"
if has_extension RANDR; then
    fail "RANDR is advertised by the xkb-only profile"
fi

say "XKB discovery native client: build and run the native libX11 open/close client"
pkg-config --exists x11 || fail "libX11 development files are required for the xkb-discovery-native-client client"
mkdir -p "$EXDIR/build/probes"
cc -Wall -Wextra -o "$EXDIR/build/probes/xkb-discovery-client" \
    "$EXDIR/uat/clients/xkb-discovery-client.c" \
    $(pkg-config --cflags --libs x11) || fail "cannot build xkb-discovery-client"

set +e
DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" "$EXDIR/build/probes/xkb-discovery-client" \
    >"$WORK/xkb-discovery-client.out" 2>"$WORK/xkb-discovery-client.err"
client_status=$?
set -e
echo "xkb-discovery-client exit: $client_status"
cat "$WORK/xkb-discovery-client.out"

[ "$client_status" = 0 ] ||
    fail "the native libX11 client did not open/close cleanly (status $client_status)"
[ -s "$WORK/xkb-discovery-client.err" ] &&
    fail "the native client wrote to stderr: $(cat "$WORK/xkb-discovery-client.err")"

say "XKB discovery native client: wire evidence of XKB discovery and UseExtension(1,0) supported=true"
python3 - "$WORK/wire.log" <<'PY'
import re, struct, sys
log = open(sys.argv[1]).read()

# 1. Discovery: a QueryExtension (op98) request naming XKEYBOARD was sent.
if "name='XKEYBOARD'" not in log:
    sys.exit("FAIL: no XKEYBOARD discovery (QueryExtension) on the wire")
print("discovery: QueryExtension 'XKEYBOARD' present")

# 2. UseExtension(1,0): XKB major opcode request, minor=0, wanted_major=1,
#    wanted_minor=0.  xwire logs it as `<idx> C <seq> XKEYBOARD minor=0 ...
#    hex=8000020001000000` (opcode 128, length 2, wanted 1.0).
use_ext = re.findall(r'^\d+ C \d+ XKEYBOARD minor=0 bytes=8 hex=([0-9a-f]+)$',
                     log, re.M)
if not use_ext:
    sys.exit("FAIL: no XKB UseExtension(1,0) request on the wire")
payload = bytes.fromhex(use_ext[0])
opcode = payload[0]
length_units = payload[2] | (payload[3] << 8)
wanted_major = payload[4]
wanted_minor = payload[5]
if opcode != 128 or length_units != 2 or wanted_major != 1 or wanted_minor != 0:
    sys.exit(f"FAIL: UseExtension is not (1,0) with opcode 128: "
             f"opcode={opcode} len={length_units} wanted={wanted_major}.{wanted_minor}")
print(f"UseExtension: opcode={opcode} wanted_major={wanted_major} "
      f"wanted_minor={wanted_minor}")

# 3. supported=true: the reply carries present=1 (byte 8) and the XKB major
#    opcode (128) in byte 9.
replies = re.findall(r'^\d+ S \d+ reply present=(\d+) major=(\d+) '
                     r'first_event=\d+ bytes=32 hex=([0-9a-f]+)$', log, re.M)
ok = False
for present, major, hexdata in replies:
    if present == "1" and major == "128":
        b = bytes.fromhex(hexdata)
        if b[0] == 1 and b[8] == 1 and b[9] == 128:
            ok = True
            print("reply: supported=true (present=1 major=128)")
            break
if not ok:
    sys.exit("FAIL: no UseExtension(1,0) reply with supported=true")
PY

say "XKB discovery native client: clean exit"
grep -qE "^[0-9]+ eof$" "$WORK/wire.log" ||
    fail "the native client did not close its connection cleanly"

stop_compositor
end_session

say "XKB discovery native client PASS"
