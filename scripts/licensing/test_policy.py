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

    def test_elk_is_rejected_even_with_permissive_metadata(self):
        dep = self.root / "node_modules" / "elkjs"
        dep.mkdir(parents=True)
        (self.root / "package.json").write_text(json.dumps({"license": "AGPL-3.0-only"}))
        (dep / "package.json").write_text(json.dumps({"name": "elkjs", "version": "1", "license": "MIT"}))
        tree = [{"path": str(self.root), "dependencies": {"elkjs": {"path": str(dep)}}}]
        result = subprocess.run(["node", HERE / "npm.mjs"], input=json.dumps(tree),
                                capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("elkjs", result.stderr)

    def test_mpl_allowed_only_for_non_sdk_platform_packages(self):
        dep = self.root / "node_modules" / "sample-mpl"
        dep.mkdir(parents=True)
        (dep / "package.json").write_text(json.dumps({"name": "sample-mpl", "version": "1", "license": "MPL-2.0"}))
        tree = [{"path": str(self.root), "dependencies": {"sample-mpl": {"path": str(dep)}}}]
        for root_lic, expected_rc in [("AGPL-3.0-only", 0), ("MIT OR Apache-2.0", 1)]:
            (self.root / "package.json").write_text(json.dumps({"license": root_lic}))
            result = subprocess.run(["node", HERE / "npm.mjs"], input=json.dumps(tree),
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, expected_rc)

    def test_device_third_party_and_interface_reuse_annotations(self):
        import fnmatch
        import tomllib

        repo_root = HERE.parent.parent
        rules = tomllib.loads((repo_root / "REUSE.toml").read_text())["annotations"]

        def resolve(rel_path):
            for rule in reversed(rules):
                paths = rule["path"]
                if isinstance(paths, str):
                    paths = [paths]
                if any(fnmatch.fnmatchcase(rel_path, pat) for pat in paths):
                    return rule["SPDX-License-Identifier"]
            raise AssertionError(f"Unmapped path {rel_path}")

        self.assertEqual(
            resolve("devices/oneplus6/call-audio/patches/0001-soc-qcom-apr-keep-a-service-registered-when-its-driv.patch"),
            "GPL-2.0-only",
        )
        self.assertEqual(
            resolve("devices/oneplus6/bundle/ucm2/OnePlus/enchilada/VoiceCall.conf"),
            "BSD-3-Clause",
        )
        self.assertEqual(
            resolve("devices/oneplus6/bundle/lockdown/squeekboard/us.yaml"),
            "GPL-3.0-or-later",
        )
        self.assertEqual(
            resolve("devices/oneplus6/bundle/lockdown/squeekboard/email/us.yaml"),
            "GPL-3.0-or-later",
        )
        self.assertEqual(
            resolve("packages/device-interface/src/lib.rs"),
            "MIT OR Apache-2.0",
        )

    def test_licences_workflow_guards_all_permissive_rust_crates(self):
        import fnmatch
        import re
        import tomllib

        repo_root = HERE.parent.parent
        workflow = (repo_root / ".github" / "workflows" / "licences.yml").read_text()
        match = re.search(r"for dir in ([^;]+); do", workflow)
        self.assertIsNotNone(match, "licences.yml missing SDK dependency graph loop")
        checked_dirs = set()
        for token in match.group(1).split():
            brace = re.match(r"^(.*)\{([^}]+)\}(.*)$", token)
            if brace:
                prefix, body, suffix = brace.groups()
                for item in body.split(","):
                    checked_dirs.add(f"{prefix}{item}{suffix}")
            else:
                checked_dirs.add(token)

        rules = tomllib.loads((repo_root / "REUSE.toml").read_text())["annotations"]

        def resolve(rel_path):
            for rule in reversed(rules):
                paths = rule["path"]
                if isinstance(paths, str):
                    paths = [paths]
                if any(fnmatch.fnmatchcase(rel_path, pat) for pat in paths):
                    return rule["SPDX-License-Identifier"]
            raise AssertionError(f"Unmapped path {rel_path}")

        members = tomllib.loads((repo_root / "Cargo.toml").read_text())["workspace"]["members"]
        expected = {"packages/device-interface"}
        for member in members:
            if resolve(f"{member}/Cargo.toml") == "MIT OR Apache-2.0":
                expected.add(member)

        self.assertEqual(expected - checked_dirs, set())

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
