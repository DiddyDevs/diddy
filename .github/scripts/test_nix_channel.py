import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import nix_channel


class ChannelTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)
        self.addCleanup(os.chdir, os.getcwd())
        subprocess.run(["git", "init", "-q", "--bare", root / "remote"], check=True)
        subprocess.run(["git", "init", "-q", root / "work"], check=True)
        os.chdir(root / "work")
        for key, value in (("user.name", "t"), ("user.email", "t@example.org"), ("commit.gpgsign", "false")):
            nix_channel.git("config", key, value)
        nix_channel.git("remote", "add", "origin", str(root / "remote"))
        self.first = self.source("1")
        self.second = self.source("2")

    def source(self, text):
        for name in nix_channel.VERSION_FILES:
            Path(name).write_text(text)
        nix_channel.git("add", *nix_channel.VERSION_FILES)
        nix_channel.git("commit", "-qm", text)
        return nix_channel.git("rev-parse", "HEAD")

    def release(self, source, version):
        nix_channel.git("checkout", "-qf", "--detach", source)
        Path("Cargo.toml").write_text(version)
        return nix_channel.commit(f"v{version}")

    def head_of(self, channel):
        return nix_channel.git("ls-remote", "origin", f"refs/heads/channel/{channel}").split()[0]

    def test_commit_is_reproducible(self):
        self.assertEqual(self.release(self.first, "1.0.0"), self.release(self.first, "1.0.0"))

    def test_channel_moves_forward_and_to_the_same_source(self):
        self.release(self.first, "1.0.0-nightly1")
        self.assertTrue(nix_channel.publish("nightly"))
        self.release(self.second, "1.0.0-nightly2")
        self.assertTrue(nix_channel.publish("nightly"))
        stable = self.release(self.second, "1.0.0")
        self.assertTrue(nix_channel.publish("nightly"))
        self.assertEqual(self.head_of("nightly"), stable)

    def test_channel_never_moves_backwards(self):
        newer = self.release(self.second, "1.0.0-nightly2")
        nix_channel.publish("nightly")
        self.release(self.first, "1.0.0-nightly1")
        self.assertFalse(nix_channel.publish("nightly"))
        self.assertEqual(self.head_of("nightly"), newer)


if __name__ == "__main__":
    unittest.main()
