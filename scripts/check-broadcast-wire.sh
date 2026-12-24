#!/bin/sh
# Checks that the recording extension of the iOS app (ios/DiddyBroadcast) and Diddy speak the same
# format. Needs a Swift toolchain, on any system; the tests of diddy-call read the file that this
# compares with. After a change to the format: scripts/check-broadcast-wire.sh --update
set -eu
cd "$(dirname "$0")/.."
fixture=crates/diddy-call/src/broadcast/fixtures/extension.bin
# The same text as in the test `a_message_is_what_the_extension_reads`.
config='{"maxPixels":1920,"fps":15,"quality":0.75,"audio":true}'
grep -qF "$config" crates/diddy-call/src/broadcast/wire.rs
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
"${SWIFTC:-swiftc}" -parse-as-library -o "$work/wire" ios/DiddyBroadcast/BroadcastWire.swift ios/Tools/wire.swift
"$work/wire" "$config" > "$work/extension.bin"
if [ "${1:-}" = --update ]; then
    cp "$work/extension.bin" "$fixture"
fi
cmp "$work/extension.bin" "$fixture"
echo "The extension and Diddy speak the same format."
