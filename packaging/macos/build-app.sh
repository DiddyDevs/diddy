#!/usr/bin/env bash
# Builds Diddy.app for Apple silicon (arm64) and packs it into a .dmg. Intel Macs are not
# supported: GitHub's Intel macOS runners are scarce and slow, and lipo-ing two builds needed
# three macOS runners per release.
#
# The bundle ships THIRD_PARTY_NOTICES.md from the repository root: write it first with
# `cargo xtask notices` (needs cargo-about).
#
# The app is ad-hoc signed and not notarised: Gatekeeper blocks the first start until the
# user allows it under System Settings → Privacy & Security (or runs
# `xattr -dr com.apple.quarantine /Applications/Diddy.app`).
#
#   DIDDY_DIST_DIR          output directory, default <repo>/dist
#   DIDDY_BINARY            an already built arm64 `diddy` binary; without it this script
#                           builds one
#   DIDDY_VERSION           version for the bundle and the file name, default the one in
#                           Cargo.toml (see packaging/version.sh)
#
# Requires macOS with Xcode command line tools, rsvg-convert (`brew install librsvg`)
# and, unless the binaries are given, rustup.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
packaging="$root/packaging"
version=$("$packaging/version.sh")
# Apple bundle versions are plain numbers; nightlies and previews keep their suffix in file names.
bundle_version=$("$packaging/version.sh" --numeric)
dist=${DIDDY_DIST_DIR:-$root/dist}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

require() {
	if ! command -v "$1" >/dev/null 2>&1; then
		echo "error: $1 is required" >&2
		exit 1
	fi
}
for tool in lipo rsvg-convert iconutil codesign hdiutil; do
	require "$tool"
done
notices="$root/THIRD_PARTY_NOTICES.md"
if [[ ! -f "$notices" ]]; then
	echo "error: no $notices: run 'cargo xtask notices' first" >&2
	exit 1
fi

# 1. Build with the locked dependency set, unless a binary is given.
binary=${DIDDY_BINARY:-}
if [[ -z "$binary" ]]; then
	require cargo
	if command -v rustup >/dev/null 2>&1; then
		rustup target add aarch64-apple-darwin
	fi
	cargo build --locked --release -p diddy --target aarch64-apple-darwin
	binary="$root/target/aarch64-apple-darwin/release/diddy"
fi
lipo "$binary" -verify_arch arm64
cp "$binary" "$work/diddy"

# 2. Assemble the bundle.
app="$work/Diddy.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
cp "$work/diddy" "$contents/MacOS/diddy"
# Binaries handed over as workflow artifacts lose their executable bit.
chmod 755 "$contents/MacOS/diddy"
sed "s/__VERSION__/$bundle_version/g" "$packaging/macos/Info.plist" > "$contents/Info.plist"
printf 'APPL????' > "$contents/PkgInfo"

# 3. Icon: rasterise the SVG at every size an .icns needs, then pack it. The SVG is the
#    full-bleed tile; Apple's icon grid keeps 100 of every 1024 px transparent around it
#    (an 824 px tile), or the icon looks larger than its neighbours in the Dock and Finder.
svg="$root/assets/icons/diddy-pink-rounded.svg"
iconset="$work/AppIcon.iconset"
mkdir -p "$iconset"
render_icon() { # <pixel size> <output>
	local size=$1 pad=$((($1 * 100 + 512) / 1024))
	rsvg-convert -w "$((size - 2 * pad))" -h "$((size - 2 * pad))" \
		--page-width "$size" --page-height "$size" --left "$pad" --top "$pad" "$svg" -o "$2"
}
for size in 16 32 128 256 512; do
	render_icon "$size" "$iconset/icon_${size}x${size}.png"
	render_icon "$((size * 2))" "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$iconset" -o "$contents/Resources/AppIcon.icns"

# The license and the third-party notices, as .txt so that macOS opens them. Before signing:
# the signature covers the resources.
cp "$root/LICENSE" "$contents/Resources/LICENSE.txt"
cp "$notices" "$contents/Resources/THIRD_PARTY_NOTICES.txt"

# 4. Sign ad-hoc, last: the signature covers the whole bundle, and Apple silicon refuses to
#    run unsigned code.
codesign --force --sign - "$app"
codesign --verify --strict --verbose=2 "$app"

# 5. Disk image with the usual drag-to-Applications layout.
stage="$work/dmg"
mkdir -p "$stage" "$dist"
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
dmg="$dist/Diddy-$version-macos-arm64.dmg"
rm -f "$dmg"
hdiutil create -volname "Diddy $version" -srcfolder "$stage" -ov -format UDZO "$dmg"

shasum -a 256 "$dmg" > "$dmg.sha256"
echo "built $dmg"
