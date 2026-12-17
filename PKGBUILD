# Maintainer: LUWE desktop maintainers <maintainers@luwe.invalid>
# Built from a checkout of this repository: makepkg in the repository root
# packages the tree it sits in, so the same file in a 0.1.0 checkout packages
# that compatibility base. See docs/packaging.md.
pkgname=xserver-abi
pkgver=0.2.0
pkgrel=1
pkgdesc='Embeddable X11 server and host C ABI (libxserver)'
arch=('x86_64')
url='https://github.com/tsic404/libxserver'
packager='LUWE desktop maintainers <maintainers@luwe.invalid>'
# The project owner has not selected a license yet; do not claim one here.
license=('custom')
depends=('glibc' 'gcc-libs')
options=('!debug')

prepare() {
    cd "$startdir"
    local crate_version
    crate_version=$(awk '
        /^\[package\]$/ { package = 1; next }
        /^\[/ { package = 0 }
        package && $1 == "version" { gsub(/"/, "", $3); print $3; exit }
    ' crates/xserver-abi/Cargo.toml)
    if [[ $crate_version != "$pkgver" ]]; then
        error "pkgver $pkgver does not match crates/xserver-abi version $crate_version"
        return 1
    fi
}

build() {
    cd "$startdir"
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$startdir/target}"
    cargo build --release --offline --locked -p "$pkgname"
}

package() {
    cd "$startdir"
    local target_dir="${CARGO_TARGET_DIR:-$startdir/target}"
    install -Dm755 "$target_dir/release/libxserver.so" "$pkgdir/usr/lib/libxserver.so"
    install -Dm644 include/libxserver.h "$pkgdir/usr/include/libxserver/libxserver.h"
}
