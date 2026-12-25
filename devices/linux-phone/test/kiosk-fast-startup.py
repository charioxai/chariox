# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise default zero-AT-SPI kiosk startup and loopback-first bootstrap (Backlog §2)."""
import base64
import hashlib
import http.client
import io
import json
import os
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit


ONEPLUS6_DIR = Path(__file__).resolve().parents[1]
LOCKDOWN_DIR = ONEPLUS6_DIR / "bundle/lockdown"


def wait_for(predicate, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.15)
    raise AssertionError(predicate.__name__)


def screen():
    from PIL import Image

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


def _extract_app_url_func(tmp_dir: Path) -> Path:
    script = (LOCKDOWN_DIR / "kiosk-session").read_text(encoding="utf-8")
    lines = script.splitlines()
    captured = []
    inside = False
    for line in lines:
        if line.startswith("app_url() {"):
            inside = True
        if inside:
            captured.append(line)
            if line == "}":
                break
    assert captured, "app_url() not found in kiosk-session"
    out = tmp_dir / "app-url.sh"
    out.write_text("\n".join(captured) + "\n", encoding="utf-8")
    return out


def _run_kiosk_session_app_url(
    app_url_sh: Path,
    home_dir: Path,
    base_url: str,
    *,
    at_spi: str | None = None,
    local_bootstrap: str | None = None,
) -> str:
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(home_dir),
        "CHARIOX_KIOSK_URL": base_url,
        "CHARIOX_KIOSK_BOOTSTRAP_PY": str(LOCKDOWN_DIR / "kiosk_bootstrap.py"),
    }
    if at_spi is not None:
        env["CHARIOX_KIOSK_AT_SPI"] = at_spi
    if local_bootstrap is not None:
        env["CHARIOX_KIOSK_LOCAL_BOOTSTRAP"] = local_bootstrap
    proc = subprocess.run(
        ["/bin/sh", "-c", f'. "{app_url_sh}"; app_url'],
        env=env,
        capture_output=True,
        text=True,
        check=True,
    )
    return proc.stdout


class _MockLoopbackKernelServer:
    """Real loopback HTTP + WebSocket upgrade server mimicking on-device kernel bootstrap."""

    WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

    def __init__(self, *, options_status: int = 204, machine_id: str = "kernel-0123abcd", delay_secs: float = 0.0):
        self.options_status = options_status
        self.machine_id = machine_id
        self.delay_secs = delay_secs
        self.requests: list[dict] = []
        self.ws_upgrades: list[str] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_args):
                pass

            def _record(self, method: str):
                outer.requests.append({
                    "method": method,
                    "path": self.path,
                    "headers": {k.lower(): v for k, v in self.headers.items()},
                })

            def do_OPTIONS(self):
                self._record("OPTIONS")
                if outer.delay_secs > 0:
                    time.sleep(outer.delay_secs)
                self.send_response(outer.options_status)
                self.send_header("Content-Length", "0")
                self.send_header("Connection", "close")
                self.end_headers()

            def do_POST(self):
                self._record("POST")
                length = int(self.headers.get("Content-Length") or "0")
                raw = self.rfile.read(length) if length > 0 else b"{}"
                req = json.loads(raw.decode("utf-8"))
                if self.path != "/v1/kiosk/bootstrap" or req.get("targetDaemonId") != outer.machine_id:
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    return
                port = outer.server.server_address[1]
                payload = json.dumps({
                    "relayUrl": f"ws://127.0.0.1:{port}/v1/browser",
                    "relayToken": "loopback-ephemeral-test-token",
                    "relayTokenExpiresAt": "2099-01-01T00:00:00Z",
                    "target": {
                        "kernelRef": outer.machine_id,
                        "daemonId": outer.machine_id,
                        "name": "OnePlus 6",
                        "status": "ONLINE",
                    },
                }).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(payload)

            def do_GET(self):
                self._record("GET")
                if self.path == "/v1/browser" and (self.headers.get("Upgrade") or "").lower() == "websocket":
                    key = self.headers.get("Sec-WebSocket-Key", "")
                    accept = base64.b64encode(
                        hashlib.sha1((key + outer.WS_GUID).encode("ascii")).digest()
                    ).decode("ascii")
                    outer.ws_upgrades.append(self.path)
                    self.send_response(101, "Switching Protocols")
                    self.send_header("Upgrade", "websocket")
                    self.send_header("Connection", "Upgrade")
                    self.send_header("Sec-WebSocket-Accept", accept)
                    self.end_headers()
                    return
                self.send_response(404)
                self.send_header("Content-Length", "0")
                self.send_header("Connection", "close")
                self.end_headers()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.bootstrap_url = f"http://127.0.0.1:{self.port}/v1/kiosk/bootstrap"
        self._thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self._thread.start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self._thread.join(timeout=2)


