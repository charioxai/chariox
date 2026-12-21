#!/usr/bin/env python3
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Verify kiosk-osk-gate against real phoc, squeekboard, and Chromium."""
import http.server
import subprocess
import threading
import time
from PIL import Image

HTML = {
    "/ext": (
        "<!doctype html><title>Sign in</title>"
        "<style>html,body{margin:0;background:#fff}</style>"
        "<input autofocus><script>setTimeout(()=>location.href='/app',2500)</script>"
    ),
    "/app": (
        "<!doctype html><title>Chariox\u2060</title>"
        "<style>html,body{margin:0;background:#fff}</style>"
        "<input autofocus><script>setTimeout(()=>location.href='/ext2',2500)</script>"
    ),
    "/ext2": (
        "<!doctype html><title>WorkOS Sign in</title>"
        "<style>html,body{margin:0;background:#fff}</style>"
        "<input autofocus>"
    ),
}


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = HTML.get(self.path, HTML["/ext2"]).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args: object) -> None:
        pass


def main() -> None:
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 18448), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    gate = subprocess.Popen(["/usr/local/libexec/chariox/kiosk-osk-gate"])
    time.sleep(0.5)
    cr = subprocess.Popen(
        [
            "chromium",
            "--app=http://127.0.0.1:18448/ext",
            "--start-maximized",
            "--ozone-platform=wayland",
            "--enable-wayland-ime",
            "--wayland-text-input-version=3",
            "--no-first-run",
            "--password-store=basic",
            "--user-data-dir=/tmp/cr-osk-gate",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        for label, wait, want_open in (("ext", 2.2, True), ("app", 2.6, False), ("ext2", 2.6, True)):
            time.sleep(wait)
            shot = f"/tmp/osk-gate-{label}.png"
            subprocess.run(["grim", shot], check=True)
            img = Image.open(shot)
            w, h = img.size
            top = img.getpixel((w // 2, 100))
            bot = img.getpixel((w // 2, h - 4))
            assert top == (255, 255, 255), (label, top)
            is_open = bot != (255, 255, 255)
            assert is_open is want_open, (label, "expected", want_open, "got", is_open, bot)
            print(f"PASS {label}: squeekboard_open={is_open} bot={bot}", flush=True)
    finally:
        cr.terminate()
        cr.wait(timeout=5)
        gate.terminate()
        gate.wait(timeout=5)


if __name__ == "__main__":
    main()
