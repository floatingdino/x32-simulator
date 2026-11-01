#!/bin/bash
# Assemble dist/X32Simulator-<version>/ (X063; forked from wing-simulator tools/dist/dist.sh, T073).
# Run via `make dist`.
#
# Needs: Rust toolchain, Xcode command-line tools (swift, codesign), cmake (driver; libASPL is fetched
# by CMake on the first driver build, so that needs network once). Never uses sudo, never installs
# anything, never touches a running daemon. Signing is ad-hoc only (`codesign -s -`): there is no Apple
# Developer ID, so nothing is notarised (README "Limitations").
#
# Layout:
#   X32Simulator.driver   HAL plug-in (install.sh prints the one sudo step that installs it)
#   X32SimMenu.app        menu-bar app with x32-sim, x32-render, x32-diff in Contents/Resources/bin
#   bin/                  x32-sim, x32-render, x32-diff (command-line copies)
#   docs/user/, README.md, install.sh, install-driver.sh (root), uninstall.sh, VERSION, SHA256SUMS
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
# X32SIM_VERSION (the release workflow passes the tag without "v") overrides Cargo.toml's version.
version="${X32SIM_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)}"
out="$root/dist/X32Simulator-$version"
tools=(x32-sim x32-render x32-diff)

echo "== release binaries"
cargo build --release -p x32-sim -p x32-render -p x32-diff

echo "== driver"
if [ "${DIST_REBUILD_DRIVER:-0}" = 1 ] || [ ! -d driver/build/X32Simulator.driver ]; then
    driver/build.sh
else
    echo "   reusing driver/build/X32Simulator.driver (DIST_REBUILD_DRIVER=1 to rebuild)"
fi

echo "== menu-bar app (bundles ${tools[*]} in Contents/Resources/bin)"
X32SIM_REPO_ROOT="" VERSION="$version" apps/X32SimMenu/build.sh

echo "== assembling $out"
rm -rf "$out"
mkdir -p "$out/bin" "$out/docs"
for t in "${tools[@]}"; do
    cp "target/release/$t" "$out/bin/$t"
    codesign --force --sign - "$out/bin/$t"
done
cp -R driver/build/X32Simulator.driver "$out/X32Simulator.driver"
codesign --force --deep --sign - "$out/X32Simulator.driver"
cp -R apps/X32SimMenu/build/X32SimMenu.app "$out/X32SimMenu.app"
codesign --force --deep --sign - "$out/X32SimMenu.app"
cp -R docs/user "$out/docs/user"
cp README.md "$out/README.md"
cp crates/x32-hostio/hostio.example.toml "$out/docs/hostio.example.toml"
cp tools/dist/install.sh tools/dist/install-driver.sh tools/dist/uninstall.sh "$out/"
chmod +x "$out/install.sh" "$out/install-driver.sh" "$out/uninstall.sh"
echo "$version" > "$out/VERSION"

echo "== verifying"
for b in "$out"/bin/* "$out/X32Simulator.driver" "$out/X32SimMenu.app"; do
    codesign --verify --deep --strict "$b"
done
for t in "${tools[@]}"; do
    test -x "$out/X32SimMenu.app/Contents/Resources/bin/$t" || { echo "missing $t inside the app" >&2; exit 1; }
    "$out/bin/$t" --version
done
# the distributed app must not point at this checkout
if /usr/libexec/PlistBuddy -c "Print :X32SimRepoRoot" "$out/X32SimMenu.app/Contents/Info.plist" 2>/dev/null | grep -q .; then
    echo "X32SimMenu.app Info.plist still names a repo root" >&2
    exit 1
fi
for s in install.sh install-driver.sh uninstall.sh; do bash -n "$out/$s"; done
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 shasum -a 256 > SHA256SUMS)

echo "== done: $out"
du -sh "$out"
echo "Zip for sharing: (cd dist && ditto -c -k --keepParent X32Simulator-$version X32Simulator-macos-arm64.zip)"
