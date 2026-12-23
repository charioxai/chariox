# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Unit tests for kiosk_toplevel.py and wide-spacebar squeekboard layouts (Row 1365)."""
import pathlib
import re
import socket
import struct
import sys
import tempfile
import threading
import time
import unittest

LOCKDOWN = pathlib.Path(__file__).resolve().parents[1] / "bundle/lockdown"
sys.path.insert(0, str(LOCKDOWN))
import kiosk_toplevel as kt


class MockToplevelServer:
    """Minimal AF_UNIX Wayland server exposing zwlr_foreign_toplevel_manager_v1."""

    def __init__(self, path):
        self.path = str(path)
        self._stop = threading.Event()
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.bind(self.path)
        self._sock.listen(2)
        self._sock.settimeout(0.2)
        self._conn = None
        self._mgr_id = None
        self._bound = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()

    def close(self):
        self._stop.set()
        if self._conn is not None:
            try:
                self._conn.close()
            except OSError:
                pass
        self._thread.join(timeout=2)
        self._sock.close()

    def _run(self):
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            self._handle(conn)

    def _handle(self, conn):
        self._conn = conn
        registry_id = None
        rx = bytearray()
        try:
            with conn:
                conn.settimeout(0.2)
                while not self._stop.is_set():
                    try:
                        chunk = conn.recv(4096)
                    except socket.timeout:
                        continue
                    except OSError:
                        break
                    if not chunk:
                        break
                    rx.extend(chunk)
                    while len(rx) >= 8:
                        obj_id, size_op = struct.unpack_from("=II", rx, 0)
                        size = size_op >> 16
                        opcode = size_op & 0xFFFF
                        if len(rx) < size:
                            break
                        payload = bytes(rx[8:size])
                        del rx[:size]
                        if obj_id == 1 and opcode == 1:  # wl_display.get_registry
                            registry_id = struct.unpack_from("=I", payload, 0)[0]
                            ev = struct.pack("=I", 10) + kt._wl_string(kt.WLR_FOREIGN_TOPLEVEL_MANAGER) + struct.pack("=I", 3)
                            conn.sendall(kt._wl_message(registry_id, 0, ev))
                        elif obj_id == 1 and opcode == 0:  # wl_display.sync
                            cb_id = struct.unpack_from("=I", payload, 0)[0]
                            conn.sendall(kt._wl_message(cb_id, 0, struct.pack("=I", 1)))
                        elif registry_id and obj_id == registry_id and opcode == 0:  # wl_registry.bind
                            iface, pos = kt._wl_unpack_string(payload, 4)
                            _ver, new_id = struct.unpack_from("=II", payload, pos)
                            if iface == kt.WLR_FOREIGN_TOPLEVEL_MANAGER:
                                self._mgr_id = new_id
                                self._bound.set()
        except OSError:
            pass

    def emit_toplevel(self, handle_id, app_id, title, *, activated=True):
        assert self._bound.wait(timeout=2)
        conn = self._conn
        conn.sendall(kt._wl_message(self._mgr_id, 0, struct.pack("=I", handle_id)))
        conn.sendall(kt._wl_message(handle_id, 1, kt._wl_string(app_id)))
        conn.sendall(kt._wl_message(handle_id, 0, kt._wl_string(title)))
        states = struct.pack("=II", 4, 2) if activated else struct.pack("=I", 0)
        conn.sendall(kt._wl_message(handle_id, 4, states))
        conn.sendall(kt._wl_message(handle_id, 5, b""))

    def emit_title_update(self, handle_id, title):
        conn = self._conn
        conn.sendall(kt._wl_message(handle_id, 0, kt._wl_string(title)))
        conn.sendall(kt._wl_message(handle_id, 5, b""))

    def emit_closed(self, handle_id):
        self._conn.sendall(kt._wl_message(handle_id, 6, b""))


