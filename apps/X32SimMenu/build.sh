#!/bin/sh
# Build X32SimMenu.app into apps/X32SimMenu/build/ (X054; forked from wing-simulator WingSimMenu, T064).
#
#   apps/X32SimMenu/build.sh            # release build
#   CONFIG=debug apps/X32SimMenu/build.sh
#
# Set X32SIM_REPO_ROOT="" for a distributed app that must never point at the build checkout.
# target/release/x32-sim, x32-render and x32-diff are copied into Contents/Resources/bin when they exist
# (`make build` or `cargo build --release -p x32-sim -p x32-render -p x32-diff`); the app falls back to
# <repo>/target/release (Info.plist X32SimRepoRoot), $X32SIM_BIN_DIR and $PATH.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
CONFIG=${CONFIG:-release}
VERSION=${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)}

cd "$HERE"
swift build -c "$CONFIG"
BIN=$(swift build -c "$CONFIG" --show-bin-path)

APP="$HERE/build/X32SimMenu.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/bin"
cp "$BIN/X32SimMenu" "$APP/Contents/MacOS/X32SimMenu"
sed -e "s|@REPO_ROOT@|${X32SIM_REPO_ROOT-$ROOT}|" -e "s|@VERSION@|${VERSION:-0.1.0}|" "$HERE/Info.plist.in" \
    > "$APP/Contents/Info.plist"
for tool in x32-sim x32-render x32-diff; do
    if [ -x "$ROOT/target/release/$tool" ]; then
        cp "$ROOT/target/release/$tool" "$APP/Contents/Resources/bin/$tool"
    else
        echo "build.sh: note: $ROOT/target/release/$tool not built; the app will look in target/release and PATH at run time" >&2
    fi
done
codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || echo "build.sh: note: ad-hoc codesign failed" >&2
for tool in x32-sim x32-render x32-diff; do
    [ -x "$APP/Contents/Resources/bin/$tool" ] && "$APP/Contents/Resources/bin/$tool" --version
done
echo "built $APP"
