#!/usr/bin/python3
"""Exercise the same active-line lifecycle and two PCM handles used on the phone."""
import ctypes
from pathlib import Path
import runpy
import socket
import unittest

OWNER = Path(__file__).resolve().parents[1] / "bundle/audio/chariox-voice-stream"


class SoundCard:
    def __init__(self):
        self.open = set()
        self.events = []
        self.fail_capture = False
        self.selected = "earpiece"
        self.live = None

    def snd_pcm_open(self, out, device, direction, mode):
        assert device == b"hw:0,6" and direction not in self.open
        if not self.open:
            self.live = self.selected
        self.open.add(direction)
        self.events.append(("open", direction))
        ctypes.cast(out, ctypes.POINTER(ctypes.c_void_p))[0] = direction + 1
        return 0

    def snd_pcm_set_params(self, handle, *args):
        assert args[:5] == (2, 3, 1, 8000, 0)
        return 0

    def snd_pcm_prepare(self, handle):
        return -5 if self.fail_capture and handle.value == 2 else 0

    def snd_pcm_close(self, handle):
        self.open.remove(handle.value - 1)
        self.events.append(("close", handle.value - 1))
        if not self.open:
            self.live = None
        return 0


class VoiceTest(unittest.TestCase):
    def setUp(self):
        self.card = SoundCard()
        self.modem = set()
        self.clock = 1000.0
        self.voice = runpy.run_path(str(OWNER))["VoiceStream"](
            self.card, lambda: set(self.modem), lambda: self.clock)
        self.addCleanup(self.voice.close)

    def ask(self, request):
        reader, writer = socket.socketpair()
        with reader, writer:
            reader.settimeout(0.2)
            self.voice.reopen(writer, request)
            writer.close()
            return reader.recv(1)

    def toggle(self, route):
        self.card.selected = route
        return self.ask(f"reopen {int(self.clock * 1000) + 3000}\n")

    def test_both_ports_change_only_after_both_handles_close(self):
        self.voice.update({"/first"})
        self.assertEqual(self.card.live, "earpiece")
        for route in ["speaker", "earpiece"]:
            self.assertEqual(self.toggle(route), b"1")
            self.assertEqual(self.card.live, route)
            self.assertEqual(self.card.events[-4:], [
                ("close", 1), ("close", 0), ("open", 0), ("open", 1)])
        self.voice.update(set())
        self.assertFalse(self.card.open)
        self.assertEqual(self.toggle("speaker"), b"0")
        self.assertFalse(self.card.open)

    def test_failed_capture_releases_both_before_earpiece_recovery(self):
        self.voice.update({"/one"})
        self.card.fail_capture = True
        self.assertEqual(self.toggle("speaker"), b"0")
        self.assertFalse(self.card.open)
        self.card.fail_capture = False
        self.assertEqual(self.toggle("earpiece"), b"1")
        self.assertEqual(self.card.live, "earpiece")

    def test_line_changes_do_not_interrupt_another_active_line(self):
        self.voice.update({"/one"})
        self.voice.update({"/one", "/two"})
        self.voice.update({"/two"})
        self.assertEqual(len(self.card.events), 2)
        self.voice.update(set())
        self.assertFalse(self.card.open)

    def test_a_restart_during_a_call_opens_the_live_call_at_once(self):
        # The owner restarted after the call became active: no further state change will come.
        self.modem = {"/active"}
        self.voice.reconcile()
        self.assertEqual(self.card.open, {0, 1})
        self.assertEqual(self.toggle("speaker"), b"1")
        self.assertEqual(self.card.live, "speaker")

    def test_a_reopen_without_a_known_call_reads_the_modem_first(self):
        self.modem = {"/active"}
        self.assertEqual(self.toggle("speaker"), b"1")
        self.assertEqual(self.card.live, "speaker")
        self.modem = set()
        self.voice.update(set())
        self.assertEqual(self.toggle("earpiece"), b"0")
        self.assertFalse(self.card.open)

    def test_an_expired_or_malformed_request_changes_nothing(self):
        self.voice.update({"/one"})
        before = list(self.card.events)
        self.assertEqual(self.ask(f"reopen {int(self.clock * 1000) - 1}\n"), b"")
        self.assertEqual(self.ask("reopen soon\n"), b"0")
        self.assertEqual(self.ask(""), b"0")
        self.assertEqual(self.card.events, before)
        self.assertEqual(self.card.open, {0, 1})

    def test_failed_paths_on_a_live_call_stay_missing_until_a_retry_opens_them(self):
        self.modem = {"/one"}
        self.card.fail_capture = True
        self.voice.reconcile()
        self.assertTrue(self.voice.missing())
        self.voice.reconcile()
        self.assertTrue(self.voice.missing())
        self.card.fail_capture = False
        self.voice.reconcile()
        self.assertFalse(self.voice.missing())
        self.assertEqual(self.card.open, {0, 1})
        self.modem = set()
        self.voice.reconcile()
        self.assertFalse(self.voice.missing())
        self.assertFalse(self.card.open)

    def test_an_unreadable_modem_keeps_the_known_call_and_its_retry(self):
        # None means ModemManager could not be read: unknown, not "no calls".
        self.modem = {"/one"}
        self.voice.reconcile()
        self.voice.live_calls = lambda: None
        self.voice.reconcile()
        self.assertEqual(self.voice.lines, {"/one"})
        self.assertEqual(self.card.open, {0, 1})
        self.voice.close()
        self.voice.reconcile()
        self.assertEqual(self.card.open, {0, 1})


if __name__ == "__main__":
    unittest.main()
