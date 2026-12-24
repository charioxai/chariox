"""Run hosted Rust tests with a named deadline for serial libtest cases."""

import argparse
import base64
import hashlib
import json
import os
import re
import resource
import select
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path


TEST_RESULT = re.compile(rb"(?:^|\s)(?:ok|FAILED|ignored(?:,.*)?|bench:.*)\s*$")
TEST_LINE = re.compile(rb"^test (.+?) \.\.\.(.*)$")
LIST_ENTRY = re.compile(r"^(.+): (?:test|benchmark)$")
KERNEL = ["cargo", "test", "--locked", "-p", "chariox-kernel"]
KERNEL_BASE = ["cargo", "test", "--locked", "-p", "chariox-kernel-base"]
KERNEL_DEVICE = ["cargo", "test", "--locked", "-p", "chariox-kernel-device"]


def with_watchdog(command, seconds, cwd=None, env=None):
    print("+ " + " ".join(command[:command.index("--") + 1] if "--" in command else command), flush=True)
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
            sys.stdout.buffer.write(output)
            sys.stdout.buffer.flush()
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
        print(f"\n::error::{label} timed out after {seconds} seconds", flush=True)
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


def select_kernel_lib_shard(listing, shard, count):
    if count < 1 or not 0 <= shard < count:
        raise ValueError(f"Invalid shard {shard} for shard count {count}")
    tests = sorted(match[1] for line in listing.splitlines() if (match := LIST_ENTRY.fullmatch(line)))
    if len(set(tests)) != len(tests) or len(tests) < count:
        raise ValueError("Kernel library test listing is incomplete or has duplicate names")
    return tests, tests[shard::count]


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

    worker_out = subprocess.check_output(
        ["cargo", "build", "--locked", "-p", "chariox-app-node-worker", "--message-format=json-render-diagnostics"],
        text=True,
    )
    worker_src = parse_artifact_executable(worker_out, "chariox-app-node-worker", require_lib_test=False)

    kernel_out = subprocess.check_output(
        [*KERNEL, "--lib", "--no-run", "--message-format=json-render-diagnostics"],
        text=True,
    )
    kernel_src = parse_artifact_executable(kernel_out, "chariox_kernel", require_lib_test=True)

    base_out = subprocess.check_output(
        [*KERNEL_BASE, "--lib", "--no-run", "--message-format=json-render-diagnostics"],
        text=True,
    )
    base_src = parse_artifact_executable(base_out, "chariox_kernel_base", require_lib_test=True)

    device_out = subprocess.check_output(
        [*KERNEL_DEVICE, "--lib", "--no-run", "--message-format=json-render-diagnostics"],
        text=True,
    )
    device_src = parse_artifact_executable(device_out, "chariox_kernel_device", require_lib_test=True)

    elapsed_s = round(time.monotonic() - started, 2)
    peak_rss_kib = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss

    worker_dst = out_path / "chariox-app-node-worker"
    kernel_dst = deps_dir / "chariox-kernel-lib-test"
    base_dst = deps_dir / "chariox-kernel-base-lib-test"
    device_dst = deps_dir / "chariox-kernel-device-lib-test"
    shutil.copy2(worker_src, worker_dst)
    shutil.copy2(kernel_src, kernel_dst)
    shutil.copy2(base_src, base_dst)
    shutil.copy2(device_src, device_dst)
    worker_dst.chmod(0o755)
    kernel_dst.chmod(0o755)
    base_dst.chmod(0o755)
    device_dst.chmod(0o755)

    receipt = {
        "source_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "manifest_dir": str(Path("apps/kernel").resolve()),
        "base_manifest_dir": str(Path("apps/kernel/base").resolve()),
        "device_manifest_dir": str(Path("apps/kernel/device").resolve()),
        "node_worker_binary": "chariox-app-node-worker",
        "test_binary": "deps/chariox-kernel-lib-test",
        "base_test_binary": "deps/chariox-kernel-base-lib-test",
        "device_test_binary": "deps/chariox-kernel-device-lib-test",
        "sha256": {
            "chariox-app-node-worker": sha256_file(worker_dst),
            "deps/chariox-kernel-lib-test": sha256_file(kernel_dst),
            "deps/chariox-kernel-base-lib-test": sha256_file(base_dst),
            "deps/chariox-kernel-device-lib-test": sha256_file(device_dst),
        },
        "elapsed_s": elapsed_s,
        "peak_rss_kib": peak_rss_kib,
        "peak_rss_gib": round(peak_rss_kib / (1024 * 1024), 2),
    }
    (out_path / "manifest.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print("KERNEL_LIB_BUILD_RECEIPT " + json.dumps(receipt), flush=True)
    return 0


def resolve_prebuilt_kernel_lib(prebuilt_dir):
    root = Path(prebuilt_dir).resolve()
    manifest = json.loads((root / "manifest.json").read_text())
    current_head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    if manifest.get("source_commit") != current_head:
        raise ValueError(
            f"Prebuilt kernel test artifact commit {manifest.get('source_commit')} != HEAD {current_head}"
        )
    expected_manifest_dir = str(Path("apps/kernel").resolve())
    if manifest.get("manifest_dir") != expected_manifest_dir:
        raise ValueError(
            f"Prebuilt kernel test manifest_dir {manifest.get('manifest_dir')} != {expected_manifest_dir}"
        )
    worker_rel = manifest["node_worker_binary"]
    test_rel = manifest["test_binary"]
    worker_bin = root / worker_rel
    test_bin = root / test_rel
    for rel, path in ((worker_rel, worker_bin), (test_rel, test_bin)):
        if not path.is_file():
            raise ValueError(f"Prebuilt artifact binary missing: {path}")
        expected_sha = manifest["sha256"][rel]
        actual_sha = sha256_file(path)
        if actual_sha != expected_sha:
            raise ValueError(f"Prebuilt artifact checksum mismatch for {rel}: {actual_sha} != {expected_sha}")
        path.chmod(0o755)
    return test_bin, worker_bin, expected_manifest_dir


def kernel_lib_shard(
    shard,
    count,
    seconds,
    record_inventory=False,
    batch_size=DEFAULT_KERNEL_BATCH_SIZE,
    prebuilt_dir=None,
):
    run_cwd = None
    run_env = None
    if prebuilt_dir:
        test_bin, worker_bin, manifest_dir = resolve_prebuilt_kernel_lib(prebuilt_dir)
        run_cwd = manifest_dir
        run_env = {
            **os.environ,
            "CARGO_MANIFEST_DIR": manifest_dir,
            "CHARIOX_APP_NODE_WORKER_BIN": str(worker_bin),
        }
        listing = subprocess.check_output([str(test_bin), "--list"], text=True, cwd=run_cwd, env=run_env)
        batch_prefix = [str(test_bin), "--exact"]
    else:
        # node_v2 kernel library tests execute the sibling worker binary from target/debug.
        subprocess.run(["cargo", "build", "--locked", "-p", "chariox-app-node-worker"], check=True)
        command = [*KERNEL, "--lib"]
        subprocess.run([*command, "--no-run"], check=True)
        listing = subprocess.check_output([*command, "--", "--list"], text=True)
        batch_prefix = [*command, "--", "--exact"]
    tests, names = select_kernel_lib_shard(listing, shard, count)
    batches = chunk_names(names, batch_size)
    if record_inventory:
        print("KERNEL_LIB_INVENTORY " + json.dumps({
            "source": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
            "shard": shard, "shards": count, "batch_size": batch_size, "tests": tests, "selected": names,
        }), flush=True)
    print(
        f"Kernel library shard {shard + 1}/{count}: {len(names)} of {len(tests)} named tests "
        f"in {len(batches)} process batches (batch_size={batch_size})",
        flush=True,
    )
    # Run each shard in bounded subprocesses so the OS reclaims glibc malloc arenas
    # (the libtest counting allocator forwards to std::alloc::System), 16 MiB thread
    # stacks, Wasmtime arenas, and SQLite caches between batches instead of growing
    # RSS monotonically across ~4,900 tests inside one 45-minute process.
    exit_code = 0
    for index, batch in enumerate(batches, start=1):
        print(f"Kernel library shard {shard + 1}/{count} batch {index}/{len(batches)} ({len(batch)} tests)", flush=True)
        if prebuilt_dir:
            status = with_watchdog([*batch_prefix, *batch], seconds, cwd=run_cwd, env=run_env)
        else:
            status = with_watchdog([*batch_prefix, *batch], seconds)
        if status and exit_code == 0:
            exit_code = status
        memory = host_memory_summary()
        if memory:
            print(f"Kernel library shard {shard + 1}/{count} batch {index}/{len(batches)} done (status={status}, {memory})", flush=True)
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


def workspace_targets(workspace_command, seconds):
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]))
    kernel = next(package for package in metadata["packages"] if package["name"] == "chariox-kernel")
    selectors = [("--test", "test"), ("--bin", "bin"), ("--example", "example"), ("--bench", "bench")]
    targets = [value for option, kind in selectors for target in kernel["targets"]
               if kind in target["kind"] and target["test"] for value in (option, target["name"])]
    if not targets:
        raise ValueError("No chariox-kernel non-library tests found")
    commands = [
        workspace_command,
        [*KERNEL, "--no-fail-fast", *targets],
        [*KERNEL, "--doc"],
    ]
    status = 0
    for command in commands:
        if "--doc" not in command:
            build = subprocess.run([*command, "--no-run"])
            if build.returncode:
                status = 1
                continue
        if with_watchdog(command, seconds):
            status = 1
    return status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=["kernel", "kernel-build", "workspace", "protocol"])
    parser.add_argument("--shard", type=int, default=0)
    parser.add_argument("--shards", type=int, default=3)
    parser.add_argument("--batch-size", type=int, default=DEFAULT_KERNEL_BATCH_SIZE)
    parser.add_argument("--timeout", type=int, default=600)
    parser.add_argument("--record-inventory", action="store_true")
    parser.add_argument("--out-dir")
    parser.add_argument("--prebuilt-dir")
    parser.add_argument("--workspace-command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if not 0 <= args.shard < args.shards or args.timeout < 1 or args.batch_size < 1:
        parser.error("require 0 <= shard < shards and positive timeout and batch-size")
    os.environ.update(RUST_TEST_THREADS="1", CARGO_TERM_COLOR="never")
    if args.suite == "kernel-build":
        if not args.out_dir:
            parser.error("kernel-build suite requires --out-dir")
        return build_kernel_lib_artifacts(args.out_dir)
    if args.suite == "kernel":
        return kernel_lib_shard(
            args.shard,
            args.shards,
            args.timeout,
            args.record_inventory,
            args.batch_size,
            args.prebuilt_dir,
        )
    if args.suite == "protocol":
        return protocol_snapshots()
    if not args.workspace_command:
        parser.error("workspace suite requires a Cargo workspace test command")
    return workspace_targets(args.workspace_command, args.timeout)


if __name__ == "__main__":
    sys.exit(main())
