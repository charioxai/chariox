# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Runs inside phoc (kiosk-ring-in-container.sh). A dark, locked phone is called: the page draws the ringing screen under the
cover and tells the kernel (here the test), and the ring program (here the test) must hear of the call when a person can see
it: not before, and without the 200 ms for which Chromium holds back a new window title. While the page hangs, the display
program's own picture answers and ends the call, and goes once the page draws again."""
import http.server
import io
import json
import os
import pathlib
import signal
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
PRESS_SOCKET = RUNTIME / "chariox-kiosk-press.sock"
LOCK = pathlib.Path("device-lock.json").resolve()
LOG = open("ring.log", "w", buffering=1)
RINGING, ACTIVE, ENDED = 3, 4, 7
OPEN_SCREEN, LOCK_SCREEN, RINGING_SCREEN, CALL_SCREEN = (255, 255, 255), (0x22, 0x33, 0x44), (0, 170, 0), (0, 0, 170)
OWN_PICTURE = tuple(map(int, json.loads((LOCKDOWN / "call-look.json").read_text())["ringing"]["ground"]["light"]["background"][4:-1].split(", ")))
KNOWN_CALL = {"id": "c1", "modem_call": "0", "name": "Anna Example", "number": "+358401234567", "card": "Incoming call", "answered_at_ms": None}
# Shorter than on a phone, so that a page without its lock screen does not keep the test waiting.
DARK_BY_SECS = 3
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
import kiosk_screen, signal, time
from gi.repository import Gtk
from kiosk_screen import ScreenGuard
kiosk_screen.DARK_WITHOUT_LOCK_SCREEN_SECS = float(sys.argv[2])
guard = ScreenGuard()
def power_key():
    for value in (1, 0):
        guard.controller.on_power_key(value, time.monotonic())
    return True
def press_green_or_red():
    # Answer, or Hang up once that one stands there.
    buttons = [child for child in guard._own_picture._box.get_children() if isinstance(child, Gtk.Button) and child.get_sensitive()]
    next(button for button in buttons if button.get_label() in ("Answer", "", None)).clicked()
    return True
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, power_key)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR2, press_green_or_red)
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
    document.title = "Chariox\u2061\u2062\u206b"
  },
  // As a page draws its lock screen while the display is off.
  black: async () => { document.body.style.background = "#000"; document.body.innerHTML = ""; document.title = "Chariox\u2061\u2062" },
  call: async () => {
    const id = "call-" + ++calls
    document.body.style.background = "#00a"
    document.body.innerHTML = `<button elementtiming="${id}">Hang up</button>`
    await shown(id)
    document.title = "Chariox\u2061\u2063"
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
                kernel_says({"drawn": "0"})
        elif self.path.startswith("/done?"):
            seen["done"] = int(self.path[6:])
        self.send_response(200)
        self.send_header("content-type", kind)
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, *_):
        pass


def kernel_says(word):
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as kernel:
        kernel.sendto(json.dumps(word).encode(), str(KIOSK_SOCKET))


def ring_program(listener):
    while True:
        call_id, at = listener.recv(64), time.monotonic()
        heard.append((at, call_id, green()))


def glass():
    """What a person sees; a display that is off gives no picture and is black."""
    picture = subprocess.run(["grim", "-t", "ppm", "-"], capture_output=True, timeout=10).stdout
    return Image.open(io.BytesIO(picture)).convert("RGB") if picture else Image.new("RGB", (201, 201))


def green():
    """Whether the glass shows the ringing screen now."""
    picture = subprocess.run(["grim", "-t", "ppm", "-"], capture_output=True, timeout=10).stdout
    return bool(picture) and Image.open(io.BytesIO(picture)).convert("RGB").getpixel((200, 200)) == (0, 170, 0)


def colours(secs):
    """What the glass shows from now on, one after the other."""
    seen_now, ends = [], time.monotonic() + secs
    while time.monotonic() < ends:
        colour = glass().getpixel((200, 200))
        if colour not in seen_now[-1:]:
            seen_now.append(colour)
        time.sleep(0.02)
    return seen_now


def goes(shows, before, after):
    """From one picture to the other with nothing else in between; the first look can already show the second."""
    return shows in ([before, after], [after])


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


def open_phone():
    page("open")
    wait_for("the page is done", lambda: seen["done"] == step["id"])
    lock(False)
    wait_for("the phone is open", lambda: not dark())
    time.sleep(0.4)


