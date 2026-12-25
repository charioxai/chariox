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

    def test_worker_count_respects_affinity_and_max_workers(self):
        with mock.patch.object(MODULE.os, "sched_getaffinity", return_value=set(range(16))):
            self.assertEqual(MODULE.worker_count(109), 16)
            self.assertEqual(MODULE.worker_count(4), 4)
            self.assertEqual(MODULE.worker_count(109, max_workers=6), 6)
        with self.assertRaises(ValueError):
            MODULE.worker_count(0)
        with self.assertRaises(ValueError):
            MODULE.worker_count(4, max_workers=0)

    def test_short_sandbox_creates_short_dirs_preserves_cargo_and_cleans_up(self):
        with MODULE.short_sandbox({
            "HOME": "/home/runner",
            "XDG_CONFIG_HOME": "/home/runner/.config",
            "XDG_DATA_HOME": "/home/runner/.local/share",
            "XDG_CACHE_HOME": "/home/runner/.cache",
            "XDG_RUNTIME_DIR": "/run/user/1000",
            "TMP": "/very/long/runner/tmp",
            "RUNNER_TEMP": "/very/long/runner/temp",
        }) as env:
            root = Path(env["TMPDIR"]).parent
            self.assertTrue(Path(env["TMPDIR"]).is_dir())
            self.assertTrue((Path(env["HOME"]) / ".chariox").is_dir())
            self.assertLessEqual(len(env["TMPDIR"]), MODULE.SHORT_DIR_MAX_LEN)
            self.assertLessEqual(len(env["HOME"]), MODULE.SHORT_DIR_MAX_LEN)
            self.assertEqual(env["TMP"], env["TMPDIR"])
            self.assertEqual(env["RUNNER_TEMP"], env["TMPDIR"])
            self.assertEqual(env["XDG_RUNTIME_DIR"], env["TMPDIR"])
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

    def test_parse_artifact_test_executables_deduplicates_and_maps_packages(self):
        packages = {
            "chariox-kernel": {
                "name": "chariox-kernel",
                "manifest_path": "/repo/apps/kernel/Cargo.toml",
                "targets": [{"name": "hot_reload", "kind": ["test"], "test": True}],
            },
            "chariox-app-runtime": {
                "name": "chariox-app-runtime",
                "manifest_path": "/repo/packages/app-runtime/Cargo.toml",
                "targets": [{"name": "worker_sdk_fixture", "kind": ["test"], "test": True}],
            },
        }
        cargo_json = "\n".join([
            json.dumps({
                "reason": "compiler-artifact",
                "manifest_path": "/repo/apps/kernel/Cargo.toml",
                "target": {"name": "chariox-kernel", "kind": ["bin"]},
                "profile": {"test": False},
                "executable": "/bin/prod-kernel",
            }),
            json.dumps({
                "reason": "compiler-artifact",
                "manifest_path": "/repo/apps/kernel/Cargo.toml",
                "target": {"name": "hot_reload", "kind": ["test"]},
                "profile": {"test": True},
                "executable": "/bin/hot-reload-test",
            }),
            json.dumps({
                "reason": "compiler-artifact",
                "manifest_path": "/repo/apps/kernel/Cargo.toml",
                "target": {"name": "hot_reload", "kind": ["test"]},
                "profile": {"test": True},
                "executable": "/bin/hot-reload-test",
            }),
            json.dumps({
                "reason": "compiler-artifact",
                "manifest_path": "/repo/packages/app-runtime/Cargo.toml",
                "target": {"name": "worker_sdk_fixture", "kind": ["test"]},
                "profile": {"test": True},
                "executable": "/bin/wsf-test",
            }),
        ])
        found = MODULE.parse_artifact_test_executables(cargo_json, packages=packages)
        self.assertEqual(
            [(e["package"], e["target"], e["kind"], str(e["executable"])) for e in found],
            [
                ("chariox-kernel", "hot_reload", "test", "/bin/hot-reload-test"),
                ("chariox-app-runtime", "worker_sdk_fixture", "test", "/bin/wsf-test"),
            ],
        )

    def test_workspace_targets_sharded_isolates_teardown_runs_all_parts_and_catches_missing_test(self):
        metadata = json.dumps({
            "packages": [
                {
                    "name": "chariox-kernel",
                    "manifest_path": "/repo/apps/kernel/Cargo.toml",
                    "targets": [
                        {"name": "chariox_kernel", "kind": ["lib"], "test": True},
                        {"name": "integration", "kind": ["test"], "test": True},
                        {"name": "hot_reload", "kind": ["test"], "test": True},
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
                {
                    "name": "chariox-app-runtime",
                    "manifest_path": "/repo/packages/app-runtime/Cargo.toml",
                    "targets": [
                        {"name": "chariox_app_runtime", "kind": ["lib"], "test": True},
                        {"name": "worker_sdk_fixture", "kind": ["test"], "test": True},
                    ],
                },
            ]
        })
        base_tests = [f"base::t_{i:02d}" for i in range(8)]
        device_tests = [f"dev::d_{i:02d}" for i in range(6)]
        hot_reload_tests = [f"hr::h_{i:02d}" for i in range(5)]
        integ_tests = ["integ::one", "integ::two"]
        ar_tests = [MODULE.ISOLATED_APP_RUNTIME_TEST, "ar::other_a", "ar::other_b"]
        wsf_tests = ["wsf::handshake", "wsf::first_install"]
        all_listings = {
            "/bin/base-test": base_tests,
            "/bin/device-test": device_tests,
            "/bin/hot-reload-test": hot_reload_tests,
            "/bin/integ-test": integ_tests,
            "/bin/ar-test": ar_tests,
            "/bin/wsf-test": wsf_tests,
            "/bin/empty-test": [],
        }

        def artifact_line(name, kind, is_test, exe, manifest_path):
            return json.dumps({
                "reason": "compiler-artifact",
                "manifest_path": manifest_path,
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
                    return artifact_line("chariox-app-node-worker", "bin", False, "/bin/worker", "/repo/packages/app-node-worker/Cargo.toml")
                if "chariox-kernel-base" in cmd:
                    return artifact_line("chariox_kernel_base", "lib", True, "/bin/base-test", "/repo/apps/kernel/base/Cargo.toml")
                if "chariox-app-runtime" in cmd:
                    self.assertIn("--features", cmd)
                    self.assertIn("test-fixtures", cmd)
                    return (
                        artifact_line("chariox_app_runtime", "lib", True, "/bin/ar-test", "/repo/packages/app-runtime/Cargo.toml")
                        + artifact_line("worker_sdk_fixture", "test", True, "/bin/wsf-test", "/repo/packages/app-runtime/Cargo.toml")
                    )
                if len(cmd) == 2 and cmd[1] == "--list" and cmd[0] in all_listings:
                    return "\n".join(f"{n}: test" for n in all_listings[cmd[0]]) + ("\n" if all_listings[cmd[0]] else "0 tests, 0 benchmarks\n")
                raise AssertionError(f"Unexpected check_output: {cmd}")

            def fake_run(cmd, stdout=None, text=True, env=None):
                if "--workspace" in cmd:
                    out = (
                        artifact_line("chariox_kernel_device", "lib", True, "/bin/device-test", "/repo/apps/kernel/device/Cargo.toml")
                        + artifact_line("empty_bin", "bin", True, "/bin/empty-test", "/repo/apps/kernel/device/Cargo.toml")
                    )
                    return mock.Mock(returncode=0, stdout=out)
                if "-p" in cmd and "chariox-kernel" in cmd:
                    out = (
                        artifact_line("integration", "test", True, "/bin/integ-test", "/repo/apps/kernel/Cargo.toml")
                        + artifact_line("hot_reload", "test", True, "/bin/hot-reload-test", "/repo/apps/kernel/Cargo.toml")
                    )
                    return mock.Mock(returncode=0, stdout=out)
                return mock.Mock(returncode=0, stdout="")

            def fake_watchdog(cmd, seconds, cwd=None, env=None, stream=None):
                seen_envs.append((cmd[0], env["TMPDIR"], env["HOME"], env["RUST_TEST_THREADS"]))
                if cmd[0] in all_listings:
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
                mock.patch.object(MODULE.subprocess, "run", side_effect=fake_run),
                mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
            ):
                rc = MODULE.workspace_targets(ws_cmd, 600, base_shards=4, batch_size=2, max_workers=4)
            return rc, events, seen_envs

        # 1) All green: isolated teardown runs FIRST and ALONE, every binary runs once by name with short paths.
        rc_ok, events_ok, envs_ok = run_case()
        self.assertEqual(rc_ok, 0)
        self.assertEqual(events_ok[0], ("/bin/ar-test", [MODULE.ISOLATED_APP_RUNTIME_TEST]))
        for exe, expected in (
            ("/bin/base-test", base_tests),
            ("/bin/device-test", device_tests),
            ("/bin/hot-reload-test", hot_reload_tests),
            ("/bin/integ-test", integ_tests),
            ("/bin/ar-test", ar_tests),
            ("/bin/wsf-test", wsf_tests),
        ):
            ran = [name for kind, batch in events_ok if kind == exe for name in batch]
            self.assertEqual(sorted(ran), sorted(expected), f"mismatch for {exe}")
        # device & hot_reload should be sharded into 4 parts each.
        self.assertEqual(sum(1 for kind, _ in events_ok if kind == "/bin/device-test"), 4)
        self.assertEqual(sum(1 for kind, _ in events_ok if kind == "/bin/hot-reload-test"), 4)
        for _, tmpdir, home, threads in envs_ok:
            self.assertLessEqual(len(tmpdir), MODULE.SHORT_DIR_MAX_LEN)
            self.assertLessEqual(len(home), MODULE.SHORT_DIR_MAX_LEN)
            self.assertEqual(threads, "1")
        # Only --doc commands should invoke cargo in Phase 2.
        ws_cmds = [batch for kind, batch in events_ok if kind == "cmd"]
        self.assertTrue(ws_cmds)
        for c in ws_cmds:
            self.assertIn("--doc", c)

        # 2) Red in one shard: job is red, but ALL shards and binaries still run.
        rc_fail, events_fail, _ = run_case(fail_test="base::t_03")
        self.assertEqual(rc_fail, 101)
        base_ran_fail = [name for kind, batch in events_fail if kind == "/bin/base-test" for name in batch]
        self.assertEqual(sorted(base_ran_fail), base_tests)
        wsf_ran_fail = [name for kind, batch in events_fail if kind == "/bin/wsf-test" for name in batch]
        self.assertEqual(sorted(wsf_ran_fail), sorted(wsf_tests))

        # 3) Planted missing test in lib binary turns RED even with subprocess status=0.
        rc_drop_base, _, _ = run_case(drop_test="base::t_05")
        self.assertEqual(rc_drop_base, 1)

        # 4) Planted missing test in non-lib integration binary ALSO turns RED even with subprocess status=0.
        rc_drop_wsf, _, _ = run_case(drop_test="wsf::handshake")
        self.assertEqual(rc_drop_wsf, 1)

    def test_harnessless_targets_detects_workspace_containment_and_runs_in_sandbox_under_watchdog(self):
        repo_root = Path(__file__).resolve().parents[2]
        real_manifest = repo_root / "packages/app-wasm-worker/Cargo.toml"
        detected = MODULE._harnessless_targets({
            "chariox-app-wasm-worker": {"manifest_path": str(real_manifest)},
        })
        self.assertIn(("chariox-app-wasm-worker", "containment", "test"), detected)

        with tempfile.TemporaryDirectory() as tmp:
            manifest_path = Path(tmp) / "Cargo.toml"
            manifest_path.write_text(
                '[package]\nname = "chariox-app-wasm-worker"\nversion = "0.1.0"\n\n'
                '[[test]]\nname = "containment"\nharness = false\n',
                encoding="utf-8",
            )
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
                        "name": "chariox-kernel-base",
                        "manifest_path": "/repo/apps/kernel/base/Cargo.toml",
                        "targets": [{"name": "chariox_kernel_base", "kind": ["lib"], "test": True}],
                    },
                    {
                        "name": "chariox-app-wasm-worker",
                        "manifest_path": str(manifest_path),
                        "targets": [{"name": "containment", "kind": ["test"], "test": True}],
                    },
                ]
            })

            def artifact_line(name, kind, is_test, exe, mpath):
                return json.dumps({
                    "reason": "compiler-artifact",
                    "manifest_path": mpath,
                    "target": {"name": name, "kind": [kind]},
                    "profile": {"test": is_test},
                    "executable": exe,
                }) + "\n"

            def run_case(containment_rc=0):
                listed_cmds = []
                watchdog_calls = []

                def fake_check_output(cmd, text=True, cwd=None, env=None):
                    if cmd[:2] == ["cargo", "metadata"]:
                        return metadata
                    if "chariox-app-node-worker" in cmd:
                        return artifact_line("chariox-app-node-worker", "bin", False, "/bin/worker", "/repo/packages/app-node-worker/Cargo.toml")
                    if "chariox-kernel-base" in cmd:
                        return artifact_line("chariox_kernel_base", "lib", True, "/bin/base-test", "/repo/apps/kernel/base/Cargo.toml")
                    if len(cmd) == 2 and cmd[1] == "--list":
                        listed_cmds.append(cmd[0])
                        if cmd[0] == "/bin/containment":
                            raise AssertionError("harness=false binary must never be invoked with --list")
                        return "t::one: test\nt::two: test\n"
                    raise AssertionError(f"Unexpected check_output: {cmd}")

                def fake_run(cmd, stdout=None, text=True, env=None):
                    if "--workspace" in cmd:
                        return mock.Mock(
                            returncode=0,
                            stdout=artifact_line("containment", "test", True, "/bin/containment", str(manifest_path)),
                        )
                    if "-p" in cmd and "chariox-kernel" in cmd:
                        return mock.Mock(
                            returncode=0,
                            stdout=artifact_line("integration", "test", True, "/bin/integ-test", "/repo/apps/kernel/Cargo.toml"),
                        )
                    return mock.Mock(returncode=0, stdout="")

                def fake_watchdog(cmd, seconds, cwd=None, env=None, stream=None):
                    watchdog_calls.append((list(cmd), cwd, env["TMPDIR"], env["HOME"]))
                    if cmd == ["/bin/containment"]:
                        if stream is not None:
                            stream.write(b"NATIVE authority/default: FAIL simulated probe failure\n" if containment_rc else b"NATIVE authority/default: PASS\n")
                        return containment_rc
                    if "--exact" in cmd:
                        batch = cmd[cmd.index("--exact") + 1:]
                        lines = [f"running {len(batch)} tests", *(f"test {n} ... ok" for n in batch)]
                        lines.append(f"test result: ok. {len(batch)} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s")
                        if stream is not None:
                            stream.write(("\n".join(lines) + "\n").encode())
                        return 0
                    return 0

                ws_cmd = ["cargo", "test", "--workspace", "--exclude", "chariox-kernel", "--exclude", "chariox-kernel-state", "--locked", "--no-fail-fast"]
                with (
                    mock.patch.object(MODULE.subprocess, "check_output", side_effect=fake_check_output),
                    mock.patch.object(MODULE.subprocess, "run", side_effect=fake_run),
                    mock.patch.object(MODULE, "with_watchdog", side_effect=fake_watchdog),
                ):
                    rc = MODULE.workspace_targets(ws_cmd, 600, base_shards=2, batch_size=2, max_workers=2)
                return rc, listed_cmds, watchdog_calls

            rc_ok, listed_ok, calls_ok = run_case(containment_rc=0)
            self.assertEqual(rc_ok, 0)
            self.assertNotIn("/bin/containment", listed_ok)
            containment_calls = [c for c in calls_ok if c[0] == ["/bin/containment"]]
            self.assertEqual(len(containment_calls), 1)
            _, c_cwd, c_tmp, c_home = containment_calls[0]
            self.assertEqual(c_cwd, str(Path(tmp).resolve()))
            self.assertLessEqual(len(c_tmp), MODULE.SHORT_DIR_MAX_LEN)
            self.assertLessEqual(len(c_home), MODULE.SHORT_DIR_MAX_LEN)

            # Failing harness=false binary turns overall status RED while honoring --no-fail-fast for all other binaries.
            rc_fail, _, calls_fail = run_case(containment_rc=101)
            self.assertEqual(rc_fail, 101)
            self.assertTrue(any(c[0][0] == "/bin/base-test" for c in calls_fail))
            self.assertTrue(any(c[0][0] == "/bin/integ-test" for c in calls_fail))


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
            integ_tests = ["integ::one"]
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
                    "/bin/integ-test": integ_tests,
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
                    if "-p" in cmd and "chariox-kernel" in cmd:
                        out = json.dumps({
                            "reason": "compiler-artifact",
                            "manifest_path": "/repo/apps/kernel/Cargo.toml",
                            "target": {"name": "integration", "kind": ["test"]},
                            "profile": {"test": True},
                            "executable": "/bin/integ-test",
                        }) + "\n"
                        return mock.Mock(returncode=0, stdout=out)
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
            doc_cmds = [cmd for kind, cmd in events if kind == "cmd"]
            self.assertTrue(any("chariox-kernel-device" in cmd and "--doc" in cmd for cmd in doc_cmds))
            for exe, expected in (
                (str(base_path.resolve()), base_tests),
                (str(device_path.resolve()), device_tests),
                ("/bin/integ-test", integ_tests),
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


if __name__ == "__main__":
    unittest.main()