def _parse_squeekboard_yaml(path):
    """Minimal parser for our Squeekboard YAML layout files (no PyYAML dependency)."""
    outlines = {}
    views = {}
    buttons = {}
    section = None
    cur_view = None
    cur_btn = None
    for raw in pathlib.Path(path).read_text(encoding="utf-8").splitlines():
        line = raw.rstrip()
        if not line or line.strip() == "---":
            continue
        if not line.startswith(" "):
            section = line.rstrip(":")
            cur_view = cur_btn = None
            continue
        if section == "outlines":
            m = re.match(r"^\s+([^:]+):\s*\{\s*width:\s*([0-9.]+),\s*height:\s*([0-9.]+)\s*\}", line)
            assert m, f"unparsed outline: {line}"
            outlines[m.group(1).strip()] = (float(m.group(2)), float(m.group(3)))
        elif section == "views":
            if line.startswith("    ") and not line.startswith("        "):
                cur_view = line.strip().rstrip(":")
                views[cur_view] = []
            elif line.startswith("        - "):
                row = line.split("- ", 1)[1].strip()
                assert row.startswith('"') and row.endswith('"')
                row = row[1:-1].replace('\\"', '"').replace("\\\\", "\\")
                views[cur_view].append(row.split())
        elif section == "buttons":
            if line.startswith("    ") and not line.startswith("        "):
                cur_btn = line.strip().rstrip(":").strip('"')
                buttons[cur_btn] = {}
            elif cur_btn is not None:
                m = re.match(r"^\s+outline:\s*\"([^\"]+)\"", line)
                if m:
                    buttons[cur_btn]["outline"] = m.group(1)
    return outlines, views, buttons


