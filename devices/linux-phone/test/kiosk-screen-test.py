# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Unit tests for kiosk_screen.py (Rows 1385 & 1387): power key, lock/blank, wake-on-touch, idle auto-off, Wayland output power."""
import json
import os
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
import kiosk_screen as ks


class MockWaylandServer:
    """Minimal AF_UNIX Wayland server exposing wl_output + zwlr_output_power_manager_v1."""

    def __init__(self, path, *, fail_first_set_mode=False, idle_notifier=False):
        self.path = str(path)
        self.idle_timeout_ms = None
        self._idle_notifier = idle_notifier
        self._idle_conn = None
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

    def seat_active(self, active):
        conn, notification = self._idle_conn
        conn.sendall(ks._wl_message(notification, 1 if active else 0))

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
        idle_id = None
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
                                *(((30, "wl_seat", 9), (31, ks.EXT_IDLE_NOTIFIER, 2)) if self._idle_notifier else ()),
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
                            elif iface == ks.EXT_IDLE_NOTIFIER:
                                idle_id = new_id
                        elif idle_id and obj_id == idle_id and opcode == 1:  # get_idle_notification
                            notification, self.idle_timeout_ms, _seat = struct.unpack("=III", payload)
                            self._idle_conn = (conn, notification)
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
    def _make_controller(self, *, auto_commit=True, **kwargs):
        events = []
        scheduled = []
        cover_releases = []
        ctrl_ref = [None]

        def show_cover():
            events.append("show_cover")
            if auto_commit:
                events.append("cover_committed")
                ctrl_ref[0].on_cover_committed(0.0)

        def hide_cover():
            events.append("hide_cover")

        def set_display_power(on):
            events.append("display_on" if on else "display_off")

        def schedule_idle(secs):
            scheduled.append(("schedule", secs))

        def cancel_idle():
            scheduled.append(("cancel", None))

        def schedule_cover_release(secs):
            cover_releases.append(("schedule", secs))

        def cancel_cover_release():
            cover_releases.append(("cancel", None))

        ctrl = ks.ScreenController(
            show_cover=show_cover,
            hide_cover=hide_cover,
            set_display_power=set_display_power,
            schedule_idle=schedule_idle,
            cancel_idle=cancel_idle,
            schedule_cover_release=schedule_cover_release,
            cancel_cover_release=cancel_cover_release,
            idle_secs=7.0,
            short_press_max_secs=1.5,
            **kwargs,
        )
        ctrl_ref[0] = ctrl
        return ctrl, events, scheduled, cover_releases

    def test_cover_commits_before_display_power_off_on_lock_and_power_key(self):
        # Fail-first proof: DPMS off MUST NEVER happen before the opaque cover is committed.
        ctrl, events, _scheduled, _releases = self._make_controller(auto_commit=False)
        ctrl.set_initial_lock(False, True, 0.0)

        # Lock from UI (Lock now / auto-lock): cover shown first, display stays ON until commit.
        ctrl.on_lock_changed(True, True, 5.0)
        self.assertTrue(ctrl.screen_off)
        self.assertTrue(ctrl.cover_visible)
        self.assertFalse(ctrl.cover_committed)
        self.assertFalse(ctrl.display_off)
        self.assertEqual(events, ["show_cover"])

        # Only after Wayland surface commit completes does display power off run.
        ctrl.on_cover_committed(5.016)
        self.assertTrue(ctrl.cover_committed)
        self.assertTrue(ctrl.display_off)
        self.assertEqual(events, ["show_cover", "display_off"])

        # Unlock cleanly restores display and hides cover.
        ctrl.on_lock_changed(False, True, 6.0)
        self.assertFalse(ctrl.screen_off)
        self.assertFalse(ctrl.display_off)
        self.assertFalse(ctrl.cover_visible)

        # Hardware power-key press while unlocked defers blanking by TALK_SECOND_PRESS_SECS (0.35 s)
        # so a double press can talk without locking or flashing black; then commits cover BEFORE display_off.
        events.clear()
        self.assertIsNone(ctrl.on_power_key(1, 10.0))
        self.assertEqual(ctrl.on_power_key(0, 10.1), "pending_blank")
        self.assertEqual(events, [])
        self.assertEqual(ctrl.on_unlocked_blank_timeout(10.1 + ks.TALK_SECOND_PRESS_SECS), "blank")
        self.assertTrue(ctrl.cover_visible)
        self.assertFalse(ctrl.display_off)
        self.assertEqual(events, ["show_cover"])
        ctrl.on_cover_committed(10.1 + ks.TALK_SECOND_PRESS_SECS + 0.02)
        self.assertTrue(ctrl.display_off)
        self.assertEqual(events, ["show_cover", "display_off"])

    def test_rapid_wake_at_0_5s_1s_2s_after_lock_keeps_cover_up_with_zero_flash(self):
        # Fail-first proof: rapid wake at 0.5 s, 1.0 s, and 2.0 s after lock MUST NOT
        # lift the cover blindly after 180 ms while unlocked UI may still be on Chromium's surface.
        for wake_offset in (0.5, 1.0, 2.0):
            with self.subTest(wake_offset_s=wake_offset):
                ctrl, events, scheduled, releases = self._make_controller(auto_commit=True)
                ctrl.set_initial_lock(False, True, 0.0)

                # Press hardware power key at t=10.0 -> locks + commits cover after 0.35 s -> DPMS off.
                self.assertIsNone(ctrl.on_power_key(1, 10.0))
                self.assertEqual(ctrl.on_power_key(0, 10.1), "pending_blank")
                t_blank = 10.1 + ks.TALK_SECOND_PRESS_SECS
                self.assertEqual(ctrl.on_unlocked_blank_timeout(t_blank), "blank")
                ctrl.on_lock_changed(True, True, t_blank + 0.05)
                self.assertTrue(ctrl.cover_visible)
                self.assertTrue(ctrl.display_off)

                # Wake rapidly at +0.5 s / +1.0 s / +2.0 s after lock.
                t_wake = t_blank + wake_offset
                self.assertIsNone(ctrl.on_power_key(1, t_wake - 0.05))
                self.assertEqual(ctrl.on_power_key(0, t_wake), "wake")
                self.assertFalse(ctrl.display_off)
                self.assertTrue(ctrl.cover_visible, "cover must remain opaque immediately on wake")

                # 180 ms (WAKE_ABSORB_MS) later: cover MUST STILL BE UP (zero unlocked UI flash)!
                self.assertIsNone(ctrl.on_cover_release_timeout(t_wake + ks.WAKE_ABSORB_SECS))
                self.assertTrue(ctrl.cover_visible, "must not lift blindly at 180 ms after rapid lock")

                # Even at +0.6 s after wake (matching live 08b capture), cover MUST STILL BE UP!
                self.assertIsNone(ctrl.on_cover_release_timeout(t_wake + 0.6))
                self.assertTrue(ctrl.cover_visible, "must still cover Chromium at +0.6 s after rapid wake")

                # Cover release timer must extend at least to LOCK_COVER_MIN_LOCK_AGE_SECS after lock.
                scheduled_wait = releases[-1][1]
                release_at = t_wake + scheduled_wait
                self.assertGreaterEqual(release_at, t_blank + ks.LOCK_COVER_MIN_LOCK_AGE_SECS - 1e-6)
                self.assertGreaterEqual(scheduled_wait, ks.LOCK_COVER_WAKE_PAINT_SECS - 1e-6)

                # Once the lock-paint settle deadline arrives, cover lifts and 7 s idle timer arms.
                self.assertEqual(ctrl.on_cover_release_timeout(release_at), "hide_cover")
                self.assertFalse(ctrl.cover_visible)
                self.assertEqual(scheduled[-1], ("schedule", 7.0))

    def test_explicit_lock_screen_paint_confirmation_lifts_cover_after_absorb(self):
        ctrl, _events, scheduled, releases = self._make_controller(auto_commit=True)
        ctrl.set_initial_lock(False, True, 0.0)
        ctrl.on_lock_changed(True, True, 10.0)

        # Wake at +0.5 s -> cover held for lock-paint window.
        self.assertEqual(ctrl.on_touch(True, 10.5), "wake")
        self.assertTrue(ctrl.cover_visible)

        # Explicit lock-screen paint confirmation arrives at +0.55 s (inside 180 ms absorb):
        # cover stays up for remaining absorb, then lifts at 10.68 s.
        self.assertEqual(ctrl.on_lock_screen_painted(10.55), "reschedule_absorb")
        self.assertTrue(ctrl.cover_visible)
        self.assertAlmostEqual(releases[-1][1], 0.13, places=2)
        self.assertIsNone(ctrl.on_cover_release_timeout(10.60))
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_cover_release_timeout(10.68), "hide_cover")
        self.assertFalse(ctrl.cover_visible)
        self.assertEqual(scheduled[-1], ("schedule", 7.0))

        # Subsequent idle-blank + wake while already locked uses snappy 180 ms absorb (already painted).
        self.assertEqual(ctrl.on_idle_timeout(17.68), "blank")
        self.assertEqual(ctrl.on_touch(True, 20.0), "wake")
        self.assertAlmostEqual(releases[-1][1], ks.WAKE_ABSORB_SECS, places=3)
        self.assertEqual(ctrl.on_cover_release_timeout(20.0 + ks.WAKE_ABSORB_SECS), "hide_cover")
        self.assertFalse(ctrl.cover_visible)

    def test_delayed_lock_file_after_rapid_power_wake_does_not_reblank_screen(self):
        # User presses KEY_POWER (pin configured), single-press blank fires, wakes rapidly before device-lock.json arrives.
        ctrl, events, _scheduled, _releases = self._make_controller(auto_commit=True)
        ctrl.set_initial_lock(False, True, 0.0)

        self.assertIsNone(ctrl.on_power_key(1, 10.0))
        self.assertEqual(ctrl.on_power_key(0, 10.05), "pending_blank")
        self.assertEqual(ctrl.on_unlocked_blank_timeout(10.05 + ks.TALK_SECOND_PRESS_SECS), "blank")
        self.assertIsNone(ctrl.on_power_key(1, 10.50))
        self.assertEqual(ctrl.on_power_key(0, 10.55), "wake")
        self.assertFalse(ctrl.screen_off)
        self.assertFalse(ctrl.display_off)
        self.assertTrue(ctrl.cover_visible)

        # Kernel writes device-lock.json at t=10.60: must NOT re-blank the freshly woken display,
        # and must keep cover up until lock-paint settle completes.
        ctrl.on_lock_changed(True, True, 10.60)
        self.assertFalse(ctrl.screen_off)
        self.assertFalse(ctrl.display_off)
        self.assertTrue(ctrl.cover_visible)
        self.assertIsNone(ctrl.on_cover_release_timeout(10.80))
        self.assertTrue(ctrl.cover_visible)

    def test_power_key_lock_race_all_delivery_orders_stay_blanked(self):
        # Order 1: KEY_POWER down -> KEY_POWER up -> blank timer -> device-lock.json locked=True.
        ctrl, events, _scheduled, _releases = self._make_controller(auto_commit=False)
        ctrl.set_initial_lock(False, True, 0.0)
        self.assertIsNone(ctrl.on_power_key(1, 10.0))
        self.assertEqual(ctrl.on_power_key(0, 10.08), "pending_blank")
        self.assertEqual(ctrl.on_unlocked_blank_timeout(10.08 + ks.TALK_SECOND_PRESS_SECS), "blank")
        ctrl.on_lock_changed(True, True, 10.45)
        self.assertTrue(ctrl.screen_off)
        ctrl.on_cover_committed(10.47)
        self.assertTrue(ctrl.display_off)
        self.assertEqual(events, ["show_cover", "display_off"])

        # Order 2 (Sol P2): KEY_POWER down -> kernel persists device-lock.json -> kiosk sees KEY_POWER up.
        # The same locking release MUST NOT wake or cancel the pending power-off.
        ctrl2, events2, _scheduled2, _releases2 = self._make_controller(auto_commit=False)
        ctrl2.set_initial_lock(False, True, 0.0)
        self.assertIsNone(ctrl2.on_power_key(1, 20.0))
        ctrl2.on_lock_changed(True, True, 20.08)
        self.assertTrue(ctrl2.screen_off)
        self.assertTrue(ctrl2.cover_visible)
        self.assertEqual(ctrl2.on_power_key(0, 20.09), "blank")
        self.assertTrue(ctrl2.screen_off)
        ctrl2.on_cover_committed(20.11)
        self.assertTrue(ctrl2.display_off)
        self.assertEqual(events2, ["show_cover", "display_off"])

        # Same Order 2 when cover already committed before kiosk receives KEY_POWER up: DPMS stays off.
        ctrl3, events3, _scheduled3, _releases3 = self._make_controller(auto_commit=True)
        ctrl3.set_initial_lock(False, True, 0.0)
        self.assertIsNone(ctrl3.on_power_key(1, 30.0))
        ctrl3.on_lock_changed(True, True, 30.08)
        self.assertTrue(ctrl3.display_off)
        self.assertEqual(ctrl3.on_power_key(0, 30.09), "blank")
        self.assertTrue(ctrl3.screen_off)
        self.assertTrue(ctrl3.display_off)
        self.assertEqual(events3, ["show_cover", "cover_committed", "display_off"])

        # Order 3: Gio.FileMonitor delivers on_lock_changed just before kiosk reads KEY_POWER down+up
        # from /dev/input/event0 (< LOCK_POWER_WAKE_COOLDOWN_SECS); must still stay blanked.
        ctrl4, events4, _scheduled4, _releases4 = self._make_controller(auto_commit=True)
        ctrl4.set_initial_lock(False, True, 0.0)
        ctrl4.on_lock_changed(True, True, 40.08)
        self.assertTrue(ctrl4.display_off)
        self.assertIsNone(ctrl4.on_power_key(1, 40.09))
        self.assertEqual(ctrl4.on_power_key(0, 40.095), "blank")
        self.assertTrue(ctrl4.screen_off)
        self.assertTrue(ctrl4.display_off)
        self.assertEqual(events4, ["show_cover", "cover_committed", "display_off"])

        # A genuine second KEY_POWER press at +0.5 s DOES wake cleanly with cover held.
        self.assertIsNone(ctrl4.on_power_key(1, 40.55))
        self.assertEqual(ctrl4.on_power_key(0, 40.60), "wake")
        self.assertFalse(ctrl4.screen_off)
        self.assertFalse(ctrl4.display_off)
        self.assertTrue(ctrl4.cover_visible)

    def test_double_power_press_before_cover_commit_cancels_pending_power_off(self):
        ctrl, events, _scheduled, _releases = self._make_controller(auto_commit=False)
        ctrl.set_initial_lock(True, True, 0.0)

        # Locked & lit: Power press 1 starts blanking (cover shown, awaiting Wayland commit).
        ctrl.on_power_key(1, 10.0)
        self.assertEqual(ctrl.on_power_key(0, 10.05), "blank")
        self.assertEqual(events, ["show_cover"])

        # Power press 2 arrives 10 ms later BEFORE cover commit finishes.
        self.assertEqual(ctrl.on_power_key(1, 10.06), "talk")
        self.assertIsNone(ctrl.on_power_key(0, 10.07))
        # Late cover commit callback must NOT power off the display now that we woke.
        ctrl.on_cover_committed(10.08)
        self.assertFalse(ctrl.display_off)
        self.assertNotIn("display_off", events)
        self.assertTrue(ctrl.cover_visible)

    def _talking_controller(self, locked, pin=True):
        talks = []
        ctrl, events, scheduled, releases = self._make_controller(talk=lambda on: talks.append(events[:] if on else None))
        ctrl.set_initial_lock(locked, pin, 0.0)
        ctrl.on_page_shows((locked, False), 0.0)
        return ctrl, events, scheduled, releases, talks

    def _press_twice(self, ctrl, at, *, gap=0.2):
        first = (ctrl.on_power_key(1, at), ctrl.on_power_key(0, at + 0.05))[1]
        second = ctrl.on_power_key(1, at + 0.05 + gap)
        return first, second

    def test_a_double_press_listens_and_leaves_the_screen_lit_from_every_start(self):
        with self.subTest("locked and dark"):
            ctrl, _events, scheduled, _releases, talks = self._talking_controller(True)
            ctrl._request_blank(5.0)
            self.assertTrue(ctrl.display_off)
            self.assertEqual(self._press_twice(ctrl, 10.0), ("wake", "talk"))
            self.assertEqual(len(talks), 1, "listening starts with the press, not when the key is let go")
            self.assertIsNone(ctrl.on_power_key(0, 10.35))
            self.assertEqual((ctrl.screen_off, ctrl.display_off), (False, False))
            ctrl.on_cover_release_timeout(20.0)
            self.assertFalse(ctrl.cover_visible)
            # Row 3150: screen never darkens by itself while talking; once talk ends, idle arms again.
            self.assertIsNone(ctrl.on_idle_timeout(35.0))
            self.assertFalse(ctrl.screen_off)

        with self.subTest("locked and lit"):
            ctrl, events, _scheduled, _releases, talks = self._talking_controller(True)
            self.assertEqual(self._press_twice(ctrl, 10.0), ("blank", "talk"))
            self.assertIsNone(ctrl.on_power_key(0, 10.35))
            self.assertEqual((ctrl.screen_off, ctrl.display_off), (False, False))
            self.assertNotIn("display_on", talks[0], "listening does not wait for the screen")
            self.assertIn("display_on", events)

        with self.subTest("unlocked and lit"):
            # Row 2429: double press while unlocked talks without locking, blanking, or showing a cover.
            ctrl, events, _scheduled, _releases, talks = self._talking_controller(False)
            self.assertEqual(self._press_twice(ctrl, 10.0), ("pending_blank", "talk"))
            self.assertIsNone(ctrl.on_power_key(0, 10.35))
            self.assertEqual(len(talks), 1)
            self.assertEqual((ctrl.screen_off, ctrl.display_off, ctrl.cover_visible), (False, False, False))
            self.assertEqual(events, [], "zero black flash or cover on unlocked double press")
            self.assertIsNone(ctrl.on_unlocked_blank_timeout(11.0), "pending blank was cancelled by press 2")
            # A single power press ends unlocked talk without locking or blanking.
            self.assertIsNone(ctrl.on_power_key(1, 12.0))
            self.assertEqual(ctrl.on_power_key(0, 12.08), "stop_talk")
            self.assertEqual(talks[1:], [None])
            self.assertEqual((ctrl.screen_off, ctrl.display_off, ctrl.cover_visible), (False, False, False))

        with self.subTest("unlocked and dark"):
            ctrl, events, _scheduled, _releases, talks = self._talking_controller(False)
            ctrl._request_blank(5.0)
            self.assertEqual(self._press_twice(ctrl, 10.0, gap=0.3), ("wake", "talk"))
            self.assertIsNone(ctrl.on_power_key(0, 10.45))
            self.assertEqual(len(talks), 1)
            self.assertFalse(ctrl.screen_off)
            self.assertFalse(ctrl.display_off)

        # Without a PIN, an unlocked double press also talks without locking.
        for dark in (False, True):
            with self.subTest("without a PIN", dark=dark):
                ctrl, events, _scheduled, _releases, talks = self._talking_controller(False, pin=False)
                if dark:
                    ctrl._request_blank(5.0)
                self.assertEqual(self._press_twice(ctrl, 10.0), ("wake" if dark else "pending_blank", "talk"))
                self.assertIsNone(ctrl.on_power_key(0, 10.35))
                self.assertEqual(len(talks), 1)
                self.assertFalse(ctrl.screen_off)

    def test_one_press_stays_one_press(self):
        # Locked single press darkens the screen immediately on its release, with no wait.
        ctrl, events, _scheduled, _releases, talks = self._talking_controller(True)
        ctrl.on_power_key(1, 10.0)
        self.assertEqual(ctrl.on_power_key(0, 10.05), "blank")
        self.assertEqual(events, ["show_cover", "cover_committed", "display_off"])
        # Too late for a double press: it wakes, as before.
        self.assertIsNone(ctrl.on_power_key(1, 10.05 + ks.TALK_SECOND_PRESS_SECS + 0.01))
        self.assertEqual(ctrl.on_power_key(0, 10.5), "wake")
        self.assertEqual(talks, [])

        # Unlocked single press darkens the screen after TALK_SECOND_PRESS_SECS (0.35 s) when no second press arrives.
        ctrl_u, events_u, _sched_u, _rel_u, talks_u = self._talking_controller(False)
        ctrl_u.on_power_key(1, 10.0)
        self.assertEqual(ctrl_u.on_power_key(0, 10.05), "pending_blank")
        self.assertEqual(events_u, [])
        self.assertIsNone(ctrl_u.on_unlocked_blank_timeout(10.30))
        self.assertEqual(ctrl_u.on_unlocked_blank_timeout(10.05 + ks.TALK_SECOND_PRESS_SECS), "blank")
        self.assertEqual(events_u, ["show_cover", "cover_committed", "display_off"])
        self.assertEqual(talks_u, [])

        # Row 3150 + 2562: a press within 0.3 s of double-press start is debounced; a later press
        # ends listening (keeping the screen lit); a long press is no first press.
        ctrl, _events, _scheduled, _releases, talks = self._talking_controller(True)
        self._press_twice(ctrl, 20.0)
        ctrl.on_power_key(0, 20.3)
        self.assertIsNone(ctrl.on_power_key(1, 20.4))
        self.assertEqual(ctrl.on_power_key(0, 20.45), "talk_debounced")
        self.assertEqual(len(talks), 1, "bounce press < 0.3 s must not end listening")
        self.assertIsNone(ctrl.on_power_key(1, 20.6))
        self.assertEqual(ctrl.on_power_key(0, 20.65), "stop_talk")
        self.assertEqual(talks[1:], [None], "and it ends the listening")
        ctrl.on_power_key(1, 30.0)
        self.assertEqual(ctrl.on_power_key(0, 32.0), "long_press_ignored")
        self.assertIsNone(ctrl.on_power_key(1, 32.1))
        self.assertEqual(len(talks), 2)

    def test_a_double_press_never_listens_during_a_call(self):
        for locked, ringing in ((True, True), (True, False), (False, False)):
            with self.subTest(locked=locked, ringing=ringing):
                ctrl, events, _scheduled, _releases, talks = self._talking_controller(locked)
                if ringing:
                    ctrl.on_call_ringing(True, 9.0)
                else:
                    ctrl.on_page_shows((False, True), 9.0)
                # Row 2544: a double press during a call still delivers the press signal so the
                # kernel shows "Finish the call to talk.", keeps/wakes the screen so the notice is
                # visible, and never enters talking/listening state.
                first = "pending_blank" if (not locked and not ringing) else "blank"
                self.assertEqual(self._press_twice(ctrl, 10.0), (first, "talk_in_call"))
                self.assertIsNone(ctrl.on_power_key(0, 10.35))
                self.assertFalse(ctrl.talking)
                self.assertFalse(ctrl.screen_off)
                self.assertEqual(len(talks), 1)
                if not locked and not ringing:
                    self.assertEqual(events, [], "unlocked in-call double press shows notice without flashing black")

    def test_listening_ends_with_a_press_a_call_an_unlock_and_a_dark_screen(self):
        def listening():
            ctrl, _events, _scheduled, _releases, talks = self._talking_controller(True)
            self._press_twice(ctrl, 10.0)
            ctrl.on_power_key(0, 10.35)
            ctrl.on_cover_release_timeout(11.0)
            self.assertEqual(len(talks), 1)
            return ctrl, talks

        for name, end in (
            ("press", lambda ctrl: (ctrl.on_power_key(1, 12.0), ctrl.on_power_key(0, 12.05))),
            ("ring", lambda ctrl: ctrl.on_call_ringing(True, 12.0)),
            ("call screen", lambda ctrl: ctrl.on_page_shows((False, True), 12.0)),
            ("explicit blank", lambda ctrl: ctrl._request_blank(12.0)),
        ):
            with self.subTest(name):
                ctrl, talks = listening()
                end(ctrl)
                self.assertEqual(talks[1:], [None], "ended once")
                ctrl._request_blank(40.0)
                self.assertEqual(len(talks), 2)

    def test_the_screen_stays_lit_only_while_the_page_says_that_it_listens(self):
        ctrl, _events, scheduled, _releases, talks = self._talking_controller(True)
        self._press_twice(ctrl, 10.0)
        ctrl.on_power_key(0, 10.35)
        ctrl.on_cover_release_timeout(11.0)
        ctrl.on_page_listens(True, 11.1)
        self.assertIsNone(ctrl.on_idle_timeout(35.0))
        self.assertFalse(ctrl.screen_off)
        # Row 3150: a missing listens mark alone never ends talk; only the kernel's own word ends it.
        ctrl.on_page_listens(False, 36.0)
        self.assertTrue(ctrl.talking)
        self.assertIsNone(ctrl.on_idle_timeout(43.0))
        self.assertFalse(ctrl.screen_off)
        ctrl.on_kernel_talk_ended(44.0)
        self.assertEqual(scheduled[-1], ("schedule", 7.0))
        self.assertEqual(ctrl.on_idle_timeout(51.0), "blank")
        self.assertEqual(talks[1:], [None])

    def test_the_state_file_carries_the_time_of_the_double_press(self):
        with tempfile.TemporaryDirectory() as tmp:
            guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
            guard.screen_state_path = pathlib.Path(tmp) / "chariox-kiosk-screen.json"
            guard._write_state(False)
            self.assertNotIn("talk_pressed_ms", json.loads(guard.screen_state_path.read_text()))
            before = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1_000_000
            guard._talk(True)
            pressed = json.loads(guard.screen_state_path.read_text())["talk_pressed_ms"]
            self.assertGreaterEqual(pressed, before)
            self.assertLess(pressed - before, 1000)
            guard._write_state(True)
            self.assertEqual(json.loads(guard.screen_state_path.read_text())["talk_pressed_ms"], pressed)
            guard._talk(False)
            # PART 2: talk_pressed_ms is monotonic ("newest key talk") and never reset to null;
            # kiosk-decided ends advance talk_stop_ms >= talk_pressed_ms instead.
            self.assertEqual(json.loads(guard.screen_state_path.read_text())["talk_pressed_ms"], pressed)
            guard._stop_talk()
            state = json.loads(guard.screen_state_path.read_text())
            self.assertEqual(state["talk_pressed_ms"], pressed)
            self.assertGreaterEqual(state["talk_stop_ms"], pressed)

    def test_screen_guard_syncs_wayland_cover_commit_before_dpms_off(self):
        # Integration test of ScreenGuard GTK/Wayland ordering without a live compositor.
        trace = []
        idle_callbacks = []
        timeout_callbacks = []
        next_source = [1]

        class FakeDisplay:
            def sync(self):
                trace.append("display.sync")

            def flush(self):
                trace.append("display.flush")

        class FakeWindow:
            def __init__(self):
                self.handlers = {}
                self.display = FakeDisplay()

            def connect(self, sig, fn):
                self.handlers.setdefault(sig, []).append(fn)

            def show(self):
                trace.append("window.show")

            def hide(self):
                trace.append("window.hide")

            def queue_draw(self):
                trace.append("window.queue_draw")

            def get_display(self):
                return self.display

            def get_frame_clock(self):
                return None

            def destroy(self):
                trace.append("window.destroy")

        class FakeGLib:
            @staticmethod
            def idle_add(fn):
                sid = next_source[0]
                next_source[0] += 1
                idle_callbacks.append((sid, fn))
                return sid

            @staticmethod
            def timeout_add(ms, fn):
                sid = next_source[0]
                next_source[0] += 1
                timeout_callbacks.append((sid, ms, fn))
                return sid

            @staticmethod
            def source_remove(sid):
                idle_callbacks[:] = [x for x in idle_callbacks if x[0] != sid]
                timeout_callbacks[:] = [x for x in timeout_callbacks if x[0] != sid]

        class FakeOutputPower:
            def set_power(self, on):
                trace.append("dpms:on" if on else "dpms:off")
                return True

            def close(self):
                trace.append("output_power.close")

        with tempfile.TemporaryDirectory() as tmp:
            guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
            guard._GLib = FakeGLib
            guard.lock_state_path = pathlib.Path(tmp) / "device-lock.json"
            guard.screen_state_path = pathlib.Path(tmp) / "screen.json"
            guard.window = FakeWindow()
            guard.output_power = FakeOutputPower()
            guard._idle_source = None
            guard._release_source = None
            guard._commit_fallback_source = None
            guard._commit_idle_source = None
            guard._commit_frame_clock = None
            guard._commit_after_paint_id = None
            guard._awaiting_cover_commit = False
            guard._retry_source = None
            guard._input_watches = {}
            guard._file_monitors = []
            guard.window.connect("draw", guard._on_cover_draw)
            guard.controller = ks.ScreenController(
                show_cover=guard._show_cover,
                hide_cover=guard._hide_cover,
                set_display_power=guard._set_display_power,
                schedule_idle=guard._schedule_idle,
                cancel_idle=guard._cancel_idle,
                schedule_cover_release=guard._schedule_cover_release,
                cancel_cover_release=guard._cancel_cover_release,
            )

            # Lock triggers cover show + queue_draw; dpms:off has NOT fired yet.
            guard.controller.on_lock_changed(True, True, 1.0)
            self.assertEqual(trace, ["window.show", "window.queue_draw"])

            # Simulate GTK "draw" signal followed by GLib idle commit flush.
            for fn in guard.window.handlers["draw"]:
                fn(guard.window, None)
            self.assertEqual(trace, ["window.show", "window.queue_draw"])
            self.assertEqual(len(idle_callbacks), 1)
            idle_callbacks.pop(0)[1]()

            # Proof: display.sync() ran BEFORE dpms:off, and screen state is now blanked.
            self.assertEqual(trace, ["window.show", "window.queue_draw", "display.sync", "dpms:off"])
            self.assertEqual(json.loads(guard.screen_state_path.read_text())["screen_blanked"], True)

            # Frame-clock after-paint path + fallback timeout + clean dispose.
            trace.clear()
            guard.controller.on_lock_changed(False, True, 2.0)
            self.assertEqual(trace, ["dpms:on", "window.hide", "display.flush"])

            class FakeClock:
                def __init__(self):
                    self.handlers = {}
                    self.disconnected = []

                def connect(self, sig, fn):
                    self.handlers[sig] = fn
                    return 77

                def disconnect(self, hid):
                    self.disconnected.append(hid)

            clock = FakeClock()
            guard.window.get_frame_clock = lambda: clock
            trace.clear()
            guard.controller.on_lock_changed(True, True, 3.0)
            self.assertEqual(trace, ["window.show", "window.queue_draw"])
            for fn in guard.window.handlers["draw"]:
                fn(guard.window, None)
            # Duplicate draw before after-paint must not schedule extra idle callbacks.
            for fn in guard.window.handlers["draw"]:
                fn(guard.window, None)
            self.assertEqual(idle_callbacks, [])
            self.assertIn("after-paint", clock.handlers)
            clock.handlers["after-paint"](clock)
            self.assertEqual(trace, ["window.show", "window.queue_draw", "display.sync", "dpms:off"])
            self.assertEqual(clock.disconnected, [77])

            guard.dispose()
            self.assertIn("dpms:on", trace)
            self.assertIn("window.destroy", trace)
            self.assertEqual(json.loads(guard.screen_state_path.read_text())["screen_blanked"], False)

    def test_unlocked_no_pin_blank_and_wake_uses_snappy_absorb(self):
        ctrl, events, _scheduled, releases = self._make_controller(auto_commit=True)
        ctrl.set_initial_lock(False, False, 0.0)
        ctrl.on_power_key(1, 5.0)
        self.assertEqual(ctrl.on_power_key(0, 5.1), "pending_blank")
        self.assertEqual(ctrl.on_unlocked_blank_timeout(5.1 + ks.TALK_SECOND_PRESS_SECS), "blank")
        self.assertEqual(events, ["show_cover", "cover_committed", "display_off"])
        ctrl.on_power_key(1, 5.5)
        self.assertEqual(ctrl.on_power_key(0, 5.6), "wake")
        self.assertAlmostEqual(releases[-1][1], ks.WAKE_ABSORB_SECS, places=3)
        self.assertEqual(ctrl.on_cover_release_timeout(5.6 + ks.WAKE_ABSORB_SECS), "hide_cover")
        self.assertFalse(ctrl.cover_visible)

    def test_short_power_press_blanks_and_wakes_while_long_press_ignored(self):
        ctrl, events, scheduled, releases = self._make_controller()
        ctrl.set_initial_lock(False, True, 0.0)
        # Unlocked screen ON -> short power press commits cover then blanks screen after 0.35 s window.
        self.assertIsNone(ctrl.on_power_key(1, 10.0))
        self.assertEqual(ctrl.on_power_key(0, 10.15), "pending_blank")
        self.assertEqual(ctrl.on_unlocked_blank_timeout(10.15 + ks.TALK_SECOND_PRESS_SECS), "blank")
        self.assertTrue(ctrl.screen_off)
        self.assertEqual(events, ["show_cover", "cover_committed", "display_off"])

        # Kernel writes device-lock.json (locked=True) right after power press: stays off.
        ctrl.on_lock_changed(True, True, 10.55)
        self.assertTrue(ctrl.screen_off)
        self.assertEqual(events, ["show_cover", "cover_committed", "display_off"])

        # Long press (>= 1.5s) is ignored so logind HandlePowerKeyLongPress=poweroff works.
        self.assertIsNone(ctrl.on_power_key(1, 20.0))
        self.assertEqual(ctrl.on_power_key(0, 22.0), "long_press_ignored")
        self.assertTrue(ctrl.screen_off)

        # Short press while OFF wakes display with cover held until lock-paint settle, then arms 7s idle off.
        self.assertIsNone(ctrl.on_power_key(1, 30.0))
        self.assertEqual(ctrl.on_power_key(0, 30.12), "wake")
        self.assertFalse(ctrl.screen_off)
        self.assertFalse(ctrl.display_off)
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(events[-1], "display_on")
        release_wait = releases[-1][1]
        self.assertGreaterEqual(release_wait, ks.LOCK_COVER_WAKE_PAINT_SECS - 1e-6)
        self.assertEqual(ctrl.on_cover_release_timeout(30.12 + release_wait), "hide_cover")
        self.assertFalse(ctrl.cover_visible)
        self.assertEqual(scheduled[-1], ("schedule", 7.0))

        # Untouched for 7s after cover lifts -> auto-blanks back to black.
        t_visible = 30.12 + release_wait
        self.assertIsNone(ctrl.on_idle_timeout(t_visible + 6.0))
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(ctrl.on_idle_timeout(t_visible + 7.0), "blank")
        self.assertTrue(ctrl.screen_off)

    def test_touch_wakes_locked_screen_and_resets_idle_while_typing_pin(self):
        ctrl, events, scheduled, releases = self._make_controller()
        # Locking from UI while screen is ON commits cover then turns screen off (Row 1387).
        ctrl.on_lock_changed(True, True, 5.0)
        self.assertTrue(ctrl.screen_off)
        self.assertEqual(events, ["show_cover", "cover_committed", "display_off"])

        # Touch-down wakes display with cover held for lock-paint settle.
        self.assertEqual(ctrl.on_touch(True, 10.0), "wake")
        self.assertFalse(ctrl.screen_off)
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(events[-1], "display_on")
        release_wait = releases[-1][1]
        t_visible = 10.0 + release_wait
        self.assertEqual(ctrl.on_cover_release_timeout(t_visible), "hide_cover")
        self.assertFalse(ctrl.cover_visible)
        self.assertEqual(scheduled[-1], ("schedule", 7.0))

        # Touch within coalesce window (50ms) does not spam schedule.
        count_before = len(scheduled)
        self.assertIsNone(ctrl.on_touch(True, t_visible + 0.05))
        self.assertEqual(len(scheduled), count_before)

        # Touching PIN digits at +4s resets the 7s timer to +11s.
        self.assertEqual(ctrl.on_touch(True, t_visible + 4.0), "reset_idle")
        self.assertIsNone(ctrl.on_idle_timeout(t_visible + 7.5))
        self.assertFalse(ctrl.screen_off)

        # Correct PIN unlocks -> cancels idle timer and stays ON.
        ctrl.on_lock_changed(False, True, t_visible + 5.0)
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(scheduled[-1], ("cancel", None))
        self.assertIsNone(ctrl.on_idle_timeout(t_visible + 20.0))
        self.assertFalse(ctrl.screen_off)

    def test_incoming_call_wakes_black_screen_and_pauses_idle_blank(self):
        ctrl, events, scheduled, _releases = self._make_controller()
        ctrl.on_lock_changed(True, True, 1.0)
        self.assertTrue(ctrl.screen_off)

        # Incoming call wakes immediately and hides cover without delay so Answer is instant.
        self.assertEqual(ctrl.on_call_ringing(True, 10.0), "wake_call")
        self.assertFalse(ctrl.screen_off)
        self.assertFalse(ctrl.cover_visible)
        self.assertEqual(events[-2:], ["display_on", "hide_cover"])
        self.assertIsNone(ctrl.on_idle_timeout(30.0))
        self.assertFalse(ctrl.screen_off)

        # Ringing ends while still locked -> re-arms 7s auto-blank.
        self.assertEqual(ctrl.on_call_ringing(False, 35.0), "arm_idle")
        self.assertEqual(ctrl.on_idle_timeout(42.0), "blank")
        self.assertTrue(ctrl.screen_off)

    def test_row_1880_running_call_answered_on_lock_screen_stays_lit_until_call_ends(self):
        ctrl, events, scheduled, releases = self._make_controller()
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, True, 1.0)
        self.assertTrue(ctrl.screen_off)

        # Incoming call rings at t=10.0, page draws the call screen, cover lifts.
        self.assertEqual(ctrl.on_call_state(True, False, 10.0), "wake_call")
        self.assertEqual(ctrl.on_page_shows((False, True), 10.2), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(10.2 + releases[-1][1]), "hide_cover")
        self.assertFalse(ctrl.screen_off)
        self.assertFalse(ctrl.cover_visible)

        # Person answers on the lock screen at t=12.0: ringing stops, call is active.
        self.assertEqual(ctrl.on_call_state(False, True, 12.0), "hold_awake")
        # Screen MUST NOT turn off after LOCK_IDLE_OFF_SECS (7 s) or longer while call runs.
        for t in (19.0, 20.0, 45.0, 120.0):
            self.assertIsNone(ctrl.on_idle_timeout(t), f"screen blanked during active call at t={t}")
            self.assertFalse(ctrl.screen_off)
            self.assertFalse(ctrl.display_off)

        # Explicit power press can still blank during a call, and one touch wakes it back on without 7 s auto-off.
        ctrl.on_power_key(1, 130.0)
        self.assertEqual(ctrl.on_power_key(0, 130.1), "blank")
        self.assertTrue(ctrl.screen_off)
        self.assertEqual(ctrl.on_touch(True, 132.0), "wake")
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(ctrl.on_cover_release_timeout(132.0 + releases[-1][1]), "hide_cover")
        self.assertIsNone(ctrl.on_idle_timeout(150.0), "woken active call must stay lit for Hang up / Mute")
        self.assertFalse(ctrl.screen_off)

        # Call ends at t=160.0 while still locked -> 7 s idle timer starts counting again.
        self.assertEqual(ctrl.on_call_state(False, False, 160.0), "arm_idle")
        self.assertEqual(scheduled[-1], ("schedule", 7.0))
        self.assertIsNone(ctrl.on_idle_timeout(166.9))
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(ctrl.on_idle_timeout(167.0), "blank")
        self.assertTrue(ctrl.screen_off)

    def test_row_1880_screen_guard_modem_call_states_keep_screen_on_while_call_runs(self):
        class FakeVariant:
            def __init__(self, value):
                self._value = value

            def unpack(self):
                return self._value

        class FakeCallProxy:
            def __init__(self, state):
                self.state = state

            def get_cached_property(self, name):
                return FakeVariant(self.state) if name == "State" else None

        ctrl, _events, scheduled, _releases = self._make_controller()
        ctrl.on_lock_changed(True, True, 1.0)
        self.assertTrue(ctrl.screen_off)

        guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
        guard.controller = ctrl
        call = FakeCallProxy(ks.MM_CALL_RINGING_IN)
        guard._calls = {"/org/freedesktop/ModemManager1/Call/1": call}

        # State 3 (RINGING_IN) wakes locked screen.
        guard._update_calls()
        self.assertFalse(ctrl.screen_off)
        self.assertTrue(ctrl.ringing_in)
        self.assertFalse(ctrl.call_active)

        # State 4 (ACTIVE) after Answer keeps screen on (idle disarmed, not blanked at +10 s).
        call.state = 4
        guard._update_calls()
        self.assertFalse(ctrl.ringing_in)
        self.assertTrue(ctrl.call_active)
        self.assertIsNone(ctrl.on_idle_timeout(time.monotonic() + 30.0))
        self.assertFalse(ctrl.screen_off)

        # State 5 (HELD) and State 1 (DIALING) / 2 (RINGING_OUT) also keep screen on.
        for active_state in (5, 1, 2):
            call.state = active_state
            guard._update_calls()
            self.assertTrue(ctrl.call_active, f"state {active_state} must count as active call")
            self.assertIsNone(ctrl.on_idle_timeout(time.monotonic() + 30.0))
            self.assertFalse(ctrl.screen_off)

        # State 7 (TERMINATED) arms the 7 s idle timer again.
        call.state = 7
        guard._update_calls()
        self.assertFalse(ctrl.ringing_in)
        self.assertFalse(ctrl.call_active)
        self.assertEqual(scheduled[-1], ("schedule", 7.0))
        self.assertEqual(ctrl.on_idle_timeout(ctrl._idle_deadline), "blank")
        self.assertTrue(ctrl.screen_off)

    def test_row_1880_locking_during_active_call_keeps_screen_on_until_hangup(self):
        ctrl, _events, scheduled, _releases = self._make_controller()
        ctrl.on_page_shows((False, True), 0.0)
        ctrl.set_initial_lock(False, True, 0.0)
        ctrl.on_call_state(False, True, 2.0)
        # Auto-lock fires while a call is running: screen must stay on for Hang up / Mute.
        ctrl.on_lock_changed(True, True, 5.0)
        self.assertFalse(ctrl.screen_off)
        self.assertFalse(ctrl.display_off)
        self.assertIsNone(ctrl.on_idle_timeout(30.0))
        # After call ends, 7 s countdown begins and blanks the screen; if call screen disappears
        # before the lock screen paints, the cover still protects unlocked content.
        self.assertEqual(ctrl.on_call_state(False, False, 35.0), "arm_idle")
        self.assertEqual(scheduled[-1], ("schedule", 7.0))
        self.assertEqual(ctrl.on_page_shows((False, False), 35.1), "cover_again")
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_page_shows((True, False), 35.2), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(35.3), "hide_cover")
        self.assertEqual(ctrl.on_idle_timeout(42.3), "blank")
        self.assertTrue(ctrl.screen_off)

    def _awake_on_drawn_lock_screen(self):
        ctrl, events, scheduled, releases = self._make_controller()
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, True, 1.0)
        ctrl.on_page_shows((True, False), 1.2)
        self.assertEqual(ctrl.on_touch(True, 5.0), "wake")
        ctrl.on_cover_release_timeout(5.0 + ks.NEUTRAL_AFTER_SECS)
        self.assertFalse(ctrl.cover_visible)
        events.clear()
        return ctrl, events, scheduled, releases

    def test_row_1880_the_drawn_lock_screen_stays_uncovered_during_a_call_without_a_call_screen(self):
        # An emergency call belongs to the lock screen, and a call can be minimized: no call screen will ever come.
        ctrl, events, _scheduled, _releases = self._awake_on_drawn_lock_screen()
        ctrl.on_call_state(False, True, 6.0)
        ctrl.on_page_shows((True, False), 6.1)
        for t in (7.2, 14.0, 90.0):
            ctrl.on_cover_release_timeout(t)
            self.assertIsNone(ctrl.on_idle_timeout(t))
        self.assertFalse(ctrl.cover_visible)
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(events, [])

    def test_row_1880_the_gap_between_ringing_and_the_call_screen_shows_no_cover(self):
        ctrl, events, _scheduled, releases = self._make_controller()
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, True, 1.0)
        ctrl.on_page_shows((True, False), 1.2)
        ctrl.on_call_state(True, False, 10.0)
        self.assertEqual(ctrl.on_page_shows((True, True), 10.2), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(10.2 + releases[-1][1]), "hide_cover")
        events.clear()
        ctrl.on_call_state(False, True, 12.0)
        ctrl.on_page_shows((True, False), 12.05)
        ctrl.on_page_shows((True, True), 12.3)
        self.assertEqual(events, [])

    def test_row_1880_a_call_answered_before_its_screen_is_drawn_uncovers_the_lock_screen(self):
        ctrl, _events, _scheduled, releases = self._make_controller()
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, True, 1.0)
        ctrl.on_page_shows((True, False), 1.2)
        ctrl.on_call_state(True, False, 10.0)
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_call_state(False, True, 10.1), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(10.1 + releases[-1][1]), "hide_cover")

    def test_row_1880_waking_during_a_call_shows_the_drawn_lock_screen_at_once(self):
        ctrl, _events, _scheduled, releases = self._awake_on_drawn_lock_screen()
        ctrl.on_call_state(False, True, 6.0)
        ctrl.on_power_key(1, 7.0)
        self.assertEqual(ctrl.on_power_key(0, 7.1), "blank")
        self.assertEqual(ctrl.on_touch(True, 9.0), "wake")
        self.assertAlmostEqual(releases[-1][1], ks.WAKE_ABSORB_SECS, places=3)
        self.assertEqual(ctrl.on_cover_release_timeout(9.0 + ks.WAKE_ABSORB_SECS), "hide_cover")

    def test_row_1880_locking_behind_a_running_call_hides_the_unlocked_screen(self):
        # The call is minimized and an app is on the glass when the phone locks.
        ctrl, _events, _scheduled, releases = self._make_controller()
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_call_state(False, True, 2.0)
        ctrl.on_lock_changed(True, True, 5.0)
        self.assertFalse(ctrl.screen_off)
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_page_shows((True, False), 5.3), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(5.3 + releases[-1][1]), "hide_cover")
        self.assertIsNone(ctrl.on_idle_timeout(60.0))
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(ctrl.on_call_state(False, False, 61.0), "arm_idle")
        self.assertEqual(ctrl.on_idle_timeout(68.0), "blank")

    def _locked_while_it_rings(self, page):
        ctrl, events, _scheduled, releases = self._make_controller()
        if page is not None:
            ctrl.on_page_shows(page, 0.0)
        ctrl.on_call_state(True, False, 2.0)
        ctrl.on_lock_changed(True, True, 2.1)
        self.assertFalse(ctrl.screen_off)
        return ctrl, events, releases

    def test_row_1884_locking_before_the_ringing_call_is_drawn_hides_the_open_page(self):
        ctrl, _events, releases = self._locked_while_it_rings((False, False))
        self.assertTrue(ctrl.cover_visible)
        # The lock screen alone is not enough: the call belongs on top of it.
        ctrl.on_page_shows((True, False), 2.3)
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_page_shows((True, True), 2.5), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(2.5 + releases[-1][1]), "hide_cover")
        self.assertFalse(ctrl.screen_off)

    def test_row_1884_a_silent_page_leaves_the_picture_of_a_ringing_call_and_not_black(self):
        ctrl, _events, _releases = self._locked_while_it_rings((False, False))
        self.assertEqual(ctrl.on_cover_release_timeout(2.1 + ks.NEUTRAL_AFTER_SECS), "neutral")
        self.assertFalse(ctrl.screen_off)
        self.assertIsNone(ctrl.on_idle_timeout(60.0))

    def test_row_1884_a_caller_who_gives_up_leaves_the_lock_screen(self):
        ctrl, _events, releases = self._locked_while_it_rings((False, False))
        ctrl.on_page_shows((True, False), 2.3)
        self.assertEqual(ctrl.on_call_state(False, False, 2.6), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(2.6 + releases[-1][1]), "hide_cover")
        self.assertEqual(ctrl.on_idle_timeout(12.0), "blank")

    def test_row_1884_a_lock_that_comes_after_a_short_ring_hides_the_open_page(self):
        # Power darkens the phone, a call lights it and is over before the kernel has written that the phone is locked.
        ctrl, _events, _scheduled, releases = self._make_controller()
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.pin_configured = True
        ctrl.on_power_key(1, 1.0)
        self.assertEqual(ctrl.on_power_key(0, 1.1), "pending_blank")
        self.assertEqual(ctrl.on_unlocked_blank_timeout(1.1 + ks.TALK_SECOND_PRESS_SECS), "blank")
        ctrl.on_call_state(True, False, 1.5)
        ctrl.on_cover_release_timeout(3.0)
        ctrl.on_call_state(False, False, 4.0)
        self.assertFalse(ctrl.cover_visible)
        ctrl.on_lock_changed(True, True, 4.1)
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_page_shows((True, False), 4.3), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(4.3 + releases[-1][1]), "hide_cover")
        self.assertEqual(ctrl.on_idle_timeout(12.0), "blank")

    def test_row_1884_a_drawn_call_and_a_page_without_marks_are_never_covered(self):
        for page in ((False, True), None):
            ctrl, events, _releases = self._locked_while_it_rings(page)
            self.assertFalse(ctrl.cover_visible, page)
            self.assertNotIn("show_cover", events)

    def test_row_1880_a_page_without_marks_covers_by_the_clock_when_locking_during_a_call(self):
        ctrl, _events, _scheduled, releases = self._make_controller()
        ctrl.on_call_state(False, True, 2.0)
        ctrl.on_lock_changed(True, True, 5.0)
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(releases[-1], ("schedule", ks.LOCK_COVER_MIN_LOCK_AGE_SECS))
        self.assertEqual(ctrl.on_cover_release_timeout(5.0 + ks.LOCK_COVER_MIN_LOCK_AGE_SECS), "hide_cover")
        self.assertFalse(ctrl.screen_off)

    def test_row_1880_the_seven_seconds_count_again_when_the_call_ends_under_a_cover(self):
        # The cover goes 0.18 s after the wake; the call ends in between.
        ctrl, _events, scheduled, releases = self._awake_on_drawn_lock_screen()
        ctrl.on_call_state(False, True, 6.0)
        ctrl.on_power_key(1, 7.0)
        ctrl.on_power_key(0, 7.1)
        ctrl.on_touch(True, 9.0)
        self.assertEqual(ctrl.on_call_state(False, False, 9.05), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(9.05 + releases[-1][1]), "hide_cover")
        self.assertEqual(scheduled[-1], ("schedule", 7.0))
        # And with the neutral picture of a page that does not answer.
        ctrl, _events, scheduled, _releases = self._make_controller()
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, True, 1.0)
        ctrl.on_call_state(False, True, 5.0)
        ctrl.on_touch(True, 6.0)
        self.assertEqual(ctrl.on_cover_release_timeout(6.0 + ks.NEUTRAL_AFTER_SECS), "neutral")
        self.assertIsNone(ctrl.on_idle_timeout(60.0))
        self.assertEqual(ctrl.on_call_state(False, False, 61.0), "arm_idle")
        self.assertEqual(ctrl.on_idle_timeout(68.0), "blank")

    def _woken_after_lock(self, *, reports=True):
        ctrl, events, _scheduled, releases = self._make_controller()
        if reports:
            ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, False, 10.0)
        ctrl.on_power_key(1, 10.9)
        self.assertEqual(ctrl.on_power_key(0, 11.0), "wake")
        events.clear()
        return ctrl, events, releases

    def test_row_1617_cover_stays_until_the_page_has_drawn_the_lock_screen(self):
        ctrl, events, releases = self._woken_after_lock()
        # However late the page is, time alone never uncovers the unlocked screen.
        for late in (12.0, 13.5, 14.5, 25.0):
            ctrl.on_cover_release_timeout(late)
            self.assertTrue(ctrl.cover_visible, f"covered at {late}")
        self.assertNotIn("hide_cover", events)
        self.assertEqual(ctrl.on_page_shows((True, False), 26.0), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(26.0 + releases[-1][1]), "hide_cover")
        self.assertFalse(ctrl.cover_visible)

    def test_row_1617_cover_goes_as_soon_as_the_lock_screen_is_drawn(self):
        ctrl, _events, releases = self._woken_after_lock()
        self.assertEqual(ctrl.on_page_shows((True, False), 11.3), "drawn")
        self.assertLess(releases[-1][1], 0.1)
        self.assertEqual(ctrl.on_cover_release_timeout(11.4), "hide_cover")

    def test_row_1617_a_call_uncovers_only_the_call_screen(self):
        # Awake under the cover, and dark: a ringing call never uncovers what the page showed before.
        for dark in (False, True):
            with self.subTest(dark=dark):
                ctrl, events, releases = self._woken_after_lock()
                if dark:
                    ctrl._request_blank(11.1)
                    events.clear()
                self.assertEqual(ctrl.on_call_ringing(True, 11.2), "wake_call" if dark else "hold_cover")
                self.assertFalse(ctrl.display_off, "the glass is on for the call")
                self.assertTrue(ctrl.cover_visible)
                ctrl.on_cover_release_timeout(12.3)
                self.assertTrue(ctrl.cover_visible)
                self.assertNotIn("hide_cover", events)
                self.assertEqual(ctrl.on_page_shows((False, True), 12.4), "drawn")
                self.assertEqual(ctrl.on_cover_release_timeout(12.4 + releases[-1][1]), "hide_cover")

    def test_row_1617_the_unlocked_screen_stays_covered_when_the_call_screen_goes_first(self):
        ctrl, _events, releases = self._woken_after_lock()
        ctrl.on_call_ringing(True, 11.2)
        ctrl.on_page_shows((False, True), 11.3)
        ctrl.on_cover_release_timeout(11.3 + releases[-1][1])
        self.assertFalse(ctrl.cover_visible)
        ctrl.on_call_ringing(False, 14.0)
        self.assertEqual(ctrl.on_page_shows((False, False), 14.1), "cover_again")
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_page_shows((True, False), 14.3), "drawn")

    def test_row_1617_a_silent_page_leaves_a_neutral_picture_and_the_phone_goes_dark_later(self):
        shown = []
        ctrl, events, _scheduled, _releases = self._make_controller(show_neutral=shown.append)
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, False, 10.0)
        self.assertEqual(ctrl.on_touch(True, 11.0), "wake")
        self.assertEqual(ctrl.on_cover_release_timeout(11.0 + ks.NEUTRAL_AFTER_SECS), "neutral")
        self.assertEqual(shown, [False])
        self.assertEqual(ctrl.on_call_ringing(True, 13.0), "hold_cover")
        self.assertEqual(shown, [False, True])
        self.assertIsNone(ctrl.on_idle_timeout(60.0), "stays lit while a call rings")
        self.assertEqual(ctrl.on_call_ringing(False, 61.0), "arm_idle")
        self.assertEqual(ctrl.on_idle_timeout(68.0), "blank")
        self.assertTrue(ctrl.display_off)
        self.assertNotIn("hide_cover", events)

    def test_row_1617_an_old_lock_mark_is_not_taken_for_the_new_lock(self):
        ctrl, _events, releases = self._woken_after_lock()
        ctrl.on_page_shows((True, False), 11.3)
        ctrl.on_cover_release_timeout(11.3 + releases[-1][1])
        # Unlocked and locked again before the page has drawn either.
        ctrl.on_lock_changed(False, False, 12.0)
        ctrl.on_lock_changed(True, False, 12.1)
        self.assertEqual(ctrl.on_touch(True, 12.5), "wake")
        ctrl.on_page_shows((False, False), 12.6)
        self.assertIsNone(ctrl.on_cover_release_timeout(12.8))
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_page_shows((True, False), 12.9), "drawn")

    def test_row_1617_a_page_without_marks_or_loaded_anew_leaves_the_cover_to_the_clock(self):
        ctrl, _events, releases = self._woken_after_lock(reports=False)
        self.assertEqual(ctrl.on_cover_release_timeout(10.0 + ks.LOCK_COVER_MIN_LOCK_AGE_SECS), "hide_cover")
        ctrl, _events, releases = self._woken_after_lock()
        ctrl.on_page_shows(None, 11.5)
        self.assertEqual(ctrl.on_cover_release_timeout(11.5 + releases[-1][1]), "hide_cover")

    def test_row_1617_the_marks_are_read_from_the_page_title(self):
        watcher = ks.ToplevelWatcher()
        watcher._drain = lambda: True
        title = lambda text: {"title": text, "done": True}
        for titles, want in (
            (["Chariox"], None),
            (["Chariox\u2061"], (False, False)),
            (["Sign in", "Chariox\u2060\u2061\u2062"], (True, False)),
            (["Chariox\u2061\u2062\u2063"], (True, True)),
            ([], None),
        ):
            watcher._handles = dict(enumerate(map(title, titles)))
            self.assertEqual(watcher.glass_report(), want, titles)

    def test_row_1617_a_lost_compositor_connection_is_watched_anew(self):
        watched, later, reports = [], [], []

        class FakeGLib:
            class IOCondition:
                IN, ERR, HUP = 1, 8, 16

            io_add_watch = staticmethod(lambda fd, *_: watched.append(fd) or len(watched))
            timeout_add_seconds = staticmethod(lambda secs, run: later.append(run) or 99)

        class FakePage:
            fd, report = 5, (True, False)

            def close(self):
                self.fd = self.report = None

            def fileno(self):
                return self.fd

            def glass_report(self):
                return self.report

            def page_listens(self):
                return False

        guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
        guard._GLib, guard._page = FakeGLib, FakePage()
        guard.controller = type("C", (), {
            "on_page_shows": lambda _self, report, _now: reports.append(report),
            "on_page_listens": lambda *_: None,
        })()
        self.assertFalse(guard._watch_page())
        self.assertTrue(guard._page_says(5, FakeGLib.IOCondition.IN))
        self.assertEqual((watched, reports), ([5], [(True, False), (True, False)]))
        self.assertFalse(guard._page_says(5, FakeGLib.IOCondition.HUP), "the dead connection is not watched on")
        self.assertIsNone(reports[-1])
        guard._page.fd, guard._page.report = 6, (False, True)
        self.assertFalse(later.pop()())
        self.assertEqual((watched, reports[-1]), ([5, 6], (False, True)))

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

    def test_compositor_says_whether_the_seat_is_used(self):
        with tempfile.TemporaryDirectory() as tmp:
            sock = pathlib.Path(tmp) / "wayland-0"
            server = MockWaylandServer(sock, idle_notifier=True)
            heard = []
            client = ks.IdleClient(heard.append, socket_path=sock)
            try:
                self.assertTrue(client.start())
                self.assertEqual(server.idle_timeout_ms, ks.USE_PAUSE_MS)
                server.seat_active(False)
                client.dispatch()
                server.seat_active(True)
                client.dispatch()
                self.assertEqual(heard, [False, True])
            finally:
                server.close()
            with self.assertRaises(OSError):
                client.dispatch()
            client.close()
            # A compositor without the protocol.
            old = pathlib.Path(tmp) / "wayland-1"
            server = MockWaylandServer(old)
            try:
                self.assertFalse(ks.IdleClient(heard.append, socket_path=old).start())
            finally:
                server.close()

    def test_screen_use_joins_touches_and_videos_and_stays_unknown_without_the_compositor(self):
        states = []
        use = ks.ScreenUse(lambda: states.append(use.state()))
        self.assertEqual(use.state(), {})
        # A video alone does not make the use known: unknown must lock.
        early = use.video_starts(":1.1")
        self.assertEqual((use.state(), states), ({}, []))
        use.video_ends(":1.1", early)

        use.on_active(True)
        use.on_active(False)
        use.on_active(True)
        self.assertEqual(states, [
            {"in_use": True, "uses": 1}, {"in_use": False, "uses": 1}, {"in_use": True, "uses": 2},
        ])
        first, second = use.video_starts(":1.1"), use.video_starts(":1.2")
        use.on_active(False)
        self.assertEqual(use.state(), {"in_use": True, "uses": 2}, "a playing video is use")
        use.video_ends(":1.2", first)  # not its own
        use.video_ends(":1.1", first)
        self.assertTrue(use.state()["in_use"], "the second video still plays")
        use.owner_gone(":1.2")
        self.assertEqual(use.state(), {"in_use": False, "uses": 2}, "a crashed app holds nothing")
        use.video_ends(":1.2", second)
        use.on_active(None)
        self.assertEqual(states[-1], {})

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
            # Locked without a configured PIN is preserved (swipe-to-unlock matches kernel).
            lock_file.write_text(json.dumps({"chariox_locked": True}))
            self.assertEqual(ks.parse_lock_state_file(lock_file), (True, False))

            # UI-initiated PIN-less lock blanks display and waking arms the 7s locked idle timer.
            ctrl, events, scheduled, _releases = self._make_controller(auto_commit=True)
            ctrl.set_initial_lock(False, False, 0.0)
            ctrl.on_lock_changed(True, False, 10.0)
            self.assertTrue(ctrl.screen_off)
            self.assertEqual(events, ["show_cover", "cover_committed", "display_off"])
            self.assertEqual(ctrl.on_touch(True, 15.0), "wake")
            release_at = 15.0 + max(ks.WAKE_ABSORB_SECS, ks.LOCK_COVER_WAKE_PAINT_SECS)
            self.assertEqual(ctrl.on_cover_release_timeout(release_at), "hide_cover")
            self.assertEqual(scheduled[-1], ("schedule", 7.0))

            screen_file = tmp_path / "chariox-kiosk-screen.json"
            ks.write_screen_state_file(screen_file, True, pid=os.getpid())
            parsed = json.loads(screen_file.read_text())
            self.assertEqual(parsed, {"screen_blanked": True, "pid": os.getpid()})

    def test_display_power_off_failure_does_not_wedge_screen_off_or_poison_state_file(self):
        # When zwlr_output_power_v1 fails to power off the display, the controller must not
        # wedge screen_off=True (which would make the next power press try to wake an already
        # awake screen) and ScreenGuard must not poison chariox-kiosk-screen.json with True.
        events = []
        fail_off = [True]

        def set_power(on):
            events.append("display_on" if on else "display_off")
            if not on and fail_off[0]:
                return False
            return True

        ctrl = ks.ScreenController(
            show_cover=lambda: events.append("show_cover"),
            hide_cover=lambda: events.append("hide_cover"),
            set_display_power=set_power,
            schedule_idle=lambda secs: events.append(f"idle:{secs}"),
            cancel_idle=lambda: None,
            schedule_cover_release=lambda secs: events.append(f"release:{secs}"),
            cancel_cover_release=lambda: None,
        )
        ctrl.set_initial_lock(False, True, 0.0)
        ctrl.on_power_key(1, 1.0)
        self.assertEqual(ctrl.on_power_key(0, 1.1), "pending_blank")
        self.assertEqual(ctrl.on_unlocked_blank_timeout(1.1 + ks.TALK_SECOND_PRESS_SECS), "blank")
        ctrl.on_cover_committed(1.1 + ks.TALK_SECOND_PRESS_SECS + 0.05)
        self.assertFalse(ctrl.display_off)
        self.assertFalse(ctrl.screen_off)
        self.assertTrue(ctrl.cover_visible)
        # Cover release timer must be scheduled so the user is never stranded on a black cover.
        self.assertTrue(any(ev.startswith("release:") for ev in events))
        # Once lock-paint settle completes, cover hides, idle timer arms, and touch works again.
        ctrl.on_lock_changed(True, True, 1.55)
        t_release = 1.1 + ks.TALK_SECOND_PRESS_SECS + ks.LOCK_COVER_MIN_LOCK_AGE_SECS + 0.05
        self.assertEqual(
            ctrl.on_cover_release_timeout(t_release),
            "hide_cover",
        )
        self.assertFalse(ctrl.cover_visible)
        self.assertEqual(events[-1], "idle:7.0")
        t_touch = t_release + ks.TOUCH_ACTIVITY_COALESCE_SECS + 0.1
        self.assertEqual(ctrl.on_touch(True, t_touch), "reset_idle")

        # Failed 7s locked-idle blank also releases the cover immediately (lock paint already
        # settled) and restores touch + idle timer.
        t_idle = t_touch + 7.0
        self.assertEqual(ctrl.on_idle_timeout(t_idle), "blank")
        ctrl.on_cover_committed(t_idle + 0.05)
        self.assertFalse(ctrl.display_off)
        self.assertFalse(ctrl.screen_off)
        self.assertFalse(ctrl.cover_visible)
        t_touch2 = t_idle + 0.05 + ks.TOUCH_ACTIVITY_COALESCE_SECS + 0.1
        self.assertEqual(ctrl.on_touch(True, t_touch2), "reset_idle")

        # Once output power recovers, the next power press blanks cleanly.
        fail_off[0] = False
        ctrl.on_power_key(1, t_touch2 + 1.0)
        self.assertEqual(ctrl.on_power_key(0, t_touch2 + 1.1), "blank")
        ctrl.on_cover_committed(t_touch2 + 1.15)
        self.assertTrue(ctrl.display_off)
        self.assertTrue(ctrl.screen_off)

        # ScreenGuard._set_display_power(False) writes screen_blanked=False when set_power fails.
        with tempfile.TemporaryDirectory() as tmp:
            guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
            guard.screen_state_path = pathlib.Path(tmp) / "chariox-kiosk-screen.json"

            class FailingOutputPower:
                def __init__(self):
                    self.result = False

                def set_power(self, _on):
                    return self.result

            guard.output_power = FailingOutputPower()
            self.assertFalse(guard._set_display_power(False))
            self.assertFalse(json.loads(guard.screen_state_path.read_text())["screen_blanked"])
            guard.output_power.result = True
            self.assertTrue(guard._set_display_power(False))
            self.assertTrue(json.loads(guard.screen_state_path.read_text())["screen_blanked"])

    def test_input_attach_retries_when_power_devices_missing_and_beyond_ten_attempts(self):
        scheduled = []

        class FakeGLib:
            @staticmethod
            def timeout_add_seconds(secs, fn):
                scheduled.append((secs, fn))
                return len(scheduled)

        guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
        guard._GLib = FakeGLib
        guard._input_watches = {}
        guard._retry_attempts = 0
        guard._retry_source = None

        orig_discover = ks.discover_input_devices
        try:
            ks.discover_input_devices = lambda: ([], [])
            # Even after 12 consecutive empty/denied polls, kiosk_screen keeps retrying with
            # bounded backoff (2, 4, 8, 15s cap) instead of permanently giving up.
            for _ in range(12):
                guard._retry_source = None
                guard._attach_input_devices()
            self.assertEqual(len(scheduled), 12)
            self.assertEqual([s for s, _ in scheduled[:5]], [2, 4, 8, 15, 15])
            self.assertEqual(scheduled[-1][0], 15)
        finally:
            ks.discover_input_devices = orig_discover

    @staticmethod
    def _pack_power_events(events):
        """Pack (timestamp_secs, value) pairs as Linux struct input_event bytes with trailing EV_SYN."""
        raw = bytearray()
        for ts, value in events:
            sec = int(ts)
            usec = int(round((ts - sec) * 1_000_000))
            raw.extend(ks.INPUT_EVENT.pack(sec, usec, ks.EV_KEY, ks.KEY_POWER, value))
            raw.extend(ks.INPUT_EVENT.pack(sec, usec, 0, 0, 0))
        return bytes(raw)

    def _make_input_guard(self, tmp_path, *, locked=True):
        class FakeGLib:
            class IOCondition:
                IN, ERR, HUP = 1, 8, 16

        guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
        guard._GLib = FakeGLib
        guard.screen_state_path = pathlib.Path(tmp_path) / "chariox-kiosk-screen.json"
        guard._input_watches = {}
        guard._retry_attempts = 0
        guard._retry_source = None
        ctrl, events, _scheduled, _releases = self._make_controller(talk=guard._talk, stop_talk=guard._stop_talk)
        ctrl.set_initial_lock(locked, True, 0.0)
        ctrl.on_page_shows((locked, False), 0.0)
        guard.controller = ctrl
        guard._write_state(False)
        return guard, ctrl, events, FakeGLib

    def test_row_2455_double_power_press_read_late_uses_event_time(self):
        # Proof of Row 2455: on a lit lock screen, the first press's blank/power-off can hold the loop
        # longer than TALK_SECOND_PRESS_SECS (0.35 s) before the second press is read. Using event time
        # instead of read time keeps a 140 ms double press working, and keeps two 400 ms presses separate.
        with tempfile.TemporaryDirectory() as tmp:
            guard, ctrl, _events, FakeGLib = self._make_input_guard(tmp, locked=True)
            rfd, wfd = os.pipe()
            os.set_blocking(rfd, False)
            self.addCleanup(os.close, rfd)
            self.addCleanup(os.close, wfd)
            buf = bytearray()
            clock = [100.085]
            orig_monotonic = ks.time.monotonic
            try:
                ks.time.monotonic = lambda: clock[0]

                # Press 1: 80 ms press on a lit lock screen -> starts blanking and turns display off.
                os.write(wfd, self._pack_power_events([(100.000, 1), (100.080, 0)]))
                self.assertTrue(
                    guard._on_input_ready(rfd, FakeGLib.IOCondition.IN, pathlib.Path("/dev/input/event0"), {"power"}, buf)
                )
                self.assertTrue(ctrl.screen_off)
                self.assertTrue(ctrl.display_off)
                self.assertFalse(ctrl.talking)
                self.assertNotIn("talk_pressed_ms", json.loads(guard.screen_state_path.read_text()))

                # Blanking / display power-off stalls the loop for 470 ms (> TALK_SECOND_PRESS_SECS = 0.35 s).
                # Press 2 actually happened 140 ms after Press 1 release (100.220 -> 100.300).
                clock[0] = 100.550
                os.write(wfd, self._pack_power_events([(100.220, 1), (100.300, 0)]))
                self.assertTrue(
                    guard._on_input_ready(rfd, FakeGLib.IOCondition.IN, pathlib.Path("/dev/input/event0"), {"power"}, buf)
                )
                self.assertTrue(ctrl.talking, "140 ms double press read late must start listening")
                self.assertIn("talk_pressed_ms", json.loads(guard.screen_state_path.read_text()))
                self.assertFalse(ctrl.screen_off)
                self.assertFalse(ctrl.display_off)
                # Wake absorb deadline stays anchored to live monotonic time, not the late event timestamp.
                self.assertAlmostEqual(ctrl._cover_release_deadline, 100.550 + ks.WAKE_ABSORB_SECS, places=3)

                # Negative case: two single presses 400 ms apart (> 0.35 s) read together in one delayed batch
                # must NOT be mistaken for a double press.
                guard2, ctrl2, _events2, _ = self._make_input_guard(tmp, locked=True)
                buf2 = bytearray()
                clock[0] = 200.600
                os.write(
                    wfd,
                    self._pack_power_events([(200.000, 1), (200.080, 0), (200.480, 1), (200.560, 0)]),
                )
                self.assertTrue(
                    guard2._on_input_ready(rfd, FakeGLib.IOCondition.IN, pathlib.Path("/dev/input/event0"), {"power"}, buf2)
                )
                self.assertFalse(ctrl2.talking, "two presses 400 ms apart read together must stay two single presses")
                self.assertNotIn("talk_pressed_ms", json.loads(guard2.screen_state_path.read_text()))
                self.assertFalse(ctrl2.screen_off)
            finally:
                ks.time.monotonic = orig_monotonic

    def test_row_2455_short_press_limit_uses_event_time(self):
        with tempfile.TemporaryDirectory() as tmp:
            guard, ctrl, _events, FakeGLib = self._make_input_guard(tmp, locked=True)
            rfd, wfd = os.pipe()
            os.set_blocking(rfd, False)
            self.addCleanup(os.close, rfd)
            self.addCleanup(os.close, wfd)
            buf = bytearray()
            clock = [300.005]
            orig_monotonic = ks.time.monotonic
            try:
                ks.time.monotonic = lambda: clock[0]

                # Short 80 ms press whose release is read 2.0 s late (> SHORT_PRESS_MAX_SECS = 1.5 s)
                # must still count as a short press and blank the screen.
                os.write(wfd, self._pack_power_events([(300.000, 1)]))
                guard._on_input_ready(rfd, FakeGLib.IOCondition.IN, pathlib.Path("/dev/input/event0"), {"power"}, buf)
                clock[0] = 302.005
                os.write(wfd, self._pack_power_events([(300.080, 0)]))
                guard._on_input_ready(rfd, FakeGLib.IOCondition.IN, pathlib.Path("/dev/input/event0"), {"power"}, buf)
                self.assertTrue(ctrl.screen_off, "80 ms press read 2 s late must not be ignored as a long press")

                # Long 1.6 s press whose down and up arrive together in one read batch must be ignored as long,
                # and must not arm a double press for a quick press 100 ms later.
                guard2, ctrl2, _events2, _ = self._make_input_guard(tmp, locked=True)
                buf2 = bytearray()
                clock[0] = 311.750
                os.write(
                    wfd,
                    self._pack_power_events([(310.000, 1), (311.600, 0), (311.700, 1)]),
                )
                guard2._on_input_ready(rfd, FakeGLib.IOCondition.IN, pathlib.Path("/dev/input/event0"), {"power"}, buf2)
                self.assertFalse(ctrl2.screen_off, "1.6 s long press read in one batch must be ignored")
                self.assertFalse(ctrl2.talking, "a long press must not start a double press")
            finally:
                ks.time.monotonic = orig_monotonic

    def test_row_2455_input_attach_requests_monotonic_evdev_clock(self):
        import contextlib
        import errno
        import fcntl
        import io

        order = []
        watches = []

        class FakeGLib:
            class IOCondition:
                IN, ERR, HUP = 1, 8, 16

            @staticmethod
            def io_add_watch(fd, condition, fn, *args):
                order.append(("watch", fd))
                watches.append((fd, fn, args))
                return len(watches)

            @staticmethod
            def timeout_add_seconds(secs, fn):
                return 99

        guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
        guard._GLib = FakeGLib
        guard._input_watches = {}
        guard._retry_attempts = 0
        guard._retry_source = None

        pipes = [os.pipe(), os.pipe()]
        for rfd, wfd in pipes:
            self.addCleanup(os.close, rfd)
            self.addCleanup(os.close, wfd)
        fd_map = {
            "/dev/input/event0": pipes[0][0],
            "/dev/input/event1": pipes[1][0],
        }
        ioctl_calls = []

        def fake_ioctl(fd, request, arg):
            order.append(("ioctl", fd))
            ioctl_calls.append((fd, request, bytes(arg)))
            if fd == pipes[1][0]:
                raise OSError(errno.ENOTTY, "Inappropriate ioctl for device")
            return 0

        orig_discover = ks.discover_input_devices
        orig_open = ks.os.open
        orig_ioctl = fcntl.ioctl
        try:
            ks.discover_input_devices = lambda: (
                [pathlib.Path("/dev/input/event0")],
                [pathlib.Path("/dev/input/event1")],
            )
            ks.os.open = lambda path, _flags: fd_map[path]
            fcntl.ioctl = fake_ioctl
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                guard._attach_input_devices()
        finally:
            ks.discover_input_devices = orig_discover
            ks.os.open = orig_open
            fcntl.ioctl = orig_ioctl

        expected_arg = struct.pack("i", time.CLOCK_MONOTONIC)
        self.assertEqual(
            ioctl_calls,
            [
                (pipes[0][0], ks.EVIOCSCLOCKID, expected_arg),
                (pipes[1][0], ks.EVIOCSCLOCKID, expected_arg),
            ],
        )
        self.assertEqual(
            order,
            [
                ("ioctl", pipes[0][0]),
                ("watch", pipes[0][0]),
                ("ioctl", pipes[1][0]),
                ("watch", pipes[1][0]),
            ],
            "evdev clock must be set to CLOCK_MONOTONIC before watching events",
        )
        self.assertIn("Cannot set monotonic clock", stderr.getvalue())
        self.assertEqual(len(watches), 2)
        # First fd succeeded -> monotonic=True; second fd failed -> monotonic=False.
        self.assertIs(watches[0][2][-1], True)
        self.assertIs(watches[1][2][-1], False)

        # When monotonic=False (EVIOCSCLOCKID unsupported), a realtime-epoch timestamp must not be mixed
        # with monotonic lock cooldowns or timers.
        with tempfile.TemporaryDirectory() as tmp:
            guard2, ctrl2, _events2, FakeGLib2 = self._make_input_guard(tmp, locked=False)
            rfd, wfd = os.pipe()
            os.set_blocking(rfd, False)
            self.addCleanup(os.close, rfd)
            self.addCleanup(os.close, wfd)
            buf = bytearray()
            clock = [40.08]
            orig_monotonic = ks.time.monotonic
            try:
                ks.time.monotonic = lambda: clock[0]
                ctrl2.on_lock_changed(True, True, 40.08)
                self.assertTrue(ctrl2.screen_off)
                clock[0] = 40.095
                # Realtime-epoch timestamp (2026) would falsely exceed the 0.25 s lock cooldown if treated as monotonic.
                os.write(wfd, self._pack_power_events([(1_798_000_000.0, 1), (1_798_000_000.05, 0)]))
                guard2._on_input_ready(
                    rfd, FakeGLib2.IOCondition.IN, pathlib.Path("/dev/input/event0"), {"power"}, buf, False
                )
                self.assertTrue(ctrl2.screen_off, "non-monotonic event timestamp must fall back to time.monotonic()")
            finally:
                ks.time.monotonic = orig_monotonic

    def test_row_2394_cover_never_uncovers_ended_call_screen_when_hung_page_wakes(self):
        # Locked phone, page hangs during an answered call -> neutral cover -> call ends.
        # When the waking page briefly reports page_call=True (over the lock screen), the cover
        # must stay up until the page drops page_call and shows only the lock screen.
        ctrl, events, _scheduled, releases = self._make_controller()
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, True, 1.0)
        ctrl.on_call_state(True, False, 5.0)
        ctrl.on_cover_release_timeout(5.0 + ks.NEUTRAL_AFTER_SECS)
        self.assertTrue(ctrl.cover_visible)
        self.assertTrue(ctrl.cover_neutral)
        ctrl.on_call_state(False, True, 7.0)
        ctrl.on_call_state(False, False, 10.0)
        events.clear()

        self.assertIsNone(ctrl.on_page_shows((True, True), 11.0))
        self.assertTrue(ctrl.cover_visible, "must not uncover while page still reports an ended call")
        ctrl.on_cover_release_timeout(12.5)
        self.assertTrue(ctrl.cover_visible, "timeout must stay covered while ended call is still on the page")
        self.assertNotIn("hide_cover", events)

        self.assertEqual(ctrl.on_page_shows((True, False), 11.2), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(11.2 + releases[-1][1]), "hide_cover")
        self.assertFalse(ctrl.cover_visible)

        # If the call ends while the cover is up and the hung page already had page_call=True,
        # on_call_state(False, False) must also keep the cover up until page_call clears.
        ctrl2, events2, _scheduled2, releases2 = self._make_controller()
        ctrl2.on_page_shows((True, True), 0.0)
        ctrl2.on_call_state(False, True, 1.0)
        ctrl2.on_lock_changed(True, True, 2.0)
        ctrl2.on_power_key(1, 3.0)
        ctrl2.on_power_key(0, 3.1)
        ctrl2.on_touch(True, 5.0)
        self.assertTrue(ctrl2.cover_visible)
        events2.clear()
        self.assertNotEqual(ctrl2.on_call_state(False, False, 5.05), "drawn")
        ctrl2.on_cover_release_timeout(6.5)
        self.assertTrue(ctrl2.cover_visible, "ended call still on glass stays covered")
        self.assertNotIn("hide_cover", events2)
        self.assertEqual(ctrl2.on_page_shows((True, False), 6.6), "drawn")
        self.assertEqual(ctrl2.on_cover_release_timeout(6.6 + releases2[-1][1]), "hide_cover")

    def test_row_2429_unlocked_talk_stop_touch_dismiss_and_mid_talk_lock(self):
        # 1. Unlocked double press starts talk with zero cover/blank; single Power stops talk without locking;
        #    a following single Power press locks and blanks at +0.35 s.
        blank_timers = []
        talks = []
        ctrl, events, _sched, _rel = self._make_controller(
            talk=talks.append,
            schedule_unlocked_blank=lambda secs: blank_timers.append(("schedule", secs)),
            cancel_unlocked_blank=lambda: blank_timers.append(("cancel", None)),
        )
        ctrl.set_initial_lock(False, True, 0.0)
        ctrl.on_page_shows((False, False), 0.0)
        self.assertIsNone(ctrl.on_power_key(1, 10.0))
        self.assertEqual(ctrl.on_power_key(0, 10.08), "pending_blank")
        self.assertEqual(blank_timers[-1], ("schedule", ks.TALK_SECOND_PRESS_SECS))
        self.assertEqual(ctrl.on_power_key(1, 10.22), "talk")
        self.assertEqual(blank_timers[-1], ("cancel", None))
        self.assertIsNone(ctrl.on_power_key(0, 10.30))
        self.assertEqual((talks, events, ctrl.cover_visible, ctrl.screen_off), ([True], [], False, False))

        # Single Power press while unlocked talk is active only stops talk (no blank, no cover);
        # a following single Power press outside the 0.35 s double-press window locks and blanks.
        self.assertIsNone(ctrl.on_power_key(1, 12.0))
        self.assertEqual(ctrl.on_power_key(0, 12.08), "stop_talk")
        self.assertEqual((talks, events, ctrl.talking, ctrl.screen_off), ([True, False], [], False, False))

        self.assertIsNone(ctrl.on_power_key(1, 12.50))
        self.assertEqual(ctrl.on_power_key(0, 12.58), "pending_blank")
        self.assertEqual(ctrl.on_unlocked_blank_timeout(12.58 + ks.TALK_SECOND_PRESS_SECS), "blank")
        self.assertTrue(ctrl.screen_off)
        self.assertEqual(talks, [True, False])

        # 2. Touch Stop/Close on the unlocked panel reaches the kernel via LockCommand::Talk(false),
        #    and the kernel's own ended state clears talking so the next Power press locks cleanly.
        #    A missing page_listens mark alone never ends talk.
        talks2 = []
        ctrl2, events2, _sched2, _rel2 = self._make_controller(talk=talks2.append)
        ctrl2.set_initial_lock(False, True, 0.0)
        ctrl2.on_power_key(1, 20.0)
        ctrl2.on_power_key(0, 20.08)
        self.assertEqual(ctrl2.on_power_key(1, 20.22), "talk")
        ctrl2.on_power_key(0, 20.30)
        ctrl2.on_page_listens(True, 20.40)
        self.assertTrue(ctrl2.talking)
        ctrl2.on_page_listens(False, 21.0)
        self.assertTrue(ctrl2.talking, "missing listens mark must not end unlocked talk")
        ctrl2.on_kernel_talk_ended(22.0)
        self.assertFalse(ctrl2.talking)
        self.assertEqual(talks2, [True, False])
        ctrl2.on_power_key(1, 25.0)
        self.assertEqual(ctrl2.on_power_key(0, 25.08), "pending_blank")
        self.assertEqual(ctrl2.on_unlocked_blank_timeout(25.08 + ks.TALK_SECOND_PRESS_SECS), "blank")
        self.assertTrue(ctrl2.screen_off)

        # 3. If the phone locks in between while unlocked talk is running, unlocked talk ends and screen blanks.
        talks3 = []
        ctrl3, _events3, _sched3, _rel3 = self._make_controller(talk=talks3.append)
        ctrl3.set_initial_lock(False, True, 0.0)
        ctrl3.on_power_key(1, 30.0)
        ctrl3.on_power_key(0, 30.08)
        self.assertEqual(ctrl3.on_power_key(1, 30.22), "talk")
        ctrl3.on_power_key(0, 30.30)
        ctrl3.on_lock_changed(True, True, 31.0)
        self.assertFalse(ctrl3.talking)
        self.assertTrue(ctrl3.screen_off)
        self.assertEqual(talks3, [True, False])

    def test_tracker_1464_double_press_during_unlocked_talk_and_triple_press(self):
        # 1. Double press while unlocked talk is running (listening/thinking/speaking) stops old talk
        #    and starts a fresh talk in order [False, True] without blanking or covering.
        talks = []
        ctrl, events, _sched, _rel = self._make_controller(talk=talks.append)
        ctrl.set_initial_lock(False, True, 0.0)
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_power_key(1, 10.0)
        ctrl.on_power_key(0, 10.04)
        self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
        ctrl.on_power_key(0, 10.22)
        ctrl.on_page_listens(True, 10.30)
        self.assertEqual(talks, [True])

        # Row 3218 (F1): two quick presses on Power that END a talk are used up and start nothing
        # (neither starting Talk 2 nor blanking/locking). A fresh double press afterwards starts Talk 2.
        self.assertIsNone(ctrl.on_power_key(1, 15.0))
        self.assertEqual(ctrl.on_power_key(0, 15.04), "stop_talk")
        self.assertEqual(ctrl.on_power_key(1, 15.19), "stop_talk_second_press")
        self.assertIsNone(ctrl.on_power_key(0, 15.23))
        self.assertEqual(talks, [True, False])
        self.assertEqual((events, ctrl.cover_visible, ctrl.screen_off, ctrl.talking), ([], False, False, False))

        # Fresh double press right afterwards starts Talk 2 cleanly while page_listens is still True.
        self.assertIsNone(ctrl.on_power_key(1, 15.50))
        self.assertEqual(ctrl.on_power_key(0, 15.54), "stop_talk")
        # Once page_listens is cleared by kernel end or after stop_talk, a fresh double press starts Talk 2.
        ctrl.on_page_listens(False, 15.60)
        self.assertIsNone(ctrl.on_power_key(1, 16.00))
        self.assertEqual(ctrl.on_power_key(0, 16.04), "pending_blank")
        self.assertEqual(ctrl.on_power_key(1, 16.19), "talk")
        self.assertIsNone(ctrl.on_power_key(0, 16.23))
        self.assertEqual(talks, [True, False, True])
        self.assertEqual((events, ctrl.cover_visible, ctrl.screen_off, ctrl.talking), ([], False, False, True))

        # Slow page or missing listens mark never ends Talk early; only the kernel's own ended state does.
        ctrl.on_page_listens(False, 16.5)
        self.assertTrue(ctrl.talking, "stale listens=False before new panel reports must not cancel restarted Talk")
        self.assertEqual(talks, [True, False, True])
        ctrl.on_page_listens(True, 18.2)
        self.assertTrue(ctrl.talking)
        ctrl.on_page_listens(False, 19.0)
        self.assertTrue(ctrl.talking, "missing listens mark must not end restarted Talk")
        ctrl.on_kernel_talk_ended(19.5)
        self.assertFalse(ctrl.talking)
        self.assertEqual(talks, [True, False, True, False])

        # 1b) First Talk after a restart where the page takes 3 s to report listening.
        ctrl.on_power_key(1, 25.0)
        ctrl.on_power_key(0, 25.04)
        self.assertEqual(ctrl.on_power_key(1, 25.18), "talk")
        ctrl.on_power_key(0, 25.22)
        ctrl.on_page_listens(False, 26.0)  # no-op while page has not drawn yet
        self.assertTrue(ctrl.talking)
        ctrl.on_page_listens(True, 28.2)   # +3.0 s slow page finally reports listening
        self.assertTrue(ctrl.talking)
        self.assertEqual(talks, [True, False, True, False, True])
        ctrl.on_kernel_talk_ended(29.0)
        self.assertFalse(ctrl.talking)

        # 2. Press within 0.3 s after unlocked double-press is debounced; press after >= 0.3 s stops
        #    talk while staying lit & unlocked.
        ctrl.on_power_key(1, 40.0)
        self.assertEqual(ctrl.on_power_key(0, 40.04), "pending_blank")
        self.assertEqual(ctrl.on_power_key(1, 40.18), "talk")
        self.assertIsNone(ctrl.on_power_key(0, 40.22))
        self.assertIsNone(ctrl.on_power_key(1, 40.38))
        self.assertEqual(ctrl.on_power_key(0, 40.42), "talk_debounced")
        self.assertTrue(ctrl.talking)
        self.assertIsNone(ctrl.on_power_key(1, 40.55))
        self.assertEqual(ctrl.on_power_key(0, 40.59), "stop_talk")
        self.assertEqual((events, ctrl.cover_visible, ctrl.screen_off, ctrl.talking), ([], False, False, False))
        # Row 3218 (F1): second quick press within 0.35 s after stop_talk is absorbed (starts nothing,
        # never blanks); a fresh double press right afterwards starts talk again.
        self.assertEqual(ctrl.on_power_key(1, 40.75), "stop_talk_second_press")
        self.assertIsNone(ctrl.on_power_key(0, 40.79))
        self.assertFalse(ctrl.talking)
        self.assertFalse(ctrl.screen_off)
        self.assertIsNone(ctrl.on_power_key(1, 40.95))
        self.assertEqual(ctrl.on_power_key(0, 40.99), "pending_blank")
        self.assertEqual(ctrl.on_power_key(1, 41.15), "talk")
        self.assertIsNone(ctrl.on_power_key(0, 41.19))
        self.assertTrue(ctrl.talking)
        self.assertFalse(ctrl.screen_off)

    def test_tracker_1464_screen_guard_talk_pressed_ms_is_strictly_monotonic(self):
        with tempfile.TemporaryDirectory() as tmp:
            guard, _ctrl, _events, _FakeGLib = self._make_input_guard(tmp, locked=False)
            guard._last_talk_pressed_ms = 0
            orig_monotonic = ks.time.monotonic
            try:
                # Even if two talk starts happen within the same millisecond, ScreenGuard._talk(True)
                # must emit a strictly larger talk_pressed_ms (and > talk_stop_ms) without ever resetting to null.
                ks.time.monotonic = lambda: 50.0001
                guard._talk(True)
                first_ms = json.loads(guard.screen_state_path.read_text())["talk_pressed_ms"]
                guard._stop_talk()
                stop_ms = json.loads(guard.screen_state_path.read_text())["talk_stop_ms"]
                self.assertGreaterEqual(stop_ms, first_ms)
                guard._talk(False)
                self.assertEqual(json.loads(guard.screen_state_path.read_text())["talk_pressed_ms"], first_ms)
                ks.time.monotonic = lambda: 50.0004
                guard._talk(True)
                second_ms = json.loads(guard.screen_state_path.read_text())["talk_pressed_ms"]
                self.assertGreater(second_ms, first_ms)
                self.assertGreater(second_ms, stop_ms)
            finally:
                ks.time.monotonic = orig_monotonic

    def test_row2557_wake_talk_lights_dark_locked_screen_and_ignores_unlocked_or_call(self):
        events = []
        ctrl = ks.ScreenController(
            show_cover=lambda: events.append("show_cover"),
            hide_cover=lambda: events.append("hide_cover"),
            set_display_power=lambda on: (events.append(f"dpms:{on}"), True)[1],
            schedule_idle=lambda s: events.append("schedule_idle"),
            cancel_idle=lambda: events.append("cancel_idle"),
            schedule_cover_release=lambda s: events.append("schedule_release"),
            cancel_cover_release=lambda: events.append("cancel_release"),
        )
        ctrl.set_initial_lock(True, True, 1.0)
        ctrl.on_page_shows((True, False), 1.5)
        ctrl.on_lock_changed(True, True, 2.0)
        # Blank screen while locked.
        ctrl.on_power_key(1, 3.0)
        self.assertEqual(ctrl.on_power_key(0, 3.1), "blank")
        ctrl.on_cover_committed(3.2)
        self.assertTrue(ctrl.screen_off)
        self.assertTrue(ctrl.display_off)

        # Accepted "Hey phone" wakes the locked panel without unlocking.
        events.clear()
        self.assertEqual(ctrl.on_wake_talk(5.0), "wake_talk")
        self.assertFalse(ctrl.screen_off)
        self.assertFalse(ctrl.display_off)
        self.assertIn("dpms:True", events)

        # Already awake -> returns already_awake and keeps screen lit.
        self.assertEqual(ctrl.on_wake_talk(5.5), "already_awake")
        self.assertFalse(ctrl.screen_off)

        # Ignored during incoming call.
        ctrl.on_call_state(True, False, 6.0)
        self.assertIsNone(ctrl.on_wake_talk(6.1))
        ctrl.on_call_state(False, False, 6.5)

        # Ignored when unlocked.
        ctrl.on_lock_changed(False, True, 7.0)
        self.assertIsNone(ctrl.on_wake_talk(7.1))

    def test_row2557_power_stops_unlocked_talk_without_locking_even_after_mic_finish(self):
        stops = []
        talks = []
        ctrl = ks.ScreenController(
            show_cover=lambda: None,
            hide_cover=lambda: None,
            set_display_power=lambda on: True,
            schedule_idle=lambda s: None,
            cancel_idle=lambda: None,
            schedule_cover_release=lambda s: None,
            cancel_cover_release=lambda: None,
            talk=lambda on: talks.append(on),
            stop_talk=lambda: stops.append("stop"),
        )
        ctrl.set_initial_lock(False, True, 1.0)
        ctrl.on_page_listens(True, 2.0)

        # Case 1: Unlocked panel listening/reading (talking=False, page_listens=True) -> Power stops talk.
        ctrl.on_power_key(1, 3.0)
        self.assertEqual(ctrl.on_power_key(0, 3.1), "stop_talk")
        self.assertEqual(len(stops), 1)
        self.assertFalse(ctrl.screen_off, "Power while unlocked page_listens must not blank screen")

        # Case 2: Active talking=True (after double press + mic-finish button cleared kernel talk_press
        # while kiosk still has talking=True and page_listens=True) -> explicit stop_talk still fires!
        ctrl.talking = True
        ctrl.on_power_key(1, 4.0)
        self.assertEqual(ctrl.on_power_key(0, 4.1), "stop_talk")
        self.assertEqual(len(stops), 2)
        self.assertFalse(ctrl.talking)
        self.assertFalse(ctrl.screen_off)

    def test_row2557_guard_syncs_wake_talk_file_and_writes_talk_stop_ms(self):
        with tempfile.TemporaryDirectory() as tmp:
            guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
            guard.screen_state_path = pathlib.Path(tmp) / "chariox-kiosk-screen.json"
            guard.use = None
            guard._blanked = False
            guard._talk_pressed_ms = None
            guard._talk_stop_ms = None
            guard._last_wake_talk_ms = None
            wakes = []

            class DummyCtrl:
                def on_wake_talk(self, now):
                    wakes.append(now)
                    return "wake_talk"

            guard.controller = DummyCtrl()
            guard._stop_talk()
            state = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))
            self.assertIsInstance(state.get("talk_stop_ms"), int)
            first_stop = state["talk_stop_ms"]
            guard._stop_talk()
            state2 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))
            self.assertGreater(state2["talk_stop_ms"], first_stop)

            wake_file = pathlib.Path(tmp) / "chariox-kiosk-wake-talk"
            wake_file.write_text(json.dumps({"wake_talk_ms": 12345}), encoding="utf-8")
            guard._sync_wake_talk_file()
            guard._sync_wake_talk_file()
            self.assertEqual(len(wakes), 1, "same wake_talk_ms must wake once")
            wake_file.write_text(json.dumps({"wake_talk_ms": 12346}), encoding="utf-8")
            guard._sync_wake_talk_file()
            self.assertEqual(len(wakes), 2, "new wake_talk_ms wakes again")

    def test_row_3150_power_within_300ms_of_talk_start_is_debounced_locked_and_unlocked(self):
        for locked in (False, True):
            stops = []
            talks = []
            ctrl, events, _sched, _rel = self._make_controller(
                talk=talks.append,
                stop_talk=lambda: stops.append(1),
            )
            ctrl.set_initial_lock(locked, True, 0.0)
            ctrl.on_page_shows((locked, False), 0.0)
            # Double press starts listening at t=10.18
            ctrl.on_power_key(1, 10.0)
            ctrl.on_power_key(0, 10.04)
            self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
            ctrl.on_power_key(0, 10.22)
            self.assertTrue(ctrl.talking)
            # Bounce press within 0.30 s (10.35..10.39 -> +0.21 s) must be ignored (debounced).
            ctrl.on_power_key(1, 10.35)
            res = ctrl.on_power_key(0, 10.39)
            self.assertNotEqual(res, "stop_talk", f"locked={locked}: press <0.3s must be debounced")
            self.assertNotEqual(res, "blank", f"locked={locked}: press <0.3s must not blank")
            self.assertEqual(stops, [], f"locked={locked}: press <0.3s must not emit stop_talk")
            self.assertTrue(ctrl.talking, f"locked={locked}: talking must remain active after debounced press")
            self.assertFalse(ctrl.screen_off, f"locked={locked}: screen must stay lit")
            # Power press after >= 0.30 s (10.60..10.64 -> +0.46 s) ends & keeps words cleanly.
            ctrl.on_power_key(1, 10.60)
            self.assertEqual(ctrl.on_power_key(0, 10.64), "stop_talk")
            self.assertEqual(len(stops), 1)
            self.assertFalse(ctrl.screen_off, f"locked={locked}: Power finishing listening keeps screen lit")

    def test_row_2562_locked_power_while_listening_stops_without_blanking_while_idle_still_blanks(self):
        stops = []
        ctrl, _events, _sched, _rel = self._make_controller(stop_talk=lambda: stops.append(1))
        ctrl.set_initial_lock(True, True, 0.0)
        ctrl.on_page_shows((True, False), 0.0)
        # "Hey phone" or double-press listening on lock screen -> Power finishes & keeps screen lit.
        ctrl.on_page_listens(True, 5.0)
        ctrl.on_power_key(1, 6.0)
        self.assertEqual(ctrl.on_power_key(0, 6.05), "stop_talk")
        self.assertEqual(len(stops), 1)
        self.assertFalse(ctrl.screen_off, "Power ending listening on lock screen must keep screen lit to show/speak answer")
        # Once talk ends and screen is idle, single Power press still blanks as before.
        ctrl.on_page_listens(False, 7.0)
        ctrl.on_power_key(1, 8.0)
        self.assertEqual(ctrl.on_power_key(0, 8.05), "blank")
        self.assertTrue(ctrl.screen_off)

    def test_row_3150_idle_timeout_never_darkens_while_talking_or_listening(self):
        ctrl, _events, _sched, _rel = self._make_controller()
        ctrl.set_initial_lock(True, True, 0.0)
        ctrl.on_page_shows((True, False), 0.0)
        ctrl.on_cover_release_timeout(1.0)
        # Double press starts listening (even before slow mic causes page_listens=True).
        ctrl.on_power_key(1, 10.0)
        ctrl.on_power_key(0, 10.04)
        self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
        ctrl.on_power_key(0, 10.22)
        ctrl.on_page_shows((True, False), 10.30)
        ctrl.on_cover_release_timeout(11.0)
        self.assertFalse(ctrl.cover_visible)
        self.assertFalse(ctrl.screen_off)
        self.assertIsNone(ctrl.on_idle_timeout(11.0 + ctrl.idle_secs + 5.0))
        self.assertFalse(ctrl.screen_off, "idle timeout must never darken screen while talking is active")

    def test_row_3150_unlock_while_listening_keeps_talk_active(self):
        talks = []
        ctrl, _events, _sched, _rel = self._make_controller(talk=talks.append)
        ctrl.set_initial_lock(True, True, 0.0)
        ctrl.on_page_shows((True, False), 0.0)
        ctrl.on_power_key(1, 10.0)
        ctrl.on_power_key(0, 10.04)
        self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
        ctrl.on_power_key(0, 10.22)
        ctrl.on_page_listens(True, 10.30)
        # Unlocking while listening must NOT call _end_talk(); it hands off cleanly to unlocked talk.
        ctrl.on_lock_changed(False, True, 11.0)
        self.assertTrue(ctrl.talking, "unlocking while listening must keep talking active instead of discarding")
        self.assertEqual(talks, [True], "unlocking while listening must not clear talk_pressed_ms")

    def test_row_2796_unlocked_talk_restart_with_continuous_page_listens_never_swallows_power(self):
        talks = []
        stops = []
        ctrl, _events, _sched, _rel = self._make_controller(talk=talks.append, stop_talk=lambda: stops.append(1))
        ctrl.set_initial_lock(False, True, 0.0)
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_power_key(1, 10.0)
        ctrl.on_power_key(0, 10.04)
        self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
        ctrl.on_power_key(0, 10.22)
        ctrl.on_page_listens(True, 10.30)

        # Row 3218 (F1): double press to end Talk 1 uses up both presses without restarting Talk 2.
        ctrl.on_power_key(1, 15.0)
        self.assertEqual(ctrl.on_power_key(0, 15.04), "stop_talk")
        self.assertEqual(ctrl.on_power_key(1, 15.19), "stop_talk_second_press")
        ctrl.on_power_key(0, 15.23)
        self.assertFalse(ctrl.talking)
        ctrl.on_page_listens(False, 15.40)

        # A fresh double press starts Talk 2; panel mark dropping alone never ends Talk 2, and
        # kernel ending Talk 2 clears talking cleanly so the next single press locks/blanks.
        ctrl.on_power_key(1, 16.0)
        self.assertEqual(ctrl.on_power_key(0, 16.04), "pending_blank")
        self.assertEqual(ctrl.on_power_key(1, 16.19), "talk")
        ctrl.on_power_key(0, 16.23)
        ctrl.on_page_listens(True, 16.30)
        self.assertTrue(ctrl.talking)
        self.assertTrue(ctrl.page_listens)

        ctrl.on_page_listens(False, 18.0)
        self.assertTrue(ctrl.talking, "missing listens mark must not end restarted Talk")
        ctrl.on_kernel_talk_ended(18.2)
        self.assertFalse(ctrl.talking, "kernel ending continuous restarted Talk must clear talking")
        self.assertEqual(talks, [True, False, True, False])

        # Next single Power press must NOT be swallowed as stop_talk; it must enter pending_blank.
        ctrl.on_power_key(1, 20.0)
        self.assertEqual(ctrl.on_power_key(0, 20.04), "pending_blank")

    def test_row_3150_missing_listens_mark_never_ends_talk_open_or_locked(self):
        for locked in (False, True):
            with self.subTest(locked=locked):
                talks = []
                ctrl, _events, _sched, _rel = self._make_controller(talk=talks.append)
                ctrl.set_initial_lock(locked, True, 0.0)
                ctrl.on_page_shows((locked, False), 0.0)
                if locked:
                    ctrl.on_cover_release_timeout(1.0)
                ctrl.on_power_key(1, 10.0)
                ctrl.on_power_key(0, 10.04)
                self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
                ctrl.on_power_key(0, 10.22)
                ctrl.on_page_listens(True, 10.30)
                self.assertTrue(ctrl.talking)
                self.assertEqual(talks, [True])

                # A vanishing listens mark (brief, long, repeated, or page reload) must NEVER end talk.
                ctrl.on_page_listens(False, 11.0)
                self.assertTrue(ctrl.talking, f"locked={locked}: on_page_listens(False) must never end talk")
                self.assertEqual(talks, [True], f"locked={locked}: talk_pressed_ms must stay set")
                ctrl.on_page_shows(None, 11.5)
                self.assertTrue(ctrl.talking, f"locked={locked}: lost/reloaded page must never end talk")
                self.assertEqual(talks, [True])
                ctrl.on_page_listens(True, 12.0)
                ctrl.on_page_listens(False, 14.0)
                self.assertTrue(ctrl.talking, f"locked={locked}: repeated listens drop must never end talk")
                self.assertEqual(talks, [True])
                if locked:
                    self.assertIsNone(ctrl.on_idle_timeout(30.0))
                    self.assertFalse(ctrl.screen_off, "locked screen must stay lit while talking even if mark drops")

                # Only the kernel's own word ends talk cleanly without needing Power.
                ctrl.on_kernel_talk_ended(15.0)
                self.assertFalse(ctrl.talking)
                self.assertEqual(talks, [True, False])
                ctrl.on_power_key(1, 16.0)
                self.assertEqual(ctrl.on_power_key(0, 16.04), "blank" if locked else "pending_blank")

    def test_row_3150_page_reload_and_compositor_hup_never_end_talk(self):
        for locked in (False, True):
            with self.subTest(locked=locked):
                with tempfile.TemporaryDirectory() as tmp:
                    guard, ctrl, _events, FakeGLib = self._make_input_guard(tmp, locked=locked)

                    class PageGLib(FakeGLib):
                        @staticmethod
                        def timeout_add_seconds(_secs, _cb):
                            return 99

                    guard._GLib = PageGLib
                    guard._page_source = None

                    class FakePage:
                        def __init__(self):
                            self.fd = 11
                            self.report = (locked, False)
                            self.listens = False

                        def fileno(self):
                            return self.fd

                        def close(self):
                            self.fd = None
                            self.report = None
                            self.listens = False

                        def glass_report(self):
                            return self.report

                        def page_listens(self):
                            return self.listens

                    guard._page = FakePage()
                    ctrl.on_power_key(1, 10.0)
                    ctrl.on_power_key(0, 10.04)
                    self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
                    ctrl.on_power_key(0, 10.22)
                    guard._page.listens = True
                    guard._page_says(11, FakeGLib.IOCondition.IN)
                    before_ms = json.loads(guard.screen_state_path.read_text(encoding="utf-8")).get("talk_pressed_ms")
                    self.assertIsInstance(before_ms, int)

                    # Compositor HUP / page reload clears page_listens -> talk MUST stay active!
                    guard._page_says(11, FakeGLib.IOCondition.HUP)
                    self.assertTrue(ctrl.talking)
                    after_ms = json.loads(guard.screen_state_path.read_text(encoding="utf-8")).get("talk_pressed_ms")
                    self.assertEqual(after_ms, before_ms, "compositor HUP / page reload must not clear talk_pressed_ms")

    def test_row_3150_kernel_talk_state_file_ends_talk_and_ignores_stale_press(self):
        with tempfile.TemporaryDirectory() as tmp:
            guard, ctrl, _events, FakeGLib = self._make_input_guard(tmp, locked=False)
            guard._GLib = FakeGLib
            state_file = pathlib.Path(tmp) / ks.TALK_STATE_FILENAME

            # Press 1 starts talk (T1).
            ctrl.on_power_key(1, 10.0)
            ctrl.on_power_key(0, 10.04)
            self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
            ctrl.on_power_key(0, 10.22)
            t1 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]

            # Kernel confirms active for T1.
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": True, "talk_pressed_ms": t1, "updated_ms": t1,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertTrue(ctrl.talking)
            self.assertTrue(ctrl.kernel_talk_active)

            # User stops T1 and starts a fresh double press T2 > T1; stale active=false for T1 arrives
            # after T2 and must be ignored (F9: S < N).
            ctrl.on_power_key(1, 12.0)
            self.assertEqual(ctrl.on_power_key(0, 12.04), "stop_talk")
            ctrl.on_power_key(1, 12.50)
            self.assertEqual(ctrl.on_power_key(0, 12.54), "pending_blank")
            self.assertEqual(ctrl.on_power_key(1, 12.68), "talk")
            ctrl.on_power_key(0, 12.72)
            t2 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]
            self.assertGreater(t2, t1)

            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": False, "talk_pressed_ms": t1, "updated_ms": t2 + 5,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertTrue(ctrl.talking, "stale end for T1 must not cancel fresh double press T2")
            self.assertEqual(json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"], t2)

            # Matching kernel end for T2: clears talking WITHOUT writing talk_stop_ms or clearing talk_pressed_ms.
            stop_before = json.loads(guard.screen_state_path.read_text(encoding="utf-8")).get("talk_stop_ms")
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": False, "talk_pressed_ms": t2, "updated_ms": t2 + 10,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertFalse(ctrl.talking)
            self.assertFalse(ctrl.kernel_talk_active)
            after_state = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))
            self.assertEqual(after_state["talk_pressed_ms"], t2)
            self.assertEqual(after_state.get("talk_stop_ms"), stop_before, "kernel-ended talk must not bump talk_stop_ms")
            guard._unwatch_kernel_pid()

            # Directory monitor dispatch routes chariox-kiosk-talk-state events directly to _sync_talk_state_file.
            class FakeFileObj:
                def __init__(self, name):
                    self._name = name
                def get_basename(self):
                    return self._name

            ctrl.on_power_key(1, 15.0)
            ctrl.on_power_key(0, 15.04)
            self.assertEqual(ctrl.on_power_key(1, 15.18), "talk")
            ctrl.on_power_key(0, 15.22)
            t3 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": False, "talk_pressed_ms": t3, "updated_ms": t3 + 5,
            }), encoding="utf-8")
            guard._on_wake_talk_dir_event(None, FakeFileObj(ks.TALK_STATE_FILENAME), None, None)
            self.assertFalse(ctrl.talking)
            self.assertEqual(json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"], t3)
            guard._unwatch_kernel_pid()

    def test_row_3150_kernel_gone_or_restarted_clears_talking_without_guessing(self):
        import select
        import subprocess

        # 1. Kernel restarts (new pid writes active=false, talk_pressed_ms=null).
        with tempfile.TemporaryDirectory() as tmp:
            guard, ctrl, _events, FakeGLib = self._make_input_guard(tmp, locked=False)
            guard._GLib = FakeGLib
            state_file = pathlib.Path(tmp) / ks.TALK_STATE_FILENAME
            ctrl.on_power_key(1, 10.0)
            ctrl.on_power_key(0, 10.04)
            self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
            ctrl.on_power_key(0, 10.22)
            t1 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]

            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": False, "talk_pressed_ms": None, "updated_ms": t1 + 50,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertFalse(ctrl.talking, "restarted kernel writing active=false clears talking")
            self.assertEqual(json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"], t1)
            guard._unwatch_kernel_pid()

        # 2. Kernel dies (SIGKILL, never writes active=false): pidfd becomes readable and clears talking.
        with tempfile.TemporaryDirectory() as tmp:
            guard, ctrl, _events, FakeGLib = self._make_input_guard(tmp, locked=True)
            watched = []

            class PidGLib(FakeGLib):
                @staticmethod
                def io_add_watch(fd, cond, cb, *args):
                    watched.append((fd, cond, cb, args))
                    return len(watched)

                @staticmethod
                def source_remove(_sid):
                    return True

            guard._GLib = PidGLib
            state_file = pathlib.Path(tmp) / ks.TALK_STATE_FILENAME
            ctrl.on_power_key(1, 10.0)
            ctrl.on_power_key(0, 10.04)
            self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
            ctrl.on_power_key(0, 10.22)
            t1 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]

            child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
            try:
                state_file.write_text(json.dumps({
                    "pid": child.pid, "active": True, "talk_pressed_ms": t1, "updated_ms": t1,
                }), encoding="utf-8")
                guard._sync_talk_state_file()
                self.assertTrue(ctrl.talking)
                self.assertTrue(watched, "ScreenGuard must watch kernel pid via pidfd")
                pidfd, _cond, cb, args = watched[-1]
                child.kill()
                child.wait(timeout=5)
                ready, _, _ = select.select([pidfd], [], [], 2.0)
                self.assertEqual(ready, [pidfd], "pidfd must become readable immediately when kernel dies")
                cb(pidfd, PidGLib.IOCondition.IN, *args)
                self.assertFalse(ctrl.talking, "kernel crash/SIGKILL must clear talking immediately")
                self.assertFalse(ctrl.kernel_talk_active)
                self.assertEqual(json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"], t1)
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait(timeout=5)
                guard._unwatch_kernel_pid()

        # 3. Kernel PID in talk state file is already dead -> clears talking immediately.
        with tempfile.TemporaryDirectory() as tmp:
            guard, ctrl, _events, FakeGLib = self._make_input_guard(tmp, locked=False)
            guard._GLib = FakeGLib
            state_file = pathlib.Path(tmp) / ks.TALK_STATE_FILENAME
            ctrl.on_power_key(1, 10.0)
            ctrl.on_power_key(0, 10.04)
            self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
            ctrl.on_power_key(0, 10.22)
            t1 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]

            dead = subprocess.Popen([sys.executable, "-c", "pass"])
            dead.wait(timeout=5)
            state_file.write_text(json.dumps({
                "pid": dead.pid, "active": True, "talk_pressed_ms": t1, "updated_ms": t1,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertFalse(ctrl.talking, "already-dead kernel PID must clear talking immediately")
            self.assertEqual(json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"], t1)

    def test_row_3150_unanswered_or_refused_press_ends_and_locked_screen_goes_dark_again(self):
        # 1. Refused press (Talk while locked is off / no agent / call): kernel writes active=false ->
        #    talking clears immediately and the locked screen goes dark again on idle.
        for locked in (True, False):
            with self.subTest("refused_press", locked=locked):
                talks = []
                ctrl, _events, scheduled, _rel = self._make_controller(talk=talks.append)
                ctrl.set_initial_lock(locked, True, 0.0)
                ctrl.on_page_shows((locked, False), 0.0)
                if locked:
                    ctrl.on_cover_release_timeout(1.0)
                ctrl.on_power_key(1, 10.0)
                ctrl.on_power_key(0, 10.04)
                self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
                ctrl.on_power_key(0, 10.22)
                if locked:
                    ctrl.on_cover_release_timeout(10.40)
                self.assertTrue(ctrl.talking)
                ctrl.on_kernel_talk_ended(10.50)
                self.assertFalse(ctrl.talking)
                self.assertEqual(talks, [True, False])
                if locked:
                    self.assertEqual(scheduled[-1], ("schedule", 7.0))
                    self.assertEqual(ctrl.on_idle_timeout(17.50), "blank")
                    self.assertTrue(ctrl.screen_off, "locked screen must go dark again after refused press")
                else:
                    ctrl.on_power_key(1, 11.0)
                    self.assertEqual(ctrl.on_power_key(0, 11.04), "pending_blank")

        # 2. Unanswered press (kernel not running, hanging, or no state file): ends after 10 s ack timeout,
        #    and locked screen goes dark again on idle (never stuck lit until battery drains).
        for locked in (True, False):
            with self.subTest("unanswered_press_timeout", locked=locked):
                talks = []
                ack_sched = []
                ctrl, _events, scheduled, _rel = self._make_controller(
                    talk=talks.append,
                    schedule_talk_ack=lambda s: ack_sched.append(("sched", s)),
                    cancel_talk_ack=lambda: ack_sched.append(("cancel",)),
                )
                ctrl.set_initial_lock(locked, True, 0.0)
                ctrl.on_page_shows((locked, False), 0.0)
                if locked:
                    ctrl.on_cover_release_timeout(1.0)
                ctrl.on_power_key(1, 10.0)
                ctrl.on_power_key(0, 10.04)
                self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
                ctrl.on_power_key(0, 10.22)
                if locked:
                    ctrl.on_cover_release_timeout(10.40)
                self.assertEqual(ack_sched[-1], ("sched", ks.TALK_ACK_TIMEOUT_SECS))
                # Before 10 s: still waiting for kernel.
                self.assertIsNone(ctrl.on_talk_ack_timeout(10.18 + ks.TALK_ACK_TIMEOUT_SECS - 0.5))
                self.assertTrue(ctrl.talking)
                # At 10 s with zero answer from kernel: press ends cleanly.
                self.assertEqual(ctrl.on_talk_ack_timeout(10.18 + ks.TALK_ACK_TIMEOUT_SECS), "talk_ack_timeout")
                self.assertFalse(ctrl.talking)
                self.assertEqual(talks, [True, False])
                if locked:
                    self.assertEqual(scheduled[-1], ("schedule", 7.0))
                    self.assertEqual(ctrl.on_idle_timeout(10.18 + ks.TALK_ACK_TIMEOUT_SECS + 7.0), "blank")
                    self.assertTrue(ctrl.screen_off, "locked screen must go dark again after unanswered press")
                else:
                    ctrl.on_power_key(1, 25.0)
                    self.assertEqual(ctrl.on_power_key(0, 25.04), "pending_blank")

        # 3. Once the kernel acknowledges that Talk began, the 10 s ack timeout is cancelled and a long
        #    60 s running talk (even with missing listens marks) is NEVER timed out.
        for locked in (True, False):
            with self.subTest("acked_talk_never_times_out", locked=locked):
                talks = []
                ack_sched = []
                ctrl, _events, _sched, _rel = self._make_controller(
                    talk=talks.append,
                    schedule_talk_ack=lambda s: ack_sched.append(("sched", s)),
                    cancel_talk_ack=lambda: ack_sched.append(("cancel",)),
                )
                ctrl.set_initial_lock(locked, True, 0.0)
                ctrl.on_page_shows((locked, False), 0.0)
                if locked:
                    ctrl.on_cover_release_timeout(1.0)
                ctrl.on_power_key(1, 10.0)
                ctrl.on_power_key(0, 10.04)
                self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
                ctrl.on_power_key(0, 10.22)
                ctrl.on_kernel_talk_state(True, 10.30)
                self.assertEqual(ack_sched[-1], ("cancel",))
                ctrl.on_page_listens(False, 12.0)
                self.assertIsNone(ctrl.on_talk_ack_timeout(75.0))
                self.assertTrue(ctrl.talking)
                self.assertEqual(talks, [True])

    def test_row_3150_stale_active_state_file_from_previous_run_is_not_active_at_start(self):
        # Phone switched off while listening leaves an old chariox-kiosk-talk-state with active=true
        # (even with a PID that happens to exist in the new boot and a prior-boot updated_ms).
        with tempfile.TemporaryDirectory() as tmp:
            guard, ctrl, _events, FakeGLib = self._make_input_guard(tmp, locked=True)
            guard._GLib = FakeGLib
            ctrl.on_page_shows((True, False), 0.0)
            ctrl.on_cover_release_timeout(1.0)
            state_file = pathlib.Path(tmp) / ks.TALK_STATE_FILENAME
            state_file.write_text(json.dumps({
                "pid": os.getpid(),
                "active": True,
                "talk_pressed_ms": 99_999_999_000,
                "updated_ms": 99_999_999_000,
            }), encoding="utf-8")

            # Startup sync must NOT treat the leftover active=true file as an active talk.
            guard._sync_talk_state_file(initial=True)
            self.assertFalse(ctrl.kernel_talk_active, "stale active file at startup must not count as active")
            self.assertFalse(ctrl.talking)
            # Re-reading the exact same untouched file on an unrelated dir event must still ignore it.
            guard._sync_talk_state_file()
            self.assertFalse(ctrl.kernel_talk_active)
            # Locked screen goes dark normally on idle.
            self.assertEqual(ctrl.on_idle_timeout(10.0), "blank")
            self.assertTrue(ctrl.screen_off)

            # Once the live kernel in the new boot starts and writes fresh active=false, then a fresh
            # double press + active=true works normally (even with a smaller boot timestamp than the old boot).
            ctrl.on_power_key(1, 20.0)
            ctrl.on_power_key(0, 20.04)  # wake
            ctrl.on_cover_release_timeout(21.0)
            now_ms = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1_000_000
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": False, "talk_pressed_ms": None, "updated_ms": now_ms,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            ctrl.on_power_key(1, 25.0)
            ctrl.on_power_key(0, 25.04)
            self.assertEqual(ctrl.on_power_key(1, 25.18), "talk")
            ctrl.on_power_key(0, 25.22)
            t1 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": True, "talk_pressed_ms": t1, "updated_ms": t1,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertTrue(ctrl.kernel_talk_active)
            self.assertTrue(ctrl.talking)
            guard._unwatch_kernel_pid()

    def test_part2_f1_double_press_to_end_is_used_up_locked_and_unlocked(self):
        # Row 3218 (F1): two quick Power presses while talking end Talk 1 and start nothing (nor blank).
        # A fresh double press afterwards starts Talk 2 as always.
        for locked in (False, True):
            with self.subTest(locked=locked):
                talks = []
                stops = []
                ctrl, _events, _sched, _rel = self._make_controller(
                    talk=talks.append,
                    stop_talk=lambda: stops.append(1),
                )
                ctrl.set_initial_lock(locked, True, 0.0)
                ctrl.on_page_shows((locked, False), 0.0)
                if locked:
                    ctrl.on_cover_release_timeout(1.0)
                ctrl.on_power_key(1, 10.0)
                ctrl.on_power_key(0, 10.04)
                self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
                ctrl.on_power_key(0, 10.22)
                if locked:
                    ctrl.on_cover_release_timeout(10.40)
                self.assertTrue(ctrl.talking)

                # User double-presses to end Talk 1 (press 1 at 12.0, press 2 at 12.16).
                ctrl.on_power_key(1, 12.0)
                self.assertEqual(ctrl.on_power_key(0, 12.04), "stop_talk")
                self.assertEqual(ctrl.on_power_key(1, 12.16), "stop_talk_second_press")
                self.assertIsNone(ctrl.on_power_key(0, 12.20))
                self.assertFalse(ctrl.talking, "double press to end must NOT start Talk 2")
                self.assertFalse(ctrl.screen_off, "second press of end gesture must NOT blank screen")
                self.assertEqual(len(stops), 1)
                self.assertEqual(talks, [True, False])

                # Fresh double press right afterwards (12.40 + 12.56) starts Talk 2 as always!
                ctrl.on_power_key(1, 12.40)
                ctrl.on_power_key(0, 12.44)
                self.assertEqual(ctrl.on_power_key(1, 12.56), "talk")
                ctrl.on_power_key(0, 12.60)
                self.assertTrue(ctrl.talking)
                self.assertEqual(talks, [True, False, True])

    def test_part2_f9_hey_phone_late_end_does_not_touch_newer_key_talk_and_normal_end_is_heard(self):
        with tempfile.TemporaryDirectory() as tmp:
            guard, ctrl, _events, FakeGLib = self._make_input_guard(tmp, locked=True)
            guard._GLib = FakeGLib
            state_file = pathlib.Path(tmp) / ks.TALK_STATE_FILENAME

            # 1. Key talk N1 ends normally.
            ctrl.on_power_key(1, 10.0)
            ctrl.on_power_key(0, 10.04)
            self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
            ctrl.on_power_key(0, 10.22)
            n1 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": False, "talk_pressed_ms": n1, "updated_ms": n1 + 5,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertFalse(ctrl.talking)

            # 2. "Hey phone" starts later with S_wake > N1, then finishes normally -> kiosk MUST hear it!
            s_wake1 = n1 + 100
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": True, "talk_pressed_ms": s_wake1, "updated_ms": s_wake1,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertTrue(ctrl.kernel_talk_active)
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": False, "talk_pressed_ms": s_wake1, "updated_ms": s_wake1 + 50,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertFalse(ctrl.kernel_talk_active, "Hey phone ending (S >= old N) must be heard")

            # 3. Second "Hey phone" starts at S_wake2, then user double-presses -> N2 > S_wake2.
            #    Late active=false for S_wake2 (S_wake2 < N2) must NOT cancel key talk N2 (F9)!
            s_wake2 = s_wake1 + 100
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": True, "talk_pressed_ms": s_wake2, "updated_ms": s_wake2,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertTrue(ctrl.kernel_talk_active)
            t_stop = time.monotonic() + 1.0
            ctrl.on_power_key(1, t_stop)
            self.assertEqual(ctrl.on_power_key(0, t_stop + 0.04), "stop_talk")
            ctrl.on_power_key(1, t_stop + 0.50)
            ctrl.on_power_key(0, t_stop + 0.54)
            self.assertEqual(ctrl.on_power_key(1, t_stop + 0.68), "talk")
            ctrl.on_power_key(0, t_stop + 0.72)
            n2 = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]
            self.assertGreater(n2, s_wake2)
            state_file.write_text(json.dumps({
                "pid": os.getpid(), "active": False, "talk_pressed_ms": s_wake2, "updated_ms": n2 + 5,
            }), encoding="utf-8")
            guard._sync_talk_state_file()
            self.assertTrue(ctrl.talking, "Hey phone late active=false (S < N2) must not touch newer key talk")
            guard._unwatch_kernel_pid()

    def test_part2_kiosk_restart_writes_stop_now_and_kiosk_decided_ends_write_talk_stop_ms(self):
        with tempfile.TemporaryDirectory() as tmp:
            # 1. Kiosk restart writes E = max(now, prev_N, prev_E+1) and next double press has N > E.
            guard, ctrl, _events, _FakeGLib = self._make_input_guard(tmp, locked=True)
            ctrl.on_power_key(1, 10.0)
            ctrl.on_power_key(0, 10.04)
            self.assertEqual(ctrl.on_power_key(1, 10.18), "talk")
            ctrl.on_power_key(0, 10.22)
            prev_n = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]

            restarted = ks.ScreenGuard.__new__(ks.ScreenGuard)
            restarted.screen_state_path = guard.screen_state_path
            restarted.use = None
            restarted._blanked = False
            restarted._init_talk_clock()
            restarted._write_state()
            after_restart = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))
            self.assertGreaterEqual(after_restart["talk_stop_ms"], prev_n)
            restarted._talk(True)
            next_n = json.loads(guard.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]
            self.assertGreater(next_n, after_restart["talk_stop_ms"])

            # 2. Every kiosk-decided end (dark screen, incoming call, 10 s ack timeout) advances talk_stop_ms >= N.
            for kind in ("dark", "call", "ack_timeout"):
                with self.subTest(end=kind):
                    g2, c2, _ev, _fg = self._make_input_guard(tmp, locked=True)
                    c2.on_page_shows((True, False), 0.0)
                    c2.on_cover_release_timeout(1.0)
                    c2.on_power_key(1, 10.0)
                    c2.on_power_key(0, 10.04)
                    self.assertEqual(c2.on_power_key(1, 10.18), "talk")
                    c2.on_power_key(0, 10.22)
                    n = json.loads(g2.screen_state_path.read_text(encoding="utf-8"))["talk_pressed_ms"]
                    if kind == "dark":
                        c2._request_blank(11.0)
                    elif kind == "call":
                        c2.on_call_state(True, False, 11.0)
                    else:
                        self.assertEqual(c2.on_talk_ack_timeout(10.18 + ks.TALK_ACK_TIMEOUT_SECS), "talk_ack_timeout")
                    st = json.loads(g2.screen_state_path.read_text(encoding="utf-8"))
                    self.assertGreaterEqual(st.get("talk_stop_ms", 0), n, f"{kind} must write talk_stop_ms >= N")

if __name__ == "__main__":
    unittest.main()
