#!/usr/bin/env bash
# Builds a universal (arm64 + x86_64) Diddy.app and packs it into a .dmg.
#
# Signing and notarisation are optional. Without the variables below the result
# is an ad-hoc signed build that runs only after the user opens it via the
# context menu (or `xattr -dr com.apple.quarantine`).
#
#   MACOS_SIGNING_IDENTITY  "Developer ID Application: Name (TEAMID)"; enables
#                           hardened-runtime signing of the app and the dmg.
#   Notarisation needs the identity plus one of:
#     APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD       (app-specific password)
#     APPLE_API_KEY_PATH, APPLE_API_KEY_ID, APPLE_API_ISSUER_ID   (App Store Connect key)
#   DIDDY_DIST_DIR          output directory, default <repo>/dist
#   DIDDY_BINARY_ARM64, DIDDY_BINARY_X86_64
#                           already built `diddy` binaries for the two architectures
#                           (both or neither). The release pipeline builds them in
#                           parallel jobs; without them this script builds both.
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
identity=${MACOS_SIGNING_IDENTITY:-}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

require() {
	if ! command -v "$1" >/dev/null 2>&1; then
		echo "error: $1 is required" >&2
		exit 1
	fi
}
for tool in lipo rsvg-convert iconutil codesign hdiutil python3; do
	require "$tool"
done

# 1. Build both architectures with the locked dependency set, unless they are given.
arm64_binary=${DIDDY_BINARY_ARM64:-}
x86_64_binary=${DIDDY_BINARY_X86_64:-}
if [[ -n "$arm64_binary" || -n "$x86_64_binary" ]]; then
	if [[ -z "$arm64_binary" || -z "$x86_64_binary" ]]; then
		echo "error: set both DIDDY_BINARY_ARM64 and DIDDY_BINARY_X86_64, or neither" >&2
		exit 1
	fi
else
	require cargo
	if command -v rustup >/dev/null 2>&1; then
		rustup target add aarch64-apple-darwin x86_64-apple-darwin
	fi
	for target in aarch64-apple-darwin x86_64-apple-darwin; do
		cargo build --locked --release -p diddy --target "$target"
	done
	arm64_binary="$root/target/aarch64-apple-darwin/release/diddy"
	x86_64_binary="$root/target/x86_64-apple-darwin/release/diddy"
fi

# 2. Join the two binaries into one universal executable.
lipo -create -output "$work/diddy" "$arm64_binary" "$x86_64_binary"
lipo -info "$work/diddy"
lipo "$work/diddy" -verify_arch arm64 x86_64

# 3. Assemble the bundle.
app="$work/Diddy.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
cp "$work/diddy" "$contents/MacOS/diddy"
# Binaries handed over as workflow artifacts lose their executable bit.
chmod 755 "$contents/MacOS/diddy"
sed "s/__VERSION__/$bundle_version/g" "$packaging/macos/Info.plist" > "$contents/Info.plist"
printf 'APPL????' > "$contents/PkgInfo"

# 4. Icon: rasterise the SVG at every size an .icns needs, then pack it.
svg="$root/assets/icons/diddy-pink-rounded.svg"
iconset="$work/AppIcon.iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
	rsvg-convert -w "$size" -h "$size" "$svg" -o "$iconset/icon_${size}x${size}.png"
	rsvg-convert -w "$((size * 2))" -h "$((size * 2))" "$svg" -o "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$iconset" -o "$contents/Resources/AppIcon.icns"

# 5. Sign. Signing the app last is required: lipo invalidates the per-architecture
#    signatures. The hardened runtime is what notarisation demands.
if [[ -n "$identity" ]]; then
	codesign --force --timestamp --options runtime \
		--entitlements "$packaging/macos/entitlements.plist" \
		--sign "$identity" "$app"
else
	echo "note: MACOS_SIGNING_IDENTITY not set, signing ad-hoc (not distributable)"
	codesign --force --sign - "$app"
fi
codesign --verify --strict --verbose=2 "$app"

# 6. Disk image with the usual drag-to-Applications layout.
stage="$work/dmg"
mkdir -p "$stage" "$dist"
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
dmg="$dist/Diddy-$version-macos-universal.dmg"
rm -f "$dmg"
hdiutil create -volname "Diddy $version" -srcfolder "$stage" -ov -format UDZO "$dmg"

# 7. Sign and notarise the dmg. Stapling attaches the ticket, so Gatekeeper
#    accepts it offline.
notarise() {
	local file=$1
	shift
	local out="$work/notary.json"
	if ! xcrun notarytool submit "$file" "$@" --wait --output-format json > "$out"; then
		cat "$out" >&2 || true
		echo "error: notarytool submit failed" >&2
		exit 1
	fi
	local status id
	status=$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1])).get("status", ""))' "$out")
	id=$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1])).get("id", ""))' "$out")
	if [[ "$status" != "Accepted" ]]; then
		echo "error: notarisation finished with status '$status'; log:" >&2
		xcrun notarytool log "$id" "$@" >&2 || true
		exit 1
	fi
	xcrun stapler staple "$file"
	xcrun stapler validate "$file"
}

if [[ -n "$identity" ]]; then
	codesign --force --timestamp --sign "$identity" "$dmg"
	if [[ -n "${APPLE_API_KEY_PATH:-}" && -n "${APPLE_API_KEY_ID:-}" && -n "${APPLE_API_ISSUER_ID:-}" ]]; then
		notarise "$dmg" --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID"
	elif [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
		# "@env:" keeps the password out of the process list.
		notarise "$dmg" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "@env:APPLE_APP_PASSWORD"
	else
		echo "note: notarisation skipped, no Apple credentials set"
	fi
else
	echo "note: signing and notarisation skipped, MACOS_SIGNING_IDENTITY not set"
fi

shasum -a 256 "$dmg" > "$dmg.sha256"
echo "built $dmg"
