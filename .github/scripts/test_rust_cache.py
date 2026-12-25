import tempfile
import unittest
from pathlib import Path

from rust_cache import KEY_FILE, OLD, key, restored, save


class RustCache(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.workspace = Path(directory.name) / "workspace"
        self.sources = Path(directory.name) / "sources"
        self.write("vendor/sdk/src/lib.rs", "pub fn a() {}")
        self.write("vendor/sdk/src/ünused file.rs", "")
        self.write("crates/diddy-ui/src/lib.rs", "")

    def write(self, name, text):
        path = self.workspace / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, "utf-8")

    def aged(self):
        return {
            path.relative_to(self.workspace).as_posix()
            for path in self.workspace.rglob("*")
            if path.is_file() and path.stat().st_mtime == OLD
        }

    def test_only_unchanged_vendored_files_are_taken_from_the_cache(self):
        save(self.workspace, self.sources)
        self.write("vendor/sdk/src/lib.rs", "pub fn b() {}")
        self.write("vendor/sdk/src/new.rs", "")
        self.assertEqual(restored(self.workspace, self.sources), (1, 3))
        self.assertEqual(self.aged(), {"vendor/sdk/src/ünused file.rs"})

    def test_a_file_moved_to_another_path_counts_as_changed(self):
        save(self.workspace, self.sources)
        source = self.workspace / "vendor/sdk/src/lib.rs"
        source.rename(source.with_name("moved.rs"))
        restored(self.workspace, self.sources)
        self.assertEqual(self.aged(), {"vendor/sdk/src/ünused file.rs"})

    def test_the_configuration_of_clippy_is_a_source_too(self):
        self.write("clippy.toml", "too-many-lines-threshold = 1")
        save(self.workspace, self.sources)
        restored(self.workspace, self.sources)
        self.assertIn("clippy.toml", self.aged())
        self.write("clippy.toml", "too-many-lines-threshold = 2")
        restored(self.workspace, self.sources)
        self.assertNotIn("clippy.toml", self.aged())

    def test_the_key_changes_with_the_vendored_files_and_nothing_else(self):
        first = key(self.workspace)
        file = self.workspace / KEY_FILE
        # The names rust-cache looks for.
        self.assertEqual(file.parts[-2:], (".cargo", "config.toml"))
        text = file.read_text("utf-8")
        self.write("crates/diddy-ui/src/lib.rs", "fn ours() {}")
        self.assertEqual(key(self.workspace), first)
        self.assertEqual(file.read_text("utf-8"), text)
        self.write("vendor/sdk/src/lib.rs", "pub fn b() {}")
        self.assertNotEqual(key(self.workspace), first)
        self.assertNotEqual(file.read_text("utf-8"), text)

    def test_a_cache_without_the_list_changes_nothing(self):
        self.assertEqual(restored(self.workspace, self.sources), (0, 2))
        self.assertEqual(self.aged(), set())

    def test_the_cache_keeps_dependencies_and_vendored_crates_only(self):
        build = "target/ci/build"
        self.write(f"{build}/scratch/1a/out/livekit_webrtc/livekit/include/a.h", "")
        for crate in ("diddy-ui", "sdk", "webrtc-sys"):
            self.write(f"{build}/{crate}/1a/out/lib.rlib", "")
        self.assertEqual(
            save(self.workspace, self.sources),
            [f"{build}/diddy-ui", f"{build}/scratch/1a/out/livekit_webrtc"],
        )
        left = {path.name for path in (self.workspace / build).iterdir()}
        self.assertEqual(left, {"scratch", "sdk", "webrtc-sys"})

    def test_the_code_for_phones_is_treated_the_same(self):
        build = "target/aarch64-apple-ios/ci/build"
        self.write(f"{build}/scratch/1a/out/livekit_webrtc/livekit/include/a.h", "")
        for crate in ("diddy-ui", "sdk"):
            self.write(f"{build}/{crate}/1a/out/lib.rmeta", "")
        self.assertEqual(
            save(self.workspace, self.sources),
            [f"{build}/diddy-ui", f"{build}/scratch/1a/out/livekit_webrtc"],
        )
        left = {path.name for path in (self.workspace / build).iterdir()}
        self.assertEqual(left, {"scratch", "sdk"})


if __name__ == "__main__":
    unittest.main()
