"""Verify kernel library sharding and batching in scripts/ci/run-rust-tests.py."""

import importlib.util
from pathlib import Path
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


if __name__ == "__main__":
    unittest.main()
