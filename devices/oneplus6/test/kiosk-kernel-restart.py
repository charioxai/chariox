"""Row 1478: after the phone's kernel restarts on a new local-UI port, the kiosk is live on it again within 10 s.

Real kiosk-session, kiosk-start, headless phoc and Chromium; a stand-in kernel publishes the local-UI endpoint file the
way chariox-kernel does (one atomic rename per run, removed at exit) and serves the page on a fresh loopback port.
"""
import json
import os
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HOME = Path.home()
ENDPOINT = HOME / ".chariox/private/local-ui.json"
LIMIT_SECS = 10
hits = []  # (monotonic, port, user agent)


class Kernel:
    """One kernel run: its own port, its own endpoint file."""

    def __init__(self):
        kernel = self

        class Page(BaseHTTPRequestHandler):
            def do_GET(self):
                hits.append((time.monotonic(), kernel.port, self.headers.get("User-Agent", "")))
                body = f"<!doctype html><title>Chariox on this phone {kernel.port}</title><p>live".encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/html")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Page)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        ENDPOINT.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        tmp = ENDPOINT.with_suffix(".tmp")
        tmp.write_text(json.dumps({"port": self.port, "url": f"http://127.0.0.1:{self.port}"}))
        tmp.chmod(0o600)
        os.replace(tmp, ENDPOINT)

    def stop(self):
        ENDPOINT.unlink(missing_ok=True)
        self.server.shutdown()
        self.server.server_close()


def browser_hit(port, since):
    return any(t >= since and p == port and "curl" not in ua.lower() for t, p, ua in hits)


def wait_for(predicate, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if predicate():
            return True
        time.sleep(0.1)
    return predicate()


def chromium_pids():
    out = subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "chromium"], capture_output=True, text=True).stdout
    return {int(p) for p in out.split()}


phoc = subprocess.Popen(["phoc", "-C", "/etc/chariox/phoc.ini"])
session = None
kernel = Kernel()
try:
    # Like the phone session: the kiosk finds phoc through WAYLAND_DISPLAY (kiosk-start's toplevel watcher needs it).
    assert wait_for(lambda: list(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")), 20), "phoc did not start"
    os.environ["WAYLAND_DISPLAY"] = next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")).name
    env = dict(os.environ)
    env.pop("CHARIOX_KIOSK_AT_SPI", None)  # the phone's default zero-AT-SPI mode
    started = time.monotonic()
    session = subprocess.Popen(["/usr/local/libexec/chariox/kiosk-session"], env=env)
    assert wait_for(lambda: browser_hit(kernel.port, started), 60), "the kiosk never opened the first kernel's page"
    first = chromium_pids()
    time.sleep(3)  # the page is up and kiosk-start is now only watching

    # 1. Kernel stops: no relaunch while nothing can mint a ticket.
    kernel.stop()
    time.sleep(3)
    assert chromium_pids() & first, "the browser must stay while the kernel is down"

    # 2. A new kernel run on a new port: the screen is live on it within 10 s.
    kernel = Kernel()
    restarted = time.monotonic()
    assert wait_for(lambda: browser_hit(kernel.port, restarted), LIMIT_SECS), \
        f"the kiosk was not live on the restarted kernel within {LIMIT_SECS} s"
    took = next(t for t, p, ua in hits if t >= restarted and p == kernel.port and "curl" not in ua.lower()) - restarted
    print(f"PASS kiosk live on restarted kernel port {kernel.port} after {took:.1f} s", flush=True)

    # 3. A second restart while running (no stop gap first) is caught the same way.
    old = kernel
    kernel = Kernel()
    old.server.shutdown()
    old.server.server_close()
    again = time.monotonic()
    assert wait_for(lambda: browser_hit(kernel.port, again), LIMIT_SECS), "second restart not followed"
    print("PASS kiosk follows a back-to-back kernel replacement", flush=True)
finally:
    if session and session.poll() is None:
        session.terminate()
        try:
            session.wait(5)
        except subprocess.TimeoutExpired:
            session.kill()
    kernel.stop() if ENDPOINT.exists() else None
    phoc.terminate()
    phoc.wait(5)
