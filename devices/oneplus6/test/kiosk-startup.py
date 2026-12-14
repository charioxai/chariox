"""Exercise the installed kiosk on headless phoc with real Chromium and a local HTTPS origin."""
import io
import os
import socket
import ssl
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import gi
from PIL import Image

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

Atspi.init()
desk = Atspi.get_desktop(0)


def nodes(root):
    yield root
    for i in range(root.get_child_count()):
        child = root.get_child_at_index(i)
        if child:
            yield from nodes(child)


def wait_for(predicate, seconds=8):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        while GLib.MainContext.default().iteration(False):
            pass
        try:
            if predicate():
                return
        except GLib.Error:
            pass
        time.sleep(.1)
    raise AssertionError(predicate.__name__)


def screen():
    png = subprocess.check_output(["grim", "-"])
    return Image.open(io.BytesIO(png)).convert("RGB")


def covered():
    image = screen()
    w, h = image.size
    assert image.getpixel((4, 4)) == (13, 15, 20)
    assert image.getpixel((w // 2, h - 4)) == (13, 15, 20)
    assert image.crop((0, 0, 130, 45)).getextrema()[0][1] > 180
    assert image.crop((w // 2 - 100, h // 2 - 110, w // 2 + 100, h // 2 + 100)).getextrema()[0][1] > 180


def offline():
    names = {node.get_name() for app in (desk.get_child_at_index(i) for i in range(desk.get_child_count()))
             if app and app.get_name() != "Chromium" for node in nodes(app)}
    return {"Chariox", "Connecting...", "Retry", time.strftime("%H:%M")} <= names

requests = []
state = "down"
path = "/terminal?ui=os&top_inset=32&kiosk=1&machine=kernel-0123abcd"
escaped = threading.Event()


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        global state
        if self.headers["Host"].startswith("escape.invalid"):
            escaped.set()
        if self.path not in (path, "/login"):
            self.send_error(404)
            return
        probe = self.headers["User-Agent"].startswith("curl")
        requests.append((self.path, probe))
        if not probe and state in ("drop", "disconnected"):
            state = "disconnected"
            self.connection.shutdown(socket.SHUT_RDWR)
            return
        if not probe and state == "late-error":
            state = "down"
        if state in ("down", "disconnected"):
            self.send_error(503)
            return
        if not probe and self.path == path:
            self.send_response(302)
            host = "login.example.test"
            if state == "blocked":
                host = "escape.invalid"
                state = "down"
            self.send_header("Location", f"https://{host}:8443/login")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        body = b"""<title>Sign in</title><input autofocus><script>
            document.title = location.hash !== '#start' ? 'Missing fragment' :
                (localStorage.visited ? 'Warm' : 'Ready')
            localStorage.visited = 'yes'
        </script>"""
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def browser():
    for i in range(desk.get_child_count()):
        app = desk.get_child_at_index(i)
        if app and app.get_name() == "Chromium":
            return app


def ready(title="Ready"):
    app = browser()
    return app and not offline() and any(
        n.get_role() == Atspi.Role.DOCUMENT_WEB and n.get_name() == title for n in nodes(app))


def retry():
    button = next(n for n in nodes(desk) if n.get_name() == "Retry")
    assert button.do_action(0)

phoc = subprocess.Popen(["phoc", "-C", "/etc/chariox/phoc.ini"])
print("phoc PID", phoc.pid, flush=True)
wait_for(lambda: list(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")))
os.environ["WAYLAND_DISPLAY"] = next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")).name
session = subprocess.Popen(["/usr/local/libexec/chariox/kiosk-session"])
print("session PID", session.pid, flush=True)
keys = None
try:
    wait_for(offline)
    time.sleep(2.5)
    wait_for(offline)
    assert not browser()
    covered()
    print("PASS offline clock, brand and Retry before DNS", flush=True)
    Path("resolve").touch()
    time.sleep(2.5)
    wait_for(offline)
    assert not browser()
    print("PASS unreachable", flush=True)
    server = ThreadingHTTPServer(("127.0.0.1", 8443), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("server.crt", "server.key")
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    wait_for(lambda: requests)
    assert requests == [(path, True)] and not browser()
    wait_for(offline)
    print("PASS 503", flush=True)
    time.sleep(.5)
    state = "drop"
    retry()
    wait_for(lambda: len(requests) >= 2, 1)
    wait_for(lambda: state == "disconnected")
    covered()
    wait_for(lambda: not browser())
    wait_for(offline)
    print("PASS manual Retry and covered navigation failure", flush=True)
    state = "blocked"
    wait_for(lambda: state == "down")
    wait_for(lambda: not browser())
    covered()
    assert not escaped.is_set()
    print("PASS policy blocked a redirect to another origin", flush=True)
    state = "late-error"
    wait_for(lambda: state == "down")
    time.sleep(1.5)
    covered()
    wait_for(offline)
    print("PASS HTTP error after a successful probe stays covered", flush=True)
    state = "up"
    retry()
    wait_for(ready, 15)
    print("PASS automatic recovery and HTTPS sign-in redirect with exact URL and fragment", flush=True)
    time.sleep(.6)
    image = screen()
    w, h = image.size
    assert image.getpixel((w // 2, 100)) == (255, 255, 255)
    assert image.getpixel((w // 2, h - 4)) != (255, 255, 255)
    # Keep the virtual keyboard connected through the second launch. With no other keyboard
    # on headless phoc, removing the last device can crash Chromium on the next focus.
    keys = subprocess.Popen(["wtype", "-M", "ctrl", "-k", "w", "-m", "ctrl", "-s", "15000"])
    print("virtual keyboard PID", keys.pid, flush=True)
    wait_for(offline)
    wait_for(lambda: ready("Warm"), 15)
    print("PASS warm relaunch", flush=True)
    subprocess.run(["wtype", "abc"], check=True)
    wait_for(lambda: any(n.get_role() == Atspi.Role.ENTRY and Atspi.Text.get_text(n, 0, -1) == "abc"
                         for n in nodes(browser())))
    print("PASS keyboard", flush=True)
finally:
    if keys and keys.poll() is None:
        keys.terminate()
        keys.wait(3)
    session.terminate()
    session.wait(3)
    phoc.terminate()
    phoc.wait(3)
