# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Runs inside phoc (kiosk-use-in-container.sh). Reads what kiosk_screen.py tells the kernel about the screen's use
while Chromium shows a page: input anywhere, a silent animation, videos, and a browser that crashes."""
import http.server
import json
import os
import pathlib
import signal
import struct
import subprocess
import sys
import threading
import time

LOCKDOWN = pathlib.Path(__file__).resolve().parents[1] / "bundle/lockdown"
sys.path.insert(0, str(LOCKDOWN))
sys.path.insert(0, "/owned")
import kiosk_screen as ks
from owned_process_signals import OwnedProcesses

STATE = pathlib.Path(os.environ["XDG_RUNTIME_DIR"]) / "chariox-kiosk-screen.json"
LOG = open("use.log", "w", buffering=1)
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
PAGE = """<!doctype html><body style="margin:0"><canvas id=c width=320 height=180></canvas><div id=h></div>
<iframe src="http://127.0.0.2:8099/frame" style="width:300px;height:200px;border:0"></iframe><script>
const paint = c.getContext("2d"); let hue = 0
setInterval(() => { paint.fillStyle = `hsl(${hue += 7} 90% 50%)`; paint.fillRect(0, 0, 320, 180) }, 40)
let wake
const video = async setup => {
  const v = document.createElement("video"); v.muted = true; v.style.width = "320px"
  v.srcObject = c.captureStream(25); setup?.(v); h.replaceChildren(v); await v.play()
}
const run = {
  video: () => video(),
  // What the mirror does with the picture of a page's canvas (browser-mirror2-region-surface.ts).
  picture: () => video(v => v.addEventListener("playing", () => v.dispatchEvent(new Event("pause")))),
  pause: () => h.firstChild.pause(),
  wake: async () => { wake = await navigator.wakeLock.request("screen") },
  sleep: () => wake.release(),
}
;(async () => { let done = 0; for (;;) {
  const { id, name } = await (await fetch("/next")).json()
  if (id > done) { done = id; let said = "ok"; try { await run[name]() } catch (e) { said = String(e) }
    await fetch(`/done?${id}&${encodeURIComponent(said)}`) }
  await new Promise(r => setTimeout(r, 100))
} })()
</script>"""
step = {"id": 0, "name": ""}
owned_signals = OwnedProcesses()
answers = {}


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body, kind = PAGE, "text/html"
        if self.path == "/next":
            body, kind = json.dumps(step), "application/json"
        elif self.path == "/frame":
            body = "<!doctype html><body style='background:#ddd'>another site</body>"
        elif self.path.startswith("/done?"):
            number, said = self.path[6:].split("&", 1)
            answers[int(number)] = said
        self.send_response(200)
        self.send_header("content-type", kind)
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, *_):
        pass


class Pointer(ks.WaylandClient):
    """A pointer of the test: phoc reports it like a finger, and headless phoc has no touchscreen."""

    def __init__(self):
        super().__init__()
        registry_id, offered = self._connect()
        name = "zwlr_virtual_pointer_manager_v1"
        manager = self._bind(registry_id, offered[name][0][0], name, 1)
        self._pointer = self._alloc_id()
        self._send(ks._wl_message(manager, 0, struct.pack("=II", 0, self._pointer)))
        self._roundtrip()

    def click(self, x, y):
        now = int(time.monotonic() * 1000) & 0xFFFFFFFF
        self._send(ks._wl_message(self._pointer, 1, struct.pack("=IIIII", now, x, y, 1280, 720)))
        for pressed in (1, 0):
            self._send(ks._wl_message(self._pointer, 2, struct.pack("=III", now, 0x110, pressed)))
        self._send(ks._wl_message(self._pointer, 4))
        self._roundtrip()


def state():
    try:
        return json.loads(STATE.read_text())
    except (OSError, ValueError):
        return {}


def check(what, passed):
    print("PASS" if passed else "FAIL", what, "" if passed else state(), file=LOG)
    if not passed:
        raise SystemExit(1)


def becomes(in_use, secs=6):
    end = time.monotonic() + secs
    while state().get("in_use") is not in_use:
        if time.monotonic() > end:
            return False
        time.sleep(0.05)
    return True


def stays(in_use, secs=3):
    end = time.monotonic() + secs
    while time.monotonic() < end:
        if state().get("in_use") is not in_use:
            return False
        time.sleep(0.05)
    return True


def page(name):
    number = step["id"] + 1
    step.update(id=number, name=name)
    end = time.monotonic() + 10
    while number not in answers and time.monotonic() < end:
        time.sleep(0.05)
    check(f"page did {name}: {answers.get(number)}", answers.get(number) == "ok")


def browser():
    step.update(id=step["id"] + 1, name="none")
    chromium = subprocess.Popen(
        ["chromium", "--ozone-platform=wayland", "--no-first-run", "--kiosk", "--user-data-dir=/tmp/kiosk-use",
         "--autoplay-policy=no-user-gesture-required", "http://127.0.0.1:8099/"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    return chromium, owned_signals.record(chromium.pid, fresh_launch=True)


def renderers(chromium):
    found = []
    for entry in pathlib.Path("/proc").glob("[0-9]*"):
        try:
            if os.getpgid(int(entry.name)) == chromium.pid and b"--type=renderer" in (entry / "cmdline").read_bytes():
                found.append(int(entry.name))
        except OSError:
            pass
    return found


def main():
    guard = subprocess.Popen([sys.executable, "-c", GUARD, str(LOCKDOWN)], stdout=LOG, stderr=LOG)
    server = http.server.ThreadingHTTPServer(("", 8099), Site)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    check("the screen controller says when nobody uses the screen", becomes(False, 10))
    check("its file names its process", state()["pid"] == guard.pid)
    chromium, launch = browser()
    try:
        page("picture")
        check("a silent animation is no use, also drawn through a video element", becomes(False) and stays(False))
        pointer = Pointer()
        time.sleep(1.5)
        for what, x, y in (("the page", 100, 60), ("another site's frame in it", 100, 500)):
            uses = state()["uses"]
            pointer.click(x, y)
            check(f"a touch in {what} is a use", becomes(True, 1) and state()["uses"] == uses + 1)
            check("which ends by itself", becomes(False))
        uses = state()["uses"]
        subprocess.run(["wtype", "a"], check=True)
        check("a key is a use", becomes(True, 1) and state()["uses"] == uses + 1 and becomes(False))
        check("the file holds nothing else", set(state()) == {"screen_blanked", "pid", "in_use", "uses"})
        page("video")
        check("a playing video is use", becomes(True) and stays(True))
        page("pause")
        check("a paused one is not", becomes(False) and stays(False))
        page("wake")
        check("a page that keeps the screen on is use", becomes(True) and stays(True))
        page("sleep")
        check("until it lets go", becomes(False))
        page("video")
        check("the video plays again", becomes(True))
        for pid in renderers(chromium):
            os.kill(pid, signal.SIGKILL)
        check("a page that crashes holds nothing", becomes(False))
        owned_signals.group(launch, signal.SIGTERM)
        chromium.wait(10)
        chromium, launch = browser()
        page("video")
        check("the new browser's video plays", becomes(True) and stays(True))
        owned_signals.group(launch, signal.SIGKILL)
        check("a browser that crashes holds nothing", becomes(False))
    finally:
        if chromium.poll() is None:
            owned_signals.group(launch, signal.SIGKILL)
        guard.terminate()


try:
    main()
except Exception as error:
    print("FAIL", repr(error), file=LOG)
    raise
