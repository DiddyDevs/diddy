#!/usr/bin/env bash
# Prints the workspace version (`[workspace.package]` in Cargo.toml). This is the
# single source for the macOS bundle and the Windows installer; release tags must
# be `v<this version>`.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
version=$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version = "\(.*\)"$/\1/p;}' "$root/Cargo.toml" | head -n 1)
if [[ -z "$version" ]]; then
	echo "error: no version found in $root/Cargo.toml" >&2
	exit 1
fi
printf '%s\n' "$version"
