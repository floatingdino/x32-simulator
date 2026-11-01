#!/usr/bin/env bash
# X061 soak test (docs/soak.md): build the release daemon and harness, write the X060 worst-case
# scene with `x32-perf --write-scene`, then run `x32-soak` against private resources only
# (own shm segment, temp state dir, ephemeral OSC port on 127.0.0.1, host outputs on simulated
# devices only, never an audio device; no MIDI).
#
#   tools/soak/soak.sh [MINUTES] [x32-soak options...]      e.g. tools/soak/soak.sh 480 --quiet
#
# Writes docs/soak/<label>.csv and docs/soak/<label>-summary.md (label: SOAK_LABEL, default
# <date>-<minutes>min) and the full run directory (soak.log, daemon.log, binaries) under
# target/soak/<label>/. The binaries are copied there first so a rebuild cannot swap them out
# under a long run. Exit status: 0 PASS, 1 FAIL, 2 setup error.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
MINUTES=${1:-20}
[ $# -gt 0 ] && shift
LABEL=${SOAK_LABEL:-$(date +%Y-%m-%d)-${MINUTES}min}
OUT=${SOAK_OUT:-$ROOT/target/soak/$LABEL}
mkdir -p "$OUT/bin" "$ROOT/docs/soak"

# the real multitrack: $X32_MULTITRACK, else this checkout's fixture, else the main checkout's
# (worktrees don't carry the gitignored session); x32-soak falls back to a synthetic program
if [ -z "${X32_MULTITRACK:-}" ]; then
  MT="fixtures/2025-10-13 (GRACE:ELLY)"
  MAIN=$(git -C "$ROOT" worktree list --porcelain | awk '/^worktree /{print substr($0, 10); exit}')
  for d in "$ROOT/$MT" "$MAIN/$MT"; do
    if [ -d "$d" ]; then export X32_MULTITRACK="$d"; break; fi
  done
fi

cd "$ROOT"
cargo build --release -p x32-sim --bin x32-sim
cargo build --release -p x32-render --bin x32-perf --bin x32-soak
cp target/release/x32-sim target/release/x32-soak target/release/x32-perf "$OUT/bin/"
"$OUT/bin/x32-perf" --write-scene "$OUT/worst.scn" >"$OUT/x32-perf.log"

exec nice -n 10 "$OUT/bin/x32-soak" --minutes "$MINUTES" --daemon "$OUT/bin/x32-sim" \
  --scene-a "$OUT/worst.scn" --out "$OUT" \
  --csv "docs/soak/$LABEL.csv" --summary "docs/soak/$LABEL-summary.md" "$@"
