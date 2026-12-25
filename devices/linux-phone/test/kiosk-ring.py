# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Runs inside phoc (kiosk-ring-in-container.sh). A dark, locked phone is called: the page draws the ringing screen under the
cover and tells the kernel (here the test), and the ring program (here the test) must hear of the call when a person can see
it: not before, and without the 200 ms for which Chromium holds back a new window title."""
import http.server
import io
import json
import os
import pathlib
import signal
import socket
import struct
import subprocess
import sys
import threading
import time

from gi.repository import GLib
from PIL import Image

HERE = pathlib.Path(__file__).resolve().parent
LOCKDOWN = HERE.parent / "bundle/lockdown"
sys.path[:0] = [str(HERE), str(LOCKDOWN)]
from kiosk_phone_bus import CALL, Phone
from kiosk_screen import WaylandClient, _wl_message

RUNTIME = pathlib.Path(os.environ["XDG_RUNTIME_DIR"])
SCREEN = RUNTIME / "chariox-kiosk-screen.json"
KIOSK_SOCKET = RUNTIME / "chariox-kiosk-screen.sock"
LOCK = pathlib.Path("device-lock.json").resolve()
LOG = open("ring.log", "w", buffering=1)
RINGING, ENDED = 3, 7
ANSWER, HANG_UP = (0x18, 0x83, 0x51), (0xC0, 0x35, 0x2B)
LOCK_SCREEN = (0x22, 0x33, 0x44)
ROUNDS = 5
# Chromium's own wait for a title is 200 ms, and the cover's settling time comes on top of it.
TITLE_SECS = 0.2
GUARD = """
import sys
sys.path.insert(0, sys.argv[1])
import gi
for name, version in (("Gdk", "3.0"), ("Gtk", "3.0"), ("GtkLayerShell", "0.1")):
    gi.require_version(name, version)
