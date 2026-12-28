import tempfile
import unittest
from pathlib import Path

from rust_cache import KEY_FILE, OLD, age, contents, key, needed, restored, save

REPOSITORY = Path(__file__).resolve().parents[2]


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

    def ours_below_the_sdk(self):
        """The vendored sdk on our a, a on b (by the workspace), b's tests on c."""
        self.write("Cargo.toml", '[workspace.dependencies]\nb = { path = "crates/b" }\n')
        self.write(
            "vendor/sdk/Cargo.toml",
            '[target.\'cfg(unix)\'.dependencies]\na = { path = "../../crates/a" }\n',
        )
        self.write("crates/a/Cargo.toml", "[dependencies]\nb.workspace = true\nserde = '1'\n")
        self.write("crates/b/Cargo.toml", '[dev-dependencies]\nc = { path = "../c" }\n')
        self.write("crates/c/Cargo.toml", "")
        self.write("crates/a/src/lib.rs", "")

    def test_the_crates_of_ours_that_a_vendored_one_needs_are_found(self):
        self.ours_below_the_sdk()
        crates = self.workspace / "crates"
        self.assertEqual(needed(self.workspace), [crates / "a", crates / "b"])

    def test_they_are_treated_like_the_vendored_ones(self):
        self.ours_below_the_sdk()
        first = key(self.workspace)
        save(self.workspace, self.sources)
        restored(self.workspace, self.sources)
        self.assertIn("crates/a/src/lib.rs", self.aged())
        self.assertNotIn("crates/diddy-ui/src/lib.rs", self.aged())
        self.write("crates/a/src/lib.rs", "pub fn a() {}")
        self.assertNotEqual(key(self.workspace), first)
        restored(self.workspace, self.sources)
        self.assertNotIn("crates/a/src/lib.rs", self.aged())
        build = "target/ci/build"
        for crate in ("a", "b", "c", "diddy-ui"):
            self.write(f"{build}/{crate}/1a/out/lib.rlib", "")
        self.assertEqual(
            save(self.workspace, self.sources), [f"{build}/c", f"{build}/diddy-ui"]
        )

    def test_no_vendored_crate_needs_one_of_ours(self):
        # The vendored SDK that used diddy-to-device was removed with the GPL/AGPL code. The
        # synthetic tests above cover finding a crate below a vendored one when there is one.
        self.assertEqual(needed(REPOSITORY), [])
        self.assertNotIn("crates/diddy-to-device/src/lib.rs", contents(REPOSITORY))

    def test_a_directory_of_libraries_is_aged_with_what_its_links_lead_to(self):
        """As Cargo sees it: every link below, and what is behind it."""
        self.write("lib/pkgconfig/fontconfig.pc", "")
        self.write("lib/libfontconfig.so.1", "")
        self.write("alternatives/libblas.so.3", "")
        self.write("beside/liba.so", "")
        lib = self.workspace / "lib"
        (lib / "libfontconfig.so").symlink_to("libfontconfig.so.1")
        (lib / "libblas.so.3").symlink_to(self.workspace / "alternatives/libblas.so.3")
        (lib / "gone.so").symlink_to("nowhere")
        (lib / "circle").symlink_to(lib)
        self.assertEqual(age(lib), 5)
        for path in [lib, *lib.rglob("*")]:
            self.assertEqual(path.lstat().st_mtime, OLD, path)
        self.assertEqual((self.workspace / "alternatives/libblas.so.3").stat().st_mtime, OLD)
        self.assertNotEqual((self.workspace / "beside/liba.so").stat().st_mtime, OLD)

    def test_every_job_ages_what_it_installs_packages_into(self):
        action = (REPOSITORY / ".github/actions/linux-deps/action.yml").read_text("utf-8")
        install, aged = action.index("apt-get install"), action.index("rust_cache.py age")
        self.assertLess(install, aged)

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
