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

        # Wake at +0.5 s -> cover held for lock-paint window; finger lifts at +0.52 s.
        self.assertEqual(ctrl.on_touch(True, 10.5), "wake")
        self.assertIsNone(ctrl.on_touch(False, 10.52))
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
        self.assertIsNone(ctrl.on_touch(False, 20.02))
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
            self.assertEqual(scheduled[-1], ("schedule", 7.0))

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

        # The third quick press is a first one again; a long press is no first press.
        ctrl, _events, _scheduled, _releases, talks = self._talking_controller(True)
        self._press_twice(ctrl, 20.0)
        ctrl.on_power_key(0, 20.3)
        self.assertIsNone(ctrl.on_power_key(1, 20.4))
        self.assertEqual(ctrl.on_power_key(0, 20.45), "blank")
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
            ("unlock", lambda ctrl: ctrl.on_lock_changed(False, True, 12.0)),
            ("dark", lambda ctrl: ctrl.on_idle_timeout(30.0)),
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
        ctrl.on_page_listens(False, 36.0)
        self.assertEqual(scheduled[-1], ("schedule", 7.0))
        self.assertEqual(ctrl.on_idle_timeout(43.0), "blank")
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
            self.assertNotIn("talk_pressed_ms", json.loads(guard.screen_state_path.read_text()))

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

        # Touch-down wakes display with cover held for lock-paint settle; finger lifts immediately.
        self.assertEqual(ctrl.on_touch(True, 10.0), "wake")
        self.assertIsNone(ctrl.on_touch(False, 10.02))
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
        self.assertIsNone(ctrl.on_touch(False, 132.02))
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
        self.assertIsNone(ctrl.on_touch(False, 5.02))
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
        self.assertIsNone(ctrl.on_touch(False, 9.02))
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
        ctrl.on_touch(False, 9.02)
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

    def test_row_3294_wedged_neutral_cover_recovers_page_with_cooldown_without_uncovering(self):
        recovered = []
        recover_timers = []
        ctrl, events, _scheduled, _releases = self._make_controller(
            recover_page=lambda: recovered.append("recover"),
            schedule_neutral_recover=lambda secs: recover_timers.append(("schedule", secs)),
            cancel_neutral_recover=lambda: recover_timers.append(("cancel", None)),
        )
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, False, 10.0)
        self.assertEqual(ctrl.on_power_key(1, 10.9), None)
        self.assertEqual(ctrl.on_power_key(0, 11.0), "wake")
        events.clear()
        self.assertEqual(ctrl.on_cover_release_timeout(11.0 + ks.NEUTRAL_AFTER_SECS), "neutral")
        self.assertEqual(recover_timers[-1], ("schedule", ks.NEUTRAL_RECOVER_AFTER_SECS))
        self.assertTrue(ctrl.cover_visible)
        # Before the recovery deadline, nothing restarts yet.
        self.assertIsNone(ctrl.on_neutral_recover_timeout(11.0 + ks.NEUTRAL_AFTER_SECS + 1.0))
        self.assertEqual(recovered, [])
        # At the deadline, recovery triggers ONCE while keeping the cover up (zero unlocked flash).
        t_rec = 11.0 + ks.NEUTRAL_AFTER_SECS + ks.NEUTRAL_RECOVER_AFTER_SECS
        self.assertEqual(ctrl.on_neutral_recover_timeout(t_rec), "recover_page")
        self.assertEqual(recovered, ["recover"])
        self.assertTrue(ctrl.cover_visible)
        self.assertNotIn("hide_cover", events)
        # Second wake within cooldown must NOT loop-restart Chromium.
        ctrl._request_blank(t_rec + 1.0)
        ctrl.on_cover_committed(t_rec + 1.05)
        ctrl.on_power_key(1, t_rec + 2.0)
        ctrl.on_power_key(0, t_rec + 2.1)
        self.assertEqual(ctrl.on_cover_release_timeout(t_rec + 2.1 + ks.NEUTRAL_AFTER_SECS), "neutral")
        self.assertIsNone(
            ctrl.on_neutral_recover_timeout(t_rec + 2.1 + ks.NEUTRAL_AFTER_SECS + ks.NEUTRAL_RECOVER_AFTER_SECS)
        )
        self.assertEqual(recovered, ["recover"])

    def test_row_3294_neutral_recovery_cancels_when_lock_screen_arrives_in_time(self):
        recovered = []
        recover_timers = []
        ctrl, _events, _scheduled, releases = self._make_controller(
            recover_page=lambda: recovered.append("recover"),
            schedule_neutral_recover=lambda secs: recover_timers.append(("schedule", secs)),
            cancel_neutral_recover=lambda: recover_timers.append(("cancel", None)),
        )
        ctrl.on_page_shows((False, False), 0.0)
        ctrl.on_lock_changed(True, False, 10.0)
        ctrl.on_power_key(1, 10.9)
        ctrl.on_power_key(0, 11.0)
        self.assertEqual(ctrl.on_cover_release_timeout(11.0 + ks.NEUTRAL_AFTER_SECS), "neutral")
        # Page catches up and draws the lock screen before NEUTRAL_RECOVER_AFTER_SECS.
        self.assertEqual(ctrl.on_page_shows((True, False), 13.0), "drawn")
        self.assertEqual(ctrl.on_cover_release_timeout(13.0 + releases[-1][1]), "hide_cover")
        self.assertIn(("cancel", None), recover_timers)
        self.assertIsNone(ctrl.on_neutral_recover_timeout(20.0))
        self.assertEqual(recovered, [])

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
            self.assertIsNone(ctrl.on_touch(False, 15.02))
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
        ctrl, events, _scheduled, _releases = self._make_controller(talk=guard._talk)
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
        ctrl2.on_touch(False, 5.02)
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

        # 2. Touch dismiss on the unlocked panel clears page_listens -> ends talk so next Power press locks cleanly.
        talks2 = []
        ctrl2, events2, _sched2, _rel2 = self._make_controller(talk=talks2.append)
        ctrl2.set_initial_lock(False, True, 0.0)
        ctrl2.on_power_key(1, 20.0)
        ctrl2.on_power_key(0, 20.08)
        self.assertEqual(ctrl2.on_power_key(1, 20.22), "talk")
        ctrl2.on_power_key(0, 20.30)
        ctrl2.on_page_listens(True, 20.40)
        self.assertTrue(ctrl2.talking)
        ctrl2.on_page_listens(False, 22.0)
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

        # Second double press while page_listens is still True (150 ms gap): never blanks, restarts talk.
        self.assertIsNone(ctrl.on_power_key(1, 15.0))
        self.assertEqual(ctrl.on_power_key(0, 15.04), "stop_talk")
        self.assertEqual(ctrl.on_power_key(1, 15.19), "talk")
        self.assertIsNone(ctrl.on_power_key(0, 15.23))
        self.assertEqual(talks, [True, False, True])
        self.assertEqual((events, ctrl.cover_visible, ctrl.screen_off, ctrl.talking), ([], False, False, True))

        # Slow page (3 s to report listening) after restart or after a Talk restart must never end Talk early:
        # 1a) Restarted Talk where the old panel's listens=False arrives at +0.8 s and the new listens=True at +3.0 s.
        ctrl.on_page_listens(False, 16.0)
        self.assertTrue(ctrl.talking, "stale listens=False before new panel reports must not cancel restarted Talk")
        self.assertEqual(talks, [True, False, True])
        ctrl.on_page_listens(True, 18.2)
        self.assertTrue(ctrl.talking)
        ctrl.on_page_listens(False, 19.0)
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
        ctrl.on_page_listens(False, 29.0)
        self.assertFalse(ctrl.talking)

        # 2. Three quick presses on an unlocked phone: 1+2 start talk, 3rd stops talk while staying lit & unlocked.
        ctrl.on_power_key(1, 40.0)
        self.assertEqual(ctrl.on_power_key(0, 40.04), "pending_blank")
        self.assertEqual(ctrl.on_power_key(1, 40.18), "talk")
        self.assertIsNone(ctrl.on_power_key(0, 40.22))
        self.assertIsNone(ctrl.on_power_key(1, 40.38))
        self.assertEqual(ctrl.on_power_key(0, 40.42), "stop_talk")
        self.assertEqual((events, ctrl.cover_visible, ctrl.screen_off, ctrl.talking), ([], False, False, False))
        # Not stuck: a fourth quick press (within 0.35 s) or a fresh double press starts talk again.
        self.assertEqual(ctrl.on_power_key(1, 40.58), "talk")
        self.assertIsNone(ctrl.on_power_key(0, 40.62))
        self.assertTrue(ctrl.talking)
        self.assertFalse(ctrl.screen_off)

    def test_tracker_1464_screen_guard_talk_pressed_ms_is_strictly_monotonic(self):
        with tempfile.TemporaryDirectory() as tmp:
            guard, _ctrl, _events, _FakeGLib = self._make_input_guard(tmp, locked=False)
            guard._last_talk_pressed_ms = 0
            orig_monotonic = ks.time.monotonic
            try:
                # Even if two talk starts happen within the same millisecond, ScreenGuard._talk(True)
                # must emit a strictly larger talk_pressed_ms so the kernel's watch channel sees a change.
                ks.time.monotonic = lambda: 50.0001
                guard._talk(True)
                first_ms = json.loads(guard.screen_state_path.read_text())["talk_pressed_ms"]
                guard._talk(False)
                self.assertNotIn("talk_pressed_ms", json.loads(guard.screen_state_path.read_text()))
                ks.time.monotonic = lambda: 50.0004
                guard._talk(True)
                second_ms = json.loads(guard.screen_state_path.read_text())["talk_pressed_ms"]
                self.assertGreater(second_ms, first_ms)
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

    def test_row_3293_dark_wake_touch_holds_cover_until_finger_lifts(self):
        ctrl, _events, scheduled, releases = self._make_controller(auto_commit=True)
        ctrl.set_initial_lock(True, False, 0.0)
        ctrl.on_page_shows((True, False), 0.2)
        ctrl.on_power_key(1, 1.0)
        self.assertEqual(ctrl.on_power_key(0, 1.1), "blank")
        self.assertTrue(ctrl.screen_off)

        # Touch wakes the dark screen and stays pressed (e.g., dragged for 1.5 s): cover MUST stay up until lift.
        self.assertEqual(ctrl.on_touch(True, 5.0), "wake")
        self.assertFalse(ctrl.screen_off)
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_cover_release_timeout(5.0 + releases[-1][1]), "hold_wake_touch")
        self.assertTrue(ctrl.cover_visible, "wake touch still down must stay absorbed by cover")

        # Lifting the finger releases the cover and arms the locked idle timer.
        self.assertEqual(ctrl.on_touch(False, 6.5), "hide_cover")
        self.assertFalse(ctrl.cover_visible)
        self.assertEqual(scheduled[-1], ("schedule", 7.0))

    def test_row_3293_proximity_near_blocks_dark_wake_and_blanks_lit_lock_screen(self):
        near = True
        lit_states = []
        ctrl, events, _scheduled, releases = self._make_controller(
            auto_commit=True,
            is_proximity_near=lambda: near,
            on_locked_lit_changed=lit_states.append,
        )
        ctrl.set_initial_lock(True, False, 0.0)
        ctrl.on_page_shows((True, False), 0.2)
        ctrl.on_power_key(1, 1.0)
        self.assertEqual(ctrl.on_power_key(0, 1.1), "blank")
        self.assertTrue(ctrl.screen_off)
        events.clear()

        # In a pocket (proximity near): touches must neither turn the screen on nor unlock.
        self.assertEqual(ctrl.on_touch(True, 5.0), "pocket_blocked")
        self.assertTrue(ctrl.screen_off)
        self.assertTrue(ctrl.display_off)
        self.assertEqual(events, [])

        # Out of pocket (proximity far): touch wakes normally and reports far baseline.
        near = False
        self.assertEqual(ctrl.on_touch(True, 6.0), "wake")
        self.assertIsNone(ctrl.on_touch(False, 6.02))
        self.assertIsNone(ctrl.on_proximity_changed(False, 6.05))
        self.assertFalse(ctrl.screen_off)
        self.assertEqual(ctrl.on_cover_release_timeout(6.0 + releases[-1][1]), "hide_cover")
        self.assertEqual(lit_states[-1], True)

        # Put back into pocket while lit and locked -> blanks immediately.
        near = True
        self.assertEqual(ctrl.on_proximity_changed(True, 7.0), "pocket_blank")
        self.assertTrue(ctrl.screen_off)
        self.assertTrue(ctrl.display_off)
        self.assertEqual(lit_states[-1], False)

    def test_row3293_short_tap_lift_during_delayed_pocket_probe_releases_cover_normally(self):
        # Touch down + touch up completes BEFORE the delayed proximity probe answers "far":
        # wake touch must not stay stuck active, so the cover hides as soon as absorb/settle ends.
        ctrl, _events, _scheduled, releases = self._make_controller()
        ctrl.on_page_shows((True, False), 0.0)
        ctrl.on_lock_changed(True, False, 1.0)
        self.assertTrue(ctrl.screen_off)

        guard = ks.ScreenGuard.__new__(ks.ScreenGuard)
        guard.controller = ctrl
        guard._pocket_probe_pending = False
        guard._touch_contact_down = False
        guard._probe_touch_lifted = False
        probe_cbs = []

        class DelayedFarProximity:
            def check_pocket_before_wake(self, cb):
                probe_cbs.append(cb)

        guard._proximity = DelayedFarProximity()

        clock = [10.0]
        orig_monotonic = ks.time.monotonic
        try:
            ks.time.monotonic = lambda: clock[0]
            guard._handle_touch(True)
            self.assertEqual(len(probe_cbs), 1)
            clock[0] = 10.03
            guard._handle_touch(False)
            self.assertTrue(ctrl.screen_off)
            clock[0] = 10.08
            probe_cbs[0](False)
        finally:
            ks.time.monotonic = orig_monotonic

        self.assertFalse(ctrl.screen_off)
        self.assertTrue(ctrl.cover_visible)
        self.assertFalse(ctrl._wake_touch_active, "lift during pending probe must clear wake-touch hold")
        self.assertEqual(ctrl.on_cover_release_timeout(10.08 + releases[-1][1]), "hide_cover")
        self.assertFalse(ctrl.cover_visible)

    def test_row3293_missed_touch_up_recovers_via_scheduled_max_hold_timer(self):
        # Even if a touch-up event is dropped completely, the controller schedules a real timer
        # for WAKE_TOUCH_MAX_HOLD_SECS and uncovers automatically with zero further input.
        ctrl, _events, _scheduled, releases = self._make_controller()
        ctrl.on_page_shows((True, False), 0.0)
        ctrl.on_lock_changed(True, False, 1.0)
        self.assertEqual(ctrl.on_touch(True, 5.0), "wake")
        self.assertTrue(ctrl.cover_visible)
        # First release timer fires while finger is still down -> holds cover AND schedules max-hold timer.
        t_first = 5.0 + releases[-1][1]
        before_count = len(releases)
        self.assertEqual(ctrl.on_cover_release_timeout(t_first), "hold_wake_touch")
        self.assertTrue(ctrl.cover_visible)
        self.assertGreater(len(releases), before_count, "must schedule a real max-hold release timer")
        t_max = t_first + releases[-1][1]
        self.assertAlmostEqual(t_max, 5.0 + ks.WAKE_TOUCH_MAX_HOLD_SECS, places=3)
        # Max-hold timer fires with no touch-up ever arriving -> cover releases and idle arms.
        self.assertEqual(ctrl.on_cover_release_timeout(t_max), "hide_cover")
        self.assertFalse(ctrl.cover_visible)
        self.assertFalse(ctrl._wake_touch_active)

    def test_row3294_kiosk_start_recovers_browser_after_startup_without_quitting_screen_guard(self):
        import importlib.machinery
        import importlib.util
        import types

        kiosk_start_path = pathlib.Path(__file__).resolve().parent.parent / "bundle" / "lockdown" / "kiosk-start"
        fake_gi = types.ModuleType("gi")
        fake_gi.require_version = lambda *_a, **_kw: None
        fake_repo = types.ModuleType("gi.repository")

        timers = {}
        child_watches = {}
        removed_sources = []
        next_src = [100]
        quit_count = [0]

        class FakeGLib:
            PRIORITY_DEFAULT = 0

            @staticmethod
            def timeout_add(ms, fn):
                sid = next_src[0]
                next_src[0] += 1
                timers[sid] = ("timeout_ms", ms, fn)
                return sid

            @staticmethod
            def timeout_add_seconds(secs, fn):
                sid = next_src[0]
                next_src[0] += 1
                timers[sid] = ("timeout_s", secs, fn)
                return sid

            @staticmethod
            def child_watch_add(pid, fn):
                sid = next_src[0]
                next_src[0] += 1
                child_watches[sid] = (pid, fn)
                return sid

            @staticmethod
            def source_remove(sid):
                removed_sources.append(sid)
                timers.pop(sid, None)
                child_watches.pop(sid, None)
                return True

            @staticmethod
            def unix_signal_add(_prio, _sig, _fn):
                return 999

        class FakeWidget:
            def __init__(self, *a, **kw):
                self.destroyed = False

            def connect(self, *_a, **_kw):
                pass

            def destroy(self):
                self.destroyed = True

            def get_parent(self):
                return None

            def add(self, *_a):
                pass

            def show(self):
                pass

            def hide(self):
                pass

        class FakeGtk:
            class Align:
                CENTER = 0

            Button = FakeWidget
            main_loop_fn = None

            @staticmethod
            def main():
                if FakeGtk.main_loop_fn is not None:
                    FakeGtk.main_loop_fn()

            @staticmethod
            def main_quit():
                quit_count[0] += 1

        fake_repo.GLib = FakeGLib
        fake_repo.Gtk = FakeGtk
        fake_repo.Gdk = types.SimpleNamespace()
        fake_repo.GdkPixbuf = types.SimpleNamespace()
        fake_repo.GtkLayerShell = types.SimpleNamespace()
        fake_repo.Pango = types.SimpleNamespace()

        fake_prox_mod = types.ModuleType("kiosk_proximity")
        fake_prox_mod.Proximity = lambda: types.SimpleNamespace(window=FakeWidget())

        recover_cb = [None]
        disposed = [0]

        class FakeScreenGuard:
            def __init__(self):
                self.window = FakeWidget()
                self.proximity = None

            def set_proximity(self, proximity):
                self.proximity = proximity

            def set_recover_page(self, cb):
                recover_cb[0] = cb

            def dispose(self):
                disposed[0] += 1

        fake_screen_mod = types.ModuleType("kiosk_screen")
        fake_screen_mod.ScreenGuard = FakeScreenGuard

        watchers = []

        class FakeToplevelWatcher:
            def __init__(self, url):
                self.url = url
                self.closed = False
                watchers.append(self)

            def browser_status(self):
                return True

            def close(self):
                self.closed = True

        fake_top_mod = types.ModuleType("kiosk_toplevel")
        fake_top_mod.ToplevelWatcher = FakeToplevelWatcher

        fake_wifi_mod = types.ModuleType("kiosk_wifi")
        fake_wifi_mod.WifiPanel = lambda *a, **kw: None
        fake_wifi_mod.wifi_gesture = lambda *a, **kw: None

        saved_modules = {}
        injected = {
            "gi": fake_gi,
            "gi.repository": fake_repo,
            "kiosk_proximity": fake_prox_mod,
            "kiosk_screen": fake_screen_mod,
            "kiosk_toplevel": fake_top_mod,
            "kiosk_wifi": fake_wifi_mod,
        }
        for name, mod in injected.items():
            saved_modules[name] = sys.modules.get(name)
            sys.modules[name] = mod

        try:
            loader = importlib.machinery.SourceFileLoader("kiosk_start_test_mod", str(kiosk_start_path))
            spec = importlib.util.spec_from_loader(loader.name, loader)
            mod = importlib.util.module_from_spec(spec)
            loader.exec_module(mod)

            clock = [10.0]
            mod.time.monotonic = lambda: clock[0]
            mod.splash = lambda: (FakeWidget(), FakeWidget())
            mod.wifi_gesture = lambda *_a, **_kw: None
            mod._serves_own_page = lambda: False
            mod.LoopbackBootstrapCoordinator = lambda _t: types.SimpleNamespace(
                poll_ready=lambda _now: True,
                reset=lambda: None,
                note_browser_launch_failed=lambda _now: None,
            )

            launched = []

            class FakeProc:
                def __init__(self, pid):
                    self.pid = pid
                    self._rc = None

                def poll(self):
                    return self._rc

                def terminate(self):
                    self._rc = -15

                def wait(self, _timeout=None):
                    return self._rc

                def kill(self):
                    self._rc = -9

            def fake_popen(_cmd, **_kw):
                proc = FakeProc(5000 + len(launched))
                launched.append(proc)
                return proc

            mod.subprocess.Popen = fake_popen

            def drive_loop():
                def tick_check():
                    for sid, (kind, _iv, fn) in list(timers.items()):
                        if kind == "timeout_ms":
                            if not fn():
                                timers.pop(sid, None)

                # 1. Startup launches first browser, marks ready after 0.5 s, installs child watch, stops check().
                tick_check()
                self.assertEqual(len(launched), 1)
                tick_check()
                clock[0] += 0.6
                tick_check()
                self.assertEqual(len(child_watches), 1)
                first_watch_sid, (first_pid, first_watch_fn) = next(iter(child_watches.items()))
                self.assertEqual(first_pid, 5000)
                self.assertFalse(any(k == "timeout_ms" for k, _, _ in timers.values()))
                self.assertTrue(watchers[-1].closed)

                # 2. Post-startup recovery stops browser #1 without triggering Gtk.main_quit() and reschedules check().
                self.assertIsNotNone(recover_cb[0])
                recover_cb[0]()
                self.assertEqual(launched[0].poll(), -15)
                self.assertIn(first_watch_sid, removed_sources)
                # Even if an already-queued child watch callback for pid 5000 fires, it must NOT quit kiosk-start.
                first_watch_fn(5000, -15)
                self.assertEqual(quit_count[0], 0, "recovery must keep ScreenGuard and Gtk.main alive")
                self.assertEqual(disposed[0], 0)
                self.assertTrue(any(k == "timeout_ms" for k, _, _ in timers.values()))
                self.assertEqual(len(watchers), 2)
                self.assertFalse(watchers[-1].closed)

                # 3. Rescheduled check() launches browser #2 and completes ready transition with new child watch.
                clock[0] += 0.2
                tick_check()
                self.assertEqual(len(launched), 2)
                self.assertEqual(launched[1].pid, 5001)
                clock[0] += 0.2
                tick_check()
                clock[0] += 0.6
                tick_check()
                self.assertEqual(quit_count[0], 0)
                self.assertEqual(len(child_watches), 1)
                _, (second_pid, second_watch_fn) = next(iter(child_watches.items()))
                self.assertEqual(second_pid, 5001)

                # 4. Unexpected exit of browser #2 still calls Gtk.main_quit().
                second_watch_fn(5001, 1)
                self.assertEqual(quit_count[0], 1)

            FakeGtk.main_loop_fn = drive_loop
            mod.start(["chromium", "--app=http://127.0.0.1:47391/terminal?ui=os"])
        finally:
            for name, orig in saved_modules.items():
                if orig is None:
                    sys.modules.pop(name, None)
                else:
                    sys.modules[name] = orig

    def test_row_3293_and_3294_joined_pocket_blank_cancels_neutral_recovery_and_recovery_respects_wake_touch(self):
        recovers = []
        scheduled_recover = []
        cancelled_recover = [0]
        near = [False]
        ctrl, _events, _scheduled, releases = self._make_controller(
            auto_commit=True,
            is_proximity_near=lambda: near[0],
            recover_page=lambda: recovers.append(True),
            schedule_neutral_recover=lambda s: scheduled_recover.append(s),
            cancel_neutral_recover=lambda: cancelled_recover.__setitem__(0, cancelled_recover[0] + 1),
        )
        ctrl.set_initial_lock(True, False, 0.0)
        # Page reports alive, but dropped lock mark behind the dark screen (row 3294).
        ctrl.on_page_shows((False, False), 0.2)
        ctrl.on_power_key(1, 1.0)
        self.assertEqual(ctrl.on_power_key(0, 1.1), "blank")
        self.assertTrue(ctrl.screen_off)

        # Wake while not near -> cover goes neutral after NEUTRAL_AFTER_SECS & arms recovery;
        # pocket cover arrives before 4 s -> blanks AND cancels recovery cleanly!
        ctrl.on_power_key(1, 5.0)
        self.assertEqual(ctrl.on_power_key(0, 5.1), "wake")
        self.assertIsNone(ctrl.on_proximity_changed(False, 5.15))
        t_neut = 5.1 + ks.NEUTRAL_AFTER_SECS
        self.assertEqual(ctrl.on_cover_release_timeout(t_neut), "neutral")
        self.assertTrue(ctrl.cover_neutral)
        self.assertEqual(len(scheduled_recover), 1)
        near[0] = True
        self.assertEqual(ctrl.on_proximity_changed(True, t_neut + 0.5), "pocket_blank")
        self.assertTrue(ctrl.screen_off)
        self.assertGreaterEqual(cancelled_recover[0], 1)
        self.assertIsNone(ctrl.on_neutral_recover_timeout(t_neut + ks.NEUTRAL_RECOVER_AFTER_SECS + 1.0))
        self.assertEqual(recovers, [])

        # Out of pocket -> touch wake with held finger -> neutral -> recovery restarts page after 4 s ->
        # page comes back with lock mark while finger is still down -> cover waits for finger lift!
        near[0] = False
        self.assertEqual(ctrl.on_touch(True, 20.0), "wake")
        t_neut2 = 20.0 + ks.NEUTRAL_AFTER_SECS
        self.assertEqual(ctrl.on_cover_release_timeout(t_neut2), "neutral")
        self.assertTrue(ctrl.cover_neutral)
        t_rec2 = t_neut2 + ks.NEUTRAL_RECOVER_AFTER_SECS
        self.assertEqual(ctrl.on_neutral_recover_timeout(t_rec2), "recover_page")
        self.assertEqual(len(recovers), 1)
        ctrl.on_page_shows((True, False), t_rec2 + 0.2)
        t_rel = t_rec2 + 0.2 + releases[-1][1]
        self.assertEqual(ctrl.on_cover_release_timeout(t_rel), "hold_wake_touch")
        self.assertTrue(ctrl.cover_visible)
        self.assertEqual(ctrl.on_touch(False, t_rel + 0.1), "hide_cover")
        self.assertFalse(ctrl.cover_visible)

    def test_row3293_stuck_near_sensor_power_wakes_five_times_and_stays_usable(self):
        # Fault 1 proof: a proximity sensor stuck at near before and during Power MUST NEVER
        # blank the screen on Power wake; 5 times in a row, screen stays lit for its full 7 s idle time
        # and cover lifts so swipe, PIN and emergency stay reachable. Dark-screen touch stays pocket_blocked.
        lit_states = []
        ctrl, _events, scheduled, releases = self._make_controller(
            auto_commit=True,
            is_proximity_near=lambda: True,
            on_locked_lit_changed=lit_states.append,
        )
        ctrl.set_initial_lock(True, True, 0.0)
        ctrl.on_page_shows((True, False), 0.1)
        ctrl.on_power_key(1, 1.0)
        self.assertEqual(ctrl.on_power_key(0, 1.05), "blank")
        self.assertTrue(ctrl.screen_off)

        # Dark-screen touch while stuck near stays pocket_blocked (Power is the way out).
        self.assertEqual(ctrl.on_touch(True, 2.0), "pocket_blocked")
        self.assertTrue(ctrl.screen_off)

        t = 10.0
        for attempt in range(5):
            with self.subTest(power_attempt=attempt + 1):
                ctrl.on_power_key(1, t)
                self.assertEqual(ctrl.on_power_key(0, t + 0.05), "wake")
                self.assertFalse(ctrl.screen_off)
                self.assertFalse(ctrl.display_off)
                self.assertEqual(lit_states[-1], True)

                # Sensor claims after wake and reports stuck near (even repeated updates): must NOT blank.
                self.assertIsNone(ctrl.on_proximity_changed(True, t + 0.08))
                self.assertIsNone(ctrl.on_proximity_changed(True, t + 0.15))
                self.assertFalse(ctrl.screen_off)
                self.assertFalse(ctrl.display_off)

                # Cover releases normally so swipe / PIN / emergency are reachable.
                t_visible = t + 0.05 + releases[-1][1]
                self.assertEqual(ctrl.on_cover_release_timeout(t_visible), "hide_cover")
                self.assertFalse(ctrl.cover_visible)
                self.assertEqual(scheduled[-1], ("schedule", 7.0))

                # Stays lit for the full normal 7 s idle time despite stuck near sensor.
                self.assertIsNone(ctrl.on_proximity_changed(True, t_visible + 2.0))
                self.assertIsNone(ctrl.on_idle_timeout(t_visible + 6.5))
                self.assertFalse(ctrl.screen_off)

                # Normal idle auto-off blanks at 7.0 s, ready for the next Power press.
                self.assertEqual(ctrl.on_idle_timeout(t_visible + 7.0), "blank")
                self.assertTrue(ctrl.screen_off)
                t = t_visible + 10.0

    def test_row3293_proximity_blanks_only_on_real_far_to_near_after_wake(self):
        with self.subTest("far -> near after Power wake blanks"):
            ctrl, _events, _scheduled, releases = self._make_controller(auto_commit=True)
            ctrl.set_initial_lock(True, False, 0.0)
            ctrl.on_page_shows((True, False), 0.1)
            ctrl.on_power_key(1, 1.0)
            self.assertEqual(ctrl.on_power_key(0, 1.05), "blank")

            ctrl.on_power_key(1, 5.0)
            self.assertEqual(ctrl.on_power_key(0, 5.05), "wake")
            self.assertIsNone(ctrl.on_proximity_changed(False, 5.10))
            self.assertEqual(ctrl.on_cover_release_timeout(5.05 + releases[-1][1]), "hide_cover")
            self.assertFalse(ctrl.screen_off)
            self.assertEqual(ctrl.on_proximity_changed(True, 6.0), "pocket_blank")
            self.assertTrue(ctrl.screen_off)
            self.assertTrue(ctrl.display_off)

        with self.subTest("near -> far -> near after Power wake blanks on second near"):
            ctrl, _events, _scheduled, releases = self._make_controller(auto_commit=True)
            ctrl.set_initial_lock(True, False, 0.0)
            ctrl.on_page_shows((True, False), 0.1)
            ctrl.on_power_key(1, 1.0)
            self.assertEqual(ctrl.on_power_key(0, 1.05), "blank")

            ctrl.on_power_key(1, 5.0)
            self.assertEqual(ctrl.on_power_key(0, 5.05), "wake")
            # Initial near after wake must NOT blank.
            self.assertIsNone(ctrl.on_proximity_changed(True, 5.10))
            self.assertFalse(ctrl.screen_off)
            self.assertEqual(ctrl.on_cover_release_timeout(5.05 + releases[-1][1]), "hide_cover")
            # Uncovered (far) held steadily, then covered again (near) -> pocket_blank.
            self.assertIsNone(ctrl.on_proximity_changed(False, 6.0))
            self.assertFalse(ctrl.screen_off)
            self.assertEqual(ctrl.on_proximity_changed(True, 6.7), "pocket_blank")
            self.assertTrue(ctrl.screen_off)

        with self.subTest("new Power wake drops old far value from prior wake"):
            ctrl, _events, _scheduled, _releases = self._make_controller(auto_commit=True)
            ctrl.set_initial_lock(True, False, 0.0)
            ctrl.on_page_shows((True, False), 0.1)
            ctrl.on_proximity_changed(False, 0.5)
            ctrl.on_power_key(1, 1.0)
            self.assertEqual(ctrl.on_power_key(0, 1.05), "blank")

            # Sensor became near while dark; next Power wake must NOT use the old far from before blank.
            ctrl.on_power_key(1, 5.0)
            self.assertEqual(ctrl.on_power_key(0, 5.05), "wake")
            self.assertIsNone(ctrl.on_proximity_changed(True, 5.10))
            self.assertFalse(ctrl.screen_off)

    def test_row3293_fluttering_proximity_sensor_after_power_stays_lit_and_usable(self):
        # 10 changes in 2 seconds right after Power (starting from either near or far) MUST NOT
        # blank the phone or make it unusable; suppression latches for the rest of that wake.
        for start_near in (True, False):
            with self.subTest(start_near=start_near):
                ctrl, _events, scheduled, releases = self._make_controller(auto_commit=True)
                ctrl.set_initial_lock(True, True, 0.0)
                ctrl.on_page_shows((True, False), 0.1)
                ctrl.on_power_key(1, 1.0)
                self.assertEqual(ctrl.on_power_key(0, 1.05), "blank")

                ctrl.on_power_key(1, 10.0)
                self.assertEqual(ctrl.on_power_key(0, 10.05), "wake")
                t_visible = 10.05 + releases[-1][1]

                # Deliver initial reading + 10 flips over 2.0 s (every 0.2 s).
                state = start_near
                self.assertIsNone(ctrl.on_proximity_changed(state, 10.06))
                for step in range(1, 11):
                    state = not state
                    self.assertIsNone(
                        ctrl.on_proximity_changed(state, 10.06 + step * 0.2),
                        f"flutter flip #{step} must not blank the screen",
                    )
                self.assertFalse(ctrl.screen_off)
                self.assertFalse(ctrl.display_off)

                # Cover releases normally and screen stays lit even if sensor later settles far then near.
                self.assertEqual(ctrl.on_cover_release_timeout(max(t_visible, 12.1)), "hide_cover")
                self.assertFalse(ctrl.cover_visible)
                self.assertEqual(scheduled[-1], ("schedule", 7.0))
                self.assertIsNone(ctrl.on_proximity_changed(False, 13.0))
                self.assertIsNone(ctrl.on_proximity_changed(True, 14.0))
                self.assertFalse(ctrl.screen_off)

    def test_row3293_kiosk_proximity_reports_only_on_change_and_resets_on_release(self):
        import types

        # Load kiosk_proximity with lightweight Gio/Gtk stubs to verify change-only notification.
        fake_gi = types.ModuleType("gi")
        fake_repo = types.ModuleType("gi.repository")
        fake_repo.Gdk = types.SimpleNamespace()
        fake_repo.Gio = types.SimpleNamespace(
            DBusCallFlags=types.SimpleNamespace(NONE=0),
            BusType=types.SimpleNamespace(SYSTEM=0),
            DBusObjectManagerClientFlags=types.SimpleNamespace(DO_NOT_AUTO_START=0),
            DBusProxyFlags=types.SimpleNamespace(NONE=0, DO_NOT_AUTO_START=0),
            DBusObjectManagerClient=types.SimpleNamespace(new_for_bus=lambda *a, **kw: None),
            DBusProxy=types.SimpleNamespace(new_for_bus=lambda *a, **kw: None),
        )
        fake_repo.GLib = types.SimpleNamespace(Error=RuntimeError, timeout_add=lambda *a: 1, source_remove=lambda *a: True)
        fake_repo.Gtk = types.SimpleNamespace()
        fake_repo.GtkLayerShell = types.SimpleNamespace()

        saved = {k: sys.modules.get(k) for k in ("gi", "gi.repository", "kiosk_proximity")}
        sys.modules["gi"] = fake_gi
        sys.modules["gi.repository"] = fake_repo
        sys.modules.pop("kiosk_proximity", None)
        try:
            import kiosk_proximity as kp

            class FakeVal:
                def __init__(self, v):
                    self._v = v

                def unpack(self):
                    return self._v

            class FakeSensor:
                def __init__(self):
                    self.near = True
                    self.calls = []

                def get_name_owner(self):
                    return ":1.42"

                def get_cached_property(self, name):
                    if name == "HasProximity":
                        return FakeVal(True)
                    if name == "ProximityNear":
                        return FakeVal(self.near)
                    return None

                def call(self, method, _params, _flags, _timeout, _cancellable, cb=None, user_data=None):
                    self.calls.append((method, cb, user_data))

                def call_finish(self, _res):
                    return None

            prox = kp.Proximity.__new__(kp.Proximity)
            prox.window = types.SimpleNamespace(set_visible=lambda _v: None)
            prox.calls = {}
            prox.sensor = FakeSensor()
            prox.claim = None
            prox.ready = False
            prox._extra_claim = False
            prox._on_near_changed = None
            prox._probe_callbacks = []
            prox._probe_timeout_id = None
            prox._last_reported_near = None

            reported = []
            prox.set_on_near_changed(reported.append)

            # Claiming while stuck near reports True ONCE, not on every update().
            prox.set_extra_claim(True)
            self.assertEqual(prox.sensor.calls[-1][0], "ClaimProximity")
            _, cb, claim = prox.sensor.calls[-1]
            cb(prox.sensor, None, claim)
            self.assertEqual(reported, [True])
            prox.update()
            prox.update()
            self.assertEqual(reported, [True], "repeated update() with unchanged value must not re-fire callback")

            # Real transitions fire once each.
            prox.sensor.near = False
            prox.update()
            prox.update()
            self.assertEqual(reported, [True, False])
            prox.sensor.near = True
            prox.update()
            self.assertEqual(reported, [True, False, True])

            # Releasing and reclaiming on a fresh wake resets memory and reports current reading once.
            prox.set_extra_claim(False)
            self.assertEqual(prox.sensor.calls[-1][0], "ReleaseProximity")
            prox.set_extra_claim(True)
            _, cb2, claim2 = prox.sensor.calls[-1]
            cb2(prox.sensor, None, claim2)
            self.assertEqual(reported, [True, False, True, True])
        finally:
            for k, v in saved.items():
                if v is None:
                    sys.modules.pop(k, None)
                else:
                    sys.modules[k] = v

if __name__ == "__main__":
    unittest.main()
