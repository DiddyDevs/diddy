"""What the Rust caches of checks.yml hold beyond the dependencies that rust-cache keeps.

`rust_cache.py restored` (after the cache is restored)
    Lets Cargo reuse the vendored crates (vendor/) of the cache. Cargo compares modification
    times, and a checkout makes every source newer than any cached build, so these crates, which
    hardly ever change, were compiled in every run, with everything that depends on them waiting.
    A file whose content the cache was built from gets an old time; any other keeps its new one
    and is compiled as before.

`rust_cache.py save` (before the cache is saved)
    Writes down the contents of those files for the above, and removes what a later run cannot use:
    - our own crates, whose sources are always newer (see above),
    - libwebrtc, which webrtc-sys unpacks below target: 720 MB and 53,000 of 55,000 files, which
      made restoring the cache slow. Only the build script of webrtc-sys reads them (the library
      itself is part of its rlib), and downloads them again should it have to run again.

Run it in the workspace. $SOURCES names the list of vendored files, which the cache keeps.
"""

import hashlib
import os
import shutil
import sys
from pathlib import Path

OLD = 946_684_800  # 2000-01-01, older than any build


def contents(workspace):
    """The SHA-256 of every file the vendored crates are built from, by its path in the workspace.

    Clippy names its configuration as a source of every crate it checks.
    """
    paths = [workspace / "clippy.toml", *sorted((workspace / "vendor").rglob("*"))]
    return {
        path.relative_to(workspace).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in paths
        if path.is_file()
    }


def restored(workspace, sources):
    """Ages the vendored files the cache was built from; returns how many, of how many."""
    current = contents(workspace)
    built = {}
    if sources.exists():
        for line in sources.read_text("utf-8").splitlines():
            digest, _, name = line.partition(" ")
            built[name] = digest
    same = [name for name, digest in current.items() if built.get(name) == digest]
    for name in same:
        os.utime(workspace / name, (OLD, OLD))
    return len(same), len(current)


def save(workspace, sources):
    """Prepares target/ci, and that of every other target, for the cache; returns the directories
    it removed."""
    lines = [f"{digest} {name}\n" for name, digest in contents(workspace).items()]
    sources.write_text("".join(lines), "utf-8", newline="\n")
    crates = sorted((workspace / "crates").iterdir())
    target = workspace / "target"
    unused = []
    for build in [target / "ci/build", *sorted(target.glob("*/ci/build"))]:
        unused += [build / crate.name for crate in crates]
        unused += sorted(build.glob("scratch/*/out/livekit_webrtc"))
    removed = [path for path in unused if path.is_dir()]
    for path in removed:
        shutil.rmtree(path, ignore_errors=True)  # what is left only makes the cache larger
    return [path.relative_to(workspace).as_posix() for path in removed]


if __name__ == "__main__":
    sources = Path(os.environ["SOURCES"]).expanduser()
    if sys.argv[1:] == ["restored"]:
        same, all_files = restored(Path.cwd(), sources)
        print(f"{same} of {all_files} sources of the vendored crates are the ones in the cache.")
    elif sys.argv[1:] == ["save"]:
        for path in save(Path.cwd(), sources):
            print(f"Removed {path}.")
    else:
        sys.exit("Usage: rust_cache.py restored | save")
