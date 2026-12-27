#!/usr/bin/env python3
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""GTK3 tests for OwnPicture hang-up reliability from Answer onwards (row 2352)."""
import os
import sys
import time
import unittest
from pathlib import Path

os.environ.setdefault("GDK_BACKEND", "x11")
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bundle" / "lockdown"))

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

import kiosk_own_picture as own

CALL = {
    "id": "c1",
    "modem_call": "1",
    "name": "Anna Example",
    "number": "+358401234567",
    "card": "Incoming call",
    "answered_at_ms": None,
}


def turn(seconds=0.02):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        while Gtk.events_pending():
            Gtk.main_iteration_do(False)
        time.sleep(0.005)


class OwnPictureHangUpTests(unittest.TestCase):
    def setUp(self):
        self.pressed = []
        self.kernel_listens = True
        self.window = Gtk.Window()
        self.window.set_default_size(540, 1140)
        self.window.show()
        turn(0.05)

        def on_press(action, call_id):
            if not self.kernel_listens:
                return False
            self.pressed.append((action, call_id))
            return True

        self.picture = own.OwnPicture(self.window, on_press, status_height=32, page_scale=1.25)

    def tearDown(self):
        self.picture.hide()
        self.window.destroy()
        turn(0.02)

    def button(self, action):
        return self.picture._buttons[action]

    def status(self):
        return self.picture._labels["status"].get_text()

    def test_hangup_immediately_on_answered_without_dead_window(self):
        running = {**CALL, "card": None, "answered_at_ms": round(time.time() * 1000)}
        self.picture.show(ringing=True, call=CALL, dark=False)
        self.button("answer").clicked()
        self.pressed.clear()

        self.picture.show(ringing=False, call=running, dark=False)
        self.assertTrue(self.button("hang_up").get_sensitive(), "Hang up must be active immediately on answered screen")
        self.button("hang_up").clicked()
        self.assertEqual(self.pressed, [("hang_up", "c1")])
        self.assertEqual(self.status(), "Ending call…")

    def test_tap_during_connecting_remembered_shows_ending_and_hangs_up(self):
        self.picture.show(ringing=True, call=CALL, dark=False)
        self.button("answer").clicked()
        # Kernel closed ringing card while modem is still connecting (card=None, answered_at_ms=None).
        connecting = {**CALL, "card": None, "answered_at_ms": None}
        self.picture.show(ringing=True, call=connecting, dark=False)

        self.assertFalse(self.button("answer").get_sensitive())
        self.assertTrue(self.button("decline").get_sensitive(), "Decline/hang-up must stay active while connecting")
        self.button("decline").clicked()

        self.assertEqual(self.pressed, [("answer", "c1"), ("hang_up", "c1")])
        self.assertEqual(self.status(), "Ending call…")

        # Subsequent tick and answered_at_ms arrival must keep "Ending call…" and fire hang_up at once.
        running = {**CALL, "card": None, "answered_at_ms": round(time.time() * 1000)}
        self.picture.show(ringing=False, call=running, dark=False)
        self.assertEqual(self.status(), "Ending call…")
        self.assertGreaterEqual(self.pressed.count(("hang_up", "c1")), 2)
        self.picture._write_time()
        self.assertEqual(self.status(), "Ending call…")

        # Call ends: clears ending state cleanly.
        self.picture.show(ringing=False, call=None, dark=False)
        self.picture.show(ringing=False, call={**running, "id": "c2"}, dark=False)
        self.assertNotEqual(self.status(), "Ending call…")
        self.assertTrue(self.button("hang_up").get_sensitive())

    def test_tap_immediately_after_answer_before_card_clears_ends_call(self):
        self.picture.show(ringing=True, call=CALL, dark=False)
        self.button("answer").clicked()
        self.assertTrue(self.button("decline").get_sensitive(), "Decline must remain clickable right after Answer")
        self.button("decline").clicked()
        self.assertEqual(self.pressed, [("answer", "c1"), ("hang_up", "c1")])
        self.assertEqual(self.status(), "Ending call…")

    def test_failed_hangup_keeps_ending_status_and_retries_automatically(self):
        running = {**CALL, "card": None, "answered_at_ms": round(time.time() * 1000)}
        self.picture.show(ringing=False, call=running, dark=False)
        self.button("hang_up").clicked()
        self.assertEqual(self.pressed, [("hang_up", "c1")])
        self.assertEqual(self.status(), "Ending call…")

        # First hang-up fails: kernel sends the same active call back.
        self.picture.show(ringing=False, call=running, dark=False)
        self.assertEqual(self.status(), "Ending call…")
        # Automatic retry fires by itself without a second user tap.
        turn(0.75)
        self.assertGreaterEqual(len(self.pressed), 2, f"expected automatic retry, got {self.pressed}")
        self.assertEqual(self.status(), "Ending call…")

        # Once the call is gone, retries stop.
        self.picture.show(ringing=False, call=None, dark=False)
        count_when_gone = len(self.pressed)
        turn(0.75)
        self.assertEqual(len(self.pressed), count_when_gone)

    def test_redraw_on_answered_never_disables_hangup(self):
        running = {**CALL, "card": None, "answered_at_ms": round(time.time() * 1000)}
        self.picture.show(ringing=False, call=running, dark=False)
        self.assertTrue(self.button("hang_up").get_sensitive())
        # Caller name updates -> triggers _draw() on same answered call.
        self.picture.show(ringing=False, call={**running, "name": "Anna Updated"}, dark=False)
        self.assertTrue(self.button("hang_up").get_sensitive())


if __name__ == "__main__":
    unittest.main(verbosity=2)
