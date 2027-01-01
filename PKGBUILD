# Maintainer: m1uryci0
# Local PKGBUILD for the RapooGameDev Rust port. No upstream tarball:
# builds from the repository working tree (offline, reproducible with
# --locked + Cargo.lock). Building happens in place; cargo artifacts go
# to $srcdir/rapoo-target so the repository tree stays untouched.
pkgname=rapoo
pkgver=1.0.0
pkgrel=1
pkgdesc="Linux port of RapooGameDev: configure Rapoo mice/keyboards over USB HID — pure Rust"
arch=('x86_64')
url="https://github.com/Gemni715/rapoo-rust"
license=('MIT')
makedepends=('cargo')
depends=('gcc-libs')
options=('!makeflags')
source=()

build() {
    cd "$startdir"
    # $srcdir is <repo>/src (no source array), so artifacts go to the repo
    # root's gitignored rapoo-target/ — never inside the source tree.
    export CARGO_TARGET_DIR="$srcdir/../rapoo-target"
    # rust-lld cannot link the LTO IR objects that cc-based build scripts
    # (zstd-sys) archive with -flto=auto; strip the LTO flags for the C
    # compilation of dependencies. Rust codegen is unaffected, so the
    # Arch RUSTFLAGS (-C opt-level=3 -C target-cpu=native) stay in effect.
    CFLAGS="${CFLAGS//-flto=auto/}"
    CFLAGS="${CFLAGS//-flto=thin/}"
    CFLAGS="${CFLAGS//-flto/}"
    export CFLAGS
    cargo build --release --locked
    cargo test --release --locked
}

package() {
    install -Dm755 "$srcdir/../rapoo-target/release/rapoo" \
        "$pkgdir/usr/bin/rapoo"
    install -Dm644 "$startdir/packaging/99-rapoo.rules" \
        "$pkgdir/etc/udev/rules.d/99-rapoo.rules"
    install -Dm644 "$startdir/README.md" \
        "$pkgdir/usr/share/doc/rapoo/README.md"
    install -Dm644 "$startdir/docs/TECNICO.md" \
        "$pkgdir/usr/share/doc/rapoo/TECNICO.md"
    install -Dm644 "$startdir/LICENSE" \
        "$pkgdir/usr/share/licenses/rapoo/LICENSE"
}