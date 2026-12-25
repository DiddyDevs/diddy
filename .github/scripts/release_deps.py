"""The dependencies of a release build, taken from an earlier release.

A release compiles about a thousand crates that hardly change between two nightlies, and that is
half of its time. They do not fit into the 10 GB of Actions cache next to those of checks.yml, so
each build keeps them as a workflow artifact, which costs a public repository nothing.

`release_deps.py restore <name> <key>`
    Unpacks the newest artifact `release-deps-<name>` into the target directory, one with the
    same key if there is any. With another key Cargo builds what changed. Only artifacts of runs
    on this repository's main branch count: a release contains what is in them. Without one, or
    when anything goes wrong, everything is compiled as before. Then gives the sources of the
    dependencies an old time, as Cargo compares it and downloading them made them new; the
    contents of a version never change.

`release_deps.py save <file>`
    Packs the build of the dependencies: without our own crates, the finished programs and the
    unpacked libwebrtc.

`release_deps.py key`
    Prints the hash of what the dependencies are built from. Not of our version, which every
    nightly changes.

Run it in the workspace. rust_cache.py says why libwebrtc is left out, and does the same for the
vendored crates.
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path

import rust_cache

PREFIX = "release-deps-"
ARCHIVE = "release-deps.tar.zst"
SOURCES = "vendored-sources"  # in the target directory, with the vendored files it was built from
# Builds of old versions pile up when one archive is made from another. Larger ones are not kept,
# so the last one expires and the next build starts from nothing.
LIMIT = 9_000_000_000


def key(workspace):
    # Without tomllib, which the Python of ubuntu-22.04 does not have.
    lock = (workspace / "Cargo.lock").read_text("utf-8").split("[[package]]")
    manifest = (workspace / "Cargo.toml").read_text("utf-8")
    parts = [
        # Only packages from elsewhere have a source.
        [package.strip() for package in lock if "\nsource = " in package],
        re.sub(r'(\[workspace\.package\]\nversion = )".*"', r"\1", manifest),
        (workspace / "rust-toolchain.toml").read_text("utf-8"),
        (workspace / ".cargo/config.toml").read_text("utf-8"),
        vendored(workspace),
    ]
    return hashlib.sha256(json.dumps(parts, sort_keys=True).encode()).hexdigest()[:16]


def vendored(workspace):
    files = rust_cache.contents(workspace)
    return {name: digest for name, digest in files.items() if name.startswith("vendor/")}


def choose(artifacts, name, wanted):
    """The artifact to take: of main, not expired, the newest, one with the wanted key first."""
    usable = [
        artifact
        for artifact in artifacts
        if artifact["name"].startswith(f"{PREFIX}{name}-")
        and not artifact["expired"]
        and artifact["workflow_run"]["head_branch"] == "main"
        and artifact["workflow_run"]["head_repository_id"]
        == artifact["workflow_run"]["repository_id"]
    ]
    return max(
        usable,
        key=lambda artifact: (artifact["name"].endswith(f"-{wanted}"), artifact["created_at"]),
        default=None,
    )


def inside(directory):
    """Every file and link below it. A link to a directory is one, not what lies there."""
    return [
        path for path in sorted(directory.rglob("*")) if path.is_symlink() or not path.is_dir()
    ]


def files(workspace, target):
    """What to pack, relative to the target directory."""
    ours = {crate.name for crate in (workspace / "crates").iterdir()}
    found = []
    for build in [target / "release/build", *sorted(target.glob("*/release/build"))]:
        for package in sorted(build.iterdir()) if build.is_dir() else []:
            if package.name not in ours:
                found += inside(package)
    # The headers cxx collects for the C++ code of other crates.
    found += inside(target / "cxxbridge")
    return [
        path.relative_to(target) for path in found if "livekit_webrtc" not in path.parts
    ]


def save(workspace, target, archive):
    """Packs them; returns their size, or None when that is too much."""
    (target / SOURCES).write_text(json.dumps(vendored(workspace)), "utf-8")
    packed = [Path(SOURCES), *files(workspace, target)]
    size = sum((target / path).lstat().st_size for path in packed)
    if size > LIMIT:
        return None
    with open(archive, "wb") as output:
        zstd = subprocess.Popen(["zstd", "-T0", "-3", "-q"], stdin=subprocess.PIPE, stdout=output)
        with zstd.stdin, tarfile.open(fileobj=zstd.stdin, mode="w|") as tar:
            for path in packed:
                tar.add(target / path, path.as_posix(), recursive=False)
    if zstd.wait() != 0:
        raise OSError("zstd failed")
    return size


def unpack(workspace, target, archive):
    target.mkdir(parents=True, exist_ok=True)
    zstd = subprocess.Popen(["zstd", "-d", "-q", "-c", str(archive)], stdout=subprocess.PIPE)
    with zstd.stdout, tarfile.open(fileobj=zstd.stdout, mode="r|") as tar:
        # Not "data": cxx links to its headers by their absolute path.
        tar.extractall(target, filter="tar")
    if zstd.wait() != 0:
        raise OSError("zstd failed")
    built = json.loads((target / SOURCES).read_text("utf-8"))
    for name, digest in vendored(workspace).items():
        if built.get(name) == digest:
            os.utime(workspace / name, (rust_cache.OLD, rust_cache.OLD))


def age(cargo_home):
    """Gives the downloaded sources an old time."""
    for root in (cargo_home / "registry/src", cargo_home / "git/checkouts"):
        for directory, _, names in os.walk(root):
            for name in [*names, "."]:
                path = os.path.join(directory, name)
                if not os.path.islink(path):
                    os.utime(path, (rust_cache.OLD, rust_cache.OLD))


def download(artifact, scratch):
    """Writes the archive of an artifact, which GitHub hands out as a .zip."""
    zipped = scratch / "release-deps.zip"
    with open(zipped, "wb") as output:
        path = f"repos/{os.environ['GH_REPO']}/actions/artifacts/{artifact['id']}/zip"
        subprocess.run(["gh", "api", path], stdout=output, check=True)
    with zipfile.ZipFile(zipped) as content:
        content.extract(ARCHIVE, scratch)
    zipped.unlink()
    return scratch / ARCHIVE


def restore(workspace, target, name, wanted):
    query = f"repos/{os.environ['GH_REPO']}/actions/artifacts?per_page=100&name="
    # The API finds artifacts by their whole name only, so the list of the newest comes second.
    artifacts = []
    for search in (f"{query}{PREFIX}{name}-{wanted}", query.removesuffix("&name=")):
        listing = subprocess.run(["gh", "api", search], capture_output=True, check=True)
        artifacts += json.loads(listing.stdout)["artifacts"]
        if found := choose(artifacts, name, wanted):
            break
    else:
        print("No earlier build of the dependencies.")
        return False
    print(f"Taking {found['name']} of {found['created_at']}.")
    archive = download(found, Path(os.environ["RUNNER_TEMP"]))
    unpack(workspace, target, archive)
    archive.unlink()
    return found["name"].endswith(f"-{wanted}")


if __name__ == "__main__":
    workspace = Path.cwd()
    target = Path(os.environ.get("CARGO_TARGET_DIR") or workspace / "target")
    match sys.argv[1:]:
        case ["key"]:
            print(key(workspace))
        case ["restore", name, wanted]:
            exact = False
            try:
                exact = restore(workspace, target, name, wanted)
                subprocess.run(["cargo", "fetch", "--locked"], check=True)
                age(Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo"))
            except Exception as error:  # Whatever it is: the build works without.
                print(f"::warning::Everything is compiled: {error}")
                shutil.rmtree(target, ignore_errors=True)
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
                output.write(f"exact={str(exact).lower()}\n")
        case ["save", archive]:
            size = save(workspace, target, Path(archive))
            if size is None:
                print("::warning::The build of the dependencies is too large to keep.")
            else:
                print(f"Packed {size / 1e9:.1f} GB to {Path(archive).stat().st_size / 1e9:.1f} GB.")
        case _:
            sys.exit("Usage: release_deps.py key | restore <name> <key> | save <file>")
