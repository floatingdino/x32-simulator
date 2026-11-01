#!/bin/bash
# One-line installer for a released build of X32 Simulator (macOS and Linux; X063, forked from
# wing-simulator tools/dist/get.sh, T073):
#
#   curl -fsSL https://github.com/floatingdino/x32-simulator/releases/latest/download/get.sh | bash
#
# The copy attached to a release installs that release (a frozen version); the copy in the repo
# installs the latest release. Override with X32SIM_VERSION=v0.2.0. Arguments after `bash -s --` go
# to the bundle's install.sh on macOS (e.g. `| bash -s -- --no-cli`).
#
# macOS (Apple silicon): downloads X32Simulator-macos-arm64.zip, checks it against SHA256SUMS.txt
#   and runs its install.sh: menu-bar app -> ~/Applications, tools -> ~/.local/bin, driver + docs ->
#   ~/Library/Application Support/X32Simulator/kit. It never runs sudo: it prints the one sudo
#   command that installs the audio driver. Builds are ad-hoc signed, not notarised.
# Linux: command-line tools only (no virtual audio device) -> ~/.local/bin, docs ->
#   ~/.local/share/x32-simulator.
# Testing/mirrors: X32SIM_BASE_URL replaces the download folder URL, X32SIM_REPO the GitHub repo.
set -euo pipefail

repo="${X32SIM_REPO:-floatingdino/x32-simulator}"
version="${X32SIM_VERSION:-@VERSION@}"
if [ "$version" = "@""VERSION@" ] || [ "$version" = latest ]; then
    base="https://github.com/$repo/releases/latest/download"
    version=latest
else
    base="https://github.com/$repo/releases/download/$version"
fi
base="${X32SIM_BASE_URL:-$base}"

os="$(uname -s)"
arch="$(uname -m)"
case "$os" in
    Darwin)
        asset=X32Simulator-macos-arm64.zip
        [ "$arch" = arm64 ] || echo "note: release builds are for Apple silicon; this Mac reports $arch" >&2
        ;;
    Linux)
        case "$arch" in
            x86_64 | amd64) asset=x32-sim-tools-linux-x86_64.tar.gz ;;
            aarch64 | arm64) asset=x32-sim-tools-linux-aarch64.tar.gz ;;
            *) echo "no Linux build for $arch; build from source (see README)" >&2; exit 1 ;;
        esac
        ;;
    *)
        echo "unsupported OS $os. On Windows run in PowerShell:" >&2
        echo "  irm https://github.com/$repo/releases/latest/download/get.ps1 | iex" >&2
        exit 1
        ;;
esac

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
echo "X32 Simulator ($version): downloading $asset"
curl -fL --progress-bar -o "$tmp/$asset" "$base/$asset"
if curl -fsSL -o "$tmp/SHA256SUMS.txt" "$base/SHA256SUMS.txt"; then
    want="$(awk -v f="$asset" '$2 == f || $2 == "*"f {print $1}' "$tmp/SHA256SUMS.txt")"
    if command -v shasum >/dev/null; then
        got="$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')"
    else
        got="$(sha256sum "$tmp/$asset" | awk '{print $1}')"
    fi
    if [ -z "$want" ] || [ "$want" != "$got" ]; then
        echo "checksum mismatch for $asset (expected '${want:-none}', got $got)" >&2
        exit 1
    fi
    echo "checksum ok"
else
    echo "warning: no SHA256SUMS.txt in this release; not verified" >&2
fi

mkdir "$tmp/x"
if [ "$os" = Darwin ]; then
    ditto -x -k "$tmp/$asset" "$tmp/x"
    dir="$(find "$tmp/x" -mindepth 1 -maxdepth 1 -type d -name 'X32Simulator-*' | head -n 1)"
    [ -n "$dir" ] || { echo "unexpected archive layout" >&2; exit 1; }
    # install.sh copies the driver and docs to the kit folder, so the temp dir can go afterwards
    bash "$dir/install.sh" "$@"
else
    tar -xzf "$tmp/$asset" -C "$tmp/x"
    dir="$(find "$tmp/x" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
    bin="$HOME/.local/bin"
    mkdir -p "$bin"
    cp "$dir"/bin/* "$bin/"
    echo "tools -> $bin"
    case ":$PATH:" in *":$bin:"*) ;; *) echo "note: add $bin to your PATH" ;; esac
    share="${X32SIM_SHARE_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/x32-simulator}"
    mkdir -p "$share"
    rm -rf "$share/docs"
    cp -R "$dir/docs" "$dir/README.md" "$share/"
    echo "docs -> $share"
fi
