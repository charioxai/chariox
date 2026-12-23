#!/usr/bin/env python3
"""Private slice-owned Selkies lifecycle. No Room or input authority lives here."""

import fcntl
import http.client
import importlib.resources
import json
import os
from pathlib import Path
import secrets
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

import psutil


def state_directory():
    base = Path(os.environ.get("XDG_RUNTIME_DIR", f"/tmp/chariox-slice-{os.getuid()}"))
    directory = base / "selkies"
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    info = directory.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise RuntimeError("Selkies state must be a private directory owned by the slice user")
    return directory


def read_state(directory):
    try:
        descriptor = os.open(directory / "process.json", os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return None
    try:
        info = os.fstat(descriptor)
        if not stat.S_ISREG(info.st_mode) or info.st_size > 65536:
            return None
        with os.fdopen(descriptor, "r", encoding="utf-8") as stream:
            descriptor = -1
            data = json.load(stream)
        return data if isinstance(data, dict) else None
    except json.JSONDecodeError:
        return None
    finally:
        if descriptor >= 0:
            os.close(descriptor)


def write_state(directory, record):
    descriptor, filename = tempfile.mkstemp(prefix="process-", suffix=".tmp", dir=directory)
    try:
        with os.fdopen(descriptor, "w") as stream:
            json.dump(record, stream)
        os.replace(filename, directory / "process.json")
    finally:
        Path(filename).unlink(missing_ok=True)


def process_start_identity(pid):
    # Linux start ticks and boot ID do not move when the VM wall clock is
    # corrected. psutil.create_time() is derived from wall-clock boot time.
    boot_id = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    fields = Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()
    return {"boot_id": boot_id, "start_ticks": int(fields[19])}


def process_record(process):
    return {"pid": process.pid, "created": process.create_time(),
            **process_start_identity(process.pid)}


def process_key(record):
    if "boot_id" in record or "start_ticks" in record:
        return (record["pid"], record.get("boot_id"), record.get("start_ticks"))
    return (record["pid"], record["created"])


def owned_process(record):
    if not isinstance(record, dict):
        return None
    pid = record.get("pid")
    if type(pid) is not int or pid <= 1:
        return None
    try:
        process = psutil.Process(pid)
        if "boot_id" in record or "start_ticks" in record:
            if type(record.get("start_ticks")) is not int:
                return None
            identity = process_start_identity(process.pid)
            same_process = (identity["boot_id"] == record.get("boot_id")
                            and identity["start_ticks"] == record.get("start_ticks"))
        else:
            # Older records retain the strict check. Never adopt a legacy PID
            # by adding a timestamp tolerance or trusting a health response.
            same_process = process.create_time() == record.get("created")
        if (same_process
                and process.uids().real == os.getuid()
                and process.status() != psutil.STATUS_ZOMBIE):
            return process
    except (psutil.NoSuchProcess, psutil.AccessDenied, OSError, ValueError, IndexError):
        pass
    return None


def endpoint(record):
    port = record.get("port") if isinstance(record, dict) else None
    if type(port) is not int or not 1 <= port <= 65535:
        raise ValueError("invalid display port")
    return f"http://127.0.0.1:{port}"


def healthy(record):
    if owned_process(record) is None:
        return False
    try:
        with urllib.request.urlopen(endpoint(record) + "/api/health", timeout=1) as response:
            return response.status == 200 and response.read(16) == b"OK"
    except (urllib.error.URLError, http.client.HTTPException, TimeoutError, OSError):
        return False


def public_status(record):
    available = healthy(record)
    result = {"available": available, "kind": "selkies"}
    if available:
        result.update(pid=record["pid"], endpoint=endpoint(record) + "/")
    return result


def wait_until_not_owned(record, timeout):
    deadline = time.monotonic() + timeout
    while owned_process(record) is not None:
        if time.monotonic() >= deadline:
            return False
        time.sleep(0.05)
    return True


def stop(directory):
    record = read_state(directory)
    process = owned_process(record)
    forced = False
    if process is not None:
        process.terminate()
        if not wait_until_not_owned(record, 10):
            forced = True
            process = owned_process(record)
            if process is not None:
                process.kill()
            if not wait_until_not_owned(record, 5):
                raise RuntimeError("Selkies did not stop after forced termination")
    (directory / "process.json").unlink(missing_ok=True)
    return {"stopped": True, "forced": forced}


def start(directory, *, port=None, display=None):
    if type(port) is bool:
        raise ValueError("invalid display port")
    port = int(port if port is not None else os.environ.get("CHARIOX_SLICE_NOVNC_PORT", "6080"))
    if not 1 <= port <= 65535:
        raise ValueError("invalid display port")
    display = display if display is not None else os.environ.get("DISPLAY", ":99")
    previous = read_state(directory)
    if owned_process(previous) is not None:
        if previous["port"] != port or previous["display"] != display:
            raise RuntimeError("stop the existing streamer before changing its display or port")
        if not healthy(previous):
            raise RuntimeError("existing streamer is unhealthy; stop it before restarting")
        return public_status(previous)

    token = secrets.token_urlsafe(32)
    environment = {**os.environ, "DISPLAY": display, "SELKIES_MASTER_TOKEN": token}
    override = os.environ.get("CHARIOX_SLICE_SELKIES_BIN")
    command = ([override] if override and override != "/opt/chariox-selkies/bin/selkies"
               else ["/opt/chariox-selkies/bin/python", str(Path(__file__).with_name("selkies-capture.py"))]) + [
        "--addr=127.0.0.1", f"--port={port}", "--mode=websockets",
        "--encoder=h264enc", "--use-cpu=true|locked", "--framerate=30",
        "--enable-https=false", "--enable-basic-auth=false",
        "--enable-resize=false|locked", "--enable-collab=false|locked",
        "--audio-enabled=false|locked", "--microphone-enabled=false|locked",
        "--webcam-enabled=false|locked", "--gamepad-enabled=false|locked",
        "--command-enabled=false|locked", "--file-transfers=none",
        "--enable-clipboard=false",
    ]
    # Serve the installed frontend directly. Selkies otherwise copies the whole
    # package to a temporary directory before opening its health endpoint.
    try:
        frontend = importlib.resources.files("selkies.selkies_web")
        if isinstance(frontend, Path) and (frontend / "index.html").is_file():
            command.append(f"--web-root={frontend}")
    except ModuleNotFoundError:
        pass
    log_descriptor = os.open(directory / "streamer.log", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    child = None
    try:
        with os.fdopen(log_descriptor, "w") as log:
            child = subprocess.Popen(command, env=environment, stdin=subprocess.DEVNULL,
                                     stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        process = psutil.Process(child.pid)
        record = {**process_record(process), "port": port,
                  "display": display, "master_token": token}
        write_state(directory, record)
        # Cold disks and CPU-only guests can still be importing Selkies after
        # 15 seconds. Keep readiness bounded without killing a healthy startup.
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            if child.poll() is not None:
                raise RuntimeError(f"Selkies exited with {child.returncode}; inspect {directory / 'streamer.log'}")
            if healthy(record):
                # Verify this process's credential and open the configuration
                # gate with NO viewers. The kernel provisions scoped viewers later.
                request = urllib.request.Request(
                    endpoint(record) + "/api/tokens", data=b"{}", method="POST",
                    headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
                )
                with urllib.request.urlopen(request, timeout=2) as response:
                    if response.status != 200:
                        raise RuntimeError("Selkies rejected its private control credential")
                return public_status(record)
            time.sleep(0.1)
        raise RuntimeError("Selkies did not become healthy within 60 seconds")
    except BaseException:
        if child is not None:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=5)
            (directory / "process.json").unlink(missing_ok=True)
        raise


SUPERVISE_POLL_SECONDS = 2
SUPERVISE_RETRY_SECONDS = 6


def lifecycle_lock(directory):
    descriptor = os.open(directory / "lifecycle.lock", os.O_RDWR | os.O_CREAT, 0o600)
    lock = os.fdopen(descriptor, "w")
    fcntl.flock(lock, fcntl.LOCK_EX)
    return lock


def restart_dead_streamer(directory, record):
    """Start the streamer again on the dead one's port and display; keep its record on failure."""
    try:
        # A streamer this supervisor started earlier is its child and stays a zombie until reaped.
        os.waitpid(record["pid"], os.WNOHANG)
    except ChildProcessError:
        pass
    try:
        start(directory, port=record["port"], display=record["display"])
    except Exception as error:
        write_state(directory, record)
        print(f"Selkies restart failed: {error}", file=sys.stderr, flush=True)
        return False
    print("Selkies exited; restarted", file=sys.stderr, flush=True)
    return True


def supervise(directory):
    """Keep the streamer running: restart it after it dies, and return once a stop removed its record.

    Selkies is not a child of this process, so a death is found by its recorded identity, as
    `owned_process` does for every other action. One supervisor runs per slice.
    """
    descriptor = os.open(directory / "supervisor.lock", os.O_RDWR | os.O_CREAT, 0o600)
    with os.fdopen(descriptor, "w") as supervisor_lock:
        try:
            fcntl.flock(supervisor_lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return
        while True:
            delay = SUPERVISE_POLL_SECONDS
            with lifecycle_lock(directory):
                record = read_state(directory)
                if record is None:
                    return
                if owned_process(record) is None and not restart_dead_streamer(directory, record):
                    delay = SUPERVISE_RETRY_SECONDS
            time.sleep(delay)


def main():
    allow_forced = sys.argv[1:] == ["stop", "--allow-forced"]
    if not allow_forced and (len(sys.argv) != 2 or sys.argv[1] not in ("start", "status", "stop", "supervise")):
        raise ValueError("usage: slice-selkies.py start|status|stop|supervise [--allow-forced for stop only]")
    directory = state_directory()
    if sys.argv[1:] == ["supervise"]:
        supervise(directory)
        return 0
    with lifecycle_lock(directory) as lock:
        action = sys.argv[1]
        if action == "start":
            result = start(directory)
        elif action == "stop":
            result = stop(directory)
        else:
            result = public_status(read_state(directory))
        print(json.dumps(result))
        return 0 if result.get("available", True) and (allow_forced or not result.get("forced", False)) else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:
        print(str(error), file=sys.stderr)
        sys.exit(1)
