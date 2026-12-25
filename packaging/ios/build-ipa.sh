#!/usr/bin/env bash
# Builds Diddy for iPhone and iPad with its screen recording extension and packs both into an .ipa.
# The .ipa is not signed: whoever installs it signs it with their own Apple ID, for example with
# `xtool install Diddy-<version>-ios.ipa` (https://xtool.sh).
#
#   DIDDY_DIST_DIR          output directory, default <repo>/dist
#   DIDDY_VERSION           version for the bundle and the file name, see packaging/version.sh
#
# Requires macOS with Xcode and rustup. The third-party
# notices go into the app when `cargo xtask notices` has written them.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
packaging="$root/packaging"
version=$("$packaging/version.sh")
bundle_version=$("$packaging/version.sh" --numeric)
dist=${DIDDY_DIST_DIR:-$root/dist}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export IPHONEOS_DEPLOYMENT_TARGET=16.0

for tool in cargo xcrun sips zip; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "error: $tool is required" >&2
		exit 1
	fi
done
sdk=$(xcrun --sdk iphoneos --show-sdk-path)

# 1. The app. Debug builds are no use on a phone: their stack is too small for the grammars of the
#    syntax highlighting.
(cd "$root" && cargo build --locked --release -p diddy-ios --target aarch64-apple-ios)
app="$work/Payload/Diddy.app"
mkdir -p "$app"
cp "${CARGO_TARGET_DIR:-$root/target}/aarch64-apple-ios/release/diddy-ios" "$app/diddy-ios"
sed "s/__VERSION__/$bundle_version/g" "$packaging/ios/Info.plist" > "$app/Info.plist"
printf 'APPL????' > "$app/PkgInfo"
cp "$root/LICENSE" "$app/LICENSE.txt"
if [[ -f "$root/THIRD_PARTY_NOTICES.md" ]]; then
	cp "$root/THIRD_PARTY_NOTICES.md" "$app/THIRD_PARTY_NOTICES.txt"
fi

# 2. The icons one can choose from (crates/diddy-ui/src/app_icon.rs), pink being the one it starts
#    with. They have no transparent corners: iOS rounds them itself.
for icon in "$packaging"/ios/icons/*.png; do
	name=$(basename "$icon" .png)
	while read -r side size; do
		sips -s format png -z "$side" "$side" "$icon" --out "$app/$name$size.png" >/dev/null
	done <<-'SIZES'
		120 60x60@2x
		180 60x60@3x
		152 76x76@2x~ipad
		167 83.5x83.5@2x~ipad
	SIZES
done

# 3. The extension that records the whole screen.
extension="$app/PlugIns/DiddyBroadcast.appex"
mkdir -p "$extension"
xcrun --sdk iphoneos swiftc -O -whole-module-optimization -parse-as-library -application-extension \
	-module-name DiddyBroadcast -target "arm64-apple-ios$IPHONEOS_DEPLOYMENT_TARGET" -sdk "$sdk" \
	-Xlinker -e -Xlinker _NSExtensionMain -framework ReplayKit \
	-o "$extension/DiddyBroadcast" "$root"/ios/DiddyBroadcast/*.swift
sed "s/__VERSION__/$bundle_version/g" "$root/ios/DiddyBroadcast/Info.plist" > "$extension/Info.plist"
cp -R "$root"/ios/DiddyBroadcast/*.lproj "$extension/"

for list in "$app/Info.plist" "$extension/Info.plist"; do
	plutil -lint "$list"
done

# 4. Pack.
mkdir -p "$dist"
ipa="$dist/Diddy-$version-ios.ipa"
rm -f "$ipa"
(cd "$work" && zip -qry "$ipa" Payload)
echo "built $ipa ($(du -h "$ipa" | cut -f1))"
