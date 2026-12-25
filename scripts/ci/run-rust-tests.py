# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only

"""Run hosted Rust tests with a named deadline for serial libtest cases."""

import argparse
import base64
from collections import Counter
import concurrent.futures
from contextlib import contextmanager
import hashlib
import io
import json
import os
import re
import resource
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
from pathlib import Path


TEST_RESULT = re.compile(rb"(?:^|\s)(?:ok|FAILED|ignored(?:,.*)?|bench:.*)\s*$")
TEST_LINE = re.compile(rb"^test (.+?) \.\.\.(.*)$")
LIST_ENTRY = re.compile(r"^(.+): (?:test|benchmark)$")
LIBTEST_RESULT_LINE = re.compile(r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;")
LIBTEST_TEXT_LINE = re.compile(r"^test (.+?) \.\.\.(.*)$")
LIBTEST_OUTCOME = re.compile(r"^\s*(ok|FAILED|ignored(?:,.*)?)\s*$")
KERNEL = ["cargo", "test", "--locked", "-p", "chariox-kernel"]
KERNEL_BASE = ["cargo", "test", "--locked", "-p", "chariox-kernel-base"]
KERNEL_DEVICE = ["cargo", "test", "--locked", "-p", "chariox-kernel-device"]
KERNEL_STATE = ["cargo", "test", "--locked", "-p", "chariox-kernel-state"]
APP_RUNTIME = ["cargo", "test", "--locked", "-p", "chariox-app-runtime", "--features", "test-fixtures"]
ISOLATED_APP_RUNTIME_PACKAGE = "chariox-app-runtime"
ISOLATED_APP_RUNTIME_TEST = (
    "harnesses::teardown_failure_tests::"
    "linux_abnormal_subreaper_death_with_adopted_descendant_fails_closed_and_retains_failure_across_retries"
)
# Long non-base test binaries sharded across workers using the same stride partition.
BINARY_SHARD_OVERRIDES = {
    ("chariox-kernel-device", "chariox_kernel_device", "lib"): 4,
    ("chariox-relay", "chariox_relay", "lib"): 4,
    ("chariox-kernel", "hot_reload", "test"): 4,
}
# Tests that cannot run beside concurrent test processes on the same host, with reason.
SOLO_TESTS = {
    (
        ISOLATED_APP_RUNTIME_PACKAGE,
        "chariox_app_runtime",
        "lib",
        ISOLATED_APP_RUNTIME_TEST,
    ): "global /proc scan treats concurrent process churn as disappearing candidates (packages/app-runtime/src/harnesses/process.rs)",
}

KERNEL_TEST_TARGETS = {
    "base": {
        "package": "chariox-kernel-base",
        "lib_target": "chariox_kernel_base",
        "manifest_dir": "apps/kernel/base",
        "feature": None,
        "cargo_args": [*KERNEL_BASE, "--lib"],
        "binary_rel": "deps/chariox-kernel-base-lib-test",
        "manifest_binary_key": "base_test_binary",
        "manifest_dir_key": "base_manifest_dir",
    },
    "device": {
        "package": "chariox-kernel-device",
        "lib_target": "chariox_kernel_device",
        "manifest_dir": "apps/kernel/device",
        "feature": None,
        "cargo_args": [*KERNEL_DEVICE, "--lib"],
        "binary_rel": "deps/chariox-kernel-device-lib-test",
        "manifest_binary_key": "device_test_binary",
        "manifest_dir_key": "device_manifest_dir",
    },
    "state": {
        "package": "chariox-kernel-state",
        "lib_target": "chariox_kernel_state",
        "manifest_dir": "apps/kernel/state",
        "feature": None,
        "cargo_args": [*KERNEL_STATE, "--lib"],
        "binary_rel": "deps/chariox-kernel-state-lib-test",
        "manifest_binary_key": "state_test_binary",
        "manifest_dir_key": "state_manifest_dir",
    },
    "group-state": {
        "package": "chariox-kernel",
        "lib_target": "chariox_kernel",
        "manifest_dir": "apps/kernel",
        "feature": "test-group-state",
        "cargo_args": [*KERNEL, "--lib", "--no-default-features", "--features", "test-group-state"],
        "binary_rel": "deps/chariox-kernel-group-state-lib-test",
        "manifest_binary_key": "group_state_test_binary",
        "manifest_dir_key": "manifest_dir",
    },
    "group-runtime": {
        "package": "chariox-kernel",
        "lib_target": "chariox_kernel",
        "manifest_dir": "apps/kernel",
        "feature": "test-group-runtime",
        "cargo_args": [*KERNEL, "--lib", "--no-default-features", "--features", "test-group-runtime"],
        "binary_rel": "deps/chariox-kernel-group-runtime-lib-test",
        "manifest_binary_key": "group_runtime_test_binary",
        "manifest_dir_key": "manifest_dir",
    },
    "group-surface": {
        "package": "chariox-kernel",
        "lib_target": "chariox_kernel",
        "manifest_dir": "apps/kernel",
        "feature": "test-group-surface",
        "cargo_args": [*KERNEL, "--lib", "--no-default-features", "--features", "test-group-surface"],
        "binary_rel": "deps/chariox-kernel-group-surface-lib-test",
        "manifest_binary_key": "group_surface_test_binary",
        "manifest_dir_key": "manifest_dir",
    },
}


def cargo_build_env(base_env=None):
    return dict(os.environ if base_env is None else base_env)


def with_watchdog(command, seconds, cwd=None, env=None, stream=None):
    banner = "+ " + " ".join(command[:command.index("--") + 1] if "--" in command else command)
    if stream is None:
        print(banner, flush=True)
        out_stream = sys.stdout.buffer
    else:
        stream.write((banner + "\n").encode())
        out_stream = stream
    with subprocess.Popen(
        command,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        start_new_session=True,
        cwd=cwd,
        env=env,
    ) as process:
        active = None
        partial = b""
        deadline = time.monotonic() + seconds
        while (remaining := deadline - time.monotonic()) > 0 and select.select([process.stdout], [], [], remaining)[0]:
            output = os.read(process.stdout.fileno(), 65536)
            if not output:
                try:
                    return process.wait(timeout=max(0, deadline - time.monotonic()))
                except subprocess.TimeoutExpired:
                    break
            out_stream.write(output)
            out_stream.flush()
            lines = (partial + output).split(b"\n")
            partial = lines.pop()[:8192]
            previous = active
            for line in lines:
                match = TEST_LINE.match(line)
                if match:
                    active = None if TEST_RESULT.match(match[2]) else match[1].decode(errors="replace")
                elif TEST_RESULT.match(line) or line.startswith(b"test result:"):
                    active = None
            match = TEST_LINE.match(partial)
            if match and not TEST_RESULT.match(match[2]):
                active = match[1].decode(errors="replace")
            if active != previous or active is None:
                deadline = time.monotonic() + seconds
        label = f"Rust test {active}" if active else "Rust test runner before a test name was available"
        err_line = f"\n::error::{label} timed out after {seconds} seconds\n"
        if stream is None:
            print(err_line, end="", flush=True)
        else:
            out_stream.write(err_line.encode())
            out_stream.flush()
        # Only the new process group belongs to this run, and its leader has not been reaped.
        try:
            os.killpg(process.pid, signal.SIGTERM)
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
        except ProcessLookupError:
            pass
        return 124


DEFAULT_KERNEL_BATCH_SIZE = 250
SHORT_DIR_MAX_LEN = 16


def worker_count(tasks, max_workers=None):
    """Return parallel worker count bounded by tasks, max_workers, and available CPU affinity."""
    if tasks < 1:
        raise ValueError("tasks must be at least 1")
    if max_workers is not None:
        if max_workers < 1:
            raise ValueError("max_workers must be at least 1")
        return min(tasks, max_workers)
    try:
        cpus = len(os.sched_getaffinity(0))
    except (AttributeError, OSError):
        cpus = os.cpu_count() or 1
    return max(1, min(tasks, cpus))


@contextmanager
def short_sandbox(base_env=None):
    """Allocate short per-part TMPDIR and HOME under /tmp/p* (<=16 chars) and remove on exit."""
    root = Path(tempfile.mkdtemp(prefix="p", dir="/tmp"))
    try:
        tmpdir, home = root / "t", root / "h"
        tmpdir.mkdir(mode=0o700)
        home.mkdir(mode=0o700)
        (home / ".chariox").mkdir(mode=0o700)
        env = dict(os.environ if base_env is None else base_env)
        if orig_home := env.get("HOME"):
            env.setdefault("CARGO_HOME", str(Path(orig_home) / ".cargo"))
            env.setdefault("RUSTUP_HOME", str(Path(orig_home) / ".rustup"))
        for key in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"):
            env.pop(key, None)
        for key in ("TMP", "TEMP", "RUNNER_TEMP", "XDG_RUNTIME_DIR"):
            if key in env:
                env[key] = str(tmpdir)
        env.update(TMPDIR=str(tmpdir), HOME=str(home), RUST_TEST_THREADS="1", CARGO_TERM_COLOR="never")
        yield env
    finally:
        shutil.rmtree(root, ignore_errors=True)


def parse_libtest_batch_output(text):
    """Parse executed test names and the final libtest summary from one batch subprocess output."""
    lines = [line.rstrip("\r") for line in text.splitlines()]
    final_res_idx = None
    final_res = None
    for idx in range(len(lines) - 1, -1, -1):
        match = LIBTEST_RESULT_LINE.match(lines[idx])
        if match:
            final_res_idx = idx
            final_res = (match.group(1), int(match.group(2)), int(match.group(3)), int(match.group(4)))
            break
    if final_res is None:
        return [], None
    scan_end = final_res_idx
    if final_res[2] > 0:
        # On a failing batch, libtest emits a first `failures:` header before captured
        # stdout (`---- <test> stdout ----`) and a second before the failing test list.
        # Stop at the first `failures:` section so captured stdout is never parsed as tests.
        for idx in range(final_res_idx):
            if lines[idx] == "failures:":
                next_nonempty = next((lines[j] for j in range(idx + 1, final_res_idx) if lines[j].strip()), "")
                if next_nonempty.startswith("---- ") or next_nonempty.startswith("    "):
                    scan_end = idx
                    break
    executed = []
    pending = None
    for line in lines[:scan_end]:
        match = LIBTEST_TEXT_LINE.match(line)
        if match:
            name, tail = match.group(1), match.group(2)
            out_match = LIBTEST_OUTCOME.match(tail)
            if pending is not None and name == pending:
                # Some tests re-exec the test binary with their own name; resolve the parent once.
                if out_match:
                    executed.append((pending, out_match.group(1).split(",")[0].strip()))
                    pending = None
                continue
            if pending is not None:
                executed.append((pending, "unknown"))
                pending = None
            if out_match:
                executed.append((name, out_match.group(1).split(",")[0].strip()))
            else:
                pending = name
        elif pending is not None:
            out_match = LIBTEST_OUTCOME.match(line)
            if out_match:
                executed.append((pending, out_match.group(1).split(",")[0].strip()))
                pending = None
    if pending is not None:
        executed.append((pending, "unknown"))
    return executed, final_res


def verify_executed_tests_by_name(listed_names, batch_records, label):
    """Prove by exact name that every listed test ran once across all parts, none missing, none double."""
    expected_set = set(listed_names)
    if len(expected_set) != len(listed_names):
        raise ValueError(f"{label}: listed names contain duplicates")
    all_executed = []
    passed = failed = ignored = 0
    errors = []
    for part_label, expected_batch, parsed_outcomes, summary in batch_records:
        batch_names = [name for name, _ in parsed_outcomes]
        if summary is None:
            errors.append(f"{part_label}: missing libtest summary line")
        else:
            _, p, f, i = summary
            passed += p
            failed += f
            ignored += i
            if p + f + i != len(expected_batch):
                errors.append(
                    f"{part_label}: libtest summary ran {p + f + i} tests, expected {len(expected_batch)}"
                )
        batch_missing = sorted(set(expected_batch) - set(batch_names))
        batch_extra = sorted(set(batch_names) - set(expected_batch))
        batch_dups = sorted(name for name, count in Counter(batch_names).items() if count > 1)
        if batch_missing:
            errors.append(f"{part_label}: missing {len(batch_missing)} test(s): {batch_missing[:5]}")
        if batch_extra:
            errors.append(f"{part_label}: unexpected {len(batch_extra)} test(s): {batch_extra[:5]}")
        if batch_dups:
            errors.append(f"{part_label}: duplicate {len(batch_dups)} test(s): {batch_dups[:5]}")
        all_executed.extend(batch_names)

    counts = Counter(all_executed)
    missing = sorted(expected_set - set(counts))
    extra = sorted(set(counts) - expected_set)
    duplicates = sorted(name for name, count in counts.items() if count > 1)
    summary_total = passed + failed + ignored
    if missing:
        errors.append(f"{label}: missing {len(missing)} listed test(s): {missing[:10]}")
    if extra:
        errors.append(f"{label}: ran {len(extra)} unlisted test(s): {extra[:10]}")
    if duplicates:
        errors.append(f"{label}: ran {len(duplicates)} test(s) more than once: {duplicates[:10]}")
    if summary_total != len(listed_names):
        errors.append(f"{label}: summary total {summary_total} != listed {len(listed_names)}")

    report = {
        "label": label,
        "listed": len(listed_names),
        "executed": len(all_executed),
        "distinct": len(counts),
        "missing": len(missing),
        "extra": len(extra),
        "duplicates": len(duplicates),
        "passed": passed,
        "failed": failed,
        "ignored": ignored,
        "ok": len(errors) == 0,
        "errors": errors,
    }
    print(
        f"BY_NAME_PROOF label={label} listed={report['listed']} executed={report['executed']} "
        f"distinct={report['distinct']} missing={report['missing']} extra={report['extra']} "
        f"duplicates={report['duplicates']} passed={passed} failed={failed} ignored={ignored} "
        f"ok={report['ok']}",
        flush=True,
    )
    for err in errors:
        print(f"::error::{err}", flush=True)
    return report["ok"], report


def host_memory_summary():
    """Return compact Linux MemAvailable/SwapFree headroom for batch logs, or None."""
    try:
        info = {}
        for line in Path("/proc/meminfo").read_text().splitlines():
            parts = line.split()
            if len(parts) >= 2 and parts[0] in ("MemAvailable:", "SwapFree:"):
                info[parts[0][:-1]] = int(parts[1]) // 1024
        if info:
            return ", ".join(f"{k}={v} MiB" for k, v in sorted(info.items()))
    except OSError:
        return None
    return None


def chunk_names(names, batch_size):
    if batch_size < 1:
        raise ValueError("batch_size must be at least 1")
    return [names[offset:offset + batch_size] for offset in range(0, len(names), batch_size)]


def list_binary_tests(listing):
    tests = sorted(match[1] for line in listing.splitlines() if (match := LIST_ENTRY.fullmatch(line)))
    if len(set(tests)) != len(tests):
        raise ValueError("Test binary listing contains duplicate names")
    return tests


def select_kernel_lib_shard(listing, shard, count):
    if count < 1 or not 0 <= shard < count:
        raise ValueError(f"Invalid shard {shard} for shard count {count}")
    tests = list_binary_tests(listing)
    if len(tests) < count:
        raise ValueError("Kernel library test listing is incomplete or has duplicate names")
    return tests, tests[shard::count]


def _artifact_test_kind(kinds):
    for kind in ("lib", "test", "bin", "example", "bench"):
        if kind in kinds:
            return kind
    return kinds[0] if kinds else "test"


def parse_artifact_test_executables(output, packages=None):
    """Collect every compiled test executable emitted by Cargo JSON output, deduplicated by path."""
    by_manifest = {}
    by_target = {}
    if packages:
        for pkg_name, pkg in packages.items():
            manifest_path = pkg.get("manifest_path")
            if manifest_path:
                by_manifest[str(Path(manifest_path).resolve())] = (pkg_name, str(Path(manifest_path).parent.resolve()))
            for tgt in pkg.get("targets") or []:
                by_target.setdefault(tgt["name"], []).append(
                    (pkg_name, str(Path(manifest_path).parent.resolve()) if manifest_path else str(Path.cwd()))
                )
    executables = []
    seen_paths = set()
    for line in output.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if message.get("reason") != "compiler-artifact":
            continue
        profile = message.get("profile") or {}
        if not profile.get("test"):
            continue
        candidate = message.get("executable")
        if not candidate:
            continue
        exe_path = Path(candidate)
        resolved = str(exe_path.resolve()) if exe_path.exists() else str(exe_path)
        if resolved in seen_paths:
            continue
        target = message.get("target") or {}
        target_name = target.get("name") or exe_path.name
        kind = _artifact_test_kind(target.get("kind") or [])
        manifest_path = message.get("manifest_path")
        pkg_name = None
        manifest_dir = None
        if manifest_path:
            resolved_manifest = str(Path(manifest_path).resolve())
            if resolved_manifest in by_manifest:
                pkg_name, manifest_dir = by_manifest[resolved_manifest]
            else:
                manifest_dir = str(Path(manifest_path).parent.resolve())
        if pkg_name is None:
            pkg_id = message.get("package_id") or ""
            if pkg_id:
                raw_name = pkg_id.split("#", 1)[-1].split("@", 1)[0].split(" ", 1)[0]
                if packages is None or raw_name in packages:
                    pkg_name = raw_name
        if pkg_name is None and target_name in by_target and len(by_target[target_name]) == 1:
            pkg_name, fallback_dir = by_target[target_name][0]
            if manifest_dir is None:
                manifest_dir = fallback_dir
        if pkg_name is None:
            pkg_name = target_name
        if manifest_dir is None:
            pkg_manifest = (packages or {}).get(pkg_name, {}).get("manifest_path")
            manifest_dir = str(Path(pkg_manifest).parent.resolve()) if pkg_manifest else str(Path.cwd())
        seen_paths.add(resolved)
        executables.append({
            "package": pkg_name,
            "target": target_name,
            "kind": kind,
            "executable": exe_path,
            "manifest_dir": manifest_dir,
        })
    return executables


def parse_artifact_executable(output, target_name, require_lib_test=False):
    executable = None
    for line in output.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if message.get("reason") != "compiler-artifact":
            continue
        target = message.get("target") or {}
        if target.get("name") != target_name:
            continue
        if require_lib_test:
            profile = message.get("profile") or {}
            kinds = target.get("kind") or []
            if not profile.get("test") or "lib" not in kinds:
                continue
        candidate = message.get("executable")
        if candidate:
            executable = candidate
    if not executable:
        raise ValueError(f"Cargo artifact executable not found for target {target_name}")
    return Path(executable)


def sha256_file(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def build_kernel_lib_artifacts(out_dir):
    out_path = Path(out_dir).resolve()
    deps_dir = out_path / "deps"
    deps_dir.mkdir(parents=True, exist_ok=True)
    started = time.monotonic()
    build_env = cargo_build_env()

    worker_out = subprocess.check_output(
        ["cargo", "build", "--locked", "-p", "chariox-app-node-worker", "--message-format=json-render-diagnostics"],
        text=True,
        env=build_env,
    )
    worker_src = parse_artifact_executable(worker_out, "chariox-app-node-worker", require_lib_test=False)

    copied = {}
    worker_dst = out_path / "chariox-app-node-worker"
    shutil.copy2(worker_src, worker_dst)
    worker_dst.chmod(0o755)
    copied["chariox-app-node-worker"] = sha256_file(worker_dst)

    targets_receipt = {}
    target_binary_keys = {}
    for name, spec in KERNEL_TEST_TARGETS.items():
        output = subprocess.check_output(
            [*spec["cargo_args"], "--no-run", "--message-format=json-render-diagnostics"],
            text=True,
            env=build_env,
        )
        src = parse_artifact_executable(output, spec["lib_target"], require_lib_test=True)
        rel = spec["binary_rel"]
        dst = out_path / rel
        shutil.copy2(src, dst)
        dst.chmod(0o755)
        copied[rel] = sha256_file(dst)
        target_binary_keys[spec["manifest_binary_key"]] = rel
        targets_receipt[name] = {
            "binary": rel,
            "manifest_dir": str(Path(spec["manifest_dir"]).resolve()),
        }

    elapsed_s = round(time.monotonic() - started, 2)
    peak_rss_kib = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss

    receipt = {
        "source_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "manifest_dir": str(Path("apps/kernel").resolve()),
        "base_manifest_dir": str(Path("apps/kernel/base").resolve()),
        "device_manifest_dir": str(Path("apps/kernel/device").resolve()),
        "state_manifest_dir": str(Path("apps/kernel/state").resolve()),
        "node_worker_binary": "chariox-app-node-worker",
        **target_binary_keys,
        "targets": targets_receipt,
        "sha256": copied,
        "elapsed_s": elapsed_s,
        "peak_rss_kib": peak_rss_kib,
        "peak_rss_gib": round(peak_rss_kib / (1024 * 1024), 2),
    }
    (out_path / "manifest.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print("KERNEL_LIB_BUILD_RECEIPT " + json.dumps(receipt), flush=True)
    return 0


def resolve_prebuilt_kernel_lib(prebuilt_dir, target):
    if target not in KERNEL_TEST_TARGETS:
        raise ValueError(f"Unknown kernel test target: {target}")
    if prebuilt_dir is None or not str(prebuilt_dir).strip():
        raise ValueError("Prebuilt kernel test artifact directory is empty")
    spec = KERNEL_TEST_TARGETS[target]
    root = Path(prebuilt_dir).resolve()
    if not root.is_dir():
        raise ValueError(f"Prebuilt kernel test artifact directory missing: {root}")
    manifest_path = root / "manifest.json"
    if not manifest_path.is_file():
        raise ValueError(f"Prebuilt kernel test manifest missing: {manifest_path}")
    try:
        manifest = json.loads(manifest_path.read_text())
    except (OSError, json.JSONDecodeError) as exc:
        raise ValueError(f"Prebuilt kernel test manifest unreadable: {manifest_path}: {exc}") from exc
    if not isinstance(manifest, dict):
        raise ValueError(f"Prebuilt kernel test manifest is not a JSON object: {manifest_path}")
    current_head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    if manifest.get("source_commit") != current_head:
        raise ValueError(
            f"Prebuilt kernel test artifact commit {manifest.get('source_commit')} != HEAD {current_head}"
        )
    expected_manifest_dir = str(Path(spec["manifest_dir"]).resolve())
    targets = manifest.get("targets") if isinstance(manifest.get("targets"), dict) else {}
    target_entry = targets.get(target) if isinstance(targets.get(target), dict) else {}
    recorded_dir = target_entry.get("manifest_dir") or manifest.get(spec["manifest_dir_key"])
    if recorded_dir != expected_manifest_dir:
        raise ValueError(
            f"Prebuilt kernel test manifest_dir for {target}: {recorded_dir} != {expected_manifest_dir}"
        )
    worker_rel = manifest.get("node_worker_binary")
    if not isinstance(worker_rel, str) or not worker_rel:
        raise ValueError("Prebuilt kernel test manifest missing node_worker_binary")
    test_rel = target_entry.get("binary") or manifest.get(spec["manifest_binary_key"])
    if not isinstance(test_rel, str) or not test_rel:
        raise ValueError(f"Prebuilt kernel test manifest missing binary for target {target}")
    sha_map = manifest.get("sha256")
    if not isinstance(sha_map, dict):
        raise ValueError("Prebuilt kernel test manifest missing sha256 table")
    worker_bin = root / worker_rel
    test_bin = root / test_rel
    for rel, path in ((worker_rel, worker_bin), (test_rel, test_bin)):
        resolved_path = path.resolve()
        if root not in resolved_path.parents:
            raise ValueError(f"Prebuilt artifact path escapes artifact root: {rel}")
        if not resolved_path.is_file():
            raise ValueError(f"Prebuilt artifact binary missing: {resolved_path}")
        if resolved_path.stat().st_size == 0:
            raise ValueError(f"Prebuilt artifact binary is empty: {resolved_path}")
        expected_sha = sha_map.get(rel)
        if not isinstance(expected_sha, str) or not expected_sha:
            raise ValueError(f"Prebuilt artifact checksum missing for {rel}")
        actual_sha = sha256_file(resolved_path)
        if actual_sha != expected_sha:
            raise ValueError(f"Prebuilt artifact checksum mismatch for {rel}: {actual_sha} != {expected_sha}")
        resolved_path.chmod(0o755)
    return test_bin, worker_bin, expected_manifest_dir


def _run_kernel_target_shard(
    target,
    shard,
    count,
    seconds,
    record_inventory=False,
    batch_size=DEFAULT_KERNEL_BATCH_SIZE,
    prebuilt_dir=None,
    build_worker=True,
):
    spec = KERNEL_TEST_TARGETS[target]
    run_cwd = None
    run_env = None
    if prebuilt_dir is not None:
        test_bin, worker_bin, manifest_dir = resolve_prebuilt_kernel_lib(prebuilt_dir, target)
        run_cwd = manifest_dir
        run_env = {
            **os.environ,
            "CARGO_MANIFEST_DIR": manifest_dir,
            "CHARIOX_APP_NODE_WORKER_BIN": str(worker_bin),
        }
        listing = subprocess.check_output([str(test_bin), "--list"], text=True, cwd=run_cwd, env=run_env)
        batch_prefix = [str(test_bin), "--exact"]
    else:
        build_env = cargo_build_env()
        if build_worker:
            # node_v2 kernel library tests execute the sibling worker binary from target/debug.
            subprocess.run(["cargo", "build", "--locked", "-p", "chariox-app-node-worker"], check=True, env=build_env)
        command = list(spec["cargo_args"])
        subprocess.run([*command, "--no-run"], check=True, env=build_env)
        listing = subprocess.check_output([*command, "--", "--list"], text=True, env=build_env)
        batch_prefix = [*command, "--", "--exact"]
        run_env = build_env
    tests, names = select_kernel_lib_shard(listing, shard, count)
    batches = chunk_names(names, batch_size)
    if record_inventory:
        print("KERNEL_LIB_INVENTORY " + json.dumps({
            "source": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
            "target": target, "shard": shard, "shards": count, "batch_size": batch_size, "tests": tests, "selected": names,
        }), flush=True)
    print(
        f"Kernel library target {target} shard {shard + 1}/{count}: {len(names)} of {len(tests)} named tests "
        f"in {len(batches)} process batches (batch_size={batch_size})",
        flush=True,
    )
    # Run each shard in bounded subprocesses so the OS reclaims glibc malloc arenas
    # (the libtest counting allocator forwards to std::alloc::System), 16 MiB thread
    # stacks, Wasmtime arenas, and SQLite caches between batches instead of growing
    # RSS monotonically across ~3,000 tests inside one process.
    exit_code = 0
    for index, batch in enumerate(batches, start=1):
        print(f"Kernel library target {target} shard {shard + 1}/{count} batch {index}/{len(batches)} ({len(batch)} tests)", flush=True)
        if prebuilt_dir is not None:
            status = with_watchdog([*batch_prefix, *batch], seconds, cwd=run_cwd, env=run_env)
        else:
            status = with_watchdog([*batch_prefix, *batch], seconds, env=run_env)
        if status and exit_code == 0:
            exit_code = status
        memory = host_memory_summary()
        if memory:
            print(f"Kernel library target {target} shard {shard + 1}/{count} batch {index}/{len(batches)} done (status={status}, {memory})", flush=True)
    return exit_code, tests


def kernel_lib_shard(
    shard,
    count,
    seconds,
    record_inventory=False,
    batch_size=DEFAULT_KERNEL_BATCH_SIZE,
    prebuilt_dir=None,
    target="all",
):
    if target == "all":
        targets = list(KERNEL_TEST_TARGETS)
    elif target in KERNEL_TEST_TARGETS:
        targets = [target]
    else:
        raise ValueError(f"Unknown kernel test target: {target}")

    exit_code = 0
    seen_top_shell = {}
    for index, name in enumerate(targets):
        status, tests = _run_kernel_target_shard(
            name,
            shard,
            count,
            seconds,
            record_inventory=record_inventory,
            batch_size=batch_size,
            prebuilt_dir=prebuilt_dir,
            build_worker=(index == 0),
        )
        if KERNEL_TEST_TARGETS[name]["package"] == "chariox-kernel":
            for test_name in tests:
                if test_name in seen_top_shell:
                    raise ValueError(
                        f"Duplicate top-shell kernel test {test_name} in both {seen_top_shell[test_name]} and {name}"
                    )
                seen_top_shell[test_name] = name
        if status and exit_code == 0:
            exit_code = status
    return exit_code


def protocol_snapshots():
    source = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    if subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"]):
        raise ValueError("Protocol snapshot generation requires a clean source checkout")
    context = {"uid": os.getuid(), "gid": os.getgid()}
    for key, path in [("confinement", "/proc/self/attr/current"), ("cgroup", "/proc/self/cgroup")]:
        try:
            context[key] = Path(path).read_text().strip()
        except OSError:
            context[key] = None
    context["no_new_privs"] = next((line.split(":", 1)[1].strip()
        for line in Path("/proc/self/status").read_text().splitlines()
        if line.startswith("NoNewPrivs:")), None)
    context["mount_namespace"] = os.readlink("/proc/self/ns/mnt")
    for program in ["node", "pnpm"]:
        context[program] = subprocess.check_output([program, "--version"], text=True).strip()
    print("PROTOCOL_REHASH_CONTEXT " + json.dumps({
        "source": source, **context,
        "initial_pins": json.loads(Path("fixtures/protocol-hash-pins.json").read_text()),
        "rehash_script_sha256": hashlib.sha256(Path("scripts/rehash-protocol-snapshots.mjs").read_bytes()).hexdigest(),
    }), flush=True)
    status = subprocess.call(["pnpm", "protocol:rehash"])
    patch = subprocess.check_output(["git", "diff", "--binary"])
    files = subprocess.check_output(["git", "diff", "--name-only"], text=True).splitlines()
    print("PROTOCOL_REHASH_RECEIPT " + json.dumps({
        "source": source, "exit_code": status, "files": files,
        "file_sha256": {file: hashlib.sha256(Path(file).read_bytes()).hexdigest() for file in files},
        "final_pins": json.loads(Path("fixtures/protocol-hash-pins.json").read_text()),
        "patch_sha256": hashlib.sha256(patch).hexdigest(),
        "patch_base64": base64.b64encode(patch).decode(),
    }), flush=True)
    return status


def _non_lib_targets(package):
    selectors = [("--test", "test"), ("--bin", "bin"), ("--example", "example"), ("--bench", "bench")]
    return [
        value
        for option, kind in selectors
        for target in package["targets"]
        if kind in target["kind"] and target["test"]
        for value in (option, target["name"])
    ]


def _excluded_packages(workspace_command):
    excluded = set()
    for idx, token in enumerate(workspace_command):
        if token == "--exclude" and idx + 1 < len(workspace_command):
            excluded.add(workspace_command[idx + 1])
        elif token.startswith("--exclude="):
            excluded.add(token.split("=", 1)[1])
    return excluded


def _with_excluded_packages(workspace_command, extra_excludes):
    """Append --exclude <pkg> for any package not already excluded from workspace_command."""
    cmd = list(workspace_command)
    existing = _excluded_packages(cmd)
    insert_at = cmd.index("--") if "--" in cmd else len(cmd)
    for pkg in extra_excludes:
        if pkg not in existing:
            cmd[insert_at:insert_at] = ["--exclude", pkg]
            insert_at += 2
            existing.add(pkg)
    return cmd


def _run_binary_batches(label, test_bin, names, batch_size, seconds, cwd, env, print_lock):
    """Execute one part's exact test batches inside a short isolated TMPDIR/HOME and return by-name records."""
    started = time.monotonic()
    batches = chunk_names(names, batch_size)
    records = []
    exit_code = 0
    failed_outputs = []
    with short_sandbox(env) as part_env:
        for batch_index, batch in enumerate(batches, start=1):
            buf = io.BytesIO()
            status = with_watchdog(
                [str(test_bin), "--test-threads=1", "--exact", *batch],
                seconds,
                cwd=cwd,
                env=part_env,
                stream=buf,
            )
            text = buf.getvalue().decode(errors="replace")
            parsed, summary = parse_libtest_batch_output(text)
            part_label = f"{label} batch {batch_index}/{len(batches)}"
            records.append((part_label, batch, parsed, summary))
            if status:
                if exit_code == 0:
                    exit_code = status
                failed_outputs.append((part_label, status, text))
    elapsed_s = round(time.monotonic() - started, 2)
    with print_lock:
        print(
            f"PART_DONE label={label} tests={len(names)} batches={len(batches)} "
            f"status={exit_code} elapsed_s={elapsed_s}",
            flush=True,
        )
        for part_label, status, text in failed_outputs:
            print(f"::group::FAILED {part_label} (status={status})", flush=True)
            sys.stdout.write(text)
            if not text.endswith("\n"):
                sys.stdout.write("\n")
            print("::endgroup::", flush=True)
    return exit_code, records, elapsed_s


def _harnessless_targets(packages):
    """Return {(package_name, target_name, kind)} for Cargo targets declaring harness = false."""
    result = set()
    section_kinds = (("lib", "lib"), ("test", "test"), ("bin", "bin"), ("example", "example"), ("bench", "bench"))
    for pkg_name, pkg in packages.items():
        manifest_path = pkg.get("manifest_path")
        if not manifest_path:
            continue
        path = Path(manifest_path)
        if not path.is_file():
            continue
        manifest = tomllib.loads(path.read_text(encoding="utf-8"))
        for section, kind in section_kinds:
            entries = manifest.get(section)
            if isinstance(entries, dict):
                entries = [entries]
            if not isinstance(entries, list):
                continue
            for entry in entries:
                if isinstance(entry, dict) and entry.get("harness") is False:
                    target_name = entry.get("name") or (pkg_name.replace("-", "_") if kind == "lib" else pkg_name)
                    result.add((pkg_name, target_name, kind))
    return result


def _run_command_group(label, commands, seconds, env, print_lock, cwd=None):
    """Run whole commands sequentially inside one short isolated sandbox."""
    started = time.monotonic()
    exit_code = 0
    failed_outputs = []
    with short_sandbox(env) as part_env:
        for cmd in commands:
            buf = io.BytesIO()
            status = with_watchdog(cmd, seconds, cwd=cwd, env=part_env, stream=buf)
            text = buf.getvalue().decode(errors="replace")
            if status:
                if exit_code == 0:
                    exit_code = status
                failed_outputs.append((" ".join(cmd), status, text))
    elapsed_s = round(time.monotonic() - started, 2)
    with print_lock:
        print(
            f"PART_DONE label={label} commands={len(commands)} status={exit_code} elapsed_s={elapsed_s}",
            flush=True,
        )
        for cmd_text, status, text in failed_outputs:
            print(f"::group::FAILED {label}: {cmd_text} (status={status})", flush=True)
            sys.stdout.write(text)
            if not text.endswith("\n"):
                sys.stdout.write("\n")
            print("::endgroup::", flush=True)
    return exit_code, elapsed_s


def _compile_and_collect_test_binaries(cmd, env, packages):
    """Run one cargo --no-run JSON build and return (returncode, discovered test executables)."""
    result = subprocess.run(
        [*cmd, "--no-run", "--message-format=json-render-diagnostics"],
        stdout=subprocess.PIPE,
        text=True,
        env=env,
    )
    if result.returncode != 0:
        return result.returncode, []
    return 0, parse_artifact_test_executables(result.stdout, packages=packages)


def _workspace_targets_sharded(
    workspace_command,
    packages,
    seconds,
    base_shards,
    batch_size=DEFAULT_KERNEL_BATCH_SIZE,
    prebuilt_dir=None,
    max_workers=None,
):
    total_started = time.monotonic()
    build_env = cargo_build_env()
    print_lock = threading.Lock()
    kernel = packages["chariox-kernel"]
    kernel_targets = _non_lib_targets(kernel)
    if not kernel_targets:
        raise ValueError("No chariox-kernel non-library tests found")

    existing_excludes = _excluded_packages(workspace_command)
    use_prebuilt_device = (
        prebuilt_dir is not None
        and "chariox-kernel-device" in packages
        and "chariox-kernel-device" not in existing_excludes
    )
    isolate_app_runtime = (
        ISOLATED_APP_RUNTIME_PACKAGE in packages and ISOLATED_APP_RUNTIME_PACKAGE not in existing_excludes
    )
    extra_excludes = ["chariox-kernel-base"]
    if use_prebuilt_device:
        extra_excludes.append("chariox-kernel-device")
    if isolate_app_runtime:
        extra_excludes.append(ISOLATED_APP_RUNTIME_PACKAGE)
    ws_rest_cmd = _with_excluded_packages(workspace_command, extra_excludes)

    build_commands = [ws_rest_cmd]
    doc_commands = [[*ws_rest_cmd, "--doc"]]
    extra_pkg_cmds = [
        ("chariox-kernel-base", KERNEL_BASE),
        ("chariox-kernel-state", KERNEL_STATE),
        ("chariox-app-runtime", APP_RUNTIME),
    ]
    if use_prebuilt_device:
        extra_pkg_cmds.append(("chariox-kernel-device", KERNEL_DEVICE))
    for pkg_name, pkg_cmd in extra_pkg_cmds:
        if pkg_name == ISOLATED_APP_RUNTIME_PACKAGE and not isolate_app_runtime:
            continue
        if pkg_name in packages:
            targets = _non_lib_targets(packages[pkg_name])
            if targets and pkg_name != ISOLATED_APP_RUNTIME_PACKAGE:
                build_commands.append([*pkg_cmd, "--no-fail-fast", *targets])
            doc_commands.append([*pkg_cmd, "--doc"])
    build_commands.append([*KERNEL, "--no-fail-fast", *kernel_targets])
    doc_commands.append([*KERNEL, "--doc"])

    # Phase 0: Compile once and collect every test executable for parallel by-name execution.
    compile_started = time.monotonic()
    discovered = []
    seen_keys = set()
    seen_exes = set()
    prebuilt_keys = set()

    def register_binary(entry):
        key = (entry["package"], entry["target"], entry["kind"])
        exe_key = str(entry["executable"].resolve()) if entry["executable"].exists() else str(entry["executable"])
        if key in (("chariox-kernel", "chariox_kernel", "lib"), ("chariox-kernel-state", "chariox_kernel_state", "lib")):
            return
        if key in seen_keys or exe_key in seen_exes:
            return
        seen_keys.add(key)
        seen_exes.add(exe_key)
        discovered.append(entry)

    if prebuilt_dir is not None:
        base_bin, worker_bin, base_manifest_dir = resolve_prebuilt_kernel_lib(prebuilt_dir, "base")
        prebuilt_keys.add(("chariox-kernel-base", "chariox_kernel_base", "lib"))
        if use_prebuilt_device:
            device_bin, _, device_manifest_dir = resolve_prebuilt_kernel_lib(prebuilt_dir, "device")
            prebuilt_keys.add(("chariox-kernel-device", "chariox_kernel_device", "lib"))
            register_binary({
                "package": "chariox-kernel-device",
                "target": "chariox_kernel_device",
                "kind": "lib",
                "executable": device_bin,
                "manifest_dir": device_manifest_dir,
            })
    else:
        worker_out = subprocess.check_output(
            ["cargo", "build", "--locked", "-p", "chariox-app-node-worker", "--message-format=json-render-diagnostics"],
            text=True,
            env=build_env,
        )
        worker_bin = parse_artifact_executable(worker_out, "chariox-app-node-worker", require_lib_test=False)
        base_spec = KERNEL_TEST_TARGETS["base"]
        base_out = subprocess.check_output(
            [*base_spec["cargo_args"], "--no-run", "--message-format=json-render-diagnostics"],
            text=True,
            env=build_env,
        )
        base_bin = parse_artifact_executable(base_out, base_spec["lib_target"], require_lib_test=True)
        base_manifest_dir = str(Path(base_spec["manifest_dir"]).resolve())

    register_binary({
        "package": "chariox-kernel-base",
        "target": "chariox_kernel_base",
        "kind": "lib",
        "executable": base_bin,
        "manifest_dir": base_manifest_dir,
    })

    ar_non_lib_targets = _non_lib_targets(packages[ISOLATED_APP_RUNTIME_PACKAGE]) if isolate_app_runtime else []
    if isolate_app_runtime:
        ar_out = subprocess.check_output(
            [*APP_RUNTIME, "--lib", *ar_non_lib_targets, "--no-run", "--message-format=json-render-diagnostics"],
            text=True,
            env=build_env,
        )
        for entry in parse_artifact_test_executables(ar_out, packages=packages):
            register_binary(entry)
        ar_key = (ISOLATED_APP_RUNTIME_PACKAGE, "chariox_app_runtime", "lib")
        if ar_key not in seen_keys:
            app_runtime_bin = parse_artifact_executable(ar_out, "chariox_app_runtime", require_lib_test=True)
            ar_manifest_path = packages[ISOLATED_APP_RUNTIME_PACKAGE].get("manifest_path")
            register_binary({
                "package": ISOLATED_APP_RUNTIME_PACKAGE,
                "target": "chariox_app_runtime",
                "kind": "lib",
                "executable": app_runtime_bin,
                "manifest_dir": str(
                    Path(ar_manifest_path).parent.resolve() if ar_manifest_path else Path("packages/app-runtime").resolve()
                ),
            })

    compile_status = 0
    for cmd in build_commands:
        rc, binaries = _compile_and_collect_test_binaries(cmd, build_env, packages)
        if rc:
            if compile_status == 0:
                compile_status = rc
            continue
        for entry in binaries:
            register_binary(entry)

    compile_elapsed_s = round(time.monotonic() - compile_started, 2)
    print(
        f"WORKSPACE_TIMING phase=compile elapsed_s={compile_elapsed_s} binaries={len(discovered)} "
        f"prebuilt={len(prebuilt_keys)} status={compile_status}",
        flush=True,
    )
    if compile_status:
        return compile_status

    # Authoritative --list inventory for EVERY libtest binary + static partition check.
    # Custom harness (`harness = false`) binaries bypass --list and run whole in Phase 2.
    harnessless = _harnessless_targets(packages)
    inventory = {}
    solo_queue = []
    parallel_work = []
    custom_harness_work = []
    matched_solo_keys = set()
    zero_test_binaries = 0

    for entry in discovered:
        key = (entry["package"], entry["target"], entry["kind"])
        label = f"{entry['package']}:{entry['kind']}:{entry['target']}"
        bin_env = {
            **build_env,
            "CARGO_MANIFEST_DIR": entry["manifest_dir"],
            "CARGO_PKG_NAME": entry["package"],
            "CHARIOX_APP_NODE_WORKER_BIN": str(worker_bin),
        }
        if key in harnessless:
            custom_harness_work.append({
                "key": key,
                "label": label,
                "entry": entry,
                "env": bin_env,
            })
            continue
        listing = subprocess.check_output(
            [str(entry["executable"]), "--list"],
            text=True,
            cwd=entry["manifest_dir"],
            env=bin_env,
        )
        listed = list_binary_tests(listing)
        inventory[key] = {
            "entry": entry,
            "label": label,
            "env": bin_env,
            "listed": listed,
            "records": [],
        }
        if not listed:
            if key in prebuilt_keys:
                raise ValueError(f"Prebuilt binary {label} listed 0 tests")
            zero_test_binaries += 1
            continue

        solo_names = []
        for solo_key, reason in SOLO_TESTS.items():
            if solo_key[:3] == key:
                test_name = solo_key[3]
                if test_name not in listed:
                    raise ValueError(f"Isolated test {test_name} not found in {label} --list")
                solo_names.append(test_name)
                matched_solo_keys.add(solo_key)
                solo_queue.append((key, label, entry, bin_env, test_name, reason))

        remaining = [name for name in listed if name not in set(solo_names)]
        if not remaining:
            continue

        if key == ("chariox-kernel-base", "chariox_kernel_base", "lib"):
            shard_count = min(base_shards, len(remaining))
        elif key in BINARY_SHARD_OVERRIDES:
            shard_count = min(BINARY_SHARD_OVERRIDES[key], len(remaining))
        else:
            shard_count = 1

        if shard_count > 1:
            selected_all = []
            for shard in range(shard_count):
                selected = remaining[shard::shard_count]
                selected_all.extend(selected)
                parallel_work.append({
                    "key": key,
                    "label": f"{label}-shard-{shard:02d}/{shard_count}",
                    "entry": entry,
                    "env": bin_env,
                    "names": selected,
                    "priority": 0 if key[0] == "chariox-kernel-base" else 1,
                })
            if sorted(selected_all) != remaining:
                raise ValueError(f"Static shard partition of {label} does not match --list")
        else:
            parallel_work.append({
                "key": key,
                "label": label,
                "entry": entry,
                "env": bin_env,
                "names": remaining,
                "priority": 2,
            })

    for solo_key in SOLO_TESTS:
        pkg_name = solo_key[0]
        if pkg_name in packages and pkg_name not in existing_excludes and solo_key not in matched_solo_keys:
            raise ValueError(f"Expected solo test binary for {solo_key[:3]} was not discovered in workspace build")

    # Phase 1: Quiet solo phase for tests that cannot run beside concurrent host processes.
    overall_status = 0
    if solo_queue:
        solo_started = time.monotonic()
        solo_status = 0
        for idx, (key, label, entry, bin_env, test_name, reason) in enumerate(solo_queue):
            print(f"WORKSPACE_SOLO label={label} test={test_name} reason={reason}", flush=True)
            status, recs, _ = _run_binary_batches(
                label=f"{label}-solo-{idx:02d}",
                test_bin=entry["executable"],
                names=[test_name],
                batch_size=1,
                seconds=seconds,
                cwd=entry["manifest_dir"],
                env=bin_env,
                print_lock=print_lock,
            )
            inventory[key]["records"].extend(recs)
            if status:
                if solo_status == 0:
                    solo_status = status
                if overall_status == 0:
                    overall_status = status
        solo_elapsed_s = round(time.monotonic() - solo_started, 2)
        print(
            f"WORKSPACE_TIMING phase=isolated_teardown elapsed_s={solo_elapsed_s} count={len(solo_queue)} status={solo_status}",
            flush=True,
        )

    # Phase 2: Run all binary shards, standalone binaries, custom-harness binaries, and doc tests in one pool.
    parallel_work.sort(key=lambda item: (item["priority"], -len(item["names"]), item["label"]))
    total_listed_all = sum(len(info["listed"]) for info in inventory.values())
    total_tasks = len(parallel_work) + len(custom_harness_work) + 1
    workers = worker_count(total_tasks, max_workers=max_workers)
    print(
        f"WORKSPACE_PARALLEL binaries={len(discovered) - zero_test_binaries - len(custom_harness_work)} "
        f"custom_harness_binaries={len(custom_harness_work)} zero_test_binaries={zero_test_binaries} "
        f"listed={total_listed_all} tasks={total_tasks} base_shards={base_shards} "
        f"workers={workers} batch_size={batch_size}",
        flush=True,
    )
    tests_started = time.monotonic()
    custom_executed = 0
    custom_failed = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        futures = {}
        doc_future = pool.submit(
            _run_command_group,
            "workspace-doc",
            doc_commands,
            seconds,
            build_env,
            print_lock,
        )
        futures[doc_future] = ("doc", None)
        for item in custom_harness_work:
            fut = pool.submit(
                _run_command_group,
                item["label"],
                [[str(item["entry"]["executable"])]],
                seconds,
                item["env"],
                print_lock,
                cwd=item["entry"]["manifest_dir"],
            )
            futures[fut] = ("custom", item["label"])
        for item in parallel_work:
            fut = pool.submit(
                _run_binary_batches,
                item["label"],
                item["entry"]["executable"],
                item["names"],
                batch_size,
                seconds,
                item["entry"]["manifest_dir"],
                item["env"],
                print_lock,
            )
            futures[fut] = ("bin", item["key"])

        for fut in concurrent.futures.as_completed(futures):
            kind, key = futures[fut]
            if kind == "doc":
                status, _ = fut.result()
                if status and overall_status == 0:
                    overall_status = status
            elif kind == "custom":
                status, _ = fut.result()
                custom_executed += 1
                if status:
                    custom_failed += 1
                    if overall_status == 0:
                        overall_status = status
            else:
                status, recs, _ = fut.result()
                inventory[key]["records"].extend(recs)
                if status and overall_status == 0:
                    overall_status = status

    tests_elapsed_s = round(time.monotonic() - tests_started, 2)

    # Exact by-name verification for EVERY non-empty compiled test binary.
    agg_listed = agg_executed = agg_distinct = agg_missing = agg_extra = agg_dups = 0
    agg_passed = agg_failed = agg_ignored = 0
    agg_ok = True
    checked_binaries = 0
    for key, info in inventory.items():
        if not info["listed"]:
            continue
        checked_binaries += 1
        ok, report = verify_executed_tests_by_name(info["listed"], info["records"], label=info["label"])
        agg_listed += report["listed"]
        agg_executed += report["executed"]
        agg_distinct += report["distinct"]
        agg_missing += report["missing"]
        agg_extra += report["extra"]
        agg_dups += report["duplicates"]
        agg_passed += report["passed"]
        agg_failed += report["failed"]
        agg_ignored += report["ignored"]
        if not ok:
            agg_ok = False
            if overall_status == 0:
                overall_status = 1

    if custom_executed != len(custom_harness_work):
        agg_ok = False
        if overall_status == 0:
            overall_status = 1

    print(
        f"BY_NAME_PROOF label=workspace-all binaries={checked_binaries} "
        f"custom_harness_binaries={custom_executed}/{len(custom_harness_work)} "
        f"custom_harness_failed={custom_failed} zero_test_binaries={zero_test_binaries} "
        f"listed={agg_listed} executed={agg_executed} distinct={agg_distinct} missing={agg_missing} "
        f"extra={agg_extra} duplicates={agg_dups} passed={agg_passed} failed={agg_failed} "
        f"ignored={agg_ignored} ok={agg_ok}",
        flush=True,
    )
    total_elapsed_s = round(time.monotonic() - total_started, 2)
    print(
        f"WORKSPACE_TIMING phase=parallel_tests elapsed_s={tests_elapsed_s} workers={workers} tasks={total_tasks} status={overall_status}",
        flush=True,
    )
    print(f"WORKSPACE_TIMING phase=total elapsed_s={total_elapsed_s} status={overall_status}", flush=True)
    return overall_status


def workspace_targets(
    workspace_command,
    seconds,
    base_shards=1,
    batch_size=DEFAULT_KERNEL_BATCH_SIZE,
    prebuilt_dir=None,
    max_workers=None,
):
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]))
    packages = {package["name"]: package for package in metadata["packages"]}
    if (
        base_shards > 1
        and "chariox-kernel-base" in packages
        and "chariox-kernel-base" not in _excluded_packages(workspace_command)
    ):
        return _workspace_targets_sharded(
            workspace_command,
            packages,
            seconds,
            base_shards=base_shards,
            batch_size=batch_size,
            prebuilt_dir=prebuilt_dir,
            max_workers=max_workers,
        )
    if prebuilt_dir is not None:
        raise ValueError(
            "--prebuilt-dir requires --base-shards > 1 with chariox-kernel-base included in the workspace command"
        )
    kernel = packages["chariox-kernel"]
    kernel_targets = _non_lib_targets(kernel)
    if not kernel_targets:
        raise ValueError("No chariox-kernel non-library tests found")

    build_env = cargo_build_env()
    commands = [workspace_command]
    if "chariox-kernel-state" in packages:
        state_targets = _non_lib_targets(packages["chariox-kernel-state"])
        if state_targets:
            commands.append([*KERNEL_STATE, "--no-fail-fast", *state_targets])
        commands.append([*KERNEL_STATE, "--doc"])
    commands.extend([
        [*KERNEL, "--no-fail-fast", *kernel_targets],
        [*KERNEL, "--doc"],
    ])
    status = 0
    for command in commands:
        if "--doc" not in command:
            build = subprocess.run([*command, "--no-run"], env=build_env)
            if build.returncode:
                status = 1
                continue
        if with_watchdog(command, seconds, env=build_env):
            status = 1
    return status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=["kernel", "kernel-build", "workspace", "protocol"])
    parser.add_argument("--target", choices=["all", *KERNEL_TEST_TARGETS], default="all")
    parser.add_argument("--shard", type=int, default=0)
    parser.add_argument("--shards", type=int, default=None)
    parser.add_argument("--base-shards", type=int, default=1)
    parser.add_argument("--max-workers", type=int, default=None)
    parser.add_argument("--batch-size", type=int, default=DEFAULT_KERNEL_BATCH_SIZE)
    parser.add_argument("--timeout", type=int, default=600)
    parser.add_argument("--record-inventory", action="store_true")
    parser.add_argument("--out-dir")
    parser.add_argument("--prebuilt-dir")
    parser.add_argument("--workspace-command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    shards = args.shards if args.shards is not None else 1
    if (
        not 0 <= args.shard < shards
        or args.timeout < 1
        or args.batch_size < 1
        or args.base_shards < 1
        or (args.max_workers is not None and args.max_workers < 1)
    ):
        parser.error("require 0 <= shard < shards and positive timeout, batch-size, base-shards, and max-workers")
    if args.prebuilt_dir is not None and not args.prebuilt_dir.strip():
        parser.error("--prebuilt-dir must be a non-empty path")
    os.environ.update(RUST_TEST_THREADS="1", CARGO_TERM_COLOR="never")
    if args.suite == "kernel-build":
        if not args.out_dir:
            parser.error("kernel-build suite requires --out-dir")
        return build_kernel_lib_artifacts(args.out_dir)
    if args.suite == "kernel":
        return kernel_lib_shard(
            args.shard,
            shards,
            args.timeout,
            args.record_inventory,
            args.batch_size,
            args.prebuilt_dir,
            target=args.target,
        )
    if args.suite == "protocol":
        return protocol_snapshots()
    if not args.workspace_command:
        parser.error("workspace suite requires a Cargo workspace test command")
    return workspace_targets(
        args.workspace_command,
        args.timeout,
        base_shards=args.base_shards,
        batch_size=args.batch_size,
        prebuilt_dir=args.prebuilt_dir,
        max_workers=args.max_workers,
    )


if __name__ == "__main__":
    sys.exit(main())
