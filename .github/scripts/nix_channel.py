"""The commits of the Nix channels, `channel/nightly` and `channel/stable`.

A channel commit is the released commit plus Cargo.toml and Cargo.lock with the release's
version (release-inputs.yml), so the Nix build reports the real version. Author and date are
fixed: every job of a release recreates the same commit id.

    nix_channel.py commit <tag>           commit on HEAD, print the new commit id
    nix_channel.py publish <channel>...   move channel/<channel> to HEAD, never backwards
"""

import os
import subprocess
import sys

VERSION_FILES = ("Cargo.toml", "Cargo.lock")
BOT_NAME = "github-actions[bot]"
BOT_EMAIL = "41898282+github-actions[bot]@users.noreply.github.com"


def git(*args, env=None):
    return subprocess.check_output(["git", *args], text=True, env=env).strip()


def commit(tag):
    date = git("log", "-1", "--format=%cI", "HEAD")
    env = os.environ | {
        "GIT_AUTHOR_NAME": BOT_NAME,
        "GIT_AUTHOR_EMAIL": BOT_EMAIL,
        "GIT_AUTHOR_DATE": date,
        "GIT_COMMITTER_NAME": BOT_NAME,
        "GIT_COMMITTER_EMAIL": BOT_EMAIL,
        "GIT_COMMITTER_DATE": date,
    }
    git("add", "--", *VERSION_FILES)
    new = git("commit-tree", git("write-tree"), "-p", "HEAD", "-m", f"Nix channel: {tag}", env=env)
    git("update-ref", "--no-deref", "HEAD", new)
    return new


def is_ancestor(older, newer):
    result = subprocess.run(["git", "merge-base", "--is-ancestor", older, newer])
    if result.returncode > 1:
        raise subprocess.CalledProcessError(result.returncode, result.args)
    return result.returncode == 0


def publish(channel, remote="origin"):
    """Move the channel to HEAD unless it already holds a newer release. True if it moved."""
    ref = f"refs/heads/channel/{channel}"
    listed = git("ls-remote", remote, ref)
    old = listed.split()[0] if listed else ""
    if old:
        git("fetch", "--quiet", remote, ref)
        # A channel commit's parent is the released commit.
        if not is_ancestor(f"{old}^", "HEAD^"):
            print(f"channel/{channel} stays: it holds a release that HEAD does not contain")
            return False
    # The lease (empty: the branch must not exist) refuses a move made in the meantime.
    git("push", f"--force-with-lease={ref}:{old}", remote, f"HEAD:{ref}")
    print(f"channel/{channel} -> {git('rev-parse', 'HEAD')}")
    return True


if __name__ == "__main__":
    command, *args = sys.argv[1:]
    if command == "commit":
        print(commit(*args))
    elif command == "publish":
        for channel in args:
            publish(channel)
    else:
        sys.exit(f"unknown command: {command}")
