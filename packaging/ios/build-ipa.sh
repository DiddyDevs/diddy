#!/usr/bin/env bash
# Builds Diddy for iPhone and iPad with its screen recording extension and packs both into an .ipa.
# The .ipa is not signed: whoever installs it signs it with their own Apple ID, for example with
# `xtool install Diddy-<version>-ios.ipa` (https://xtool.sh).
#
#   DIDDY_DIST_DIR          output directory, default <repo>/dist
#   DIDDY_VERSION           version for the bundle and the file name, see packaging/version.sh
#   DIDDY_IOS_FEATURES      Cargo features of diddy-ios, such as test-control
#
# With --simulator it builds dist/Diddy-simulator.app for the simulator of an Apple silicon Mac
# instead (`xcrun simctl install booted dist/Diddy-simulator.app`).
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
target=aarch64-apple-ios
swift_target="arm64-apple-ios$IPHONEOS_DEPLOYMENT_TARGET"
sdk_name=iphoneos
platform=iPhoneOS
link=()
if [[ "${1:-}" == --simulator ]]; then
	target=aarch64-apple-ios-sim
	swift_target="$swift_target-simulator"
	sdk_name=iphonesimulator
	platform=iPhoneSimulator
	# The simulator reads what an app may do, here use the keychain, from the program itself.
	link=(-C "link-arg=-Wl,-sectcreate,__TEXT,__entitlements,$packaging/ios/simulator/entitlements.plist")
fi

for tool in cargo xcrun sips zip; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "error: $tool is required" >&2
		exit 1
	fi
done
sdk=$(xcrun --sdk "$sdk_name" --show-sdk-path)

# 1. The app. Debug builds are no use on a phone: their stack is too small for the grammars of the
#    syntax highlighting.
(cd "$root" && cargo rustc --locked --release -p diddy-ios --bin diddy-ios --target "$target" \
	--features "${DIDDY_IOS_FEATURES:-}" -- ${link[@]+"${link[@]}"})
app="$work/Payload/Diddy.app"
mkdir -p "$app"
cp "${CARGO_TARGET_DIR:-$root/target}/$target/release/diddy-ios" "$app/diddy-ios"
fill_in() {
	sed -e "s/__VERSION__/$bundle_version/g" -e "s/<string>iPhoneOS</<string>$platform</" "$1"
}
fill_in "$packaging/ios/Info.plist" > "$app/Info.plist"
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
xcrun --sdk "$sdk_name" swiftc -O -whole-module-optimization -parse-as-library -application-extension \
	-module-name DiddyBroadcast -target "$swift_target" -sdk "$sdk" \
	-Xlinker -e -Xlinker _NSExtensionMain -framework ReplayKit \
	-o "$extension/DiddyBroadcast" "$root"/ios/DiddyBroadcast/*.swift
fill_in "$root/ios/DiddyBroadcast/Info.plist" > "$extension/Info.plist"
cp -R "$root"/ios/DiddyBroadcast/*.lproj "$extension/"

for list in "$app/Info.plist" "$extension/Info.plist"; do
	plutil -lint "$list"
done

# 4. Pack.
mkdir -p "$dist"
# Keep relative output paths anchored to the caller when zip runs from $work.
if [[ "$dist" != /* ]]; then
	dist="$PWD/$dist"
fi
if [[ "$platform" == iPhoneSimulator ]]; then
	codesign --force --sign - "$extension"
	codesign --force --sign - "$app"
	rm -rf "$dist/Diddy-simulator.app"
	mv "$app" "$dist/Diddy-simulator.app"
	echo "built $dist/Diddy-simulator.app"
	exit
fi
ipa="$dist/Diddy-$version-ios.ipa"
rm -f "$ipa"
(cd "$work" && zip -qry "$ipa" Payload)
echo "built $ipa ($(du -h "$ipa" | cut -f1))"
