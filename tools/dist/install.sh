#!/bin/bash
# X32 Simulator installer (shipped inside dist/X32Simulator-<version>/; X063, forked from
# wing-simulator tools/dist/install.sh, T073).
#
#   ./install.sh [--no-cli] [--app-dir DIR] [--bin-dir DIR] [--kit-dir DIR] [--dry-run]
#
# Installs into your home folder; needs no privileges and never runs sudo:
#   X32SimMenu.app -> ~/Applications            (menu-bar app; carries its own x32-sim/x32-render/x32-diff)
#   x32-sim, x32-render, x32-diff -> ~/.local/bin   (command-line copies)
#   driver, docs, uninstall scripts -> ~/Library/Application Support/X32Simulator/kit
# The audio driver is a CoreAudio plug-in, and macOS only loads those from the root-owned
# /Library/Audio/Plug-Ins/HAL. This script does not do that step: it prints the one sudo command
# for you to run (it restarts coreaudiod, so quit your DAW and other audio apps first).
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
app_dir="$HOME/Applications"
bin_dir="$HOME/.local/bin"
kit_dir="${X32SIM_KIT_DIR:-$HOME/Library/Application Support/X32Simulator/kit}"
do_cli=1; dry=0

while [ $# -gt 0 ]; do
    case "$1" in
        --no-cli) do_cli=0 ;;
        --app-dir) app_dir="$2"; shift ;;
        --bin-dir) bin_dir="$2"; shift ;;
        --kit-dir) kit_dir="$2"; shift ;;
        --dry-run) dry=1 ;;
        -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
        *) echo "unknown option: $1 (see --help)" >&2; exit 2 ;;
    esac
    shift
done

run() { if [ "$dry" = 1 ]; then echo "   [dry-run] $*"; else "$@"; fi; }

if [ "$(uname -s)" != Darwin ]; then echo "macOS only (Linux/Windows: the x32-sim-tools archives)" >&2; exit 1; fi
if [ "${EUID}" -eq 0 ]; then
    echo "Do not run this as root: it installs into your home folder. Only the driver step needs sudo." >&2
    exit 1
fi
if [ ! -d "$here/X32SimMenu.app" ] || [ ! -d "$here/X32Simulator.driver" ]; then
    echo "run this from inside the unpacked X32Simulator-<version> folder" >&2
    exit 1
fi
if [ "$(uname -m)" != arm64 ]; then
    echo "note: these binaries are built for Apple silicon (arm64); this Mac reports $(uname -m)." >&2
fi
tools=(x32-sim x32-render x32-diff)

echo "X32 Simulator $(cat "$here/VERSION" 2>/dev/null || echo '?') installer"
echo
echo "== 1. Menu-bar app"
echo "   X32SimMenu.app -> $app_dir"
run mkdir -p "$app_dir"
run rm -rf "$app_dir/X32SimMenu.app"
run cp -R "$here/X32SimMenu.app" "$app_dir/"
# A downloaded zip is quarantined; the build is ad-hoc signed (not notarised), so Gatekeeper would
# refuse the first launch. Clearing the flag on our own copy is what right-click > Open does.
run xattr -dr com.apple.quarantine "$app_dir/X32SimMenu.app" 2>/dev/null || true

if [ "$do_cli" = 1 ]; then
    echo "== 2. Command-line tools: ${tools[*]} -> $bin_dir"
    run mkdir -p "$bin_dir"
    for t in "${tools[@]}"; do
        run cp "$here/bin/$t" "$bin_dir/$t"
        run xattr -d com.apple.quarantine "$bin_dir/$t" 2>/dev/null || true
    done
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) echo "   note: $bin_dir is not on your PATH (add it to ~/.zshrc to use the commands in Terminal)" ;;
    esac
fi

echo "== 3. Driver, docs and uninstaller -> $kit_dir"
if [ "$here" != "$kit_dir" ]; then
    run mkdir -p "$kit_dir"
    run rm -rf "$kit_dir/X32Simulator.driver" "$kit_dir/docs"
    for f in X32Simulator.driver docs README.md VERSION install-driver.sh uninstall.sh; do
        run cp -R "$here/$f" "$kit_dir/"
    done
    run xattr -dr com.apple.quarantine "$kit_dir" 2>/dev/null || true
fi

installed=/Library/Audio/Plug-Ins/HAL/X32Simulator.driver
cat <<MSG

== 4. Audio driver: one step for you, with sudo
   The "X32 Simulator" 32x32 audio device is a CoreAudio plug-in; macOS loads those only from
   /Library/Audio/Plug-Ins/HAL, which is owned by root. Quit your DAW and other audio apps (the
   step restarts macOS audio for a second), then run in Terminal:

       sudo "$kit_dir/install-driver.sh"

   It copies X32Simulator.driver there and restarts coreaudiod. Nothing else needs root.
MSG
if [ -d "$installed" ]; then
    echo "   (a driver is already installed; run it again to update it to this version)"
fi
cat <<MSG

Next steps
  1. Open X32SimMenu (in $app_dir, or via Spotlight) and choose Start. If macOS says it cannot verify
     the developer, right-click the app > Open once (the build is ad-hoc signed, not notarised).
  2. Follow the getting-started guide: $kit_dir/docs/user/getting-started.md
  Uninstall: "$kit_dir/uninstall.sh"
MSG
