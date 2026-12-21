# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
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
from PIL import Image, ImageChops

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib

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


def covered(frame=None):
    image = screen()
    w, h = image.size
    if frame:
        image.save(f"frames/{frame}.png")
    assert image.getpixel((4, 4)) == (13, 15, 20)
    assert image.getpixel((w // 2, h - 4)) == (13, 15, 20)
    assert image.crop((0, 0, 130, 45)).getextrema()[0][1] > 180
    return image.crop((0, 50, w, h))


def startup_nodes():
    for i in range(desk.get_child_count()):
        app = desk.get_child_at_index(i)
        if app and app.get_name() == "kiosk-start":
            yield from nodes(app)


def clock():
    # A minute may roll over between the one-second clock tick and this read.
    now = time.time()
    times = {time.strftime("%H:%M", time.localtime(t)) for t in (now, now - 2)}
    return any(n.get_name() in times for n in startup_nodes())


def offline():
    names = [n.get_name() for n in startup_nodes()]
    return names.count("No connection yet") == names.count("Retry") == names.count("Wi-Fi") == 1 and clock()


def logo_only():
    # Include hidden accessibility nodes. No button should be reachable by keyboard either.
    for node in startup_nodes():
        assert node.get_role() != Atspi.Role.PUSH_BUTTON, "Retry present during normal startup"
        assert node.get_name() not in ("Connecting...", "No connection yet", "Retry"), node.get_name()
    assert clock()


def logo_frame(name):
    body = covered(name)
    logo_only()
    # Below the clock every non-background pixel belongs to the centered bronze monogram.
    bounds = ImageChops.difference(body, Image.new("RGB", body.size, (13, 15, 20))).getbbox()
    left, top, right, bottom = bounds
    assert abs(left + right - body.width) < 10 and abs(top + bottom - body.height) < 12, bounds
    assert 45 < right - left < 90 and 45 < bottom - top < 90, bounds
    red, green, blue = (high for low, high in body.getextrema())
    assert 90 < red <= 168 and red > green > blue
    return red


requests = []
state = "down"
path = "/terminal?ui=os&top_inset=32&kiosk=1&machine=kernel-0123abcd&local_wifi=1"
escaped = threading.Event()
regional = []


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
        if not probe and state == "slow":
            time.sleep(2)
        if not probe and state in ("drop", "disconnected"):
            state = "disconnected"
            self.connection.shutdown(socket.SHUT_RDWR)
            return
        if not probe and state == "late-error":
            state = "down"
        if state in ("down", "disconnected"):
            self.send_error(503)
            return
        host = self.headers["Host"].split(":")[0]
        if host in ("accounts.google.fi", "accounts.google.co.uk"):
            regional.append(host)
            self.redirect("accounts.google.co.uk" if host == "accounts.google.fi" else "login.example.test")
            return
        if not probe and self.path == path and state != "home":
            target = "accounts.google.fi" if state == "up" else "login.example.test"
            if state == "local-login":
                target = "app.example.test"
            if state == "blocked":
                target = "escape.invalid"
                state = "down"
            self.redirect(target)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        body = b"""<title>Sign in</title><input autofocus>
            <a href="https://escape.invalid:8443/login">External link</a>
            <a target="_blank" href="https://escape.invalid:8443/login">New window</a><script>
            document.title = location.hash !== '#start' ? 'Missing fragment' :
                (localStorage.visited ? 'Warm' : 'Ready')
            localStorage.visited = 'yes'
        </script>"""
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def redirect(self, host):
        self.send_response(302)
        self.send_header("Location", f"https://{host}:8443/login")
        self.send_header("Content-Length", "0")
        self.end_headers()


def browser():
    for i in range(desk.get_child_count()):
        app = desk.get_child_at_index(i)
        if app and app.get_name() == "Chromium":
            return app


def ready(title="Ready"):
    app = browser()
    return app and not clock() and any(
        n.get_role() == Atspi.Role.DOCUMENT_WEB and n.get_name() == title for n in nodes(app))


def return_button():
    return next((n for n in startup_nodes() if n.get_name() == "Return to Chariox"
                 and n.get_state_set().contains(Atspi.StateType.SHOWING)), None)


def blocked_link(name):
    link = next(n for n in nodes(browser()) if n.get_role() == Atspi.Role.LINK and n.get_name() == name)
    assert link.do_action(0)
    wait_for(lambda: any(n.get_role() == Atspi.Role.DOCUMENT_WEB and
                         (n.get_document_attribute_value("URI") or "").startswith("chrome-error:")
                         for n in nodes(browser())))
    wait_for(return_button, 3)
    assert not escaped.is_set()


def check_return(phone):
    global state
    wait_for(return_button, 3)
    blocked_link("External link")
    # The next launch is blocked before the first interactive document.
    state = "blocked"
    assert return_button().do_action(0)
    wait_for(lambda: state == "down", 12)
    wait_for(return_button, 4)
    assert clock() and not escaped.is_set()
    print("PASS first blocked redirect stays covered with a way back", flush=True)

    state = "local-login"
    assert return_button().do_action(0)
    wait_for(ready, 12)
    wait_for(return_button, 3)
    print("PASS same-origin login has a way back", flush=True)

    # phoc can put a bar that reserves space above even a full-screen overlay.
    from kiosk_phone_bus import CALL
    wait_for(lambda: phone.observed)
    phone.change(CALL, "State", 4)
    wait_for(lambda: phone.claimed and screen().getextrema() == ((0, 0),) * 3)
    phone.change(CALL, "State", 7)
    wait_for(lambda: not phone.claimed and return_button())
    print("PASS remote end at the ear restores sign-in controls", flush=True)
    phone.change(CALL, "State", 3)
    phone.observed = False
    state = "home"
    assert return_button().do_action(0)
    wait_for(lambda: ready("Warm"), 12)
    wait_for(lambda: not return_button())
    # The original app window stays open behind the blocked second window.
    blocked_link("New window")
    assert return_button().do_action(0)
    wait_for(clock)
    wait_for(lambda: ready("Warm"), 12)
    assert not return_button() and not escaped.is_set()
    print("PASS return from blocked external link and new window to app", flush=True)


def retry():
    button = next(n for n in nodes(desk) if n.get_name() == "Retry")
    assert button.do_action(0)

phoc = subprocess.Popen(["phoc", "-C", "/etc/chariox/phoc.ini"])
print("phoc PID", phoc.pid, flush=True)
wait_for(lambda: list(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")))
os.environ["WAYLAND_DISPLAY"] = next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-*[0-9]")).name
Path("frames").mkdir(exist_ok=True)
started = time.monotonic()
os.environ["DBUS_SYSTEM_BUS_ADDRESS"] = os.environ["DBUS_SESSION_BUS_ADDRESS"]
session = subprocess.Popen(["/usr/local/libexec/chariox/kiosk-session"])
print("session PID", session.pid, flush=True)
keys = None
try:
    wait_for(clock)
    levels = [logo_frame("cold")]
    for i in range(1, 10):
        time.sleep(.2)
        levels.append(logo_frame(f"pulse-{i}"))
    assert max(levels) - min(levels) >= 20, levels
    print("PASS logo only, pulse and clock before DNS", levels, flush=True)
    assert not browser()
    Path("resolve").touch()
    time.sleep(2.5)
    logo_frame("unreachable")
    assert not browser()
    print("PASS unreachable", flush=True)
    server = ThreadingHTTPServer(("127.0.0.1", 8443), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("server.crt", "server.key")
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    wait_for(lambda: requests)
    assert requests == [(path, True)] and not browser()
    logo_frame("fast-failure")
    print("PASS 503 without early controls", flush=True)
    while time.monotonic() - started < 29.7:
        logo_only()
        time.sleep(.1)
    logo_frame("before-30s")
    wait_for(offline, 4)
    elapsed = time.monotonic() - started
    assert 30 <= elapsed < 34, elapsed
    covered("offline")
    print(f"PASS one offline message, Wi-Fi, Retry and clock at {elapsed:.2f}s", flush=True)
    count = len(requests)
    wait_for(lambda: len(requests) > count)
    assert all(request == (path, True) for request in requests)
    time.sleep(.4)
    count = len(requests)
    state = "drop"
    retry()
    wait_for(lambda: len(requests) > count, 1)
    wait_for(lambda: state == "disconnected")
    covered("drop")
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
    covered("late-error")
    wait_for(offline)
    print("PASS HTTP error after a successful probe stays covered", flush=True)
    state = "up"
    retry()
    wait_for(ready, 15)
    assert regional == ["accounts.google.fi", "accounts.google.co.uk"], regional
    print("PASS regional Google sign-in redirects", flush=True)
    print("PASS manual recovery and HTTPS sign-in redirect with exact URL and fragment", flush=True)
    time.sleep(.6)
    image = screen()
    w, h = image.size
    assert image.getpixel((w // 2, 100)) == (255, 255, 255)
    assert image.getpixel((w // 2, h - 4)) != (255, 255, 255)
    # Keep the virtual keyboard connected through every recovery launch. With no other keyboard
    # on headless phoc, removing the last device can crash Chromium on the next focus.
    # The next launch has reduced motion and a slow page. It must start with a clean screen again.
    settings = Gio.Settings.new("org.gnome.desktop.interface")
    assert settings.set_boolean("enable-animations", False)
    Gio.Settings.sync()
    state = "down"
    count = len(requests)
    keys = subprocess.Popen(["wtype", "-M", "ctrl", "-k", "w", "-m", "ctrl", "-s", "120000"])
    print("virtual keyboard PID", keys.pid, flush=True)
    wait_for(clock)
    wait_for(lambda: len(requests) > count)
    assert requests[-1] == (path, True)
    state = "slow"
    wait_for(lambda: requests[-1] == (path, False))
    levels = [logo_frame("warm")]
    for i in range(4):
        time.sleep(.2)
        levels.append(logo_frame(f"reduced-{i}"))
    assert len(set(levels)) == 1, levels
    print("PASS reduced motion, slow login and clock", levels, flush=True)
    wait_for(lambda: ready("Warm"), 15)
    print("PASS automatic recovery on warm relaunch with retained profile", flush=True)
    # Sending text creates and removes another virtual keyboard. Do it after the last relaunch.
    from kiosk_phone_bus import Phone, check_proximity
    phone = Phone()
    check_return(phone)
    subprocess.run(["wtype", "abc"], check=True)
    wait_for(lambda: any(n.get_role() == Atspi.Role.ENTRY and Atspi.Text.get_text(n, 0, -1) == "abc"
                         for n in nodes(browser())))
    print("PASS keyboard", flush=True)
    check_proximity(phone, wait_for, screen)
finally:
    if keys and keys.poll() is None:
        keys.terminate()
        keys.wait(3)
    session.terminate()
    session.wait(3)
    phoc.terminate()
    phoc.wait(3)
