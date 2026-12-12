"""Decide whether a PR changes inputs pinned separately in flake.nix."""

import subprocess
import tomllib


def pinned_packages(lock):
    # cargoLock.outputHashes keys include the crate version. LiveKit's build
    # scripts use a separately fetched libwebrtc archive in the Nix sandbox.
    return {
        (pkg["name"], pkg["version"], pkg.get("source"))
        for pkg in tomllib.loads(lock)["package"]
        if pkg.get("source", "").startswith("git+")
        or pkg["name"] in {"libwebrtc", "webrtc-sys", "webrtc-sys-build"}
    }


def git(*args):
    return subprocess.check_output(["git", *args], text=True)


def needs_build(base, head):
    recipes = (
        "flake.nix",
        "flake.lock",
        ".github/workflows/nix.yml",
        ".github/scripts/*nix_inputs.py",
    )
    if git("diff", "--name-only", base, head, "--", *recipes):
        return True

    before = pinned_packages(git("show", f"{base}:Cargo.lock"))
    after = pinned_packages(git("show", f"{head}:Cargo.lock"))
    return before != after


if __name__ == "__main__":
    # GitHub's PR merge commit has the base as its first parent. Check the
    # whole PR so a later push cannot hide a failed Nix check.
    build = needs_build("HEAD^1", "HEAD")
    print(f"build={str(build).lower()}")