class KioskLoopbackBootstrapTests(unittest.TestCase):
    """Offline unit + real loopback HTTP/WS integration tests for Backlog §2 OSS half."""

    @classmethod
    def setUpClass(cls):
        sys.dont_write_bytecode = True
        if str(LOCKDOWN_DIR) not in sys.path:
            sys.path.insert(0, str(LOCKDOWN_DIR))
        import kiosk_bootstrap as kb

        cls.kb = kb

    def test_parse_loopback_bootstrap_url_accepts_loopback_and_rejects_external_or_creds(self):
        kb = self.kb
        self.assertEqual(
            kb.parse_loopback_bootstrap_url("http://127.0.0.1:43118"),
            "http://127.0.0.1:43118/v1/kiosk/bootstrap",
        )
        self.assertEqual(
            kb.parse_loopback_bootstrap_url("http://127.0.0.1:43119/"),
            "http://127.0.0.1:43119/v1/kiosk/bootstrap",
        )
        self.assertEqual(
            kb.parse_loopback_bootstrap_url("https://localhost:43118/custom#frag"),
            "https://localhost:43118/custom",
        )
        self.assertEqual(
            kb.parse_loopback_bootstrap_url("http://[::1]:43118/v1/kiosk/bootstrap"),
            "http://[::1]:43118/v1/kiosk/bootstrap",
        )
        for bad in (
            "",
            "   ",
            "ws://127.0.0.1:43118/v1/kiosk/bootstrap",
            "wss://127.0.0.1:43118/v1/kiosk/bootstrap",
            "file:///etc/passwd",
            "http://0.0.0.0:43118/v1/kiosk/bootstrap",
            "http://192.168.1.10:43118/v1/kiosk/bootstrap",
            "https://app.example.test/v1/kiosk/bootstrap",
            "http://user:pass@127.0.0.1:43118/v1/kiosk/bootstrap",
            "http://user@localhost:43118/v1/kiosk/bootstrap",
            "http://127.0.0.1:99999/v1/kiosk/bootstrap",
            "http://127.0.0.1:43118/v1/kiosk/bootstrap\nX-Injected: 1",
        ):
            self.assertIsNone(kb.parse_loopback_bootstrap_url(bad), f"should reject {bad!r}")

    def test_kiosk_session_app_url_wires_machine_and_loopback_cleanly(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            app_url_sh = _extract_app_url_func(tmp_path)
            home = tmp_path / "home"
            active = home / ".chariox/kernels/active"
            active.mkdir(parents=True)

            # 0 kernels -> untouched URL
            self.assertEqual(
                _run_kiosk_session_app_url(app_url_sh, home, "https://a.test/?kiosk=1#x"),
                "https://a.test/?kiosk=1#x",
            )

            # 1 empty kernel file (legacy/container fixtures) -> unchanged exact URL
            k1 = active / "kernel-0123abcd.json"
            k1.write_text("", encoding="utf-8")
            self.assertEqual(
                _run_kiosk_session_app_url(app_url_sh, home, "https://a.test/?kiosk=1&top_inset=32#x"),
                "https://a.test/?kiosk=1&top_inset=32&machine=kernel-0123abcd#x",
            )

            # 1 kernel record on default 127.0.0.1:43118 -> keeps clean default URL (Cloud defaults to 43118)
            k1.write_text(json.dumps({"host": "127.0.0.1", "port": 43118}), encoding="utf-8")
            self.assertEqual(
                _run_kiosk_session_app_url(app_url_sh, home, "https://a.test/?kiosk=1#x"),
                "https://a.test/?kiosk=1&machine=kernel-0123abcd#x",
            )

            # 1 kernel record on custom loopback port -> wires local_bootstrap before #fragment
            k1.write_text(json.dumps({"host": "127.0.0.1", "port": 43119}), encoding="utf-8")
            got = _run_kiosk_session_app_url(app_url_sh, home, "https://a.test/?kiosk=1&top_inset=32#x")
            parsed = urlsplit(got)
            qs = parse_qs(parsed.query)
            self.assertEqual(parsed.fragment, "x")
            self.assertEqual(qs["kiosk"], ["1"])
            self.assertEqual(qs["top_inset"], ["32"])
            self.assertEqual(qs["machine"], ["kernel-0123abcd"])
            self.assertEqual(qs["local_bootstrap"], ["http://127.0.0.1:43119/v1/kiosk/bootstrap"])

            # Non-loopback host in kernel record is refused (never leaks non-loopback local_bootstrap)
            k1.write_text(json.dumps({"host": "192.168.1.5", "port": 43119}), encoding="utf-8")
            self.assertEqual(
                _run_kiosk_session_app_url(app_url_sh, home, "https://a.test/?kiosk=1#x"),
                "https://a.test/?kiosk=1&machine=kernel-0123abcd#x",
            )

            # Explicit CHARIOX_KIOSK_LOCAL_BOOTSTRAP override (valid loopback) -> wired before #fragment
            got_env = _run_kiosk_session_app_url(
                app_url_sh,
                home,
                "https://a.test/?kiosk=1#x",
                at_spi="1",
                local_bootstrap="http://[::1]:44120/",
            )
            parsed_env = urlsplit(got_env)
            qs_env = parse_qs(parsed_env.query)
            self.assertEqual(parsed_env.fragment, "x")
            self.assertEqual(qs_env["local_wifi"], ["1"])
            self.assertEqual(qs_env["local_bootstrap"], ["http://[::1]:44120/v1/kiosk/bootstrap"])

            # Explicit CHARIOX_KIOSK_LOCAL_BOOTSTRAP with external host -> ignored safely
            got_bad = _run_kiosk_session_app_url(
                app_url_sh,
                home,
                "https://a.test/?kiosk=1#x",
                local_bootstrap="https://evil.example/v1/kiosk/bootstrap",
            )
            self.assertNotIn("local_bootstrap", got_bad)

            # 2 kernels -> refuses to guess machine or local_bootstrap
            (active / "kernel-4567ef01.json").write_text("", encoding="utf-8")
            self.assertEqual(
                _run_kiosk_session_app_url(
                    app_url_sh,
                    home,
                    "https://a.test/?kiosk=1",
                    local_bootstrap="http://127.0.0.1:43119/v1/kiosk/bootstrap",
                ),
                "https://a.test/?kiosk=1",
            )

    def test_lockdown_sh_validates_local_bootstrap_flag_and_app_url_param(self):
        lockdown_sh = ONEPLUS6_DIR / "lockdown.sh"
        # Invalid --local-bootstrap rejected with exit 2 (before root check!)
        for bad in (
            "https://evil.example/v1/kiosk/bootstrap",
            "ws://127.0.0.1:43118/v1/kiosk/bootstrap",
            "http://user:pass@127.0.0.1:43118/v1/kiosk/bootstrap",
        ):
            proc = subprocess.run(
                [
                    "bash",
                    str(lockdown_sh),
                    "--profile",
                    "product",
                    "--user",
                    "mobian",
                    "--app-url",
                    "https://app.example.test",
                    "--local-bootstrap",
                    bad,
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(proc.returncode, 2, (bad, proc.stdout, proc.stderr))
            self.assertIn("--local-bootstrap", proc.stderr)

        # Invalid local_bootstrap embedded in --app-url also rejected with exit 2
        proc_bad_app = subprocess.run(
            [
                "bash",
                str(lockdown_sh),
                "--profile",
                "product",
                "--user",
                "mobian",
                "--app-url",
                "https://app.example.test/?local_bootstrap=http://192.168.1.9:43118/v1/kiosk/bootstrap",
                "--dry-run",
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc_bad_app.returncode, 2, (proc_bad_app.stdout, proc_bad_app.stderr))
        self.assertIn("local_bootstrap", proc_bad_app.stderr)

    def test_fast_loopback_bootstrap_ready_and_websocket_upgrade_without_cloud(self):
        kb = self.kb
        server = _MockLoopbackKernelServer(options_status=204, machine_id="kernel-0123abcd")
        self.addCleanup(server.close)

        launch_url = (
            f"https://app.example.test/terminal?kiosk=1&machine=kernel-0123abcd"
            f"&local_bootstrap={server.bootstrap_url}#start"
        )
        target = kb.resolve_loopback_target(launch_url)
        self.assertEqual(target, ("kernel-0123abcd", server.bootstrap_url))

        coord = kb.LoopbackBootstrapCoordinator(target, timeout_secs=0.8, cooldown_secs=30.0)
        t0 = time.monotonic()
        state = None
        while time.monotonic() - t0 < 2.0:
            state = coord.poll_ready(time.monotonic())
            if state is not None:
                break
            time.sleep(0.02)
        elapsed = time.monotonic() - t0
        self.assertTrue(state, "loopback coordinator should report ready when local kernel responds")
        self.assertLess(elapsed, 0.8, f"loopback bootstrap took too long: {elapsed:.3f}s")
        self.assertEqual(server.requests[0]["method"], "OPTIONS")
        self.assertEqual(server.requests[0]["path"], "/v1/kiosk/bootstrap")
        self.assertNotIn("authorization", server.requests[0]["headers"])
        self.assertNotIn("cookie", server.requests[0]["headers"])

        # Exercise the exact POST /v1/kiosk/bootstrap -> ws://127.0.0.1:<port>/v1/browser contract
        conn = http.client.HTTPConnection("127.0.0.1", server.port, timeout=1.0)
        self.addCleanup(conn.close)
        body = json.dumps({"targetDaemonId": "kernel-0123abcd", "publicKeyThumbprint": "thumb-test"})
        conn.request("POST", "/v1/kiosk/bootstrap", body=body, headers={"Content-Type": "application/json"})
        resp = conn.getresponse()
        self.assertEqual(resp.status, 200)
        grant = json.loads(resp.read().decode("utf-8"))
        ws_url = urlsplit(grant["relayUrl"])
        self.assertEqual(ws_url.scheme, "ws")
        self.assertEqual(ws_url.hostname, "127.0.0.1")
        self.assertEqual(grant["target"]["daemonId"], "kernel-0123abcd")

        # Verify real loopback WebSocket upgrade handshake succeeds directly on loopback
        ws_sock = socket.create_connection(("127.0.0.1", ws_url.port), timeout=1.0)
        self.addCleanup(ws_sock.close)
        ws_key = base64.b64encode(b"0123456789abcdef").decode("ascii")
        handshake = (
            f"GET {ws_url.path} HTTP/1.1\r\n"
            f"Host: 127.0.0.1:{ws_url.port}\r\n"
            f"Upgrade: websocket\r\n"
            f"Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {ws_key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n\r\n"
        ).encode("ascii")
        ws_sock.sendall(handshake)
        upgrade_resp = ws_sock.recv(1024).decode("ascii", errors="replace")
        self.assertTrue(upgrade_resp.startswith("HTTP/1.1 101"), upgrade_resp)
        self.assertEqual(server.ws_upgrades, ["/v1/browser"])

    def test_post_only_loopback_endpoint_405_still_counts_as_ready(self):
        kb = self.kb
        server = _MockLoopbackKernelServer(options_status=405, machine_id="kernel-0123abcd")
        self.addCleanup(server.close)
        self.assertTrue(kb.probe_loopback_readiness(server.bootstrap_url, "kernel-0123abcd", timeout_secs=0.8))

    def test_degraded_network_and_unavailable_loopback_fallback_to_cloud(self):
        kb = self.kb
        now = [100.0]

        # 1. Closed loopback port -> fails fast, enters cooldown, falls back to Cloud immediately
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.bind(("127.0.0.1", 0))
        unused_port = sock.getsockname()[1]
        sock.close()
        dead_url = f"http://127.0.0.1:{unused_port}/v1/kiosk/bootstrap"
        coord = kb.LoopbackBootstrapCoordinator(
            ("kernel-0123abcd", dead_url),
            timeout_secs=0.5,
            cooldown_secs=30.0,
        )
        t0 = time.monotonic()
        state = None
        while time.monotonic() - t0 < 2.0:
            state = coord.poll_ready(now[0])
            if state is not None:
                break
            time.sleep(0.01)
        self.assertFalse(state)
        self.assertLess(time.monotonic() - t0, 0.5)
        # During cooldown, subsequent calls return False synchronously without re-probing
        self.assertFalse(coord.poll_ready(now[0] + 10.0))

        # 2. HTTP 503 or 404 on loopback -> not ready (falls back to Cloud)
        for status in (404, 503):
            srv = _MockLoopbackKernelServer(options_status=status)
            self.addCleanup(srv.close)
            self.assertFalse(kb.probe_loopback_readiness(srv.bootstrap_url, "kernel-0123abcd", timeout_secs=0.5))

        # 3. Hung loopback socket -> bounded by timeout_secs, never stalls
        slow_srv = _MockLoopbackKernelServer(options_status=204, delay_secs=1.0)
        self.addCleanup(slow_srv.close)
        t1 = time.monotonic()
        self.assertFalse(kb.probe_loopback_readiness(slow_srv.bootstrap_url, "kernel-0123abcd", timeout_secs=0.15))
        self.assertLess(time.monotonic() - t1, 0.6)

        # 4. Loopback launch failure (e.g. cold Chromium cache + offline Cloud -> chrome-error)
        #    enters cooldown so kiosk-start falls back to Cloud probe; reset() clears cooldown on Retry.
        ok_srv = _MockLoopbackKernelServer(options_status=204)
        self.addCleanup(ok_srv.close)
        coord2 = kb.LoopbackBootstrapCoordinator(
            ("kernel-0123abcd", ok_srv.bootstrap_url),
            timeout_secs=0.5,
            cooldown_secs=30.0,
        )
        coord2.note_browser_launch_failed(200.0)
        self.assertFalse(coord2.poll_ready(205.0))
        coord2.reset()
        t2 = time.monotonic()
        res = None
        while time.monotonic() - t2 < 2.0:
            res = coord2.poll_ready(205.0)
            if res is not None:
                break
            time.sleep(0.01)
        self.assertTrue(res)

    def test_resolve_loopback_target_requires_kiosk_and_machine_and_rejects_non_loopback(self):
        kb = self.kb
        self.assertIsNone(kb.resolve_loopback_target("https://app.example.test/terminal"))
        self.assertIsNone(kb.resolve_loopback_target("https://app.example.test/terminal?kiosk=1"))
        self.assertIsNone(kb.resolve_loopback_target("https://app.example.test/terminal?machine=kernel-0123abcd"))
        self.assertIsNone(
            kb.resolve_loopback_target(
                "https://app.example.test/terminal?kiosk=1&machine=kernel-0123abcd"
                "&local_bootstrap=https://evil.example/v1/kiosk/bootstrap"
            )
        )
        self.assertFalse(kb.probe_loopback_readiness("https://evil.example/v1/kiosk/bootstrap", "kernel-0123abcd"))

    def test_phone_update_tracks_all_kiosk_start_imports(self):
        if str(ONEPLUS6_DIR) not in sys.path:
            sys.path.insert(0, str(ONEPLUS6_DIR))
        import phone_update

        self.assertIn("kiosk_bootstrap.py", phone_update.KIOSK_MODULES)
        required = {"lockdown/kiosk-start", *(f"lockdown/{m}" for m in phone_update.KIOSK_MODULES)}
        phone_update.verify_kiosk_imports(ONEPLUS6_DIR / "bundle", required)

    def test_kiosk_start_prefers_ready_loopback_and_falls_back_to_https_probe(self):
        """Drive real kiosk-start control loop in-process with stubbed GTK/Wayland."""
        import importlib.machinery
        import importlib.util

        def run_scenario(bootstrap_url, *, browser_loaded=True):
            spawned = []
            callbacks = []
            quit_flag = [False]

            class DummySignalObj:
                def connect(self, *_a):
                    return 1

                def get_parent(self):
                    return None

                def get_visible(self):
                    return False

                def show(self):
                    pass

                def show_all(self):
                    pass

                def hide(self):
                    pass

                def destroy(self):
                    pass

                def add(self, *_a):
                    pass

                def set_name(self, *_a):
                    pass

                def set_text(self, *_a):
                    pass

                def set_margin_top(self, *_a):
                    pass

                def get_accessible(self):
                    return types.SimpleNamespace(set_name=lambda *_a: None)

            class FakeGLib:
                PRIORITY_DEFAULT = 0
                Error = RuntimeError

                @staticmethod
                def timeout_add(_ms, fn):
                    callbacks.append(fn)
                    return len(callbacks)

                @staticmethod
                def timeout_add_seconds(_s, _fn):
                    return 1

                @staticmethod
                def source_remove(_id):
                    return True

                @staticmethod
                def unix_signal_add(*_a):
                    return 1

                @staticmethod
                def child_watch_add(_pid, _fn):
                    return 1

            class FakeGtk:
                Window = lambda *_a, **_kw: DummySignalObj()
                Box = lambda *_a, **_kw: DummySignalObj()
                Label = lambda *_a, **_kw: DummySignalObj()
                Button = lambda *_a, **_kw: DummySignalObj()
                Image = types.SimpleNamespace(new_from_pixbuf=lambda *_a: DummySignalObj())
                CssProvider = lambda: types.SimpleNamespace(load_from_data=lambda *_a: None)
                StyleContext = types.SimpleNamespace(add_provider_for_screen=lambda *_a: None)
                GestureDrag = types.SimpleNamespace(new=lambda *_a: types.SimpleNamespace(
                    set_propagation_phase=lambda *_a: None, connect=lambda *_a: None
                ))
                Orientation = types.SimpleNamespace(VERTICAL=1)
                Align = types.SimpleNamespace(CENTER=1, START=2)
                PropagationPhase = types.SimpleNamespace(CAPTURE=1)
                STYLE_PROVIDER_PRIORITY_APPLICATION = 1

                @staticmethod
                def main():
                    deadline = time.monotonic() + 3.0
                    while not quit_flag[0] and time.monotonic() < deadline:
                        for fn in list(callbacks):
                            if not fn():
                                quit_flag[0] = True
                                break
                        time.sleep(0.02)

                @staticmethod
                def main_quit():
                    quit_flag[0] = True

            class FakeLayer:
                Layer = types.SimpleNamespace(OVERLAY=1)
                KeyboardMode = types.SimpleNamespace(EXCLUSIVE=1, NONE=2)
                Edge = types.SimpleNamespace(TOP=1, BOTTOM=2, LEFT=3, RIGHT=4)
                is_supported = staticmethod(lambda: True)
                init_for_window = staticmethod(lambda *_a: None)
                set_layer = staticmethod(lambda *_a: None)
                set_exclusive_zone = staticmethod(lambda *_a: None)
                set_keyboard_mode = staticmethod(lambda *_a: None)
                set_anchor = staticmethod(lambda *_a: None)

            fake_gi = types.ModuleType("gi")
            fake_gi.require_version = lambda *_a: None
            fake_repo = types.ModuleType("gi.repository")
            fake_repo.Gdk = types.SimpleNamespace(Screen=types.SimpleNamespace(get_default=lambda: None))
            fake_repo.GdkPixbuf = types.SimpleNamespace(Pixbuf=types.SimpleNamespace(new_from_file=lambda *_a: None))
            fake_repo.GLib = FakeGLib
            fake_repo.Gtk = FakeGtk
            fake_repo.GtkLayerShell = FakeLayer
            fake_gi.repository = fake_repo

            class FakeWatcher:
                def __init__(self, _url):
                    pass

                def browser_status(self):
                    return True if browser_loaded else False

                def close(self):
                    pass

            class FakeProc:
                def __init__(self, cmd, stdout=None):
                    self.cmd = cmd
                    self.pid = 4242
                    self.returncode = None
                    self._done = False
                    if cmd[0] == "curl":
                        self._done = True
                        self.returncode = 28  # simulated Cloud timeout
                        self.stdout = io.BytesIO(b"000 0 ")
                    else:
                        self.stdout = None

                def poll(self):
                    return self.returncode if self._done else None

                def terminate(self):
                    self._done = True
                    self.returncode = 0

                def kill(self):
                    self._done = True
                    self.returncode = -9

                def wait(self, *_a):
                    return self.returncode

            def fake_popen(cmd, **kwargs):
                proc = FakeProc(cmd, kwargs.get("stdout"))
                spawned.append(list(cmd))
                if cmd[0] == "curl":
                    quit_flag[0] = True
                return proc

            injected = {
                "gi": fake_gi,
                "gi.repository": fake_repo,
                "kiosk_proximity": types.SimpleNamespace(Proximity=lambda: types.SimpleNamespace(window=DummySignalObj())),
                "kiosk_screen": types.SimpleNamespace(ScreenGuard=lambda **_kw: types.SimpleNamespace(window=DummySignalObj(), dispose=lambda: None)),
                "kiosk_toplevel": types.SimpleNamespace(ToplevelWatcher=FakeWatcher),
                "kiosk_wifi": types.SimpleNamespace(WifiPanel=lambda *_a: None),
            }
            saved = {k: sys.modules.get(k) for k in injected}
            orig_popen = subprocess.Popen
            try:
                sys.modules.update(injected)
                subprocess.Popen = fake_popen
                loader = importlib.machinery.SourceFileLoader("kiosk_start_test_mod", str(LOCKDOWN_DIR / "kiosk-start"))
                spec = importlib.util.spec_from_loader(loader.name, loader)
                mod = importlib.util.module_from_spec(spec)
                loader.exec_module(mod)
                url = f"https://app.example.test/terminal?kiosk=1&machine=kernel-0123abcd&local_bootstrap={bootstrap_url}"
                mod.start(["/usr/bin/chromium", f"--app={url}"])
            finally:
                subprocess.Popen = orig_popen
                for k, old in saved.items():
                    if old is None:
                        sys.modules.pop(k, None)
                    else:
                        sys.modules[k] = old
            return spawned

        # Path A: Local loopback server is READY -> kiosk-start launches Chromium directly with ZERO curl stall!
        srv = _MockLoopbackKernelServer(options_status=204, machine_id="kernel-0123abcd")
        self.addCleanup(srv.close)
        spawned_ok = run_scenario(srv.bootstrap_url, browser_loaded=True)
        self.assertTrue(spawned_ok, "expected Chromium launch")
        self.assertEqual(spawned_ok[0][0], "/usr/bin/chromium")
        self.assertFalse(any(cmd[0] == "curl" for cmd in spawned_ok), spawned_ok)

        # Path B: Local loopback port is CLOSED -> kiosk-start falls straight back to bounded Cloud curl --proto =https!
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.bind(("127.0.0.1", 0))
        dead_port = sock.getsockname()[1]
        sock.close()
        spawned_fallback = run_scenario(f"http://127.0.0.1:{dead_port}/v1/kiosk/bootstrap", browser_loaded=True)
        self.assertTrue(any(cmd[0] == "curl" and "--proto" in cmd and "=https" in cmd for cmd in spawned_fallback), spawned_fallback)
        self.assertFalse(any(cmd[0] == "/usr/bin/chromium" for cmd in spawned_fallback), spawned_fallback)


def run_headless_phoc_test():
    state = "blocked"
    path = "/terminal?ui=os&top_inset=32&kiosk=1&machine=kernel-0123abcd"
    escaped = threading.Event()
    slow_requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_GET(self):
            nonlocal state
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


if __name__ == "__main__":
    if "--offline" in sys.argv[1:]:
        args = [sys.argv[0], *[a for a in sys.argv[1:] if a != "--offline"]]
        unittest.main(argv=args, verbosity=2)
    else:
        run_headless_phoc_test()
