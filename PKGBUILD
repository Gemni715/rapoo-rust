# Maintainer: m1uryci0
# Local PKGBUILD for the RapooGameDev Rust port. No upstream tarball:
# builds from the repository working tree (offline, reproducible with
# --locked + Cargo.lock).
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
    local workdir="$srcdir/rapoo"
    mkdir -p "$workdir"
    cp -r "$startdir/Cargo.toml" "$startdir/Cargo.lock" \
          "$startdir/src" "$startdir/data" "$workdir/"
    cd "$workdir"
    cargo build --release --locked
    cargo test --release --locked
}

package() {
    cd "$srcdir/rapoo"
    install -Dm755 target/release/rapoo "$pkgdir/usr/bin/rapoo"
    install -Dm644 "$startdir/packaging/99-rapoo.rules" \
        "$pkgdir/etc/udev/rules.d/99-rapoo.rules"
    install -Dm644 "$startdir/README.md" \
        "$pkgdir/usr/share/doc/rapoo/README.md"
    install -Dm644 "$startdir/LICENSE" \
        "$pkgdir/usr/share/licenses/rapoo/LICENSE"
}