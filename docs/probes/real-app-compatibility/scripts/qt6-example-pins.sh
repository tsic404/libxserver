#!/usr/bin/env bash
# Record why the two pinned Qt6 example rows cannot be built from the pinned
# tag, and which auxiliary Qt6 artifacts were used instead.  Run after the
# row scripts because every row rebuilds its evidence directory.
set -euo pipefail
EVIDENCE=$(CDPATH= cd -- "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
QT6_SRC=${QT6_SRC:-/home/tsic/src-dl/src/qtbase-everywhere-src-6.10.1}
mkdir -p "$EVIDENCE/apps/qt6-animatedtiles"

{
    echo "Pinned row asks for examples/widgets/animation/animatedtiles from qtbase v6.10.1, source tag build."
    echo "The release tarball and the upstream tag both lack the requested path:"
    echo
    echo "animatedtiles (examples/widgets/animation/animatedtiles/main.cpp):"
    for v in v6.5.0 v6.8.0 v6.9.3 v6.10.1; do
        printf '  %s HTTP ' "$v"
        curl -s -o /dev/null -w '%{http_code}\n' \
            "https://raw.githubusercontent.com/qt/qtbase/$v/examples/widgets/animation/animatedtiles/main.cpp"
    done
    echo
    echo "examples/widgets/animation/CMakeLists.txt at v6.10.1:"
    curl -s "https://raw.githubusercontent.com/qt/qtbase/v6.10.1/examples/widgets/animation/CMakeLists.txt" |
        grep qt_internal_add_example
    echo
    echo "Local tarball $QT6_SRC/examples/widgets/animation contains only:"
    ls "$QT6_SRC/examples/widgets/animation"
    echo
    echo "Auxiliary Qt6 animation probe used instead: examples/widgets/animation/easing from the"
    echo "same v6.10.1 tarball, recorded under apps/qt6-easing/."
} >"$EVIDENCE/apps/qt6-animatedtiles/source-availability.txt"

{
    echo "Pinned row asks for examples/widgets/mainwindows/application from qtbase v6.10.1."
    echo "The path exists through v6.5.0 and is absent from v6.6.0 onward:"
    echo
    for v in v6.4.0 v6.5.0 v6.6.0 v6.9.3 v6.10.1; do
        printf '  %s HTTP ' "$v"
        curl -s -o /dev/null -w '%{http_code}\n' \
            "https://raw.githubusercontent.com/qt/qtbase/$v/examples/widgets/mainwindows/application/main.cpp"
    done
    echo
    echo "examples/widgets/mainwindows/CMakeLists.txt at v6.10.1:"
    curl -s "https://raw.githubusercontent.com/qt/qtbase/v6.10.1/examples/widgets/mainwindows/CMakeLists.txt" |
        grep qt_internal_add_example
    echo
    echo "Auxiliary build used for the Qt6 toolkit probe:"
    echo "  source: qtbase v6.5.0 examples/widgets/mainwindows/application"
    echo "  files: CMakeLists.txt main.cpp mainwindow.cpp mainwindow.h application.qrc images/*.png"
    echo "  qt:     ${QT6_PREFIX:-/home/tsic/apps/qt6-6.10.1} (qtbase v6.10.1, source build)"
} >"$EVIDENCE/apps/qt6-application/source-availability.txt"

echo "Qt6 pin availability recorded; auxiliary rows are qt6-easing and qt6-application."
