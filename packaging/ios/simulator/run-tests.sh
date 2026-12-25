#!/usr/bin/env bash
# Runs the tests in DiddyUITests against dist/Diddy-simulator.app (packaging/ios/build-ipa.sh
# --simulator, with DIDDY_IOS_FEATURES=test-control) and collects their screenshots.
#
#   run-tests.sh <output directory> [<test class>[/<test>] ...]
#
#   DIDDY_SIMULATOR   the device type, default "iPhone 17 Pro"
#
# Requires Xcode, xcodegen and a Python that has matrix-synapse installed as `python3`.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/../../.." && pwd)
mkdir -p "$1"
out=$(cd "$1" && pwd)
shift
app="$root/dist/Diddy-simulator.app"
work=$(mktemp -d)
only=()
for test in "$@"; do only+=("-only-testing:DiddyUITests/$test"); done

python3 "$here/homeserver.py" start "$work/homeserver"

runtime=$(xcrun simctl list runtimes -j | python3 -c '
import json, sys
found = [r for r in json.load(sys.stdin)["runtimes"] if r["isAvailable"] and r["platform"] == "iOS"]
print(max(found, key=lambda r: [int(part) for part in r["version"].split(".")])["identifier"])')
device=$(xcrun simctl create diddy "${DIDDY_SIMULATOR:-iPhone 17 Pro}" "$runtime")
echo "simulator $device with $runtime"
finish() {
	xcrun simctl spawn "$device" log show --last 60m --style compact \
		--predicate 'process == "diddy-ios" OR (process IN {"SpringBoard", "runningboardd"} AND eventMessage CONTAINS "app.diddy.ios")' \
		> "$out/device.log" 2>/dev/null || true
	cp "$work"/homeserver/*.log "$out/" || true
	cp -R ~/Library/Logs/DiagnosticReports "$out/crashes" 2>/dev/null || true
	xcrun simctl delete "$device" || true
	pkill -f synapse.app.homeserver || true
	pkill -f simulator/helper.py || true
}
trap finish EXIT
xcrun simctl bootstatus "$device" -b
# The keyboard on the screen, not the one of the Mac.
defaults write com.apple.iphonesimulator ConnectHardwareKeyboard -bool false
xcrun simctl install "$device" "$app"
python3 "$here/helper.py" "$device" "$out" 2>/dev/null &
# A new simulator indexes and downloads for minutes, and is too slow to test meanwhile.
sleep 60
for _ in $(seq 60); do
	load=$(sysctl -n vm.loadavg | awk '{print int($2)}')
	((load > $(sysctl -n hw.ncpu) * 2)) || break
	sleep 10
done
echo "load $(sysctl -n vm.loadavg)"

(cd "$here" && xcodegen generate --spec project.yml --project "$work" --project-root "$here")
status=0
TEST_RUNNER_DIDDY_SHOTS="$out" xcodebuild test -project "$work/DiddySimulator.xcodeproj" \
	-scheme DiddyUITests -destination "id=$device" -derivedDataPath "$work/derived" \
	-resultBundlePath "$out/result.xcresult" ${only[@]+"${only[@]}"} > "$out/xcodebuild.log" 2>&1 || status=$?
# Not for a run of single tests.
if [[ ${#only[@]} == 0 ]]; then
	pkill -f simulator/helper.py || true
	python3 "$here/background.py" "$device" "$out" 2>&1 | tee "$out/background.log" || status=1
fi
grep -E "Test Case|error:|failed|XCTAssert|note:|^(keyboard of|badge|state|status|no picture)" "$out/xcodebuild.log" | tail -80 || true
rm -rf "$out/result.xcresult"
exit "$status"
