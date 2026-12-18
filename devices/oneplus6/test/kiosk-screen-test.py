"""Unit tests for kiosk_screen.py (Rows 1385 & 1387): power key, lock/blank, wake-on-touch, idle auto-off, Wayland output power."""
import json
import os
import pathlib
import socket
import struct
import sys
import tempfile
import threading
import unittest

LOCKDOWN = pathlib.Path(__file__).resolve().parents[1] / "bundle/lockdown"
sys.path.insert(0, str(LOCKDOWN))
import kiosk_screen as ks


class MockWaylandServer:
    """Minimal AF_UNIX Wayland server exposing wl_output + zwlr_output_power_manager_v1."""

    def __init__(self, path, *, fail_first_set_mode=False):
        self.path = str(path)
        self.modes = []
        self.bound_interfaces = []
        self.connections = 0
        self._fail_first_set_mode = fail_first_set_mode
        self._stop = threading.Event()
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.bind(self.path)
        self._sock.listen(4)
        self._sock.settimeout(0.2)
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()

    def close(self):
        self._stop.set()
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
        self.connections += 1
        registry_id = None
        mgr_id = None
        power_ids = set()
        rx = bytearray()
        try:
            with conn:
                conn.settimeout(1.0)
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
                            for name, iface, ver in (
                                (10, "wl_output", 4),
                                (20, ks.WLR_OUTPUT_POWER_MANAGER, 1),
                            ):
                                ev = struct.pack("=I", name) + ks._wl_string(iface) + struct.pack("=I", ver)
                                conn.sendall(ks._wl_message(registry_id, 0, ev))
                        elif obj_id == 1 and opcode == 0:  # wl_display.sync
                            cb_id = struct.unpack_from("=I", payload, 0)[0]
                            conn.sendall(ks._wl_message(cb_id, 0, struct.pack("=I", 1)))
                        elif registry_id and obj_id == registry_id and opcode == 0:  # wl_registry.bind
                            _name = struct.unpack_from("=I", payload, 0)[0]
                            iface, pos = ks._wl_unpack_string(payload, 4)
                            _ver, new_id = struct.unpack_from("=II", payload, pos)
                            self.bound_interfaces.append(iface)
                            if iface == ks.WLR_OUTPUT_POWER_MANAGER:
                                mgr_id = new_id
                        elif mgr_id and obj_id == mgr_id and opcode == 0:  # get_output_power
                            pwr_id, _out_id = struct.unpack_from("=II", payload, 0)
                            power_ids.add(pwr_id)
                        elif obj_id in power_ids and opcode == 0:  # set_mode
                            mode = struct.unpack_from("=I", payload, 0)[0]
                            if self._fail_first_set_mode:
                                self._fail_first_set_mode = False
                                conn.sendall(ks._wl_message(obj_id, 1, b""))  # zwlr_output_power_v1.failed
                                continue
                            self.modes.append(mode)
        except OSError:
            pass


