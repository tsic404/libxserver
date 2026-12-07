#!/usr/bin/env bash
# Reference run of one application on Xorg Xvfb with the same build, the
# same geometry and the same cookie over the same MIT-MAGIC-COOKIE-1 auth.
#
# Usage: xvfb-reference.sh NAME SECONDS -- COMMAND [ARGS...]
#
# The reference server is a stock X.Org 21.1.26; it is a difference reference
# only and is never used as the delivered runtime.
set -euo pipefail

REPO=$(CDPATH= cd -- "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)
EVIDENCE="$REPO/docs/probes/real-app-compatibility"
NAME=$1
SECONDS_TO_RUN=$2
shift 3   # NAME SECONDS --
WORK="$EVIDENCE/apps/$NAME/reference"
rm -rf "$WORK"
mkdir -p "$WORK"

COOKIE=00112233445566778899aabbccddeeff
WIDTH=${WIDTH:-1024}
HEIGHT=${HEIGHT:-768}
XAUTHORITY="$WORK/xauthority"
export XAUTHORITY

XVFB_PID=
APP_PID=
cleanup() {
    [ -n "${APP_PID:-}" ] && kill "$APP_PID" 2>/dev/null || true
    [ -n "${XVFB_PID:-}" ] && kill "$XVFB_PID" 2>/dev/null || true
    wait 2>/dev/null || true
    [ -n "${NUM:-}" ] && rm -f "/tmp/.X11-unix/X$NUM" "/tmp/.X$NUM-lock"
}
trap cleanup EXIT

started=0
for candidate in $(seq 30 69); do
    [ -e "/tmp/.X11-unix/X$candidate" ] && continue
    [ -e "/tmp/.X$candidate-lock" ] && continue
    NUM=$candidate
    Xvfb ":$NUM" -screen 0 "${WIDTH}x${HEIGHT}x24" -auth "$XAUTHORITY" -nolisten tcp \
        -fp /usr/share/fonts/misc,/usr/share/fonts/75dpi,/usr/share/fonts/100dpi \
        >"$WORK/xvfb.log" 2>&1 &
    XVFB_PID=$!
    for _ in $(seq 1 50); do
        [ -S "/tmp/.X11-unix/X$NUM" ] && break
        kill -0 "$XVFB_PID" 2>/dev/null || break
        sleep 0.1
    done
    if [ -S "/tmp/.X11-unix/X$NUM" ] && kill -0 "$XVFB_PID" 2>/dev/null; then
        started=1
        break
    fi
    kill "$XVFB_PID" 2>/dev/null || true
    wait "$XVFB_PID" 2>/dev/null || true
    XVFB_PID=
done
[ "$started" = 1 ] || { echo "Xvfb did not start" >&2; exit 1; }

xauth -f "$XAUTHORITY" add ":$NUM" MIT-MAGIC-COOKIE-1 "$COOKIE"
export DISPLAY=":$NUM"
xlsfonts >"$WORK/xlsfonts.txt" 2>&1 || true
xdpyinfo >"$WORK/xdpyinfo.txt" 2>&1 || true
{
    echo "server=Xvfb (X.Org) $(xdpyinfo 2>/dev/null | sed -n 's/^vendor string: *//p')"
    echo "command=$*"
    echo "display=:$NUM"
    echo "screen=${WIDTH}x${HEIGHT}x24"
} >"$WORK/app-meta.txt"

"$@" >"$WORK/app.out" 2>"$WORK/app.err" &
APP_PID=$!
sleep "$SECONDS_TO_RUN"
if kill -0 "$APP_PID" 2>/dev/null; then
    xwininfo -root -tree >"$WORK/xwininfo.txt" 2>&1 || true
    ffmpeg -y -loglevel error -f x11grab -video_size "${WIDTH}x${HEIGHT}" -i ":$NUM.0" \
        -frames:v 1 "$WORK/screen.png" >/dev/null 2>&1 || true
    kill -TERM "$APP_PID" 2>/dev/null || true
    wait "$APP_PID" 2>/dev/null || true
    echo "exit=143 (app was running and was stopped after ${SECONDS_TO_RUN}s; screenshot/screen.png)" >"$WORK/app.exit"
else
    set +e
    wait "$APP_PID"
    status=$?
    set -e
    echo "exit=$status" >"$WORK/app.exit"
    ffmpeg -y -loglevel error -f x11grab -video_size "${WIDTH}x${HEIGHT}" -i ":$NUM.0" \
        -frames:v 1 "$WORK/screen.png" >/dev/null 2>&1 || true
fi
echo "reference $NAME: $(cat "$WORK/app.exit")"