class KioskToplevelTests(unittest.TestCase):
    def test_classify_toplevel_title_distinguishes_loading_errors_and_app(self):
        # Transient loading & bare host/URL titles return None (never immediately kill slow loads).
        for loading in (
            "",
            "Untitled - Chromium",
            "about:blank",
            "app.example.test:8443/terminal",
            "escape.invalid",
            "https://accounts.google.com/o/oauth2/auth",
        ):
            self.assertIsNone(kt.classify_toplevel_title(loading), loading)

        # Explicit browser/HTTP/proxy/crash error pages return False immediately.
        for err in (
            "chrome-error://chromewebdata/",
            "This site can\u2019t be reached - Chromium",
            "Privacy error",
            "Error response",
            "500 Internal Server Error",
            "502 Bad Gateway",
            "503 Service Unavailable",
            "504 Gateway Time-out",
            "404 Not Found",
            "403 Forbidden",
            "Aw, Snap! - Chromium",
            "Chariox — Could not start",
            "522: Connection timed out | Cloudflare",
        ):
            self.assertFalse(kt.classify_toplevel_title(err), err)

        # Valid loaded pages return True.
        for ok in (
            "CHARIOX Cloud",
            "Chariox",
            "Sign in \u00b7 Chariox",
            "Sign in - Google Accounts",
            "Ready - Chromium",
            f"Chariox{kt.GLASS_REPORT_MARK}{kt.GLASS_ALIVE_MARK}",
        ):
            self.assertTrue(kt.classify_toplevel_title(ok), ok)

    def test_page_hang_watch_reopens_hung_or_crashed_page_and_protects_slow_sleeping_and_call_pages(self):
        watch = kt.PageHangWatch(hang_secs=25.0, error_reopen_secs=8.0, missing_window_secs=10.0)

        def snap(*, connected=True, has_window=True, status=True, reports=True, page_call=False, alive_mark=False, title_seq=1):
            return {
                "connected": connected,
                "has_window": has_window,
                "status": status,
                "reports": reports,
                "page_call": page_call,
                "alive_mark": alive_mark,
                "title_seq": title_seq,
            }

        # Reporting page that freezes permanently before its first pulse reopens at >= 25 s.
        early_hang_watch = kt.PageHangWatch(hang_secs=25.0)
        self.assertIsNone(early_hang_watch.check(snap(title_seq=1, alive_mark=False), now=0.0))
        self.assertIsNone(early_hang_watch.check(snap(title_seq=1, alive_mark=False), now=24.0))
        self.assertEqual(early_hang_watch.check(snap(title_seq=1, alive_mark=False), now=25.0), "page_hung")

        # Slow reporting page before its first pulse stays open once the pulse arrives (< 25 s).
        self.assertIsNone(watch.check(snap(title_seq=1, alive_mark=False), now=0.0))
        self.assertIsNone(watch.check(snap(title_seq=1, alive_mark=False), now=15.0))

        # First pulse arrives -> refreshes liveness deadline.
        self.assertIsNone(watch.check(snap(title_seq=2, alive_mark=True), now=20.0))
        # Slow page stalls 15 s (< 25 s) then pulses again -> must NOT close.
        self.assertIsNone(watch.check(snap(title_seq=2, alive_mark=True), now=35.0))
        self.assertIsNone(watch.check(snap(title_seq=3, alive_mark=False), now=36.0))
        self.assertIsNone(watch.check(snap(title_seq=3, alive_mark=False), now=60.0))

        # Display sleeps for an hour -> never closes; waking grants a full fresh 25 s grace window.
        self.assertIsNone(watch.check(snap(title_seq=3, alive_mark=False), screen_off=True, now=100.0))
        self.assertIsNone(watch.check(snap(title_seq=3, alive_mark=False), screen_off=True, now=3700.0))
        self.assertIsNone(watch.check(snap(title_seq=3, alive_mark=False), screen_off=False, now=3720.0))

        # Page showing a call (GLASS_CALL_MARK) -> NEVER closed even if quiet past 25 s.
        self.assertIsNone(watch.check(snap(title_seq=3, page_call=True), now=3760.0))
        # Active voice call on modem -> NEVER closed even without page_call mark.
        self.assertIsNone(watch.check(snap(title_seq=3, page_call=False), call_active=True, now=3820.0))
        # After call ends, gets a full fresh 25 s window before hang detection fires.
        self.assertIsNone(watch.check(snap(title_seq=3, page_call=False), call_active=False, now=3844.0))
        # Hangs for good -> reopens at >= 25 s.
        self.assertEqual(watch.check(snap(title_seq=3, page_call=False), call_active=False, now=3845.0), "page_hung")

        # Stuck cover_neutral catches a hung page even without alive_mark (e.g. hung right after start).
        neutral_watch = kt.PageHangWatch(hang_secs=25.0)
        self.assertIsNone(neutral_watch.check(snap(title_seq=1, alive_mark=False), cover_neutral=True, now=10.0))
        self.assertIsNone(neutral_watch.check(snap(title_seq=1, alive_mark=False), cover_neutral=True, now=34.0))
        self.assertEqual(
            neutral_watch.check(snap(title_seq=1, alive_mark=False), cover_neutral=True, now=35.0),
            "cover_neutral_stuck",
        )

        # Third-party sign-in host (reports=False) is never closed for silence, only on sustained error page.
        oauth_watch = kt.PageHangWatch(hang_secs=25.0, error_reopen_secs=8.0)
        self.assertIsNone(oauth_watch.check(snap(title_seq=2, reports=True, alive_mark=True), now=0.0))
        self.assertIsNone(oauth_watch.check(snap(title_seq=3, reports=False, alive_mark=False), now=1.0))
        self.assertIsNone(oauth_watch.check(snap(title_seq=3, reports=False, alive_mark=False), now=120.0))
        self.assertIsNone(oauth_watch.check(snap(title_seq=4, reports=False, status=False), now=121.0))
        self.assertIsNone(oauth_watch.check(snap(title_seq=4, reports=False, status=False), now=128.0))
        self.assertEqual(oauth_watch.check(snap(title_seq=4, reports=False, status=False), now=129.0), "error_page")

        # Missing Chromium window for >= 10 s reopens; brief disappearance does not.
        missing_watch = kt.PageHangWatch(missing_window_secs=10.0)
        self.assertIsNone(missing_watch.check(snap(has_window=False, status=None, reports=False), now=10.0))
        self.assertIsNone(missing_watch.check(snap(has_window=False, status=None, reports=False), now=19.0))
        self.assertEqual(missing_watch.check(snap(has_window=False, status=None, reports=False), now=20.0), "window_missing")

    def test_page_snapshot_tracks_title_sequence_and_alive_mark(self):
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = pathlib.Path(tmp) / "wayland-snap"
            server = MockToplevelServer(sock_path)
            self.addCleanup(server.close)
            watcher = kt.ToplevelWatcher("http://127.0.0.1:45001/terminal?kiosk=1", socket_path=sock_path)
            self.addCleanup(watcher.close)

            snap0 = watcher.page_snapshot()
            self.assertTrue(snap0["connected"])
            self.assertFalse(snap0["has_window"])

            server.emit_toplevel(0xFF000010, "chromium", f"Chariox{kt.GLASS_REPORT_MARK}")
            time.sleep(0.05)
            snap1 = watcher.page_snapshot()
            self.assertTrue(snap1["has_window"])
            self.assertTrue(snap1["status"])
            self.assertTrue(snap1["reports"])
            self.assertFalse(snap1["alive_mark"])
            self.assertFalse(snap1["page_call"])

            server.emit_title_update(0xFF000010, f"Chariox{kt.GLASS_REPORT_MARK}{kt.GLASS_ALIVE_MARK}")
            time.sleep(0.05)
            snap2 = watcher.page_snapshot()
            self.assertTrue(snap2["alive_mark"])
            self.assertGreater(snap2["title_seq"], snap1["title_seq"])

            server.emit_title_update(0xFF000010, f"Chariox{kt.GLASS_REPORT_MARK}{kt.GLASS_CALL_MARK}")
            time.sleep(0.05)
            snap3 = watcher.page_snapshot()
            self.assertTrue(snap3["page_call"])
            self.assertGreater(snap3["title_seq"], snap2["title_seq"])

    def test_watcher_grace_period_allows_slow_loads_and_retries_stuck_bare_hosts(self):
        now = [100.0]
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = pathlib.Path(tmp) / "wayland-test"
            server = MockToplevelServer(sock_path)
            self.addCleanup(server.close)
            watcher = kt.ToplevelWatcher(
                "https://app.example.test/terminal?kiosk=1",
                socket_path=sock_path,
                bare_url_grace_secs=5.0,
                clock=lambda: now[0],
            )
            self.addCleanup(watcher.close)

            # Before Chromium maps a window -> None (stay covered).
            self.assertIsNone(watcher.browser_status())

            # Unrelated window is ignored.
            server.emit_toplevel(0xFF000001, "org.gnome.Settings", "Settings")
            time.sleep(0.05)
            self.assertIsNone(watcher.browser_status())

            # Slow navigation shows bare host/URL -> None during grace window (does NOT kill Chromium).
            server.emit_toplevel(0xFF000002, "chrome-app.example.test__terminal-Default", "app.example.test:8443/terminal")
            time.sleep(0.05)
            self.assertIsNone(watcher.browser_status())
            now[0] = 103.5
            self.assertIsNone(watcher.browser_status())

            # Explicit late HTTP error -> False immediately.
            server.emit_title_update(0xFF000002, "Error response")
            time.sleep(0.05)
            self.assertFalse(watcher.browser_status())

            # Stuck blocked bare host past grace window -> False so kiosk-start retries behind splash.
            now[0] = 110.0
            server.emit_title_update(0xFF000002, "escape.invalid")
            time.sleep(0.05)
            self.assertIsNone(watcher.browser_status())
            now[0] = 115.1
            self.assertFalse(watcher.browser_status())

            # Title updates to loaded app -> True (uncover splash).
            server.emit_title_update(0xFF000002, "CHARIOX Cloud")
            time.sleep(0.05)
            self.assertTrue(watcher.browser_status())

            # Closing Chromium toplevel returns to None.
            server.emit_closed(0xFF000002)
            time.sleep(0.05)
            self.assertIsNone(watcher.browser_status())

    def test_squeekboard_layouts_have_uniform_row_widths_heights_and_no_unused_outlines(self):
        for rel in ("squeekboard/us.yaml", "squeekboard/email/us.yaml"):
            outlines, views, buttons = _parse_squeekboard_yaml(LOCKDOWN / rel)
            used_outlines = {"default"}
            for view_name, rows in views.items():
                self.assertEqual(len(rows), 4, f"{rel}:{view_name}")
                for idx, keys in enumerate(rows):
                    widths = []
                    heights = set()
                    for key in keys:
                        outline_name = buttons.get(key, {}).get("outline", "default")
                        self.assertIn(outline_name, outlines, f"{rel}:{view_name}:{key}")
                        used_outlines.add(outline_name)
                        w, h = outlines[outline_name]
                        widths.append(w)
                        heights.add(h)
                    expected_h = 60.0 if idx == 3 else 52.0
                    self.assertEqual(heights, {expected_h}, f"{rel}:{view_name}:row{idx} mixed height {heights}")
                    total_w = sum(widths)
                    self.assertLessEqual(total_w, 356.58, f"{rel}:{view_name}:row{idx} exceeds 356.57 ({total_w:.3f})")
                    if idx != 1 or view_name not in ("base", "upper"):
                        self.assertAlmostEqual(total_w, 356.57, delta=0.02, msg=f"{rel}:{view_name}:row{idx} width {total_w:.3f}")
            unused = set(outlines) - used_outlines
            self.assertEqual(unused, set(), f"{rel} has unused outlines: {unused}")


if __name__ == "__main__":
    unittest.main()
