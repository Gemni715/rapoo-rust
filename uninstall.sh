#!/usr/bin/env bash
#
# Remove rapoo installed by install.sh. The user configuration
# ($XDG_CONFIG_HOME/rapoo/config.json) is kept.
set -euo pipefail

PREFIX="${PREFIX:-/usr/local}"

rm -f "$PREFIX/bin/rapoo"
echo "==> removed $PREFIX/bin/rapoo"

if [ -f /etc/udev/rules.d/99-rapoo.rules ]; then
    sudo rm -f /etc/udev/rules.d/99-rapoo.rules
    sudo udevadm control --reload-rules
    echo "==> removed the udev rule"
fi

echo "==> done (user config kept in \${XDG_CONFIG_HOME:-~/.config}/rapoo/config.json)"