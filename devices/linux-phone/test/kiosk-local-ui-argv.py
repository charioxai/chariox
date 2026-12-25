# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""The kiosk signs in to the phone's local UI and no process command line carries a secret.

Real chariox-kernel with its local UI bundle, real kiosk-session, kiosk-start, headless phoc and Chromium. Every
/proc/<pid>/cmdline in the container is world-readable; none may hold `local_ui_ticket` or the endpoint owner secret.
Signed in means the kernel admitted the page's Mode A websocket and it stays connected.
"""
import json
import os
import subprocess
import time
from pathlib import Path

HOME = Path.home()
ENDPOINT = HOME / ".chariox/private/local-ui.json"
LOGS = HOME / ".chariox/logs"
KERNEL_OUT = HOME / "kernel.out"
HANDOFF = Path(os.environ["KIOSK_HANDOFF"])


def wait_for(predicate, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if predicate():
            return True
        time.sleep(0.2)
    return predicate()


def cmdlines():
    out = {}
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                out[int(entry.name)] = (entry / "cmdline").read_bytes()
            except OSError:
                pass
    return out


def chromium_pids():
    found = subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "chromium"], capture_output=True, text=True).stdout
    return {int(p) for p in found.split()}


def admitted_sessions():
    text = KERNEL_OUT.read_text(errors="replace") if KERNEL_OUT.exists() else ""
    for log in LOGS.glob("**/*") if LOGS.exists() else []:
        if log.is_file():
            text += log.read_text(errors="replace")
    return text.count("local browser session admitted")


def chromium_connections(port):
    # Established loopback sockets from the browser to the kernel's local UI port.
    inodes = set()
    for pid in chromium_pids():
        try:
            for fd in Path(f"/proc/{pid}/fd").iterdir():
                link = os.readlink(fd)
                if link.startswith("socket:["):
                    inodes.add(link[8:-1])
        except OSError:
            pass
    count = 0
    for line in Path("/proc/net/tcp").read_text().splitlines()[1:]:
        f = line.split()
        if f[3] == "01" and f[2].endswith(":%04X" % port) and f[9] in inodes:
            count += 1
    return count


phoc = subprocess.Popen(["phoc", "-C", "/etc/chariox/phoc.ini"])
kernel = session = None
try:
    assert wait_for(lambda: list(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")), 20), "phoc did not start"
    os.environ["WAYLAND_DISPLAY"] = next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")).name
    kernel_env = dict(os.environ, CHARIOX_HOME=str(HOME / ".chariox"), CHARIOX_LOG_DIR=str(LOGS),
                      CHARIOX_KERNEL_HOST="127.0.0.1", CHARIOX_KERNEL_UI_DIR="/usr/local/share/chariox/web-ui")
    with open(KERNEL_OUT, "wb") as out:
        kernel = subprocess.Popen([str(HOME / ".local/bin/chariox-kernel")], env=kernel_env, stdout=out, stderr=out)
    assert wait_for(ENDPOINT.exists, 90), "the kernel never published its local UI endpoint"
    endpoint = json.loads(ENDPOINT.read_text())
    port, secret = endpoint["port"], endpoint["secret"].encode()

    env = dict(os.environ)
    env.pop("CHARIOX_KIOSK_AT_SPI", None)  # the phone's default zero-AT-SPI mode
    session = subprocess.Popen(["/usr/local/libexec/chariox/kiosk-session"], env=env)
    assert wait_for(chromium_pids, 60), "the kiosk never started Chromium"

    # Watch every command line while the browser starts and signs in.
    leaks = {}
    def signed_in():
        for pid, line in cmdlines().items():
            if b"local_ui_ticket" in line or secret in line:
                leaks[pid] = Path(f"/proc/{pid}/comm").read_text().strip() if Path(f"/proc/{pid}").exists() else "?"
        return admitted_sessions() > 0 and chromium_connections(port) > 0
    ok = wait_for(signed_in, 90)
    assert not leaks, f"a secret is on the command line of: {sorted(set(leaks.values()))} (pids {sorted(leaks)})"
    assert ok, "the kiosk page never signed in to the local kernel"
    time.sleep(5)
    assert chromium_connections(port) > 0, "the signed-in page did not stay connected"
    for pid, line in cmdlines().items():
        assert b"local_ui_ticket" not in line and secret not in line, f"secret on pid {pid} command line"
    browser = [pid for pid in chromium_pids() if b"--app=" in cmdlines().get(pid, b"")]
    print(f"PASS kiosk signed in (admitted {admitted_sessions()}, {chromium_connections(port)} live sockets); "
          f"no secret on any of {len(cmdlines())} command lines, browser pids {browser}", flush=True)
    (HANDOFF / "signed-in").write_text(str(port))
    wait_for(lambda: (HANDOFF / "done").exists(), 60)
finally:
    for child in (session, kernel):
        if child and child.poll() is None:
            child.terminate()
            try:
                child.wait(10)
            except subprocess.TimeoutExpired:
                child.kill()
    phoc.terminate()
    phoc.wait(5)
