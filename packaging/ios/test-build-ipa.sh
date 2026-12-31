#!/usr/bin/env bash
# Exercise real IPA packing and cleanup without Xcode or a Rust build.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/repo/packaging/ios" "$tmp/bin" "$tmp/caller" "$tmp/work"
cp "$root/LICENSE" "$tmp/repo/"
cp "$root/packaging/version.sh" "$tmp/repo/packaging/"
cp "$root/packaging/ios/"{build-ipa.sh,Info.plist} "$tmp/repo/packaging/ios/"
ln -s "$root/ios" "$tmp/repo/ios"
for tool in cargo xcrun sips plutil codesign; do
	printf '#!/bin/sh\nexit 0\n' > "$tmp/bin/$tool"
	chmod +x "$tmp/bin/$tool"
done
export PATH="$tmp/bin:$PATH" TMPDIR="$tmp/work" DIDDY_VERSION=1.2.3
export CARGO_TARGET_DIR="$tmp/target"
for target in aarch64-apple-ios aarch64-apple-ios-sim; do
	mkdir -p "$CARGO_TARGET_DIR/$target/release"
	touch "$CARGO_TARGET_DIR/$target/release/diddy-ios"
done

cd "$tmp/caller"
build="$tmp/repo/packaging/ios/build-ipa.sh"
unset DIDDY_DIST_DIR
for dir in "" dist "$tmp/absolute" "with spaces"; do
	if [[ -n "$dir" ]]; then
		export DIDDY_DIST_DIR="$dir"
	fi
	"$build"
	[[ -z "$(ls -A "$TMPDIR")" ]]
	unzip -tq "${dir:-$tmp/repo/dist}/Diddy-1.2.3-ios.ipa" Payload/Diddy.app/diddy-ios
done
DIDDY_DIST_DIR="sim output" "$build" --simulator
[[ -f "sim output/Diddy-simulator.app/diddy-ios" ]]
