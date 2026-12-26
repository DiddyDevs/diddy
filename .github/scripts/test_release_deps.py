import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from release_deps import SOURCES, age, choose, files, key, save, unpack
from rust_cache import OLD

MANIFEST = '[workspace.package]\nversion = "{}"\n[profile.release]\nlto = "{}"\n'
LOCK = '[[package]]\nname = "diddy"\nversion = "{}"\n[[package]]\nname = "ring"\nversion = "{}"\nsource = "registry"\n'


def artifact(name, created, **run):
    run = {"head_branch": "main", "head_repository_id": 1, "repository_id": 1} | run
    return {"name": name, "created_at": created, "expired": False, "workflow_run": run}


class ReleaseDeps(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.workspace, self.target = self.root / "workspace", self.root / "target"
        self.write("workspace/rust-toolchain.toml", "1")
        self.write("workspace/.cargo/config.toml", "")
        self.write("workspace/vendor/sdk/lib.rs", "a")
        self.write("workspace/crates/diddy-ui/lib.rs", "")
        self.versions("0.1.0-nightly1")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, "utf-8")
        return path

    def versions(self, ours, ring="1", lto="thin"):
        self.write("workspace/Cargo.toml", MANIFEST.format(ours, lto))
        self.write("workspace/Cargo.lock", LOCK.format(ours, ring))

    def test_the_key_follows_the_dependencies_and_not_our_version(self):
        first = key(self.workspace)
        self.versions("0.1.0-nightly2")
        self.assertEqual(key(self.workspace), first)
        self.versions("0.1.0-nightly1", ring="2")
        self.assertNotEqual(key(self.workspace), first)
        self.versions("0.1.0-nightly1", lto="fat")
        self.assertNotEqual(key(self.workspace), first)
        self.versions("0.1.0-nightly1")
        self.write("workspace/vendor/sdk/lib.rs", "b")
        self.assertNotEqual(key(self.workspace), first)

    def test_it_runs_on_the_python_of_ubuntu_22_04(self):
        """Which has no tomllib. Without a key the release compiles everything."""
        script = (
            "import sys; sys.modules['tomllib'] = None; from pathlib import Path; "
            "import release_deps; print(release_deps.key(Path(sys.argv[1])))"
        )
        printed = subprocess.run(
            [sys.executable, "-c", script, self.workspace],
            cwd=Path(__file__).parent,
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertEqual(printed.stdout.strip(), key(self.workspace))

    def test_only_artifacts_of_our_main_branch_are_taken(self):
        name = "release-deps-linux-aa"
        for run in ({"head_branch": "feature"}, {"head_repository_id": 2}):
            self.assertIsNone(choose([artifact(name, "1", **run)], "linux", "aa"))
        self.assertIsNone(choose([artifact(name, "1") | {"expired": True}], "linux", "aa"))
        self.assertIsNone(choose([artifact(name, "1")], "windows", "aa"))

    def test_the_same_key_goes_before_a_newer_one(self):
        same = artifact("release-deps-linux-aa", "1")
        older, newer = (artifact("release-deps-linux-bb", day) for day in "23")
        self.assertIs(choose([older, same, newer], "linux", "aa"), same)
        self.assertIs(choose([older, newer], "linux", "aa"), newer)

    def test_our_crates_programs_and_libwebrtc_stay_out(self):
        for name in (
            "release/diddy",
            "release/build/diddy-ui/1/out/a.rlib",
            "release/build/ring/1/out/a.rlib",
            "release/build/scratch/1/out/livekit_webrtc/a.h",
            "x86_64-apple/release/build/ring/2/out/b.rlib",
        ):
            self.write(f"target/{name}", "")
        self.assertEqual(
            [path.as_posix() for path in files(self.workspace, self.target)],
            ["release/build/ring/1/out/a.rlib", "x86_64-apple/release/build/ring/2/out/b.rlib"],
        )

    @unittest.skipUnless(shutil.which("zstd"), "needs zstd")
    def test_a_packed_build_comes_back_with_its_times(self):
        built = self.write("target/release/build/ring/1/out/a.rlib", "code")
        built.chmod(0o755)
        time = built.stat().st_mtime
        header = self.write("registry/cxx.h", "header")
        link = self.target / "release/build/webrtc-sys/1/out/cxx.h"
        link.parent.mkdir(parents=True)
        link.symlink_to(header)
        archive = self.root / "archive"
        save(self.workspace, self.target, archive)
        shutil.rmtree(self.target)
        changed = self.write("workspace/vendor/sdk/new.rs", "")
        unpack(self.workspace, self.target, archive)
        self.assertEqual(built.read_text("utf-8"), "code")
        self.assertAlmostEqual(built.stat().st_mtime, time, places=3)
        self.assertTrue(built.stat().st_mode & 0o100)
        self.assertEqual(link.readlink(), header)
        self.assertEqual((self.workspace / "vendor/sdk/lib.rs").stat().st_mtime, OLD)
        self.assertNotEqual(changed.stat().st_mtime, OLD)
        self.assertTrue((self.target / SOURCES).is_file())

    def test_downloaded_sources_become_old(self):
        source = self.write("cargo/registry/src/index/ring-1/build.rs", "")
        age(self.root / "cargo")
        self.assertEqual(source.stat().st_mtime, OLD)
        self.assertEqual(source.parent.stat().st_mtime, OLD)


if __name__ == "__main__":
    unittest.main()