class KioskScreenTests(unittest.TestCase):
    def _make_controller(self):
        events = []
        scheduled = []

        def set_screen_off(off, absorb):
            events.append(("screen_off" if off else "screen_on", absorb))

        def schedule_idle(secs):
            scheduled.append(("schedule", secs))

        def cancel_idle():
            scheduled.append(("cancel", None))

        ctrl = ks.ScreenController(
            set_screen_off=set_screen_off,
            schedule_idle=schedule_idle,
            cancel_idle=cancel_idle,
            idle_secs=7.0,
            short_press_max_secs=1.5,
        )
        return ctrl, events, scheduled

    def test_short_power_press_blanks_and_wakes_while_long_press_ignored(self):
        ctrl, events, scheduled = self._make_controller()
        # Unlocked screen ON -> short power press blanks screen.
        self.assertIsNone(ctrl.on_power_key(1, 10.0))
        self.assertEqual(ctrl.on_power_key(0, 10.15), "blank")
        self.assertTrue(ctrl.screen_off)
        self.assertEqual(events, [("screen_off", False)])

        # Kernel writes device-lock.json (locked=True) right after power press: stays off.
        ctrl.on_lock_changed(True, True, 10.2)
        self.assertTrue(ctrl.screen_off)
        self.assertEqual(events, [("screen_off", False)])

        # Long press (>= 1.5s) is ignored so logind HandlePowerKeyLongPress=poweroff works.
        self.assertIsNone(ctrl.on_power_key(1, 20.0))
        self.assertEqual(ctrl.on_power_key(0, 22.0), "long_press_ignored")
        self.assertTrue(ctrl.screen_off)

        # Short press while OFF wakes to lock screen with wake-absorb guard and arms 7s idle off.
        self.assertIsNone(ctrl.on_power_key(1, 30.0))
        self.assertEqual(ctrl.on_power_key(0, 30.12), "wake")
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(events[-1], ("screen_on", True))
        self.assertEqual(scheduled[-1], ("schedule", 7.0))

        # Untouched for 7s -> auto-blanks back to black.
        self.assertIsNone(ctrl.on_idle_timeout(36.0))
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(ctrl.on_idle_timeout(37.12), "blank")
        self.assertTrue(ctrl.screen_off)

    def test_touch_wakes_locked_screen_and_resets_idle_while_typing_pin(self):
        ctrl, events, scheduled = self._make_controller()
        # Locking from UI while screen is ON turns screen off immediately (Row 1387).
        ctrl.on_lock_changed(True, True, 5.0)
        self.assertTrue(ctrl.screen_off)
        self.assertEqual(events, [("screen_off", False)])

        # Touch-down wakes with absorb_touch=True and arms 7s idle timer.
        self.assertEqual(ctrl.on_touch(True, 10.0), "wake")
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(events[-1], ("screen_on", True))
        self.assertEqual(scheduled[-1], ("schedule", 7.0))

        # Touch within coalesce window (50ms) does not spam schedule.
        count_before = len(scheduled)
        self.assertIsNone(ctrl.on_touch(True, 10.05))
        self.assertEqual(len(scheduled), count_before)

        # Touching PIN digits at t=14s resets the 7s timer to t=21s.
        self.assertEqual(ctrl.on_touch(True, 14.0), "reset_idle")
        self.assertIsNone(ctrl.on_idle_timeout(17.5))
        self.assertFalse(ctrl.screen_off)

        # Correct PIN unlocks -> cancels idle timer and stays ON.
        ctrl.on_lock_changed(False, True, 15.0)
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(scheduled[-1], ("cancel", None))
        self.assertIsNone(ctrl.on_idle_timeout(30.0))
        self.assertFalse(ctrl.screen_off)

    def test_incoming_call_wakes_black_screen_and_pauses_idle_blank(self):
        ctrl, events, scheduled = self._make_controller()
        ctrl.on_lock_changed(True, True, 1.0)
        self.assertTrue(ctrl.screen_off)

        # Incoming call wakes immediately without touch absorption so Answer is instant.
        self.assertEqual(ctrl.on_call_ringing(True, 10.0), "wake_call")
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(events[-1], ("screen_on", False))
        self.assertIsNone(ctrl.on_idle_timeout(30.0))
        self.assertFalse(ctrl.screen_off)

        # Ringing ends while still locked -> re-arms 7s auto-blank.
        self.assertEqual(ctrl.on_call_ringing(False, 35.0), "arm_idle")
        self.assertEqual(ctrl.on_idle_timeout(42.0), "blank")
        self.assertTrue(ctrl.screen_off)

    def test_wayland_output_power_client_drives_zwlr_output_power_v1(self):
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = pathlib.Path(tmp) / "wayland-test"
            server = MockWaylandServer(sock_path)
            self.addCleanup(server.close)
            client = ks.OutputPowerClient(socket_path=sock_path)
            self.addCleanup(client.close)
            self.assertTrue(client.set_power(False))
            self.assertTrue(client.set_power(True))
            self.assertIn(ks.WLR_OUTPUT_POWER_MANAGER, server.bound_interfaces)
            self.assertIn("wl_output", server.bound_interfaces)
            self.assertEqual(server.modes, [ks.WLR_OUTPUT_POWER_OFF, ks.WLR_OUTPUT_POWER_ON])

    def test_wayland_output_power_client_rebinds_after_failed_event(self):
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = pathlib.Path(tmp) / "wayland-test-fail"
            server = MockWaylandServer(sock_path, fail_first_set_mode=True)
            self.addCleanup(server.close)
            client = ks.OutputPowerClient(socket_path=sock_path)
            self.addCleanup(client.close)
            self.assertTrue(client.set_power(False))
            self.assertEqual(server.connections, 2)
            self.assertEqual(server.modes, [ks.WLR_OUTPUT_POWER_OFF])

    def test_lock_and_screen_state_files_and_capability_bitmask(self):
        # 64-bit capability mask: KEY_POWER=116 (word 1 from right, bit 52)
        self.assertTrue(ks.has_capability_bit("10000000000000 0", ks.KEY_POWER, bits_per_word=64))
        self.assertFalse(ks.has_capability_bit("0 0", ks.KEY_POWER, bits_per_word=64))
        # BTN_TOUCH=330 (word 5 from right, bit 10 = 0x400)
        self.assertTrue(ks.has_capability_bit("400 0 0 0 0 0", ks.BTN_TOUCH, bits_per_word=64))

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = pathlib.Path(tmp)
            lock_file = tmp_path / "device-lock.json"
            self.assertEqual(ks.parse_lock_state_file(lock_file), (False, False))
            lock_file.write_text(json.dumps({
                "pin_salt_b64": "abc",
                "pin_hash_b64": "def",
                "chariox_locked": True,
            }))
            self.assertEqual(ks.parse_lock_state_file(lock_file), (True, True))
            # Locked without a configured PIN is treated as unlocked (matches kernel).
            lock_file.write_text(json.dumps({"chariox_locked": True}))
            self.assertEqual(ks.parse_lock_state_file(lock_file), (False, False))

            screen_file = tmp_path / "chariox-kiosk-screen.json"
            ks.write_screen_state_file(screen_file, True, pid=os.getpid())
            parsed = json.loads(screen_file.read_text())
            self.assertEqual(parsed, {"screen_blanked": True, "pid": os.getpid()})


if __name__ == "__main__":
    unittest.main()