def call_a_page_that_hangs(phone, guard, presses):
    """The open screen never shows. The display program's own picture does, answers and ends the call, and goes with the page's."""
    open_phone()
    page("hang")
    wait_for("the page says its last word", lambda: seen["done"] == step["id"])
    lock(True)
    wait_for("the phone is dark again", dark)
    time.sleep(0.5)
    before = len(heard)
    phone.change(CALL, "State", RINGING)
    kernel_says({"calls": [KNOWN_CALL]})
    shows = colours(3)
    check(f"a page that hangs: no open screen, then the own picture: {shows}", OPEN_SCREEN not in shows and shows[-1] == OWN_PICTURE)
    check("the ring program hears once that the call is on the glass", [call_id for _at, call_id, _green in heard[before:]] == [KNOWN_CALL["modem_call"].encode()])
    guard.send_signal(signal.SIGUSR2)
    check("its Answer reaches the kernel", json.loads(presses.recv(1000)) == {"answer": "c1"})
    phone.change(CALL, "State", ACTIVE)
    kernel_says({"calls": [{**KNOWN_CALL, "card": None, "answered_at_ms": round(time.time() * 1000)}]})
    shows = colours(1.5)
    check(f"the answered call stays on it: {shows}", shows == [OWN_PICTURE])
    guard.send_signal(signal.SIGUSR2)
    check("its Hang up reaches the kernel", json.loads(presses.recv(1000)) == {"hang_up": "c1"})
    page("call")
    shows = colours(2)
    check(f"it goes once the page draws the call: {shows}", OPEN_SCREEN not in shows and shows[-1] == CALL_SCREEN)
    phone.change(CALL, "State", ENDED)
    kernel_says({"calls": []})


def the_clock_after_a_call_on_a_black_page(phone, guard):
    """The page hangs with the black lock screen of a dark display: the clock stays from the end of the call until the page is lit."""
    open_phone()
    lock_phone()
    page("black")
    wait_for("the page is black", lambda: seen["done"] == step["id"])
    time.sleep(0.5)
    phone.change(CALL, "State", RINGING)
    kernel_says({"calls": [KNOWN_CALL]})
    check("the call shows the own picture", colours(2)[-1] == OWN_PICTURE)
    phone.change(CALL, "State", ENDED)
    kernel_says({"calls": []})
    shows = colours(3)
    check(f"after the call it stays, now with the clock: {shows}", shows == [OWN_PICTURE])
    guard.send_signal(signal.SIGUSR1)
    wait_for("the Power key makes it dark", dark)
    time.sleep(0.5)
    guard.send_signal(signal.SIGUSR1)
    shows = colours(3)
    check(f"and brings the clock back: {shows}", set(shows) <= {(0, 0, 0), OWN_PICTURE} and shows[-1] == OWN_PICTURE)
    page("lock")
    shows = colours(3)
    check(f"the page's lock screen takes over without black: {shows}", shows == [OWN_PICTURE, LOCK_SCREEN])


def a_call_before_the_phone_was_ever_dark(phone, guard, presses):
    """The display program has just started on a lit lock screen: its window is shown for the first time, with the own picture."""
    phone.change(CALL, "State", RINGING)
    kernel_says({"calls": [KNOWN_CALL]})
    shows = colours(2)
    check(f"the first cover of all is the own picture: {shows}", shows[0] == LOCK_SCREEN and shows[-1] == OWN_PICTURE)
    guard.send_signal(signal.SIGUSR2)
    check("its Answer reaches the kernel", json.loads(presses.recv(1000)) == {"answer": "c1"})
    phone.change(CALL, "State", ENDED)
    kernel_says({"calls": []})


def a_call_on_a_lit_page(phone, guard, presses, resting, before):
    """The page is on the glass, locked or open, and hangs then: a call gets its buttons all the same, and a page that answers is never covered."""
    tell = lambda state, told: (phone.change(CALL, "State", state), kernel_says({"calls": told}))
    seen.update(kernel_tells=True)
    kernel_says({"calls": []})
    for what, silent_for in (("answers", 0.2), ("hangs for a moment", 0.7)):
        tell(RINGING, [KNOWN_CALL])
        time.sleep(silent_for)
        page("ring")
        shows = colours(2.5)
        check(f"a page that {what} goes from its {resting} screen to its call: {shows}", goes(shows, before, RINGING_SCREEN))
        page(resting)
        wait_for(f"the {resting} screen is back", lambda: glass().getpixel((200, 200)) == before)
        tell(ENDED, [])
    time.sleep(0.5)
    tell(RINGING, [{**KNOWN_CALL, "card": None}])
    shows = colours(2)
    check(f"a call that waits for nobody covers nothing: {shows}", shows == [before])
    tell(ENDED, [])
    time.sleep(0.5)
    for action in ("answer", "decline"):
        tell(RINGING, [KNOWN_CALL])
        shows = colours(2)
        check(f"a page that hangs: the {resting} screen, then the own picture: {shows}", shows == [before, OWN_PICTURE])
        if action == "answer":
            guard.send_signal(signal.SIGUSR2)
            check("its Answer reaches the kernel", json.loads(presses.recv(1000)) == {"answer": "c1"})
            tell(ACTIVE, [{**KNOWN_CALL, "card": None, "answered_at_ms": round(time.time() * 1000)}])
            shows = colours(1.5)
            check(f"the answered call stays on it: {shows}", shows == [OWN_PICTURE])
            guard.send_signal(signal.SIGUSR1)
            wait_for("the Power key makes it dark", dark)
            time.sleep(0.5)
            guard.send_signal(signal.SIGUSR1)
            shows = colours(3)
            check(f"and brings the answered call back: {shows}", set(shows) <= {(0, 0, 0), OWN_PICTURE} and shows[-1] == OWN_PICTURE)
            guard.send_signal(signal.SIGUSR2)
            check("its Hang up reaches the kernel", json.loads(presses.recv(1000)) == {"hang_up": "c1"})
        tell(ENDED, [])
        shows = colours(1.5)
        check(f"then the {resting} screen again: {shows}", goes(shows, OWN_PICTURE, before))


