#!/usr/bin/env bash
#
# Install rapoo (Rust port of RapooGameDev) system-wide.
#
#   ./install.sh                 # install to /usr/local (default)
#   PREFIX=/opt ./install.sh     # custom prefix
#
# Steps: build the release binary, install it, install the udev rule and
# reload udev. sudo is used only for the steps that genuinely need root;
# the GUI is never run as root.
set -euo pipefail

PREFIX="${PREFIX:-/usr/local}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

command -v cargo >/dev/null 2>&1 || {
    echo "error: cargo not found — install Rust via rustup" >&2
    exit 1
}

echo "==> building release binary"
cargo build --release --locked --manifest-path "$HERE/Cargo.toml"

echo "==> installing $PREFIX/bin/rapoo"
install -Dm755 "$HERE/target/release/rapoo" "$PREFIX/bin/rapoo"

if [ -d /etc/udev/rules.d ]; then
    echo "==> installing udev rule /etc/udev/rules.d/99-rapoo.rules (sudo)"
    sudo install -Dm644 "$HERE/packaging/99-rapoo.rules" /etc/udev/rules.d/99-rapoo.rules
    sudo udevadm control --reload-rules
    sudo udevadm trigger || true
else
    echo "==> /etc/udev/rules.d not found; skipping the udev rule"
fi

echo "==> verifying installation"
"$PREFIX/bin/rapoo" list || echo "(no device connected — installation is fine)"

echo
echo "==> done."
echo "    CLI : rapoo --help        (try: rapoo list / rapoo info / rapoo get)"
echo "    GUI : rapoo gui           (run as your desktop user, not root)"