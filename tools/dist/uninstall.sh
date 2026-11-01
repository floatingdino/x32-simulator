#!/bin/bash
# X32 Simulator uninstaller (X063; shipped in the dist folder and copied to the kit folder).
#
#   ./uninstall.sh [--purge-state] [--app-dir DIR] [--bin-dir DIR] [--dry-run]
#
# Removes what install.sh installed. Never runs sudo: if the driver is installed it prints the one
# sudo command that removes it. Your scenes, shows and settings in
# ~/Library/Application Support/X32Simulator are kept unless you pass --purge-state (then it asks
# and moves them to the Trash; nothing is deleted outright).
set -euo pipefail

app_dir="$HOME/Applications"
bin_dir="$HOME/.local/bin"
state="${X32SIM_STATE_DIR:-$HOME/Library/Application Support/X32Simulator}"
kit_dir="${X32SIM_KIT_DIR:-$HOME/Library/Application Support/X32Simulator/kit}"
purge=0; dry=0
while [ $# -gt 0 ]; do
    case "$1" in
        --purge-state) purge=1 ;;
        --app-dir) app_dir="$2"; shift ;;
        --bin-dir) bin_dir="$2"; shift ;;
        --dry-run) dry=1 ;;
        -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
run() { if [ "$dry" = 1 ]; then echo "   [dry-run] $*"; else "$@"; fi; }
ask() {
    local a
    [ -t 0 ] || return 1
    read -r -p "$1 [y/N] " a || return 1
    case "$a" in y|Y|yes|YES) return 0 ;; *) return 1 ;; esac
}

if [ "${EUID}" -eq 0 ]; then
    echo "Do not run this as root." >&2
    exit 1
fi

if pgrep -x x32-sim >/dev/null 2>&1 && ask "-- x32-sim is running. Ask it to quit now?"; then
    for b in "$bin_dir/x32-sim" "$app_dir/X32SimMenu.app/Contents/Resources/bin/x32-sim"; do
        if [ -x "$b" ]; then
            run "$b" --state-dir "$state" --ctl quit || echo "   could not reach it; quit it from the menu-bar app"
            break
        fi
    done
fi

echo "-- removing app and tools"
run rm -rf "$app_dir/X32SimMenu.app"
for t in x32-sim x32-render x32-diff; do run rm -f "$bin_dir/$t"; done

dst=/Library/Audio/Plug-Ins/HAL/X32Simulator.driver
if [ -d "$dst" ]; then
    cat <<MSG
-- the audio driver is still installed at $dst
   Removing it needs root and restarts coreaudiod (quit audio apps first). Run:

       sudo /bin/sh -c 'rm -rf $dst && launchctl kickstart -k system/com.apple.audio.coreaudiod'

MSG
fi

if [ "$purge" = 1 ] && [ -d "$state" ]; then
    if ask "-- move $state (scenes, shows, routing, logs, kit) to the Trash?"; then
        run osascript -e "tell application \"Finder\" to delete POSIX file \"$state\"" >/dev/null
    fi
elif [ -d "$kit_dir" ]; then
    echo "-- kept $state (scenes, shows, settings; --purge-state moves it to the Trash)"
fi
echo "-- done (the shared-memory segment /x32sim.audio.v1 disappears at reboot; it is harmless)"