def wake_before_the_lock_screen_is_drawn(guard):
    """A page that is still loading at the lock draws its lock screen only when the phone is awake again, under the own picture."""
    for told_late in (False, True):
        open_phone()
        lock(True)
        wait_for("the phone goes dark without a lock screen too", dark)
        time.sleep(0.5)
        if not told_late:
            page("lock")
            time.sleep(0.5)
        guard.send_signal(signal.SIGUSR1)
        if told_late:
            shows = colours(3)
            check(f"no lock screen yet: the own picture: {shows}", OPEN_SCREEN not in shows and shows[-1] == OWN_PICTURE)
            page("lock")
        shows = colours(3)
        check(f"the lock screen comes: {shows}", OPEN_SCREEN not in shows and shows[-1] == LOCK_SCREEN)


def wake_while_the_page_starts(guard, start_page, chromium):
    """The page program was started again on the locked phone, and the Power key comes at any moment of that."""
    for secs in (0.2, 1, 2, 3.5):
        guard.send_signal(signal.SIGUSR1)
        wait_for("the phone is dark", dark)
        chromium.terminate()
        chromium.wait(10)
        page("lock")
        chromium = start_page()
        time.sleep(secs)
        guard.send_signal(signal.SIGUSR1)
        wait_for("the new page draws its lock screen", lambda: seen["done"] == step["id"], 20)
        time.sleep(0.6)
        shows = colours(1)
        check(f"Power {secs} s after the start of the page: the lock screen: {shows}", shows == [LOCK_SCREEN])
    return chromium


def main():
    phone = Phone()
    phone.change(CALL, "State", ENDED)
    threading.Thread(target=GLib.MainLoop().run, daemon=True).start()
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    listener.bind(str(RUNTIME / "chariox-ring.sock"))
    threading.Thread(target=ring_program, args=(listener,), daemon=True).start()
    presses = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    presses.settimeout(5)
    presses.bind(str(PRESS_SOCKET))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 8099), Site)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    lock(True)
    start_guard = lambda: subprocess.Popen(
        [sys.executable, "-c", GUARD, str(LOCKDOWN), str(DARK_BY_SECS)], stdout=LOG, stderr=LOG,
        env={**os.environ, "CHARIOX_LOCK_STATE_PATH": str(LOCK)})
    start_page = lambda: subprocess.Popen(
        ["chromium", "--ozone-platform=wayland", "--no-first-run", "--user-data-dir=/tmp/kiosk-ring",
         # As on the phone. phoc lets a full-screen window draw under any cover, a maximized one only under some.
         "--start-maximized", "--app=http://127.0.0.1:8099/"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    chromium, guard = start_page(), None
    try:
        page("lock")
        wait_for("the page is there", lambda: seen["done"] == step["id"], 40)
        guard = start_guard()
        check("it asks the kernel for the calls", json.loads(presses.recv(1000)) == "started")
        wait_for("the screen controller is there", SCREEN.exists)
        time.sleep(1)
        a_call_before_the_phone_was_ever_dark(phone, guard, presses)
        open_phone()
        lock_phone()
        wake_by_key(guard)
        told = sorted(call(phone, True) for _ in range(ROUNDS))
        title = sorted(call(phone, False) for _ in range(ROUNDS))
        print(f"drawn to told, ms: {[round(1000 * t) for t in told]}; by the title alone: {[round(1000 * t) for t in title]}", file=LOG)
        call_a_page_that_hangs(phone, guard, presses)
        the_clock_after_a_call_on_a_black_page(phone, guard)
        a_call_on_a_lit_page(phone, guard, presses, "lock", LOCK_SCREEN)
        open_phone()
        a_call_on_a_lit_page(phone, guard, presses, "open", OPEN_SCREEN)
        wake_before_the_lock_screen_is_drawn(guard)
        chromium = wake_while_the_page_starts(guard, start_page, chromium)
        check("the ring starts after the drawing and does not wait for the window title", 0 < told[0] and told[ROUNDS // 2] < TITLE_SECS)
    finally:
        chromium.terminate()
        if guard:
            guard.terminate()


main()
