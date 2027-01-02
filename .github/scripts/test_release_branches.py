import re
import subprocess
import tempfile
import unittest
from pathlib import Path


class ReleaseBranches(unittest.TestCase):
    def test_version_bump_can_coexist_with_release(self):
        workflow = (Path(__file__).parents[1] / "workflows/release.yml").read_text()
        template = re.search(r'^ +bump="([^"]+)"$', workflow, re.MULTILINE)
        self.assertIsNotNone(template)
        branch = template.group(1).replace("$NEXT_VERSION", "0.1.1")
        with tempfile.TemporaryDirectory() as repo:
            def git(*args):
                subprocess.run(["git", *args], cwd=repo, check=True)

            git("init", "-q", "-b", "release")
            git("-c", "user.name=Test", "-c", "user.email=test@example.org",
                "commit", "-qm", "Stable release", "--allow-empty")
            git("branch", branch)
