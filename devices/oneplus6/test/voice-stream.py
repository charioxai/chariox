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
        self.voice = runpy.run_path(str(OWNER))["VoiceStream"](self.card)
        self.addCleanup(self.voice.close)

    def toggle(self, route):
        self.card.selected = route
        reader, writer = socket.socketpair()
        with reader, writer:
            reader.settimeout(1)
            self.voice.reopen(writer)
            return reader.recv(1)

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


if __name__ == "__main__":
    unittest.main()
