#!/usr/bin/env sh
# Builds one signed xserver-abi package and records where it came from.
#
# The archive, its detached signature and a signed provenance record are
# written next to each other.  The release key comes only from the
# environment: PACKAGE_SIGNING_KEY names it and GNUPGHOME holds the private
# half; nothing key-related is written to this repository.
#
# Usage:
#   scripts/build-package.sh [--base] [--checkout DIR] [--key KEY]
#
# --base builds the 0.1.0 compatibility base from a checkout of
# 0d04c5b51538dd63573d8fbc1152f6760f3d34db whose only change is that commit's
# root PKGBUILD overlay.  Without it the candidate is built from a clean
# checkout.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
base_source=0d04c5b51538dd63573d8fbc1152f6760f3d34db
# The one build command the frozen clause allows; the overlay may not change
# what cargo is told to do.
approved_inputs='cargo build --release --offline --locked -p "$pkgname"'
role=candidate
checkout=.
key=${PACKAGE_SIGNING_KEY:-}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --base) role=base ;;
        --checkout)
            checkout=$2
            shift
            ;;
        --key)
            key=$2
            shift
            ;;
        *)
            echo "build-package: unknown argument: $1" >&2
            exit 2
            ;;
    esac
    shift
done
[ -n "$key" ] || {
    echo "build-package: set PACKAGE_SIGNING_KEY or pass --key" >&2
    exit 2
}
: "${GNUPGHOME:?set GNUPGHOME to a keyring holding the release private key}"

cd "$checkout"
version=$(sed -n 's/^pkgver=//p' PKGBUILD | head -n 1)
pkgrel=$(sed -n 's/^pkgrel=//p' PKGBUILD | head -n 1)
[ -n "$version" ] && [ -n "$pkgrel" ] || {
    echo "build-package: no pkgver/pkgrel in PKGBUILD" >&2
    exit 1
}
source_commit=$(git rev-parse HEAD)
# Previous builds' own artifacts are output, not source changes.
status=$(git status --porcelain --untracked-files=all |
    grep -Ev '^(\?\?|!!) .*\.pkg\.tar\.zst(\.sig|\.provenance|\.provenance\.sig)?$' || true)
packaging_revision=$(sha256sum PKGBUILD | cut -d' ' -f1)
cargo_lock=$(sha256sum Cargo.lock | cut -d' ' -f1)
build_inputs=$(awk '
    /^build\(\)/ { inside = 1; next }
    inside && /^\}/ { exit }
    inside { sub(/^[ \t]+/, ""); if ($0 ~ /^cargo build/) print }
' PKGBUILD | head -n 1)
[ "$build_inputs" = "$approved_inputs" ] || {
    echo "build-package: build() no longer runs the approved command:" >&2
    echo "  found: ${build_inputs:-<none>}" >&2
    exit 1
}

case "$role" in
    base)
        [ "$source_commit" = "$base_source" ] || {
            echo "build-package: base checkout is $source_commit, not $base_source" >&2
            exit 1
        }
        [ "$version" = 0.1.0 ] || {
            echo "build-package: base overlay has pkgver $version, not 0.1.0" >&2
            exit 1
        }
        # The overlay is exactly one untracked root PKGBUILD; a modified or
        # nested file would change product code or add a second recipe.
        [ "$status" = "?? PKGBUILD" ] || {
            echo "build-package: base checkout carries changes beyond the overlay:" >&2
            printf '%s\n' "$status" >&2
            exit 1
        }
        # The overlay must be the repository's approved recipe with only the
        # version line changed, so build inputs and install paths cannot differ.
        if [ "$(sed 's/^pkgver=.*/pkgver=X/' PKGBUILD)" != \
             "$(sed 's/^pkgver=.*/pkgver=X/' "$root/PKGBUILD")" ]; then
            echo "build-package: overlay PKGBUILD differs from $root/PKGBUILD beyond pkgver" >&2
            exit 1
        fi
        source_tree=packaging-overlay
        overlay=packaging-only
        ;;
    candidate)
        [ -z "$status" ] || {
            echo "build-package: candidate checkout is not clean:" >&2
            printf '%s\n' "$status" >&2
            exit 1
        }
        source_tree=clean
        overlay=none
        ;;
esac

# Build into a fresh directory so a pre-existing archive in the checkout, a
# PKGDEST/CARGO_TARGET_DIR from the environment, or leftover pkg/src output
# cannot be mistaken for this run's output or change the checkout's status.
# The Cargo output directory is private and shared by build() and package(),
# so a stale library left in the checkout can never be packaged.
outdir=$(mktemp -d)
trap 'rm -rf "$outdir"' EXIT INT TERM
# makepkg runs build() and package() in separate shells, so the private
# Cargo output directory is passed in the environment to both.
PKGDEST=$outdir BUILDDIR=$outdir CARGO_TARGET_DIR=$outdir/cargo \
    makepkg --sign --key "$key" --noconfirm
listed=$(PKGDEST=$outdir BUILDDIR=$outdir makepkg --packagelist)
[ "$(printf '%s\n' "$listed" | wc -l)" -eq 1 ] || {
    echo "build-package: expected one package, makepkg lists:" >&2
    printf '%s\n' "$listed" >&2
    exit 1
}
built=$listed
[ -f "$built" ] || {
    echo "build-package: this run produced no $built" >&2
    exit 1
}
[ -f "$built.sig" ] || {
    echo "build-package: makepkg did not sign $built" >&2
    exit 1
}
[ "$(pacman -Qip "$built" | sed -n 's/^Name *: //p')" = xserver-abi ] &&
    [ "$(pacman -Qip "$built" | sed -n 's/^Version *: //p')" = "$version-$pkgrel" ] || {
    echo "build-package: $built is not xserver-abi $version-$pkgrel" >&2
    exit 1
}
archive=$(basename "$built")
# Replace any earlier copy of the same name so its signature and provenance
# cannot be attributed to this build.
rm -f "$archive" "$archive.sig" "$archive.provenance" "$archive.provenance.sig"
mv "$built" "$built.sig" .
archive_sha=$(sha256sum "$archive" | cut -d' ' -f1)
provenance="$archive.provenance"
{
    printf 'package=%s\n' "$(pacman -Qip "$archive" | sed -n 's/^Name *: //p')"
    printf 'version=%s\n' "$(pacman -Qip "$archive" | sed -n 's/^Version *: //p')"
    printf 'architecture=%s\n' "$(pacman -Qip "$archive" | sed -n 's/^Architecture *: //p')"
    printf 'archive=%s\n' "$archive"
    printf 'archive_sha256=%s\n' "$archive_sha"
    printf 'source_commit=%s\n' "$source_commit"
    printf 'source_tree=%s\n' "$source_tree"
    printf 'packaging_revision=%s\n' "$packaging_revision"
    printf 'cargo_lock_sha256=%s\n' "$cargo_lock"
    printf 'overlay=%s\n' "$overlay"
    printf 'build_inputs=%s\n' "$build_inputs"
    if [ "$role" = base ]; then
        printf 'base_source_commit=%s\n' "$source_commit"
    fi
} > "$provenance"
gpg --batch --detach-sign --local-user "$key" --output "$provenance.sig" "$provenance"

printf '%s\n' "$archive"
