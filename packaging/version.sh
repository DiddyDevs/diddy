#!/usr/bin/env bash
# Prints the workspace version (`[workspace.package]` in Cargo.toml). This is the
# single source for the macOS bundle and the Windows installer; release tags must
# be `v<this version>`.
#
#   packaging/version.sh            0.2.1 or 0.2.1-nightly.20261119.42
#   packaging/version.sh --numeric  0.2.1: what Apple bundle versions and Windows
#                                   VersionInfo accept (no pre-release suffix)
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
version=$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version = "\(.*\)"$/\1/p;}' "$root/Cargo.toml" | head -n 1)
if [[ -z "$version" ]]; then
	echo "error: no version found in $root/Cargo.toml" >&2
	exit 1
fi
if [[ "${1:-}" == "--numeric" ]]; then
	version=${version%%-*}
fi
printf '%s\n' "$version"
