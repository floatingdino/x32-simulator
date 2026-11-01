#!/bin/sh
# Headless smoke test (X054, after wing-simulator WingSimMenu T064): the built app's executable
# runs with --smoke-test and a private state dir. In that mode it never starts NSApplication (no
# menu-bar item, no window, nothing on the user's desktop) and never starts a daemon: it builds
# the model's file side (status.json, hostio.toml, binary lookup), prints one line and exits 0.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
EXE="$HERE/build/X32SimMenu.app/Contents/MacOS/X32SimMenu"
[ -x "$EXE" ] || { echo "smoke: $EXE missing; run build.sh" >&2; exit 1; }
TMP=$(mktemp -d "${TMPDIR:-/tmp}/x32sm-smoke.XXXXXX")
OUT="$TMP/out.txt"
mkdir -p "$TMP/state"
# a stale status document from a dead daemon must read as "stopped"
cp "$HERE/../../fixtures/control/status.json" "$TMP/state/status.json"

X32SIM_STATE_DIR="$TMP/state" "$EXE" --smoke-test >"$OUT" 2>&1 &
PID=$!
n=0
while kill -0 "$PID" 2>/dev/null; do
    n=$((n + 1))
    if [ "$n" -gt 150 ]; then
        kill "$PID" 2>/dev/null || true
        echo "smoke: FAILED (app did not quit within 15 s)" >&2
        cat "$OUT" >&2
        exit 1
    fi
    sleep 0.1
done
rc=0
wait "$PID" || rc=$?
if [ "$rc" -ne 0 ] || ! grep -q "X32SimMenu smoke: ok (state dir $TMP/state/, daemon stopped" "$OUT"; then
    echo "smoke: FAILED (exit $rc)" >&2
    cat "$OUT" >&2
    exit 1
fi
if [ -e "$TMP/state/control.sock" ] || [ -e "$TMP/state/x32-sim.log" ]; then
    echo "smoke: FAILED (a daemon was started)" >&2
    exit 1
fi
cat "$OUT"
rm -rf "$TMP"
echo "smoke: ok (headless, exit 0)"
