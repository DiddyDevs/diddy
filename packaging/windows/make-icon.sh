#!/usr/bin/env bash
# Generates packaging/windows/diddy.ico (multi-size, PNG entries) from the app SVG.
# Used by the Windows release workflow and for local builds on Windows; the file is
# not committed. Needs rsvg-convert (librsvg) and python3.
#
#   packaging/windows/make-icon.sh [output.ico]
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
svg="$root/assets/icons/diddy-pink-rounded.svg"
out=${1:-$root/packaging/windows/diddy.ico}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

sizes=(16 24 32 48 64 128 256)
pngs=()
for size in "${sizes[@]}"; do
	rsvg-convert -w "$size" -h "$size" "$svg" -o "$work/$size.png"
	pngs+=("$work/$size.png")
done

# An ICO is a small header plus one directory entry per image. Vista and later
# accept PNG payloads, so no image library is needed.
python3 -I - "$out" "${pngs[@]}" <<'PY'
import struct
import sys

out, pngs = sys.argv[1], sys.argv[2:]
offset = 6 + 16 * len(pngs)
entries, blobs = [], []
for path in pngs:
    with open(path, "rb") as f:
        blob = f.read()
    # The PNG IHDR chunk holds width and height at bytes 16..24 (big-endian).
    width, height = struct.unpack(">II", blob[16:24])
    entries.append(struct.pack(
        "<BBBBHHII",
        width if width < 256 else 0,
        height if height < 256 else 0,
        0, 0, 1, 32, len(blob), offset,
    ))
    blobs.append(blob)
    offset += len(blob)
with open(out, "wb") as f:
    f.write(struct.pack("<HHH", 0, 1, len(pngs)))
    for entry in entries:
        f.write(entry)
    for blob in blobs:
        f.write(blob)
PY
echo "wrote $out"
