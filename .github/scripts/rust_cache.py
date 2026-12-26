"""What the Rust caches of checks.yml hold beyond the dependencies that rust-cache keeps.

`rust_cache.py key` (before the cache is restored)
    Makes the vendored crates part of the cache's key. rust-cache hashes Cargo.lock, the manifests
    and every .cargo/config.toml, not the sources of vendor/: after a change there without one of
    Cargo.lock main found "its" cache and saved no new one, and every run compiled the vendored
    crate and all that depends on it, up to the whole Matrix SDK, until Cargo.lock changed. This
    writes their hash into a .cargo/config.toml that only rust-cache reads. It is in the last part
    of the key: a pull request that changes a vendored crate still restores main's cache.

`rust_cache.py restored` (after the cache is restored)
    Lets Cargo reuse the vendored crates (vendor/) of the cache. Cargo compares modification
    times, and a checkout makes every source newer than any cached build, so these crates, which
    hardly ever change, were compiled in every run, with everything that depends on them waiting.
    A file whose content the cache was built from gets an old time; any other keeps its new one
    and is compiled as before.

`rust_cache.py save` (before the cache is saved)
    Writes down the contents of those files for the above, and removes what a later run cannot use:
    - our own crates, whose sources are always newer (see above), but those the vendored ones need,
    - libwebrtc, which webrtc-sys unpacks below target: 720 MB and 53,000 of 55,000 files, which
      made restoring the cache slow. Only the build script of webrtc-sys reads them (the library
      itself is part of its rlib), and downloads them again should it have to run again.

`rust_cache.py age <directory>` (as root, after packages were installed)
    Gives a directory of system libraries, and all in it, an old time. The build script of
    yeslogic-fontconfig-sys has Cargo watch the whole directory fontconfig lies in. Every job
    installs packages there, so it was always newer than the cache, and fontconfig, font-kit and
    GPUI's Linux platform were compiled in every run. The script only asks pkg-config for the name
    and the place of the library, which another version of it does not change.

A vendored crate may depend on a crate of ours by path (matrix-rtc-matrix-sdk on diddy-to-device).
Such a crate, and every one of ours it depends on in turn, is treated like a vendored one all the way:
part of the key, aged and kept. Or its new sources would have the vendored crate above it compiled
again, and everything above that.

Run it in the workspace. $SOURCES names the list of vendored files, which the cache keeps (only
for `restored` and `save`). `age`, and what release_deps.py imports, also run on the Python 3.10 of
ubuntu-22.04.
"""

import hashlib
import os
import shutil
import sys
from pathlib import Path

OLD = 946_684_800  # 2000-01-01, older than any build

# rust-cache hashes every `**/.cargo/config.toml`. Cargo reads only those above the directory it
# runs in, so not this one.
KEY_FILE = ".github/vendored-sources/.cargo/config.toml"


def manifest(path):
    import tomllib  # Python 3.10 has none.

    return tomllib.loads(path.read_text("utf-8")) if path.is_file() else {}


def dependencies(directory, shared, kinds):
    """The directories of the path dependencies in the manifest of `directory`, of these kinds,
    for every platform. `shared` is the workspace's [workspace.dependencies] and its directory."""
    own = manifest(directory / "Cargo.toml")
    entries, root = shared
    for table in [own, *own.get("target", {}).values()]:
        for kind in kinds:
            for name, entry in table.get(kind, {}).items():
                if not isinstance(entry, dict):
                    continue
                base = directory
                if entry.get("workspace"):
                    entry, base = entries.get(name), root
                if isinstance(entry, dict) and "path" in entry:
                    yield Path(os.path.normpath(base / entry["path"]))


def needed(workspace):
    """The directories of our crates (crates/) that the vendored crates are built with."""
    root = manifest(workspace / "Cargo.toml")
    shared = (root.get("workspace", {}).get("dependencies", {}), workspace)
    built = ("dependencies", "build-dependencies")
    ours = workspace / "crates"
    found = set()
    todo = [
        path
        for vendored in (workspace / "vendor").glob("*")
        # Their tests are built too, and ours' are not theirs.
        for path in dependencies(vendored, shared, (*built, "dev-dependencies"))
    ]
    while todo:
        path = todo.pop()
        if path.parent == ours and path not in found:
            found.add(path)
            todo.extend(dependencies(path, shared, built))
    return sorted(found)


def contents(workspace):
    """The SHA-256 of every file the vendored crates are built from, by its path in the workspace.

    Clippy names its configuration and the workspace's Cargo.toml as sources of every crate it
    checks.
    """
    paths = [
        workspace / "Cargo.toml",
        workspace / "clippy.toml",
        *sorted((workspace / "vendor").rglob("*")),
        *(path for crate in needed(workspace) for path in sorted(crate.rglob("*"))),
    ]
    return digests(workspace, paths)


def digests(workspace, paths):
    """The SHA-256 of those that are files, by their path in the workspace."""
    return {
        path.relative_to(workspace).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in paths
        if path.is_file()
    }


def key(workspace):
    """Writes the file that makes the vendored files part of the cache's key; returns their hash."""
    lines = "".join(f"{digest} {name}\n" for name, digest in contents(workspace).items())
    digest = hashlib.sha256(lines.encode()).hexdigest()
    file = workspace / KEY_FILE
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(f"# The vendored sources: {digest}\n", "utf-8", newline="\n")
    return digest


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
    kept = needed(workspace)
    crates = [path for path in sorted((workspace / "crates").iterdir()) if path not in kept]
    target = workspace / "target"
    unused = []
    for build in [target / "ci/build", *sorted(target.glob("*/ci/build"))]:
        unused += [build / crate.name for crate in crates]
        unused += sorted(build.glob("scratch/*/out/livekit_webrtc"))
    removed = [path for path in unused if path.is_dir()]
    for path in removed:
        shutil.rmtree(path, ignore_errors=True)  # what is left only makes the cache larger
    return [path.relative_to(workspace).as_posix() for path in removed]


def age(directory):
    """Gives a directory and all in it an old time; returns how many directories and files. Cargo
    follows links and looks at them as well as at what they lead to, so both get it."""
    todo, seen = [directory], set()
    while todo:
        path = todo.pop()
        os.utime(path, (OLD, OLD), follow_symlinks=False)
        real = os.path.realpath(path)
        if real in seen or not os.path.exists(real):  # a circle, or a link to nothing
            continue
        seen.add(real)
        if os.path.isdir(real):
            todo += [os.path.join(path, name) for name in os.listdir(real)]
        os.utime(real, (OLD, OLD))
    return len(seen)


if __name__ == "__main__":
    command = sys.argv[1:]
    if command == ["key"]:
        print(f"The vendored sources: {key(Path.cwd())}")
    elif command[:1] == ["age"] and len(command) == 2:
        print(f"Aged {age(command[1])} directories and files in {command[1]}.")
    elif command == ["restored"]:
        same, all_files = restored(Path.cwd(), Path(os.environ["SOURCES"]).expanduser())
        print(f"{same} of {all_files} sources of the vendored crates are the ones in the cache.")
    elif command == ["save"]:
        for path in save(Path.cwd(), Path(os.environ["SOURCES"]).expanduser()):
            print(f"Removed {path}.")
    else:
        sys.exit("Usage: rust_cache.py key | restored | save | age <directory>")
