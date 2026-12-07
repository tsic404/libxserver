#!/usr/bin/env bash
# Re-run every row and then every Xvfb reference.  Rows rebuild their evidence
# directory, so references always run last.
set -euo pipefail
HERE=$(CDPATH= cd -- "$(dirname "${BASH_SOURCE[0]}")" && pwd)
QT5_PREFIX=${QT5_PREFIX:-/home/tsic/apps/qt5-5.15.18}
QT5_ANIMATEDTILES=${QT5_ANIMATEDTILES:-/home/tsic/apps/examples/qt5-animatedtiles/animatedtiles}
QT6_PREFIX=${QT6_PREFIX:-/home/tsic/apps/qt6-6.10.1}
QT6_EASING=${QT6_EASING:-/home/tsic/apps/examples/qt6-easing/easing}
QT6_APPLICATION=${QT6_APPLICATION:-/home/tsic/src-dl/qt6app/build/application}
MOUSEPAD_PREFIX=${MOUSEPAD_PREFIX:-/home/tsic/apps/mousepad-0.6.5}
GTK4_PREFIX=${GTK4_PREFIX:-/home/tsic/apps/gtk4-4.20.3}

"$HERE/apps/xorg-tools.sh"
"$HERE/apps/mousepad.sh"
"$HERE/apps/gtk4-widget-factory.sh"
"$HERE/apps/qt.sh" qt5-animatedtiles "$QT5_PREFIX" "$QT5_ANIMATEDTILES"
"$HERE/apps/qt.sh" qt6-easing "$QT6_PREFIX" "$QT6_EASING"
"$HERE/apps/qt.sh" qt6-application "$QT6_PREFIX" "$QT6_APPLICATION"
"$HERE/apps/electron-quick-start.sh"
"$HERE/qt6-example-pins.sh"

"$HERE/xvfb-reference.sh" xclock 2 -- xclock -geometry 300x300+10+10
"$HERE/xvfb-reference.sh" xcalc 2 -- xcalc -geometry 400x400+10+10
"$HERE/xvfb-reference.sh" xlogo 2 -- xlogo -geometry 300x300+10+10
"$HERE/xvfb-reference.sh" mousepad 3 -- env GDK_BACKEND=x11 \
    LD_LIBRARY_PATH="$MOUSEPAD_PREFIX/lib" \
    XDG_DATA_DIRS="$MOUSEPAD_PREFIX/share:/usr/share" \
    dbus-run-session -- "$MOUSEPAD_PREFIX/bin/mousepad"
"$HERE/xvfb-reference.sh" gtk4-widget-factory 6 -- env GDK_BACKEND=x11 \
    LD_LIBRARY_PATH="$GTK4_PREFIX/lib" \
    XDG_DATA_DIRS="$GTK4_PREFIX/share:/usr/share" \
    "$GTK4_PREFIX/bin/gtk4-widget-factory"
"$HERE/xvfb-reference.sh" qt5-animatedtiles 3 -- env QT_QPA_PLATFORM=xcb \
    LD_LIBRARY_PATH="$QT5_PREFIX/lib" "$QT5_ANIMATEDTILES"
"$HERE/xvfb-reference.sh" qt6-easing 3 -- env QT_QPA_PLATFORM=xcb \
    LD_LIBRARY_PATH="$QT6_PREFIX/lib" "$QT6_EASING"
"$HERE/xvfb-reference.sh" qt6-application 3 -- env QT_QPA_PLATFORM=xcb \
    LD_LIBRARY_PATH="$QT6_PREFIX/lib" "$QT6_APPLICATION"
WIDTH=1280 HEIGHT=1024 "$HERE/xvfb-reference.sh" electron-quick-start 4 -- \
    env ELECTRON_ENABLE_LOGGING=1 \
    "${ELECTRON_ROOT:-/home/tsic/src-dl/electron-quick-start}/node_modules/electron/dist/electron" \
    --ozone-platform=x11 --disable-gpu "${ELECTRON_ROOT:-/home/tsic/src-dl/electron-quick-start}"
echo "all rows and references recorded"
