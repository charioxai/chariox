"""Verify kernel library sharding and batching in scripts/ci/run-rust-tests.py."""

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

SCRIPT = Path(__file__).with_name("run-rust-tests.py")
SPEC = importlib.util.spec_from_file_location("run_rust_tests", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MODULE)


class KernelLibShardRunnerTests(unittest.TestCase):
    def sample_listing(self, count):
        lines = [f"mod_{i % 3}::case_{i:02d}: test" for i in range(count)]
        lines.append("bench::throughput: benchmark")
        lines.append("")
        lines.append(f"{count} tests, 1 benchmark")
        return "\n".join(lines) + "\n"

    def test_chunk_names_partitions_losslessly(self):
        names = [f"mod::test_{i:03d}" for i in range(10)]
        batches = MODULE.chunk_names(names, 4)
        self.assertEqual(batches, [names[0:4], names[4:8], names[8:10]])
        self.assertEqual([name for batch in batches for name in batch], names)
        with self.assertRaises(ValueError):
            MODULE.chunk_names(names, 0)

    def test_kernel_lib_shard_runs_bounded_batches_and_keeps_first_failure(self):
        all_tests = [f"crate::t_{i:02d}" for i in range(15)]
        listing = "\n".join(f"{name}: test" for name in all_tests) + "\n"
        seen_batches = []

        def fake_watchdog(command, seconds):
            self.assertEqual(seconds, 600)
            sep = command.index("--exact")
            batch = command[sep + 1:]
            seen_batches.append(batch)
            return 101 if len(seen_batches) == 2 else 0

        with (
            mock.patch.object(MODULE.subprocess, "run") as mock_run,
            mock.patch.object(MODULE.subprocess, "check_output", return_value=listing),
            mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
        ):
            status = MODULE.kernel_lib_shard(shard=2, count=3, seconds=600, batch_size=2)

        self.assertEqual(status, 101)
        self.assertEqual(mock_run.call_count, 2)
        expected_shard = all_tests[2::3]
        self.assertEqual(seen_batches, [expected_shard[0:2], expected_shard[2:4], expected_shard[4:5]])
        self.assertEqual([name for batch in seen_batches for name in batch], expected_shard)

    def test_stride_partition_covers_every_listed_test_exactly_once(self):
        for shards in (1, 2, 3, 4, 5):
            for total in (shards, shards + 1, 10, 17):
                listing = self.sample_listing(total)
                all_selected = []
                expected_all = None
                for shard in range(shards):
                    tests, selected = MODULE.select_kernel_lib_shard(listing, shard, shards)
                    if expected_all is None:
                        expected_all = tests
                    else:
                        self.assertEqual(tests, expected_all)
                    all_selected.extend(selected)
                self.assertEqual(len(all_selected), len(expected_all))
                self.assertEqual(sorted(all_selected), expected_all)

    def test_dropping_any_shard_misses_its_tests(self):
        listing = self.sample_listing(10)
        full_tests, _ = MODULE.select_kernel_lib_shard(listing, 0, 3)
        for dropped in range(3):
            covered = []
            for shard in range(3):
                if shard == dropped:
                    continue
                _, selected = MODULE.select_kernel_lib_shard(listing, shard, 3)
                covered.extend(selected)
            missing = set(full_tests) - set(covered)
            self.assertTrue(missing, f"dropping shard {dropped} must leave tests uncovered")

    def test_rejects_duplicate_names_and_invalid_bounds(self):
        dup_listing = "a::one: test\na::one: test\nb::two: test\nc::three: test\n"
        with self.assertRaises(ValueError):
            MODULE.select_kernel_lib_shard(dup_listing, 0, 3)
        short_listing = "a::one: test\nb::two: test\n"
        with self.assertRaises(ValueError):
            MODULE.select_kernel_lib_shard(short_listing, 0, 3)
        valid_listing = self.sample_listing(5)
        with self.assertRaises(ValueError):
            MODULE.select_kernel_lib_shard(valid_listing, 3, 3)
        with self.assertRaises(ValueError):
            MODULE.select_kernel_lib_shard(valid_listing, -1, 3)

    def test_parse_artifact_executable_selects_lib_test_and_binary(self):
        cargo_json = "\n".join([
            "non-json diagnostic line",
            json.dumps({
                "reason": "compiler-artifact",
                "target": {"name": "chariox-kernel", "kind": ["bin"]},
                "profile": {"test": True},
                "executable": "/tmp/target/debug/deps/chariox-kernel-bin-test",
            }),
            json.dumps({
                "reason": "compiler-artifact",
                "target": {"name": "chariox_kernel", "kind": ["lib"]},
                "profile": {"test": True},
                "executable": "/tmp/target/debug/deps/chariox_kernel-1234",
            }),
            json.dumps({
                "reason": "compiler-artifact",
                "target": {"name": "chariox-app-node-worker", "kind": ["bin"]},
                "profile": {"test": False},
                "executable": "/tmp/target/debug/chariox-app-node-worker",
            }),
        ])
        self.assertEqual(
            MODULE.parse_artifact_executable(cargo_json, "chariox_kernel", require_lib_test=True),
            Path("/tmp/target/debug/deps/chariox_kernel-1234"),
        )
        with self.assertRaises(ValueError):
            MODULE.parse_artifact_executable(cargo_json, "chariox-kernel", require_lib_test=True)
        self.assertEqual(
            MODULE.parse_artifact_executable(cargo_json, "chariox-app-node-worker", require_lib_test=False),
            Path("/tmp/target/debug/chariox-app-node-worker"),
        )
        with self.assertRaises(ValueError):
            MODULE.parse_artifact_executable(cargo_json, "missing-target")

    def test_build_and_run_prebuilt_kernel_lib_skips_cargo_and_validates_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            src_worker = tmp_path / "src-worker"
            src_kernel = tmp_path / "src-kernel"
            src_base = tmp_path / "src-base"
            src_device = tmp_path / "src-device"
            src_worker.write_bytes(b"#!/bin/sh\nexit 0\n")
            src_kernel.write_bytes(b"#!/bin/sh\nexit 0\n")
            src_base.write_bytes(b"#!/bin/sh\nexit 0\n")
            src_device.write_bytes(b"#!/bin/sh\nexit 0\n")
            out_dir = tmp_path / "artifact"

            worker_json = json.dumps({
                "reason": "compiler-artifact",
                "target": {"name": "chariox-app-node-worker", "kind": ["bin"]},
                "profile": {"test": False},
                "executable": str(src_worker),
            }) + "\n"
            kernel_json = json.dumps({
                "reason": "compiler-artifact",
                "target": {"name": "chariox_kernel", "kind": ["lib"]},
                "profile": {"test": True},
                "executable": str(src_kernel),
            }) + "\n"
            base_json = json.dumps({
                "reason": "compiler-artifact",
                "target": {"name": "chariox_kernel_base", "kind": ["lib"]},
                "profile": {"test": True},
                "executable": str(src_base),
            }) + "\n"
            device_json = json.dumps({
                "reason": "compiler-artifact",
                "target": {"name": "chariox_kernel_device", "kind": ["lib"]},
                "profile": {"test": True},
                "executable": str(src_device),
            }) + "\n"

            def fake_build_check_output(cmd, text=True):
                if cmd[0] == "git":
                    return "deadbeef\n"
                if "chariox-app-node-worker" in cmd:
                    return worker_json
                if "chariox-kernel-base" in cmd and "--no-run" in cmd:
                    return base_json
                if "chariox-kernel-device" in cmd and "--no-run" in cmd:
                    return device_json
                if "--no-run" in cmd:
                    return kernel_json
                raise AssertionError(f"Unexpected command: {cmd}")

            with mock.patch.object(MODULE.subprocess, "check_output", side_effect=fake_build_check_output):
                rc = MODULE.build_kernel_lib_artifacts(str(out_dir))
            self.assertEqual(rc, 0)

            manifest = json.loads((out_dir / "manifest.json").read_text())
            self.assertEqual(manifest["source_commit"], "deadbeef")
            self.assertEqual(manifest["manifest_dir"], str(Path("apps/kernel").resolve()))
            self.assertEqual(manifest["base_manifest_dir"], str(Path("apps/kernel/base").resolve()))
            self.assertEqual(manifest["device_manifest_dir"], str(Path("apps/kernel/device").resolve()))
            self.assertEqual(manifest["base_test_binary"], "deps/chariox-kernel-base-lib-test")
            self.assertEqual(manifest["device_test_binary"], "deps/chariox-kernel-device-lib-test")
            self.assertTrue((out_dir / "chariox-app-node-worker").is_file())
            self.assertTrue((out_dir / "deps" / "chariox-kernel-lib-test").is_file())
            self.assertTrue((out_dir / "deps" / "chariox-kernel-base-lib-test").is_file())
            self.assertTrue((out_dir / "deps" / "chariox-kernel-device-lib-test").is_file())

            all_tests = [f"crate::pre_{i:02d}" for i in range(9)]
            listing = "\n".join(f"{name}: test" for name in all_tests) + "\n"
            seen_cmds = []
            seen_envs = []
            seen_cwds = []

            def fake_run_check_output(cmd, text=True, cwd=None, env=None):
                if cmd[0] == "git":
                    return "deadbeef\n"
                self.assertEqual(cmd, [str((out_dir / "deps" / "chariox-kernel-lib-test").resolve()), "--list"])
                self.assertEqual(cwd, str(Path("apps/kernel").resolve()))
                self.assertEqual(env["CHARIOX_APP_NODE_WORKER_BIN"], str((out_dir / "chariox-app-node-worker").resolve()))
                return listing

            def fake_watchdog(command, seconds, cwd=None, env=None):
                seen_cmds.append(command)
                seen_cwds.append(cwd)
                seen_envs.append(env)
                return 0

            with (
                mock.patch.object(MODULE.subprocess, "run") as mock_run,
                mock.patch.object(MODULE.subprocess, "check_output", side_effect=fake_run_check_output),
                mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
            ):
                status = MODULE.kernel_lib_shard(
                    shard=1,
                    count=3,
                    seconds=600,
                    batch_size=2,
                    prebuilt_dir=str(out_dir),
                )

            self.assertEqual(status, 0)
            mock_run.assert_not_called()
            self.assertEqual(len(seen_cmds), 2)
            self.assertEqual(seen_cmds[0][0], str((out_dir / "deps" / "chariox-kernel-lib-test").resolve()))
            self.assertEqual(seen_cwds, [str(Path("apps/kernel").resolve())] * 2)
            self.assertEqual(
                seen_envs[0]["CARGO_MANIFEST_DIR"],
                str(Path("apps/kernel").resolve()),
            )
            self.assertEqual(
                seen_envs[0]["CHARIOX_APP_NODE_WORKER_BIN"],
                str((out_dir / "chariox-app-node-worker").resolve()),
            )

            # Corrupting the binary or changing commit must fail closed.
            with mock.patch.object(MODULE.subprocess, "check_output", return_value="othercommit\n"):
                with self.assertRaises(ValueError):
                    MODULE.resolve_prebuilt_kernel_lib(str(out_dir))

            (out_dir / "deps" / "chariox-kernel-lib-test").write_bytes(b"tampered")
            with mock.patch.object(MODULE.subprocess, "check_output", return_value="deadbeef\n"):
                with self.assertRaises(ValueError):
                    MODULE.resolve_prebuilt_kernel_lib(str(out_dir))


if __name__ == "__main__":
    unittest.main()
