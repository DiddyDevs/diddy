#!/usr/bin/env bash
# Build a Diddy AppImage from an already built release binary.
#
# Usage:
#   packaging/linux/build-appimage.sh <path-to-diddy-binary> [output-dir]
#
# The binary is expected to be a plain Linux ELF executable, e.g.
#   cargo build --release && packaging/linux/build-appimage.sh target/release/diddy
#
# The AppImage ships THIRD_PARTY_NOTICES.md from the repository root: write it first with
# `cargo xtask notices`.
#
# Requirements:
#   - rsvg-convert (from librsvg2-bin) to rasterise the SVG icon, AppImages
#     need a PNG for the desktop entry.
#   - curl or wget to download the pinned tools below.
#   - FUSE to run the tools; without FUSE the script falls back to
#     --appimage-extract-and-run, which works everywhere.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BINARY="${1:?usage: build-appimage.sh <path-to-diddy-binary> [output-dir]}"
OUT_DIR="${2:-$REPO_ROOT/target/appimage}"

# Pinned tool versions. Neither project publishes checksums with their
# releases, so the sha256 sums below were computed from the downloaded files
# and are verified here; bump both together when updating a version.
LINUXDEPLOY_VERSION="1-alpha-20251107-1"
LINUXDEPLOY_SHA256="c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d"
APPIMAGETOOL_VERSION="1.9.1"
APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"

TOOLS_DIR="${TOOLS_DIR:-$REPO_ROOT/target/appimage-tools}"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# Version from the workspace manifest; the first "version = " line is
# [workspace.package]'s. Override with DIDDY_VERSION for odd cases.
VERSION="${DIDDY_VERSION:-$(sed -n -E 's/^version = "([^"]+)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -n1)}"
[ -n "$VERSION" ] || { echo "could not determine the version from Cargo.toml" >&2; exit 1; }

[ -x "$BINARY" ] || { echo "not an executable: $BINARY" >&2; exit 1; }
NOTICES="$REPO_ROOT/THIRD_PARTY_NOTICES.md"
[ -f "$NOTICES" ] || { echo "no $NOTICES: run 'cargo xtask notices' first" >&2; exit 1; }

ARCH="$(uname -m)"
case "$ARCH" in
    x86_64) ;;
    aarch64)
        LINUXDEPLOY_SHA256="620095110d693282b8ebeb244a95b5e911cf8f65f76c88b4b47d16ae6346fcff"
        APPIMAGETOOL_SHA256="f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158"
        ;;
    *) echo "Unsupported AppImage architecture: $ARCH" >&2; exit 1 ;;
esac

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

fetch() {
    # fetch <url> <destination> <expected-sha256>
    local url="$1" dest="$2" expected="$3"
    if [ -f "$dest" ] && [ "$(sha256_of "$dest")" = "$expected" ]; then
        return 0
    fi
    echo "Downloading $url"
    if command -v curl >/dev/null 2>&1; then
        curl -fL --retry 3 -o "$dest" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$dest" "$url"
    else
        echo "need curl or wget to download $url" >&2
        exit 1
    fi
    local actual
    actual="$(sha256_of "$dest")"
    if [ "$actual" != "$expected" ]; then
        echo "checksum mismatch for $dest:" >&2
        echo "  expected $expected" >&2
        echo "  actual   $actual" >&2
        exit 1
    fi
}

run_appimage() {
    # Run an AppImage tool, falling back to --appimage-extract-and-run when
    # FUSE is unavailable (common on minimal systems and CI runners).
    local tool="$1"
    shift
    if "$tool" --version >/dev/null 2>&1; then
        "$tool" "$@"
    else
        "$tool" --appimage-extract-and-run "$@"
    fi
}

mkdir -p "$TOOLS_DIR"
LINUXDEPLOY="$TOOLS_DIR/linuxdeploy-${LINUXDEPLOY_VERSION}-${ARCH}.AppImage"
APPIMAGETOOL="$TOOLS_DIR/appimagetool-${APPIMAGETOOL_VERSION}-${ARCH}.AppImage"

fetch "https://github.com/linuxdeploy/linuxdeploy/releases/download/${LINUXDEPLOY_VERSION}/linuxdeploy-${ARCH}.AppImage" \
    "$LINUXDEPLOY" "$LINUXDEPLOY_SHA256"
fetch "https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VERSION}/appimagetool-${ARCH}.AppImage" \
    "$APPIMAGETOOL" "$APPIMAGETOOL_SHA256"
chmod +x "$LINUXDEPLOY" "$APPIMAGETOOL"

# Assemble the AppDir. linuxdeploy fills in the shared libraries and the
# AppRun; the icon and metadata files are copied in by hand because
# linuxdeploy does not manage AppStream metadata.
APPDIR="$WORK_DIR/Diddy.AppDir"
mkdir -p "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/metainfo" \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps" \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps" \
    "$APPDIR/usr/share/doc/diddy"

cp "$BINARY" "$APPDIR/usr/bin/diddy"
cp "$REPO_ROOT/LICENSE" "$NOTICES" "$APPDIR/usr/share/doc/diddy/"
cp "$REPO_ROOT/packaging/linux/app.diddy.Diddy.desktop" "$APPDIR/"
cp "$REPO_ROOT/packaging/linux/app.diddy.Diddy.metainfo.xml" "$APPDIR/usr/share/metainfo/"
cp "$REPO_ROOT/assets/icons/diddy-pink-rounded.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/app.diddy.Diddy.svg"
# AppImages need a PNG icon at the AppDir root; rasterise it from the SVG.
rsvg-convert -w 256 -h 256 "$REPO_ROOT/assets/icons/diddy-pink-rounded.svg" -o "$APPDIR/app.diddy.Diddy.png"
cp "$APPDIR/app.diddy.Diddy.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/app.diddy.Diddy.png"

run_appimage "$LINUXDEPLOY" \
    --appdir "$APPDIR" \
    --executable "$APPDIR/usr/bin/diddy" \
    --desktop-file "$APPDIR/app.diddy.Diddy.desktop" \
    --icon-file "$APPDIR/usr/share/icons/hicolor/scalable/apps/app.diddy.Diddy.svg" \
    --icon-filename app.diddy.Diddy

mkdir -p "$OUT_DIR"
OUTPUT="$OUT_DIR/Diddy-${VERSION}-${ARCH}.AppImage"
ARCH="$ARCH" run_appimage "$APPIMAGETOOL" "$APPDIR" "$OUTPUT"

echo "Built $OUTPUT"