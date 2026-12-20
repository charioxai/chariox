# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only

import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent


class PolicyTests(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)

    def test_dco_checks_the_whole_range_and_author(self):
        self.git("init")
        self.git("config", "user.name", "Test Contributor")
        self.git("config", "user.email", "test@example.invalid")
        self.git("commit", "--allow-empty", "-m", "Base")
        self.git("tag", "base")

        def check(base):
            return subprocess.run(
                ["python3", HERE / "dco.py", base, "HEAD"], cwd=self.root, capture_output=True
            ).returncode

        self.git("commit", "--allow-empty", "-m", "Unsigned")
        self.assertEqual(check("base"), 1)
        self.git("commit", "--allow-empty", "-s", "-m", "Signed")
        self.assertEqual(check("HEAD^"), 0)
        self.assertEqual(check("base"), 1)
        self.git("commit", "--allow-empty", "-m", "Wrong signer", "-m",
                 "Signed-off-by: Another Contributor <test@example.invalid>")
        self.assertEqual(check("HEAD^"), 1)

    def test_external_package_must_be_permissive(self):
        dep = self.root / "node_modules" / "sample"
        dep.mkdir(parents=True)
        (self.root / "package.json").write_text(json.dumps({"license": "AGPL-3.0-only"}))
        tree = [{"path": str(self.root), "dependencies": {"sample": {"path": str(dep)}}}]
        for licence in ["MIT", "EPL-2.0", "AGPL-3.0-only", None]:
            manifest = {"name": "sample", "version": "1", "license": licence}
            (dep / "package.json").write_text(json.dumps(manifest))
            result = subprocess.run(["node", HERE / "npm.mjs"], input=json.dumps(tree),
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0 if licence == "MIT" else 1)
            if result.returncode:
                self.assertIn("sample@1 needs licence review", result.stderr)


if __name__ == "__main__":
    unittest.main()
