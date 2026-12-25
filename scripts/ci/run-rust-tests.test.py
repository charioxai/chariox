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
                ["base", "device", "group-runtime", "group-state", "group-surface", "state"],
            )

            listings = {
                str((out_dir / "deps" / "chariox-kernel-base-lib-test").resolve()): "base::m: test\n",
                str((out_dir / "deps" / "chariox-kernel-device-lib-test").resolve()): "device::d: test\n",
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
                if cmd[0].endswith("chariox-kernel-base-lib-test"):
                    self.assertEqual(cwd, str(Path("apps/kernel/base").resolve()))
                    self.assertEqual(env["CARGO_MANIFEST_DIR"], str(Path("apps/kernel/base").resolve()))
                elif cmd[0].endswith("chariox-kernel-device-lib-test"):
                    self.assertEqual(cwd, str(Path("apps/kernel/device").resolve()))
                    self.assertEqual(env["CARGO_MANIFEST_DIR"], str(Path("apps/kernel/device").resolve()))
                elif cmd[0].endswith("chariox-kernel-state-lib-test"):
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
            self.assertEqual(len(seen_calls), 6)
            executed = [name for cmd, _, _ in seen_calls for name in cmd[cmd.index("--exact") + 1:]]
            self.assertEqual(
                sorted(executed),
                ["base::m", "device::d", "local::api::w", "runtime::actor::z", "runtime::state::x", "runtime::state::y", "state::a", "state::b"],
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
            seen_runs.append(("build", cmd))
            return mock.Mock(returncode=0)

        def fake_watchdog(cmd, seconds, env=None):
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

    def test_host_cpu_count_respects_affinity_and_cgroup_v2_quota(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "cgroup"
            unit = root / "system.slice" / "trial.service"
            unit.mkdir(parents=True)
            proc_cg = Path(tmp) / "proc_cgroup"
            proc_cg.write_text("0::/system.slice/trial.service\n")
            (root / "cpu.max").write_text("max 100000\n")
            (unit / "cpu.max").write_text("1600000 100000\n")
            self.assertEqual(
                MODULE._cgroup_v2_cpu_quota_limit(str(proc_cg), str(root)),
                16,
            )
            with (
                mock.patch.object(MODULE.os, "sched_getaffinity", return_value=set(range(24))),
                mock.patch.object(MODULE, "_cgroup_v2_cpu_quota_limit", return_value=16),
            ):
                self.assertEqual(MODULE.host_cpu_count(), 16)
            with (
                mock.patch.object(MODULE.os, "sched_getaffinity", return_value=set(range(8))),
                mock.patch.object(MODULE, "_cgroup_v2_cpu_quota_limit", return_value=16),
            ):
                self.assertEqual(MODULE.host_cpu_count(), 8)

    def test_compute_shard_workers_scales_with_cpus_and_memory(self):
        self.assertEqual(MODULE.compute_shard_workers(18, cpus=16, mem_avail_mib=28000), 16)
        self.assertEqual(MODULE.compute_shard_workers(18, cpus=16, mem_avail_mib=13312), 10)
        self.assertEqual(MODULE.compute_shard_workers(18, cpus=4, mem_avail_mib=6144), 3)
        self.assertEqual(MODULE.compute_shard_workers(18, cpus=4, mem_avail_mib=16384), 4)
        self.assertEqual(MODULE.compute_shard_workers(18, cpus=48, mem_avail_mib=98304), 18)
        self.assertEqual(MODULE.compute_shard_workers(18, cpus=48, mem_avail_mib=98304, max_workers=6), 6)
        self.assertEqual(MODULE.compute_shard_workers(18, cpus=8, mem_avail_mib=None), 8)
        with self.assertRaises(ValueError):
            MODULE.compute_shard_workers(0)
        with self.assertRaises(ValueError):
            MODULE.compute_shard_workers(4, max_workers=0)

    def test_short_shard_sandbox_creates_short_dirs_preserves_cargo_and_cleans_up(self):
        with MODULE.ShortShardSandbox("t", 7) as sandbox:
            root = sandbox.root
            self.assertTrue(sandbox.tmpdir.is_dir())
            self.assertTrue(sandbox.home.is_dir())
            self.assertLessEqual(len(str(sandbox.tmpdir)), MODULE.SHORT_DIR_MAX_LEN)
            self.assertLessEqual(len(str(sandbox.home)), MODULE.SHORT_DIR_MAX_LEN)
            env = sandbox.env({
                "HOME": "/home/runner",
                "XDG_CONFIG_HOME": "/home/runner/.config",
                "XDG_DATA_HOME": "/home/runner/.local/share",
                "XDG_CACHE_HOME": "/home/runner/.cache",
                "XDG_RUNTIME_DIR": "/run/user/1000",
                "TMP": "/very/long/runner/tmp",
            })
            self.assertEqual(env["TMPDIR"], str(sandbox.tmpdir))
            self.assertEqual(env["TMP"], str(sandbox.tmpdir))
            self.assertEqual(env["HOME"], str(sandbox.home))
            self.assertEqual(env["XDG_RUNTIME_DIR"], str(sandbox.tmpdir))
            self.assertEqual(env["CARGO_HOME"], "/home/runner/.cargo")
            self.assertEqual(env["RUSTUP_HOME"], "/home/runner/.rustup")
            self.assertEqual(env["RUST_TEST_THREADS"], "1")
            self.assertNotIn("XDG_CONFIG_HOME", env)
            self.assertNotIn("XDG_DATA_HOME", env)
            self.assertNotIn("XDG_CACHE_HOME", env)
        self.assertFalse(root.exists())

    def test_parse_libtest_batch_output_handles_broken_lines_and_self_reexec(self):
        output = "\n".join([
            "+ /tmp/base --exact ...",
            "running 4 tests",
            "test a::normal ... ok",
            "test b::self_reexec ... ",
            "running 1 test",
            "test b::self_reexec ... ok",
            "",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 99 filtered out; finished in 0.01s",
            "",
            "ok",
            "test c::broken_reexec ... ",
            "running 1 test",
            "test c::broken_reexec ... ok",
            "test d::ignored_case ... ignored, needs gpu",
            "",
            "test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.20s",
        ])
        parsed, summary = MODULE.parse_libtest_batch_output(output)
        self.assertEqual(summary, ("ok", 3, 0, 1))
        self.assertEqual(
            parsed,
            [
                ("a::normal", "ok"),
                ("b::self_reexec", "ok"),
                ("c::broken_reexec", "ok"),
                ("d::ignored_case", "ignored"),
            ],
        )

        # On a failing batch, lines matching `test ...` inside captured failure stdout must be ignored.
        failing_output = "\n".join([
            "running 2 tests",
            "test a::ok_case ... ok",
            "test b::fail_case ... FAILED",
            "",
            "failures:",
            "",
            "---- b::fail_case stdout ----",
            "test fake::from_captured_stdout ... ok",
            "panicked at assertion failed",
            "",
            "failures:",
            "    b::fail_case",
            "",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.05s",
        ])
        fail_parsed, fail_summary = MODULE.parse_libtest_batch_output(failing_output)
        self.assertEqual(fail_summary, ("FAILED", 1, 1, 0))
        self.assertEqual(fail_parsed, [("a::ok_case", "ok"), ("b::fail_case", "FAILED")])

    def test_verify_executed_tests_by_name_passes_exact_and_fails_on_planted_faults(self):
        listed = ["a::one", "b::two", "c::three", "d::four"]
        good_records = [
            ("shard-0 batch 1/1", ["a::one", "c::three"], [("a::one", "ok"), ("c::three", "ok")], ("ok", 2, 0, 0)),
            ("shard-1 batch 1/1", ["b::two", "d::four"], [("b::two", "ok"), ("d::four", "ignored")], ("ok", 1, 0, 1)),
        ]
        ok, report = MODULE.verify_executed_tests_by_name(listed, good_records, label="exact-ok")
        self.assertTrue(ok)
        self.assertEqual(report["missing"], 0)
        self.assertEqual(report["extra"], 0)
        self.assertEqual(report["duplicates"], 0)
        self.assertEqual(report["executed"], 4)

        # Planted missing test must turn RED.
        missing_records = [
            ("shard-0 batch 1/1", ["a::one", "c::three"], [("a::one", "ok")], ("ok", 1, 0, 0)),
            ("shard-1 batch 1/1", ["b::two", "d::four"], [("b::two", "ok"), ("d::four", "ok")], ("ok", 2, 0, 0)),
        ]
        ok_missing, rep_missing = MODULE.verify_executed_tests_by_name(listed, missing_records, label="planted-missing")
        self.assertFalse(ok_missing)
        self.assertEqual(rep_missing["missing"], 1)

        # Planted duplicate test across shards must turn RED.
        dup_records = [
            ("shard-0 batch 1/1", ["a::one", "c::three"], [("a::one", "ok"), ("c::three", "ok")], ("ok", 2, 0, 0)),
            ("shard-1 batch 1/1", ["b::two", "d::four"], [("a::one", "ok"), ("b::two", "ok"), ("d::four", "ok")], ("ok", 3, 0, 0)),
        ]
        ok_dup, rep_dup = MODULE.verify_executed_tests_by_name(listed, dup_records, label="planted-dup")
        self.assertFalse(ok_dup)
        self.assertEqual(rep_dup["duplicates"], 1)

        # Planted extra/unlisted test must turn RED.
        extra_records = [
            ("shard-0 batch 1/1", ["a::one", "c::three"], [("a::one", "ok"), ("c::three", "ok"), ("z::extra", "ok")], ("ok", 3, 0, 0)),
            ("shard-1 batch 1/1", ["b::two", "d::four"], [("b::two", "ok"), ("d::four", "ok")], ("ok", 2, 0, 0)),
        ]
        ok_extra, rep_extra = MODULE.verify_executed_tests_by_name(listed, extra_records, label="planted-extra")
        self.assertFalse(ok_extra)
        self.assertEqual(rep_extra["extra"], 1)

    def test_workspace_targets_sharded_isolates_teardown_runs_all_parts_and_catches_missing_test(self):
        metadata = json.dumps({
            "packages": [
                {
                    "name": "chariox-kernel",
                    "manifest_path": "/repo/apps/kernel/Cargo.toml",
                    "targets": [
                        {"name": "chariox_kernel", "kind": ["lib"], "test": True},
                        {"name": "integration", "kind": ["test"], "test": True},
                    ],
                },
                {
                    "name": "chariox-kernel-state",
                    "manifest_path": "/repo/apps/kernel/state/Cargo.toml",
                    "targets": [{"name": "chariox_kernel_state", "kind": ["lib"], "test": True}],
                },
                {
                    "name": "chariox-kernel-base",
                    "manifest_path": "/repo/apps/kernel/base/Cargo.toml",
                    "targets": [{"name": "chariox_kernel_base", "kind": ["lib"], "test": True}],
                },
                {
                    "name": "chariox-app-runtime",
                    "manifest_path": "/repo/packages/app-runtime/Cargo.toml",
                    "targets": [
                        {"name": "chariox_app_runtime", "kind": ["lib"], "test": True},
                        {"name": "harnesses", "kind": ["test"], "test": True},
                    ],
                },
            ]
        })
        base_tests = [f"base::t_{i:02d}" for i in range(8)]
        ar_tests = [MODULE.ISOLATED_APP_RUNTIME_TEST, "ar::other_a", "ar::other_b"]

        def artifact_line(name, kind, is_test, exe):
            return json.dumps({
                "reason": "compiler-artifact",
                "target": {"name": name, "kind": [kind]},
                "profile": {"test": is_test},
                "executable": exe,
            }) + "\n"

        def run_case(fail_test=None, drop_test=None):
            events = []
            seen_envs = []

            def fake_check_output(cmd, text=True, cwd=None, env=None):
                if cmd[:2] == ["cargo", "metadata"]:
                    return metadata
                if "chariox-app-node-worker" in cmd:
                    return artifact_line("chariox-app-node-worker", "bin", False, "/bin/worker")
                if "chariox-kernel-base" in cmd:
                    return artifact_line("chariox_kernel_base", "lib", True, "/bin/base-test")
                if "chariox-app-runtime" in cmd:
                    self.assertIn("--features", cmd)
                    self.assertIn("test-fixtures", cmd)
                    return artifact_line("chariox_app_runtime", "lib", True, "/bin/ar-test")
                if cmd == ["/bin/base-test", "--list"]:
                    return "\n".join(f"{n}: test" for n in base_tests) + "\n"
                if cmd == ["/bin/ar-test", "--list"]:
                    return "\n".join(f"{n}: test" for n in ar_tests) + "\n"
                raise AssertionError(f"Unexpected check_output: {cmd}")

            def fake_watchdog(cmd, seconds, cwd=None, env=None, stream=None):
                seen_envs.append((cmd[0], env["TMPDIR"], env["HOME"], env["RUST_TEST_THREADS"]))
                if cmd[0] in ("/bin/base-test", "/bin/ar-test"):
                    batch = cmd[cmd.index("--exact") + 1:]
                    events.append((cmd[0], list(batch)))
                    emitted = [n for n in batch if n != drop_test]
                    lines = [f"running {len(emitted)} tests"]
                    failed = 0
                    passed = 0
                    for name in emitted:
                        if name == fail_test:
                            lines.append(f"test {name} ... FAILED")
                            failed += 1
                        else:
                            lines.append(f"test {name} ... ok")
                            passed += 1
                    status_word = "FAILED" if failed else "ok"
                    lines.append(
                        f"test result: {status_word}. {passed} passed; {failed} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
                    )
                    if stream is not None:
                        stream.write(("\n".join(lines) + "\n").encode())
                    return 101 if failed else 0
                events.append(("cmd", list(cmd)))
                return 0

            ws_cmd = ["cargo", "test", "--workspace", "--exclude", "chariox-kernel", "--exclude", "chariox-kernel-state", "--locked", "--no-fail-fast"]
            with (
                mock.patch.object(MODULE.subprocess, "check_output", side_effect=fake_check_output),
                mock.patch.object(MODULE.subprocess, "run", return_value=mock.Mock(returncode=0)),
                mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
            ):
                rc = MODULE.workspace_targets(ws_cmd, 600, base_shards=4, batch_size=2, max_workers=4)
            return rc, events, seen_envs

        # 1) All green: isolated teardown runs FIRST and ALONE, every base & app-runtime test runs once with short paths.
        rc_ok, events_ok, envs_ok = run_case()
        self.assertEqual(rc_ok, 0)
        self.assertEqual(events_ok[0], ("/bin/ar-test", [MODULE.ISOLATED_APP_RUNTIME_TEST]))
        base_ran = [name for kind, batch in events_ok if kind == "/bin/base-test" for name in batch]
        self.assertEqual(sorted(base_ran), base_tests)
        ar_ran = [name for kind, batch in events_ok if kind == "/bin/ar-test" for name in batch]
        self.assertEqual(sorted(ar_ran), sorted(ar_tests))
        for _, tmpdir, home, threads in envs_ok:
            self.assertLessEqual(len(tmpdir), MODULE.SHORT_DIR_MAX_LEN)
            self.assertLessEqual(len(home), MODULE.SHORT_DIR_MAX_LEN)
            self.assertEqual(threads, "1")
        ws_cmds = [batch for kind, batch in events_ok if kind == "cmd"]
        self.assertTrue(any("--exclude" in c and "chariox-kernel-base" in c and "chariox-app-runtime" in c for c in ws_cmds))
        ar_non_lib_cmds = [c for c in ws_cmds if "chariox-app-runtime" in c and "--test" in c and "harnesses" in c]
        self.assertEqual(len(ar_non_lib_cmds), 1)
        self.assertIn("--features", ar_non_lib_cmds[0])
        self.assertIn("test-fixtures", ar_non_lib_cmds[0])

        # 2) Red in one shard: job is red, but ALL shards still run.
        rc_fail, events_fail, _ = run_case(fail_test="base::t_03")
        self.assertEqual(rc_fail, 101)
        base_ran_fail = [name for kind, batch in events_fail if kind == "/bin/base-test" for name in batch]
        self.assertEqual(sorted(base_ran_fail), base_tests)

        # 3) Planted missing test (even with subprocess status=0): by-name guard turns RED.
        rc_drop, _, _ = run_case(drop_test="base::t_05")
        self.assertEqual(rc_drop, 1)

    def test_time_balanced_kernel_shards_cover_all_tests_once_and_balance_by_duration(self):
        # 1) Synthetic skewed timings: 1 heavy test (200s) + 40 fast tests (5s each) = 400s total across 2 shards.
        # Balancing by count would put 200s + 100s = 300s vs 100s; balancing by time puts 200s (1 test) vs 200s (40 tests).
        timings = {
            "default_seconds": 5.0,
            "tests": {"runtime::slow::giant": 200.0},
            "prefixes": {"runtime::fast::": 5.0},
        }
        names = ["runtime::slow::giant", *(f"runtime::fast::t_{i:02d}" for i in range(40))]
        listing = "\n".join(f"{n}: test" for n in names) + "\n"
        all_t0, s0 = MODULE.select_kernel_lib_shard(listing, 0, 2, timings=timings)
        all_t1, s1 = MODULE.select_kernel_lib_shard(listing, 1, 2, timings=timings)
        self.assertEqual(all_t0, all_t1)
        self.assertEqual(sorted(s0 + s1), sorted(names))
        self.assertEqual(len(set(s0) & set(s1)), 0)
        # Heavy test lands alone (or nearly alone) opposite the 40 fast tests, proving time balance != count balance.
        w0 = sum(MODULE.test_duration_weight(n, timings) for n in s0)
        w1 = sum(MODULE.test_duration_weight(n, timings) for n in s1)
        self.assertEqual(w0, 200.0)
        self.assertEqual(w1, 200.0)
        self.assertNotEqual(len(s0), len(s1))

        # 2) Real checked-in group-runtime timings file: exact 3,035-test union before vs after, balanced across 3 shards.
        real_timings = MODULE.load_kernel_test_timings("group-runtime")
        self.assertIsNotNone(real_timings)
        slow_names = sorted(real_timings["tests"].keys())
        prefixes = sorted(real_timings["prefixes"].keys())
        synthetic_3035 = list(slow_names)
        idx = 0
        while len(synthetic_3035) < 3035:
            p = prefixes[idx % len(prefixes)] if idx < 2900 else "runtime::brand_new_module::"
            candidate = f"{p}case_{idx:04d}"
            if candidate not in synthetic_3035:
                synthetic_3035.append(candidate)
            idx += 1
        listing_3035 = "\n".join(f"{n}: test" for n in synthetic_3035) + "\n"
        _, before_single = MODULE.select_kernel_lib_shard(listing_3035, 0, 1, timings=real_timings)
        shards_3 = [
            MODULE.select_kernel_lib_shard(listing_3035, s, 3, timings=real_timings)[1]
            for s in range(3)
        ]
        combined = [n for part in shards_3 for n in part]
        self.assertEqual(len(before_single), 3035)
        self.assertEqual(len(combined), 3035)
        self.assertEqual(sorted(combined), before_single)
        self.assertEqual(len(set(combined)), 3035)
        weights = [sum(MODULE.test_duration_weight(n, real_timings) for n in part) for part in shards_3]
        self.assertLess(max(weights) - min(weights), 5.0)
        # Dropping any of the 3 shards must leave tests uncovered.
        for dropped in range(3):
            kept = [n for i, part in enumerate(shards_3) if i != dropped for n in part]
            self.assertTrue(set(before_single) - set(kept))


    def test_workspace_targets_prebuilt_reuses_worker_base_device_and_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "kernel-lib-bins"
            deps = out_dir / "deps"
            deps.mkdir(parents=True)
            worker_path = out_dir / "chariox-app-node-worker"
            base_path = deps / "chariox-kernel-base-lib-test"
            device_path = deps / "chariox-kernel-device-lib-test"
            for path, body in (
                (worker_path, b"#!/bin/sh\necho worker\n"),
                (base_path, b"#!/bin/sh\necho base\n"),
                (device_path, b"#!/bin/sh\necho device\n"),
            ):
                path.write_bytes(body)
                path.chmod(0o644)  # actions/download-artifact@v4 strips execute bits

            def write_manifest(commit="deadbeef", extra=None):
                manifest = {
                    "source_commit": commit,
                    "manifest_dir": str(Path("apps/kernel").resolve()),
                    "base_manifest_dir": str(Path("apps/kernel/base").resolve()),
                    "device_manifest_dir": str(Path("apps/kernel/device").resolve()),
                    "node_worker_binary": "chariox-app-node-worker",
                    "base_test_binary": "deps/chariox-kernel-base-lib-test",
                    "device_test_binary": "deps/chariox-kernel-device-lib-test",
                    "targets": {
                        "base": {
                            "binary": "deps/chariox-kernel-base-lib-test",
                            "manifest_dir": str(Path("apps/kernel/base").resolve()),
                        },
                        "device": {
                            "binary": "deps/chariox-kernel-device-lib-test",
                            "manifest_dir": str(Path("apps/kernel/device").resolve()),
                        },
                    },
                    "sha256": {
                        "chariox-app-node-worker": MODULE.sha256_file(worker_path),
                        "deps/chariox-kernel-base-lib-test": MODULE.sha256_file(base_path),
                        "deps/chariox-kernel-device-lib-test": MODULE.sha256_file(device_path),
                    },
                }
                if extra:
                    manifest.update(extra)
                (out_dir / "manifest.json").write_text(json.dumps(manifest))

            write_manifest()
            metadata = json.dumps({
                "packages": [
                    {
                        "name": "chariox-kernel",
                        "manifest_path": "/repo/apps/kernel/Cargo.toml",
                        "targets": [
                            {"name": "chariox_kernel", "kind": ["lib"], "test": True},
                            {"name": "integration", "kind": ["test"], "test": True},
                        ],
                    },
                    {
                        "name": "chariox-kernel-state",
                        "manifest_path": "/repo/apps/kernel/state/Cargo.toml",
                        "targets": [{"name": "chariox_kernel_state", "kind": ["lib"], "test": True}],
                    },
                    {
                        "name": "chariox-kernel-base",
                        "manifest_path": "/repo/apps/kernel/base/Cargo.toml",
                        "targets": [{"name": "chariox_kernel_base", "kind": ["lib"], "test": True}],
                    },
                    {
                        "name": "chariox-kernel-device",
                        "manifest_path": "/repo/apps/kernel/device/Cargo.toml",
                        "targets": [{"name": "chariox_kernel_device", "kind": ["lib"], "test": True}],
                    },
                ]
            })
            base_tests = [f"base::t_{i:02d}" for i in range(6)]
            device_tests = [f"dev::d_{i:02d}" for i in range(5)]
            ws_cmd = [
                "cargo", "test", "--workspace",
                "--exclude", "chariox-kernel",
                "--exclude", "chariox-kernel-state",
                "--locked", "--no-fail-fast",
            ]

            def run_with_prebuilt(pdir, base_shards=4, device_listing=None):
                seen_cargo_builds = []
                events = []
                worker_envs = set()
                listings = {
                    str(base_path.resolve()): base_tests,
                    str(device_path.resolve()): device_tests if device_listing is None else device_listing,
                }

                def fake_check_output(cmd, text=True, cwd=None, env=None):
                    if cmd[:2] == ["cargo", "metadata"]:
                        return metadata
                    if cmd[:2] == ["git", "rev-parse"]:
                        return "deadbeef\n"
                    if cmd[0] == "cargo":
                        raise AssertionError(f"prebuilt mode must not compile worker/base via check_output: {cmd}")
                    if len(cmd) == 2 and cmd[1] == "--list" and cmd[0] in listings:
                        items = listings[cmd[0]]
                        return "\n".join(f"{n}: test" for n in items) + ("\n" if items else "0 tests, 0 benchmarks\n")
                    raise AssertionError(f"Unexpected check_output: {cmd}")

                def fake_run(cmd, stdout=None, text=True, env=None):
                    seen_cargo_builds.append(list(cmd))
                    return mock.Mock(returncode=0, stdout="")

                def fake_watchdog(cmd, seconds, cwd=None, env=None, stream=None):
                    if cmd[0] in listings:
                        worker_envs.add(env["CHARIOX_APP_NODE_WORKER_BIN"])
                        batch = cmd[cmd.index("--exact") + 1:]
                        events.append((cmd[0], list(batch)))
                        lines = [f"running {len(batch)} tests", *(f"test {n} ... ok" for n in batch)]
                        lines.append(
                            f"test result: ok. {len(batch)} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
                        )
                        if stream is not None:
                            stream.write(("\n".join(lines) + "\n").encode())
                        return 0
                    events.append(("cmd", list(cmd)))
                    return 0

                with (
                    mock.patch.object(MODULE.subprocess, "check_output", side_effect=fake_check_output),
                    mock.patch.object(MODULE.subprocess, "run", side_effect=fake_run),
                    mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
                ):
                    rc = MODULE.workspace_targets(ws_cmd, 600, base_shards=base_shards, batch_size=2, prebuilt_dir=pdir, max_workers=4)
                return rc, seen_cargo_builds, events, worker_envs

            # Happy path: worker, base, and device all reused from prebuilt_dir without compiling them.
            rc, builds, events, worker_envs = run_with_prebuilt(str(out_dir))
            self.assertEqual(rc, 0)
            self.assertEqual(worker_envs, {str(worker_path.resolve())})
            for p in (worker_path, base_path, device_path):
                self.assertEqual(p.stat().st_mode & 0o755, 0o755)
            ws_build = [b for b in builds if "--workspace" in b]
            self.assertEqual(len(ws_build), 1)
            self.assertIn("chariox-kernel-base", MODULE._excluded_packages(ws_build[0]))
            self.assertIn("chariox-kernel-device", MODULE._excluded_packages(ws_build[0]))
            cmds = [cmd for kind, cmd in events if kind == "cmd"]
            self.assertTrue(any("chariox-kernel-device" in cmd and "--doc" in cmd for cmd in cmds))
            self.assertTrue(any("chariox-kernel" in cmd and "--test" in cmd and "integration" in cmd for cmd in cmds))
            for exe, expected in (
                (str(base_path.resolve()), base_tests),
                (str(device_path.resolve()), device_tests),
            ):
                ran = [name for kind, batch in events if kind == exe for name in batch]
                self.assertEqual(sorted(ran), sorted(expected))

            # Fail-closed borders: NEVER silently skip or fall back to cargo compile.
            empty_dir = Path(tmp) / "empty-upload"
            empty_dir.mkdir()
            with self.assertRaisesRegex(ValueError, "missing"):
                run_with_prebuilt(str(Path(tmp) / "does-not-exist"))
            with self.assertRaisesRegex(ValueError, "manifest missing"):
                run_with_prebuilt(str(empty_dir))
            with self.assertRaisesRegex(ValueError, "empty"):
                run_with_prebuilt("")
            with self.assertRaisesRegex(ValueError, "base-shards"):
                run_with_prebuilt(str(out_dir), base_shards=1)
            with self.assertRaisesRegex(ValueError, "listed 0 tests"):
                run_with_prebuilt(str(out_dir), device_listing=[])

            write_manifest(commit="othercommit")
            with self.assertRaisesRegex(ValueError, "commit"):
                run_with_prebuilt(str(out_dir))

            write_manifest(commit="deadbeef")
            device_path.write_bytes(b"")
            with self.assertRaisesRegex(ValueError, "empty"):
                run_with_prebuilt(str(out_dir))

            device_path.unlink()
            with self.assertRaisesRegex(ValueError, "missing"):
                run_with_prebuilt(str(out_dir))

            device_path.write_bytes(b"#!/bin/sh\necho tampered\n")
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                run_with_prebuilt(str(out_dir))

    def test_prebuilt_kernel_lib_bins_run_all_three_group_runtime_shards_losslessly(self):
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "kernel-lib-bins"
            deps_dir = out_dir / "deps"
            deps_dir.mkdir(parents=True)
            worker_path = out_dir / "chariox-app-node-worker"
            runtime_path = deps_dir / "chariox-kernel-group-runtime-lib-test"
            worker_path.write_bytes(b"#!/bin/sh\nexit 0\n")
            runtime_path.write_bytes(b"#!/bin/sh\nexit 0\n")
            worker_path.chmod(0o644)
            runtime_path.chmod(0o644)
            manifest = {
                "source_commit": "deadbeef",
                "manifest_dir": str(Path("apps/kernel").resolve()),
                "node_worker_binary": "chariox-app-node-worker",
                "group_runtime_test_binary": "deps/chariox-kernel-group-runtime-lib-test",
                "targets": {
                    "group-runtime": {
                        "binary": "deps/chariox-kernel-group-runtime-lib-test",
                        "manifest_dir": str(Path("apps/kernel").resolve()),
                    },
                },
                "sha256": {
                    "chariox-app-node-worker": MODULE.sha256_file(worker_path),
                    "deps/chariox-kernel-group-runtime-lib-test": MODULE.sha256_file(runtime_path),
                },
            }
            (out_dir / "manifest.json").write_text(json.dumps(manifest))

            real_timings = MODULE.load_kernel_test_timings("group-runtime")
            self.assertIsNotNone(real_timings)
            slow_names = sorted(real_timings["tests"].keys())
            prefixes = sorted(real_timings["prefixes"].keys())
            all_tests = list(slow_names)
            idx = 0
            while len(all_tests) < 3035:
                p = prefixes[idx % len(prefixes)]
                candidate = f"{p}case_{idx:04d}"
                if candidate not in all_tests:
                    all_tests.append(candidate)
                idx += 1
            all_tests.sort()
            listing = "\n".join(f"{name}: test" for name in all_tests) + "\n"

            ran_by_shard = []
            worker_envs = set()

            def fake_check_output(cmd, text=True, cwd=None, env=None):
                if cmd[:2] == ["git", "rev-parse"]:
                    return "deadbeef\n"
                if cmd[0] == "cargo":
                    raise AssertionError(f"prebuilt group-runtime shards must not run cargo: {cmd}")
                if cmd == [str(runtime_path.resolve()), "--list"]:
                    return listing
                raise AssertionError(f"Unexpected check_output: {cmd}")

            def fake_watchdog(cmd, seconds, cwd=None, env=None, stream=None):
                self.assertEqual(cmd[0], str(runtime_path.resolve()))
                self.assertEqual(cwd, str(Path("apps/kernel").resolve()))
                worker_envs.add(env["CHARIOX_APP_NODE_WORKER_BIN"])
                batch = cmd[cmd.index("--exact") + 1:]
                ran_by_shard[-1].extend(batch)
                return 0

            with (
                mock.patch.object(MODULE.subprocess, "check_output", side_effect=fake_check_output),
                mock.patch.object(MODULE.subprocess, "run", side_effect=AssertionError("must not invoke subprocess.run")),
                mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
            ):
                for shard in range(3):
                    ran_by_shard.append([])
                    rc = MODULE.kernel_lib_shard(
                        shard, 3, 600, batch_size=250, prebuilt_dir=str(out_dir), target="group-runtime"
                    )
                    self.assertEqual(rc, 0)

            self.assertEqual(worker_envs, {str(worker_path.resolve())})
            self.assertEqual(runtime_path.stat().st_mode & 0o755, 0o755)
            self.assertEqual(worker_path.stat().st_mode & 0o755, 0o755)
            for shard_tests in ran_by_shard:
                self.assertGreater(len(shard_tests), 900)
            combined = [name for part in ran_by_shard for name in part]
            self.assertEqual(len(combined), 3035)
            self.assertEqual(sorted(combined), all_tests)
            self.assertEqual(len(set(combined)), 3035)


if __name__ == "__main__":
    unittest.main()
