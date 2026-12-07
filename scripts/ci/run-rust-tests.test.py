"""Verify kernel library shard batching in scripts/ci/run-rust-tests.py."""

import importlib.util
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("run-rust-tests.py")
SPEC = importlib.util.spec_from_file_location("run_rust_tests", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MODULE)


def test_chunk_names_partitions_losslessly():
    names = [f"mod::test_{i:03d}" for i in range(10)]
    batches = MODULE.chunk_names(names, 4)
    assert batches == [names[0:4], names[4:8], names[8:10]], batches
    assert [name for batch in batches for name in batch] == names
    try:
        MODULE.chunk_names(names, 0)
    except ValueError:
        pass
    else:
        raise AssertionError("batch_size=0 must raise ValueError")


def test_kernel_lib_shard_runs_bounded_batches_and_keeps_first_failure():
    all_tests = [f"crate::t_{i:02d}" for i in range(15)]
    listing = "\n".join(f"{name}: test" for name in all_tests) + "\n"
    seen_batches = []

    def fake_watchdog(command, seconds):
        assert seconds == 600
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

    assert status == 101, f"expected first failing batch status 101, got {status}"
    assert mock_run.call_count == 2
    expected_shard = all_tests[2::3]
    assert seen_batches == [expected_shard[0:2], expected_shard[2:4], expected_shard[4:5]], seen_batches
    assert [name for batch in seen_batches for name in batch] == expected_shard


if __name__ == "__main__":
    test_chunk_names_partitions_losslessly()
    test_kernel_lib_shard_runs_bounded_batches_and_keeps_first_failure()
    print("run-rust-tests.test.py: ok")