from gi.repository import GLib
from kiosk_screen import ScreenGuard
import signal, time
guard = ScreenGuard()
def power_key():
    for value in (1, 0):
        guard.controller.on_power_key(value, time.monotonic())
    return True
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, power_key)
GLib.MainLoop().run()
"""
PAGE = """<!doctype html><title>Chariox\u2061</title><body style="margin:0;background:#fff"><script>
let calls = 0
const point = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"
// A page that is still moving at the lock has a picture on its way that nobody takes in the dark.
const moving = `<style>@keyframes turn { to { transform: rotate(1turn) } }</style>
<div style="position:absolute;left:600px;top:500px;width:100px;height:100px;background:red;animation:turn 1s linear infinite"></div>`
const shown = id => new Promise(done => new PerformanceObserver((list, all) => {
  if (list.getEntries().some(entry => entry.identifier === id)) { all.disconnect(); done() }
}).observe({ type: "element", buffered: true }))
const run = {
  ring: async () => {
    const id = "answer-" + ++calls
    document.body.style.background = "#0a0"
    document.body.innerHTML = `<button elementtiming="${id}">Answer</button>`
    await shown(id)
    document.title = "Chariox\u2061\u2063"
    await fetch("/drawn")
  },
  lock: async () => {
    const id = "lock-" + ++calls
    document.body.style.background = "#234"
    document.body.innerHTML = `<img alt="" width="1" height="1" elementtiming="${id}" src="${point}">`
    await shown(id)
    document.title = "Chariox\u2061\u2062"
  },
  // Says that its lock screen is drawn while the glass still has the open screen, and then nothing more.
  hang: async () => { document.title = "Chariox\u2061\u2062" },
  open: async () => { document.body.style.background = "#fff"; document.body.innerHTML = moving; document.title = "Chariox\u2061" },
}
;(async () => { let done = 0; for (;;) {
  const { id, name } = await (await fetch("/next")).json()
  if (id > done) { done = id; await run[name](); await fetch("/done?" + id) }
  await new Promise(r => setTimeout(r, 20))
} })()
</script>"""
step = {"id": 0, "name": "open"}
seen = {"done": 0, "drawn": 0.0, "kernel_tells": True}
heard = []


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body, kind = PAGE, "text/html; charset=utf-8"
        if self.path == "/next":
            body, kind = json.dumps(step), "application/json"
        elif self.path == "/drawn":
            seen["drawn"] = time.monotonic()
            if seen["kernel_tells"]:
                with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as kernel:
                    kernel.sendto(b"0", str(KIOSK_SOCKET))
        elif self.path.startswith("/done?"):
            seen["done"] = int(self.path[6:])
        self.send_response(200)
        self.send_header("content-type", kind)
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, *_):
        pass


def ring_program(listener):
    while True:
        call_id, at = listener.recv(64), time.monotonic()
        heard.append((at, call_id, green()))


def green():
    """Whether the glass shows the ringing screen now."""
    picture = subprocess.run(["grim", "-t", "ppm", "-"], capture_output=True, timeout=10).stdout
    return bool(picture) and Image.open(io.BytesIO(picture)).convert("RGB").getpixel((200, 200)) == (0, 170, 0)


def glass():
    picture = subprocess.run(["grim", "-t", "ppm", "-"], capture_output=True, timeout=10).stdout
    return Image.open(io.BytesIO(picture)).convert("RGB")


def middle_of(color):
    """Where a button of this color is on the glass, or None."""
    picture = glass()
    mask = Image.new("L", picture.size)
    mask.putdata([255 * (pixel == color) for pixel in picture.getdata()])
    box = mask.getbbox()
    return box and ((box[0] + box[2]) // 2, box[1] + (box[3] - box[1]) // 5, picture.size)


class Finger(WaylandClient):
    """Presses on the glass through the compositor (zwlr_virtual_pointer_manager_v1)."""

    def press(self, x, y, size):
        registry, offered = self._connect()
        name = "zwlr_virtual_pointer_manager_v1"
        manager, pointer = self._bind(registry, offered[name][-1][0], name, 1), self._alloc_id()
        self._send(_wl_message(manager, 0, struct.pack("=II", 0, pointer)))
        for steps in (((1, struct.pack("=IIIII", 0, x, y, *size)),), ((2, struct.pack("=III", 1, 0x110, 1)),), ((2, struct.pack("=III", 2, 0x110, 0)),)):
            for opcode, payload in steps:
                self._send(_wl_message(pointer, opcode, payload))
            self._send(_wl_message(pointer, 4))
            self._roundtrip()
            time.sleep(0.2)
        self.close()


def check(what, passed):
    print("PASS" if passed else "FAIL", what, "" if passed else (seen, heard), file=LOG)
    if not passed:
        raise SystemExit(1)


def wait_for(what, true, secs=10, pause=0.005):
    end = time.monotonic() + secs
    while not true():
        if time.monotonic() > end:
            check(what, False)
        time.sleep(pause)


def lock(locked):
    new = LOCK.with_suffix(".new")
    new.write_text(json.dumps({"chariox_locked": locked, "pin_salt_b64": "eA==", "pin_hash_b64": "eA=="}))
    new.rename(LOCK)


def dark():
    return json.loads(SCREEN.read_text())["screen_blanked"]


def page(name):
    step.update(id=step["id"] + 1, name=name)


def call(phone, kernel_tells):
    """One call to the dark, locked phone; returns once it is over and the phone is dark again."""
    seen.update(drawn=0.0, kernel_tells=kernel_tells)
    heard.clear()
    phone.change(CALL, "State", RINGING)
    page("ring")
    wait_for("the page draws the ringing screen", lambda: seen["drawn"])
    if kernel_tells:
        wait_for("the ring program hears of the call", lambda: heard)
        at, call_id, visible = heard[0]
        check("it hears which call", call_id == b"0")
        check("and the ringing screen is on the glass", visible)
        took = at - seen["drawn"]
    else:
        wait_for("the title alone lifts the cover too", green)
        took = time.monotonic() - seen["drawn"]
    time.sleep(0.4)
    check("told once" if kernel_tells else "without the kernel's word it is not told", len(heard) == kernel_tells)
    phone.change(CALL, "State", ENDED)
    page("open")
    wait_for("the page is done", lambda: seen["done"] == step["id"])
    time.sleep(0.4)
    lock(False)
    wait_for("the phone is open", lambda: not dark())
    time.sleep(0.2)
    lock_phone()
    return took


def lock_phone():
    """The page learns of the lock from the kernel, later than the display program."""
    lock(True)
    time.sleep(0.3)
    page("lock")
    wait_for("the locked phone is dark", dark)
    check("and has its lock screen under the cover by then", seen["done"] == step["id"])
    time.sleep(0.5)


def wake_by_key(guard):
    """The open screen of before the lock never shows, and the lock screen comes at once."""
    guard.send_signal(signal.SIGUSR1)
    ends, colors = time.monotonic() + 1, []
    while time.monotonic() < ends:
        colors.append(glass().getpixel((200, 200)))
        time.sleep(0.005)
    check(f"the Power key shows black, then the lock screen: {sorted(set(colors))}", set(colors) <= {(0, 0, 0), LOCK_SCREEN} and colors[-1] == LOCK_SCREEN)
    guard.send_signal(signal.SIGUSR1)
    wait_for("the phone is dark again", dark)
    time.sleep(0.5)


def call_a_page_that_hangs(phone):
    """The open screen never shows, and the person can answer and hang up without the page."""
    page("open")
    wait_for("the page is done", lambda: seen["done"] == step["id"])
    lock(False)
    wait_for("the phone is open", lambda: not dark())
    time.sleep(0.4)
    page("hang")
    wait_for("the page says its last word", lambda: seen["done"] == step["id"])
    lock(True)
    wait_for("the phone is dark again", dark)
    time.sleep(0.5)
    phone.change(CALL, "State", RINGING)
    seen_open, ends, button = 0, time.monotonic() + 3, None
    while time.monotonic() < ends:
        seen_open += glass().getpixel((200, 200)) == (255, 255, 255)
        time.sleep(0.05)
    check("the open screen never shows while the page hangs", seen_open == 0)
    for color, method in ((ANSWER, "Accept"), (HANG_UP, "Hangup")):
        button = middle_of(color)
        check(f"a button for {method} is on the glass", button)
        if method == "Accept" and "KIOSK_PICTURE" in os.environ:
            glass().save(os.environ["KIOSK_PICTURE"])
        Finger().press(*button)
        if method == "Accept":
            Finger().press(*button)
        wait_for(f"a press on it tells the modem to {method}", lambda: phone.asked[-1:] == [method], pause=0.1)
        time.sleep(0.6)
    check("each press counts once", phone.asked == ["Accept", "Hangup"])


def main():
    phone = Phone()
    phone.change(CALL, "State", ENDED)
    threading.Thread(target=GLib.MainLoop().run, daemon=True).start()
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    listener.bind(str(RUNTIME / "chariox-ring.sock"))
    threading.Thread(target=ring_program, args=(listener,), daemon=True).start()
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 8099), Site)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    lock(False)
    guard = subprocess.Popen(
        [sys.executable, "-c", GUARD, str(LOCKDOWN)], stdout=LOG, stderr=LOG,
        env={**os.environ, "CHARIOX_LOCK_STATE_PATH": str(LOCK)})
    chromium = subprocess.Popen(
        ["chromium", "--ozone-platform=wayland", "--no-first-run", "--user-data-dir=/tmp/kiosk-ring",
         # As on the phone. phoc lets a full-screen window draw under any cover, a maximized one only under some.
         "--start-maximized", "--app=http://127.0.0.1:8099/"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        page("open")
        wait_for("the page is there", lambda: seen["done"] == step["id"], 40)
        wait_for("the screen controller is there", SCREEN.exists)
        time.sleep(1)
        lock_phone()
        wake_by_key(guard)
        told = sorted(call(phone, True) for _ in range(ROUNDS))
        title = sorted(call(phone, False) for _ in range(ROUNDS))
        print(f"drawn to told, ms: {[round(1000 * t) for t in told]}; by the title alone: {[round(1000 * t) for t in title]}", file=LOG)
        call_a_page_that_hangs(phone)
        check("the ring starts after the drawing and does not wait for the window title", 0 < told[0] and told[ROUNDS // 2] < TITLE_SECS)
    finally:
        chromium.terminate()
        guard.terminate()


main()
