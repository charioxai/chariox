"""Unit tests for kiosk_toplevel.py (Row 1365): zwlr_foreign_toplevel_manager_v1 zero-AT-SPI startup."""
import pathlib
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


class KioskToplevelTests(unittest.TestCase):
    def test_classify_toplevel_title_distinguishes_app_loading_and_errors(self):
        self.assertIsNone(kt.classify_toplevel_title(""))
        self.assertIsNone(kt.classify_toplevel_title("Untitled - Chromium"))
        self.assertIsNone(kt.classify_toplevel_title("about:blank"))

        self.assertFalse(kt.classify_toplevel_title("escape.invalid"))
        self.assertFalse(kt.classify_toplevel_title("app.example.test:8443/terminal"))
        self.assertFalse(kt.classify_toplevel_title("chrome-error://chromewebdata/"))
        self.assertFalse(kt.classify_toplevel_title("This site can\u2019t be reached - Chromium"))
        self.assertFalse(kt.classify_toplevel_title("Privacy error"))
        self.assertFalse(kt.classify_toplevel_title("503 Service Unavailable"))

        self.assertTrue(kt.classify_toplevel_title("CHARIOX Cloud"))
        self.assertTrue(kt.classify_toplevel_title("Chariox"))
        self.assertTrue(kt.classify_toplevel_title("Sign in \u00b7 Chariox"))
        self.assertTrue(kt.classify_toplevel_title("Ready - Chromium"))

    def test_watcher_tracks_chromium_toplevel_lifecycle_over_wayland(self):
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = pathlib.Path(tmp) / "wayland-test"
            server = MockToplevelServer(sock_path)
            self.addCleanup(server.close)
            watcher = kt.ToplevelWatcher("https://app.example.test/terminal?kiosk=1", socket_path=sock_path)
            self.addCleanup(watcher.close)

            # Before Chromium maps a window -> None (stay covered).
            self.assertIsNone(watcher.browser_status())

            # Unrelated window is ignored.
            server.emit_toplevel(0xFF000001, "org.gnome.Settings", "Settings")
            time.sleep(0.05)
            self.assertIsNone(watcher.browser_status())

            # Chromium blocked-origin error title -> False (retry behind splash).
            server.emit_toplevel(0xFF000002, "chrome-app.example.test__terminal-Default", "escape.invalid")
            time.sleep(0.05)
            self.assertFalse(watcher.browser_status())

            # Title updates to loaded app -> True (uncover splash).
            server.emit_title_update(0xFF000002, "CHARIOX Cloud")
            time.sleep(0.05)
            self.assertTrue(watcher.browser_status())

            # Closing Chromium toplevel returns to None.
            server.emit_closed(0xFF000002)
            time.sleep(0.05)
            self.assertIsNone(watcher.browser_status())


if __name__ == "__main__":
    unittest.main()
