#!/bin/bash
# Install (or with --remove, remove) the X32 Simulator audio driver. REQUIRES ROOT; install.sh prints
# the exact command for you to run, e.g.:
#
#   sudo "$HOME/Library/Application Support/X32Simulator/kit/install-driver.sh"
#   sudo "$HOME/Library/Application Support/X32Simulator/kit/install-driver.sh" --remove
#
# Copies X32Simulator.driver from this script's folder into /Library/Audio/Plug-Ins/HAL (the only
# place macOS loads CoreAudio plug-ins from) and restarts coreaudiod: every audio app loses its
# devices for a second or two, so quit your DAW first. Nothing else is touched.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
src="$here/X32Simulator.driver"
dst_dir="/Library/Audio/Plug-Ins/HAL"
dst="$dst_dir/X32Simulator.driver"

if [ "${EUID}" -ne 0 ]; then
    echo "must run as root: sudo \"$0\" $*" >&2
    exit 1
fi

if [ "${1:-}" = --remove ]; then
    if [ -d "$dst" ]; then
        echo "-- removing $dst"
        rm -rf "$dst"
    else
        echo "-- $dst not installed"
    fi
else
    [ -d "$src" ] || { echo "$src missing: run install.sh first" >&2; exit 1; }
    codesign --verify --deep --strict "$src"
    echo "-- installing $src -> $dst"
    rm -rf "$dst"
    cp -R "$src" "$dst_dir/"
    chown -R root:wheel "$dst"
    chmod -R go-w "$dst"
fi

echo "-- restarting coreaudiod"
launchctl kickstart -k system/com.apple.audio.coreaudiod 2>/dev/null || killall coreaudiod
echo "-- done"
