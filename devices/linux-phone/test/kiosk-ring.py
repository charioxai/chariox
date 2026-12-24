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
import socket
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

RUNTIME = pathlib.Path(os.environ["XDG_RUNTIME_DIR"])
SCREEN = RUNTIME / "chariox-kiosk-screen.json"
KIOSK_SOCKET = RUNTIME / "chariox-kiosk-screen.sock"
LOCK = pathlib.Path("device-lock.json").resolve()
LOG = open("ring.log", "w", buffering=1)
RINGING, ENDED = 3, 7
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
guard = ScreenGuard()
GLib.MainLoop().run()
"""
PAGE = """<!doctype html><title>Chariox\u2061</title><body style="margin:0;background:#fff"><script>
let calls = 0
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
  open: async () => { document.body.style.background = "#fff"; document.body.innerHTML = ""; document.title = "Chariox\u2061" },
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
        # Pictures without a pause keep the compositor so busy that the cover goes seconds late.
        wait_for("the title alone lifts the cover too", green, pause=0.1)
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
    lock(True)
    wait_for("the phone is dark again", dark)
    time.sleep(0.5)
    return took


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
        ["chromium", "--ozone-platform=wayland", "--no-first-run", "--kiosk", "--user-data-dir=/tmp/kiosk-ring",
         "http://127.0.0.1:8099/"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        page("open")
        wait_for("the page is there", lambda: seen["done"] == step["id"], 40)
        wait_for("the screen controller is there", SCREEN.exists)
        time.sleep(1)
        lock(True)
        wait_for("the locked phone is dark", dark)
        time.sleep(0.5)
        told = sorted(call(phone, True) for _ in range(ROUNDS))
        title = sorted(call(phone, False) for _ in range(ROUNDS))
        print(f"drawn to told, ms: {[round(1000 * t) for t in told]}; by the title alone: {[round(1000 * t) for t in title]}", file=LOG)
        check("the ring starts after the drawing and does not wait for the window title", 0 < told[0] and told[ROUNDS // 2] < TITLE_SECS)
    finally:
        chromium.terminate()
        guard.terminate()


main()
