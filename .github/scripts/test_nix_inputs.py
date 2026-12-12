import unittest

from nix_inputs import pinned_packages


def lock(name, version="1", source=None):
    entry = f'[[package]]\nname = "{name}"\nversion = "{version}"\n'
    return entry if source is None else entry + f'source = "{source}"\n'


class NixInputs(unittest.TestCase):
    def test_workspace_and_registry_changes_do_not_rebuild(self):
        packages = lock("diddy") + lock("serde", "2", "registry+url")
        self.assertEqual(pinned_packages(packages), set())

    def test_git_revision_and_output_hash_key_matter(self):
        old = pinned_packages(lock("sdk", "1", "git+url#abc"))
        self.assertNotEqual(old, pinned_packages(lock("sdk", "1", "git+url#def")))
        self.assertNotEqual(old, pinned_packages(lock("sdk", "2", "git+url#abc")))

    def test_webrtc_versions_matter(self):
        for name in ("webrtc-sys", "webrtc-sys-build", "libwebrtc"):
            with self.subTest(name=name):
                self.assertNotEqual(
                    pinned_packages(lock(name)), pinned_packages(lock(name, "2"))
                )
