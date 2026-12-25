# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only

"""Verify kernel library target builds, sharding, and batching in scripts/ci/run-rust-tests.py."""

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

        def fake_watchdog(command, seconds, env=None):
            self.assertEqual(seconds, 600)
            self.assertEqual(env["CARGO_BUILD_PIPELINING"], "false")
            self.assertIn("--no-default-features", command)
            self.assertIn("test-group-runtime", command)
            sep = command.index("--exact")
            batch = command[sep + 1:]
            seen_batches.append(batch)
            return 101 if len(seen_batches) == 2 else 0

        with (
            mock.patch.object(MODULE.subprocess, "run") as mock_run,
            mock.patch.object(MODULE.subprocess, "check_output", return_value=listing),
            mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
        ):
            status = MODULE.kernel_lib_shard(
                shard=2,
                count=3,
                seconds=600,
                batch_size=2,
                target="group-runtime",
            )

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

    def test_build_and_run_prebuilt_kernel_targets_skip_cargo_and_validate_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            binaries = {}
            for key in (
                "worker",
                "base",
                "device",
                "state",
                "group-state",
                "group-runtime",
                "group-surface",
            ):
                path = tmp_path / f"src-{key}"
                path.write_bytes(f"#!/bin/sh\necho {key}\n".encode())
                binaries[key] = path
            out_dir = tmp_path / "artifact"

            def artifact_line(target_name, kind, is_test, path):
                return json.dumps({
                    "reason": "compiler-artifact",
                    "target": {"name": target_name, "kind": [kind]},
                    "profile": {"test": is_test},
                    "executable": str(path),
                }) + "\n"

            seen_build_cmds = []

            def fake_build_check_output(cmd, text=True, env=None):
                if cmd[0] == "git":
                    return "deadbeef\n"
                self.assertEqual(env["CARGO_BUILD_PIPELINING"], "false")
                seen_build_cmds.append(cmd)
                if "chariox-app-node-worker" in cmd:
                    return artifact_line("chariox-app-node-worker", "bin", False, binaries["worker"])
                if "chariox-kernel-base" in cmd:
                    return artifact_line("chariox_kernel_base", "lib", True, binaries["base"])
                if "chariox-kernel-device" in cmd:
                    return artifact_line("chariox_kernel_device", "lib", True, binaries["device"])
                if "chariox-kernel-state" in cmd:
                    return artifact_line("chariox_kernel_state", "lib", True, binaries["state"])
                if "test-group-state" in cmd:
                    self.assertIn("--no-default-features", cmd)
                    return artifact_line("chariox_kernel", "lib", True, binaries["group-state"])
                if "test-group-runtime" in cmd:
                    self.assertIn("--no-default-features", cmd)
                    return artifact_line("chariox_kernel", "lib", True, binaries["group-runtime"])
                if "test-group-surface" in cmd:
                    self.assertIn("--no-default-features", cmd)
                    return artifact_line("chariox_kernel", "lib", True, binaries["group-surface"])
                raise AssertionError(f"Unexpected command: {cmd}")

            with mock.patch.object(MODULE.subprocess, "check_output", side_effect=fake_build_check_output):
                rc = MODULE.build_kernel_lib_artifacts(str(out_dir))
            self.assertEqual(rc, 0)
            self.assertEqual(len(seen_build_cmds), 7)

            manifest = json.loads((out_dir / "manifest.json").read_text())
            self.assertEqual(manifest["source_commit"], "deadbeef")
            self.assertEqual(manifest["manifest_dir"], str(Path("apps/kernel").resolve()))
            self.assertEqual(manifest["base_manifest_dir"], str(Path("apps/kernel/base").resolve()))
            self.assertEqual(manifest["device_manifest_dir"], str(Path("apps/kernel/device").resolve()))
            self.assertEqual(manifest["state_manifest_dir"], str(Path("apps/kernel/state").resolve()))
            for key, rel in (
                ("base_test_binary", "deps/chariox-kernel-base-lib-test"),
                ("device_test_binary", "deps/chariox-kernel-device-lib-test"),
                ("state_test_binary", "deps/chariox-kernel-state-lib-test"),
                ("group_state_test_binary", "deps/chariox-kernel-group-state-lib-test"),
                ("group_runtime_test_binary", "deps/chariox-kernel-group-runtime-lib-test"),
                ("group_surface_test_binary", "deps/chariox-kernel-group-surface-lib-test"),
            ):
                self.assertEqual(manifest[key], rel)
                self.assertTrue((out_dir / rel).is_file())
            self.assertTrue((out_dir / "chariox-app-node-worker").is_file())
            self.assertEqual(
                sorted(manifest["targets"].keys()),
                ["group-runtime", "group-state", "group-surface", "state"],
            )

            listings = {
                str((out_dir / "deps" / "chariox-kernel-state-lib-test").resolve()): "state::a: test\nstate::b: test\n",
                str((out_dir / "deps" / "chariox-kernel-group-state-lib-test").resolve()): "runtime::state::x: test\nruntime::state::y: test\n",
                str((out_dir / "deps" / "chariox-kernel-group-runtime-lib-test").resolve()): "runtime::actor::z: test\n",
                str((out_dir / "deps" / "chariox-kernel-group-surface-lib-test").resolve()): "local::api::w: test\n",
            }
            seen_calls = []

            def fake_run_check_output(cmd, text=True, cwd=None, env=None):
                if cmd[0] == "git":
                    return "deadbeef\n"
                self.assertEqual(cmd[1:], ["--list"])
                self.assertEqual(env["CHARIOX_APP_NODE_WORKER_BIN"], str((out_dir / "chariox-app-node-worker").resolve()))
                if cmd[0].endswith("chariox-kernel-state-lib-test"):
                    self.assertEqual(cwd, str(Path("apps/kernel/state").resolve()))
                    self.assertEqual(env["CARGO_MANIFEST_DIR"], str(Path("apps/kernel/state").resolve()))
                else:
                    self.assertEqual(cwd, str(Path("apps/kernel").resolve()))
                    self.assertEqual(env["CARGO_MANIFEST_DIR"], str(Path("apps/kernel").resolve()))
                return listings[cmd[0]]

            def fake_watchdog(command, seconds, cwd=None, env=None):
                seen_calls.append((command, cwd, env))
                return 0

            with (
                mock.patch.object(MODULE.subprocess, "run") as mock_run,
                mock.patch.object(MODULE.subprocess, "check_output", side_effect=fake_run_check_output),
                mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
            ):
                status = MODULE.kernel_lib_shard(
                    shard=0,
                    count=1,
                    seconds=600,
                    batch_size=10,
                    prebuilt_dir=str(out_dir),
                    target="all",
                )

            self.assertEqual(status, 0)
            mock_run.assert_not_called()
            self.assertEqual(len(seen_calls), 4)
            executed = [name for cmd, _, _ in seen_calls for name in cmd[cmd.index("--exact") + 1:]]
            self.assertEqual(
                sorted(executed),
                ["local::api::w", "runtime::actor::z", "runtime::state::x", "runtime::state::y", "state::a", "state::b"],
            )

            # Duplicate test name across top-shell groups must fail closed.
            dup_listings = dict(listings)
            dup_listings[str((out_dir / "deps" / "chariox-kernel-group-surface-lib-test").resolve())] = "runtime::actor::z: test\n"
            with (
                mock.patch.object(
                    MODULE.subprocess,
                    "check_output",
                    side_effect=lambda cmd, **kw: "deadbeef\n" if cmd[0] == "git" else dup_listings[cmd[0]],
                ),
                mock.patch.object(MODULE, "with_watchdog", return_value=0),
            ):
                with self.assertRaisesRegex(ValueError, "Duplicate top-shell kernel test"):
                    MODULE.kernel_lib_shard(
                        shard=0,
                        count=1,
                        seconds=600,
                        batch_size=10,
                        prebuilt_dir=str(out_dir),
                        target="all",
                    )

            # Corrupting a binary, changing commit, or naming an unknown target must fail closed.
            with self.assertRaises(ValueError):
                MODULE.resolve_prebuilt_kernel_lib(str(out_dir), "unknown")

            with mock.patch.object(MODULE.subprocess, "check_output", return_value="othercommit\n"):
                with self.assertRaises(ValueError):
                    MODULE.resolve_prebuilt_kernel_lib(str(out_dir), "state")

            (out_dir / "deps" / "chariox-kernel-group-surface-lib-test").write_bytes(b"tampered")
            with mock.patch.object(MODULE.subprocess, "check_output", return_value="deadbeef\n"):
                with self.assertRaises(ValueError):
                    MODULE.resolve_prebuilt_kernel_lib(str(out_dir), "group-surface")

    def test_workspace_targets_runs_state_and_kernel_non_lib_and_doc_targets(self):
        metadata = json.dumps({
            "packages": [
                {
                    "name": "chariox-kernel",
                    "targets": [
                        {"name": "chariox_kernel", "kind": ["lib"], "test": True},
                        {"name": "chariox-kernel", "kind": ["bin"], "test": True},
                        {"name": "integration", "kind": ["test"], "test": True},
                    ],
                },
                {
                    "name": "chariox-kernel-state",
                    "targets": [
                        {"name": "chariox_kernel_state", "kind": ["lib"], "test": True},
                    ],
                },
            ]
        })
        seen_runs = []

        def fake_run(cmd, env=None):
            self.assertEqual(env["CARGO_BUILD_PIPELINING"], "false")
            seen_runs.append(("build", cmd))
            return mock.Mock(returncode=0)

        def fake_watchdog(cmd, seconds, env=None):
            self.assertEqual(env["CARGO_BUILD_PIPELINING"], "false")
            seen_runs.append(("run", cmd))
            return 0

        ws_cmd = ["cargo", "test", "--workspace", "--exclude", "chariox-kernel", "--exclude", "chariox-kernel-state"]
        with (
            mock.patch.object(MODULE.subprocess, "check_output", return_value=metadata),
            mock.patch.object(MODULE.subprocess, "run", side_effect=fake_run),
            mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
        ):
            rc = MODULE.workspace_targets(ws_cmd, 600)

        self.assertEqual(rc, 0)
        run_cmds = [cmd for kind, cmd in seen_runs if kind == "run"]
        self.assertEqual(
            run_cmds,
            [
                ws_cmd,
                [*MODULE.KERNEL_STATE, "--doc"],
                [*MODULE.KERNEL, "--no-fail-fast", "--test", "integration", "--bin", "chariox-kernel"],
                [*MODULE.KERNEL, "--doc"],
            ],
        )


if __name__ == "__main__":
    unittest.main()
