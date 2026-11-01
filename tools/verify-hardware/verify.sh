#!/bin/sh
# Hardware verification kit driver (X062). Builds x32-verify (release) on first use and forwards.
#
#   verify.sh gen      <kit-dir> [quick|all]
#   verify.sh analyse  <kit-dir> <recordings-dir | session-take.wav> [report-dir] [--update-doc]
#   verify.sh simulate <kit-dir> <out-dir> [x32-verify simulate options...]   (offline dry run)
#   verify.sh scenes   [--update-doc]
#
# See tools/verify-hardware/README.md.
set -eu
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cargo build --release -q --manifest-path "$ROOT/Cargo.toml" -p x32-render --bin x32-verify
BIN="$ROOT/target/release/x32-verify"
DOC="$ROOT/docs/VERIFY-ON-HARDWARE.md"
cmd=${1:?usage: verify.sh gen|analyse|simulate|scenes ...}
shift
case "$cmd" in
  gen)
    exec "$BIN" gen --out "${1:?kit dir}" --tier "${2:-quick}"
    ;;
  analyse|compare)
    kit=${1:?kit dir}
    rec=${2:?recordings dir or session take .wav}
    out=${3:-verify-report}
    extra=""
    if [ "${4:-}" = "--update-doc" ] || [ "$out" = "--update-doc" ]; then
      [ "$out" = "--update-doc" ] && out=verify-report
      extra="--update-doc $DOC"
    fi
    if [ -f "$rec" ]; then src="--session $rec"; else src="--recordings $rec"; fi
    # shellcheck disable=SC2086
    exec "$BIN" analyse --kit "$kit" $src --out "$out" $extra
    ;;
  simulate)
    kit=${1:?kit dir}
    out=${2:?out dir}
    shift 2
    exec "$BIN" simulate --kit "$kit" --out "$out" "$@"
    ;;
  scenes)
    if [ "${1:-}" = "--update-doc" ]; then exec "$BIN" scenes --update-doc "$DOC"; fi
    exec "$BIN" scenes
    ;;
  *)
    echo "usage: verify.sh gen|analyse|simulate|scenes ..." >&2
    exit 2
    ;;
esac
