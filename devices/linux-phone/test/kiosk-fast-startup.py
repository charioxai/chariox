# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise the default zero-AT-SPI kiosk mode on headless phoc with real Chromium."""
import io
import os
import ssl
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from PIL import Image


def wait_for(predicate, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.15)
    raise AssertionError(predicate.__name__)


def screen():
    png = subprocess.check_output(["grim", "-"])
    return Image.open(io.BytesIO(png)).convert("RGB")


def find_proc(*substrs):
    for entry in Path("/proc").iterdir():
        if not entry.name.isdigit():
            continue
        try:
            cmd = (entry / "cmdline").read_bytes().replace(b"\x00", b" ").decode("utf-8", errors="replace")
            if all(s in cmd for s in substrs):
                return int(entry.name), cmd
        except OSError:
            continue
    return None, ""


state = "blocked"
path = "/terminal?ui=os&top_inset=32&kiosk=1&machine=kernel-0123abcd"
escaped = threading.Event()
slow_requests = []


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_GET(self):
        global state
        if self.headers["Host"].startswith("escape.invalid"):
            escaped.set()
        if self.path != path:
            self.send_error(404)
            return
        probe = self.headers["User-Agent"].startswith("curl")
        if not probe and state == "blocked":
            state = "late-error"
            self.send_response(302)
            self.send_header("Location", "https://escape.invalid:8443/login")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if not probe and state == "late-error":
            state = "slow"
            self.send_error(503)
            return
        if not probe and state == "slow":
            slow_requests.append(time.monotonic())
            time.sleep(2.5)
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        body = b"<!doctype html><title>CHARIOX Cloud</title><body style='background:#ffffff;margin:0'><h1>Ready</h1></body>"
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


Path("resolve").touch()
server = ThreadingHTTPServer(("127.0.0.1", 8443), Handler)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain("server.crt", "server.key")
server.socket = ctx.wrap_socket(server.socket, server_side=True)
threading.Thread(target=server.serve_forever, daemon=True).start()

phoc = subprocess.Popen(["phoc", "-C", "/etc/chariox/phoc.ini"])
session = None
try:
    wait_for(lambda: list(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")))
    os.environ["WAYLAND_DISPLAY"] = next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")).name
    env = dict(os.environ)
    env.pop("CHARIOX_KIOSK_AT_SPI", None)
    session = subprocess.Popen(["/usr/local/libexec/chariox/kiosk-session"], env=env)

    # 1. Blocked redirect to escape.invalid -> stays covered and retries after bare-URL grace period.
    wait_for(lambda: state == "late-error", 15)
    assert not escaped.is_set()
    assert screen().getpixel((4, 4)) == (13, 15, 20)
    print("PASS zero-AT-SPI blocked redirect stays covered", flush=True)

    # 2. Late HTTP 503 ("Error response") after curl probe -> stays covered and retries.
    wait_for(lambda: state == "slow", 20)
    time.sleep(0.8)
    assert screen().getpixel((4, 4)) == (13, 15, 20), "late HTTP 503 Error response uncovered the splash"
    print("PASS zero-AT-SPI late HTTP 503 Error response stays covered and retries", flush=True)

    # 3. Slow 2.5s navigation -> Chromium is NOT killed on bare-URL title; single request uncovers splash.
    def uncovered():
        im = screen()
        return im.getpixel((im.width // 2, 100)) == (255, 255, 255)

    wait_for(uncovered, 25)
    assert len(slow_requests) == 1, f"slow load was prematurely retried ({len(slow_requests)} attempts)"
    print("PASS zero-AT-SPI 2.5s slow page completes in one attempt and uncovers splash", flush=True)

    # 4. Verify Chromium runs WITHOUT --force-renderer-accessibility and exposes no web document over AT-SPI.
    cr_pid, cr_cmd = find_proc("/usr/lib/chromium/chromium", "--app=https://app.example.test:8443")
    assert cr_pid is not None, "Chromium process not found"
    assert "--force-renderer-accessibility" not in cr_cmd, cr_cmd
    assert "local_wifi=1" not in cr_cmd, cr_cmd
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi
    Atspi.init()
    desk = Atspi.get_desktop(0)

    def has_web_doc(node):
        if node.get_role() == Atspi.Role.DOCUMENT_WEB:
            return True
        for i in range(node.get_child_count()):
            child = node.get_child_at_index(i)
            if child and has_web_doc(child):
                return True
        return False

    for i in range(desk.get_child_count()):
        app = desk.get_child_at_index(i)
        if app and app.get_process_id() == cr_pid:
            assert not has_web_doc(app), "Chromium unexpectedly exposed DOCUMENT_WEB over AT-SPI in default mode"
    print("PASS Chromium default runs with no --force-renderer-accessibility and no AT-SPI web tree", flush=True)

    # 5. Verify squeekboard runs with XDG_DATA_HOME=/usr/local/share/chariox.
    sq_pid, _ = find_proc("squeekboard")
    assert sq_pid is not None, "squeekboard process not found"
    sq_env = Path(f"/proc/{sq_pid}/environ").read_bytes().split(b"\x00")
    assert b"XDG_DATA_HOME=/usr/local/share/chariox" in sq_env, "squeekboard missing wide-spacebar XDG_DATA_HOME"
    print("PASS squeekboard runs with wide-spacebar XDG_DATA_HOME=/usr/local/share/chariox", flush=True)
finally:
    if session and session.poll() is None:
        session.terminate()
        session.wait(5)
    if phoc.poll() is None:
        phoc.terminate()
        phoc.wait(5)
    server.shutdown()
