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
            resolve("devices/linux-phone/bundle/lockdown/squeekboard/us.yaml"),
            "GPL-3.0-or-later",
        )
        self.assertEqual(
            resolve("devices/linux-phone/bundle/lockdown/squeekboard/email/us.yaml"),
            "GPL-3.0-or-later",
        )
        self.assertEqual(resolve("devices/linux-phone/lockdown.sh"), "AGPL-3.0-only")
        self.assertEqual(
            resolve("packages/device-interface/fixtures/reference-phone.json"),
            "MIT OR Apache-2.0",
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

    def _check_speech_runtime_notices(self, voice_catalog, dictation_catalog, licenses_doc, notices_doc):
        import re

        # Every pinned out-of-process speech runtime version in the catalogs must appear in THIRD_PARTY_LICENSES.md
        # with its licence, source URL, and (for GPL/LGPL) full licence text + written source offer.
        piper_versions = set(re.findall(r"rhasspy/piper/releases/download/([^/]+)/", voice_catalog))
        self.assertTrue(piper_versions, "expected pinned rhasspy/piper version in voice/catalog.rs")
        for ver in piper_versions:
            self.assertTrue(ver in licenses_doc, f"THIRD_PARTY_LICENSES.md missing Piper version {ver}")
            self.assertTrue(ver in notices_doc, f"THIRD_PARTY_NOTICES.md missing Piper version {ver}")

        sherpa_voice_versions = set(re.findall(r"k2-fsa/sherpa-onnx/releases/download/(v[^/]+)/", voice_catalog))
        sherpa_wheel_versions = set(re.findall(r"sherpa_onnx-([0-9]+\.[0-9]+\.[0-9]+)-", dictation_catalog))
        numpy_versions = set(re.findall(r"numpy-([0-9]+\.[0-9]+\.[0-9]+)-", dictation_catalog))
        self.assertTrue(sherpa_voice_versions, "expected pinned macOS sherpa-onnx version in voice/catalog.rs")
        self.assertTrue(sherpa_wheel_versions, "expected pinned sherpa_onnx wheel version in dictation/catalog.rs")
        self.assertTrue(numpy_versions, "expected pinned numpy wheel version in dictation/catalog.rs")

        for ver in sherpa_voice_versions | sherpa_wheel_versions:
            self.assertTrue(ver in licenses_doc, f"THIRD_PARTY_LICENSES.md missing sherpa-onnx version {ver}")
            self.assertTrue(ver in notices_doc, f"THIRD_PARTY_NOTICES.md missing sherpa-onnx version {ver}")
        for ver in numpy_versions:
            self.assertTrue(ver in licenses_doc, f"THIRD_PARTY_LICENSES.md missing NumPy version {ver}")

        for needle in (
            "espeak-ng",
            "GPL-3.0-or-later",
            "https://github.com/espeak-ng/espeak-ng",
            "https://github.com/rhasspy/piper",
            "https://github.com/k2-fsa/sherpa-onnx",
            "alsa-lib",
            "LGPL-2.1-or-later",
            "https://github.com/alsa-project/alsa-lib",
            "GNU GENERAL PUBLIC LICENSE",
            "Version 3, 29 June 2007",
            "GNU LESSER GENERAL PUBLIC LICENSE",
            "Version 2.1, February 1999",
        ):
            self.assertTrue(needle in licenses_doc, f"THIRD_PARTY_LICENSES.md missing {needle!r}")

        for needle in ("espeak-ng", "GPL-3.0-or-later", "sherpa-onnx", "libasound", "LGPL-2.1-or-later"):
            self.assertTrue(needle in notices_doc, f"THIRD_PARTY_NOTICES.md missing {needle!r}")

    def test_speech_runtimes_and_gpl_notices_ship_in_every_package(self):
        repo_root = HERE.parent.parent
        voice_catalog = (repo_root / "apps/kernel/device/src/voice/catalog.rs").read_text()
        dictation_catalog = (repo_root / "apps/kernel/base/src/dictation/catalog.rs").read_text()
        licenses_doc = (repo_root / "THIRD_PARTY_LICENSES.md").read_text()
        notices_doc = (repo_root / "THIRD_PARTY_NOTICES.md").read_text()
        self._check_speech_runtime_notices(voice_catalog, dictation_catalog, licenses_doc, notices_doc)

        # Every Linux, phone, and macOS release packager must ship THIRD_PARTY_LICENSES.md.
        for rel in (
            "scripts/build-macos-pkg.mjs",
            "scripts/package-chariox-setup-macos.mjs",
            "scripts/package-chariox-setup-linux.mjs",
            "scripts/prepare-linux-setup.mjs",
            "scripts/package-runtime-release.mjs",
            "scripts/release-bundle.mjs",
            "deploy/runtime-release/boot-release.mjs",
            "apps/ui/build.mjs",
            "apps/kernel/slice-linux-docker/docker/Dockerfile",
        ):
            self.assertTrue("THIRD_PARTY_LICENSES.md" in (repo_root / rel).read_text(), f"{rel} must ship THIRD_PARTY_LICENSES.md")

    def test_speech_runtime_notice_gate_turns_red_when_runtime_missing(self):
        repo_root = HERE.parent.parent
        voice_catalog = (repo_root / "apps/kernel/device/src/voice/catalog.rs").read_text()
        dictation_catalog = (repo_root / "apps/kernel/base/src/dictation/catalog.rs").read_text()
        licenses_doc = (repo_root / "THIRD_PARTY_LICENSES.md").read_text()
        notices_doc = (repo_root / "THIRD_PARTY_NOTICES.md").read_text()

        # Dropping any shipped speech runtime or sound library from THIRD_PARTY_LICENSES.md turns the test red.
        for dropped in ("2023.11.14-2", "v1.13.8", "2.0.4", "espeak-ng", "alsa-lib", "2.5.5"):
            with self.subTest(dropped=dropped):
                with self.assertRaises(AssertionError):
                    self._check_speech_runtime_notices(
                        voice_catalog,
                        dictation_catalog,
                        licenses_doc.replace(dropped, "REDACTED"),
                        notices_doc,
                    )

        # Pinning an undocumented new runtime version in either catalog turns the test red.
        with self.subTest(undocumented="piper"):
            with self.assertRaises(AssertionError):
                self._check_speech_runtime_notices(
                    voice_catalog + "\nrhasspy/piper/releases/download/2099.01.01-1/piper.tar.gz\n",
                    dictation_catalog,
                    licenses_doc,
                    notices_doc,
                )
        with self.subTest(undocumented="sherpa-phone"):
            with self.assertRaises(AssertionError):
                self._check_speech_runtime_notices(
                    voice_catalog,
                    dictation_catalog + "\nsherpa_onnx-9.9.9-cp313.whl\n",
                    licenses_doc,
                    notices_doc,
                )


if __name__ == "__main__":
    unittest.main()
