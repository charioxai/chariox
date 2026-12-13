#!/usr/bin/env python3
"""Unit tests for chariox-ringd volume-key control, call-volume persistence, and wpctl sync."""
import importlib.machinery
import importlib.util
import json
import os
import struct
import tempfile
import unittest

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", "..", ".."))
RINGD_PATH = os.path.join(REPO_ROOT, "devices", "oneplus6", "bundle", "audio", "chariox-ringd")
OSD_PATH = os.path.join(REPO_ROOT, "devices", "oneplus6", "bundle", "audio", "chariox-volume-osd")


def load_module(name, path):
    loader = importlib.machinery.SourceFileLoader(name, path)
    spec = importlib.util.spec_from_loader(name, loader)
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


ringd = load_module("chariox_ringd_vol", RINGD_PATH)
osd_mod = load_module("chariox_volume_osd", OSD_PATH)


class VolumeKeysTest(unittest.TestCase):
    def setUp(self):
        self.tmpdir = tempfile.TemporaryDirectory()
        self.state_path = os.path.join(self.tmpdir.name, "call-volume.json")
        self.wpctl_pct = 65
        self.wpctl_muted = False
        self.hw_calls = []
        self.hifi_restores = 0
        self.wpctl_writes = []
        self.osd_calls = []
        self.now = 100.0

    def tearDown(self):
        self.tmpdir.cleanup()

    def make_ctrl(self):
        def read_wpctl():
            return self.wpctl_pct, self.wpctl_muted

        def write_wpctl(pct, unmute=False):
            self.wpctl_pct = pct
            if unmute:
                self.wpctl_muted = False
            self.wpctl_writes.append((pct, unmute))
            return True

        def apply_hw(route, pct):
            self.hw_calls.append((route, pct))
            return True

        def show_osd(label, pct):
            self.osd_calls.append((label, pct))

        def restore_hifi_hw():
            self.hifi_restores += 1
            return True

        return ringd.CallVolumeController(
            state_path=self.state_path,
            read_wpctl=read_wpctl,
            write_wpctl=write_wpctl,
            apply_hw=apply_hw,
            restore_hifi_hw=restore_hifi_hw,
            show_osd=show_osd,
            clock=lambda: self.now,
            log=lambda _m: None,
        )

    def test_hardware_gain_mappings_sane_defaults(self):
        self.assertEqual(ringd.earpiece_pct_to_rx0(0), 0)
        self.assertEqual(ringd.earpiece_pct_to_rx0(50), 58)
        self.assertEqual(ringd.earpiece_pct_to_rx0(100), 78)
        self.assertLess(ringd.earpiece_pct_to_rx0(40), ringd.earpiece_pct_to_rx0(50))
        self.assertEqual(ringd.speaker_pct_to_digital(0), 0)
        self.assertEqual(ringd.speaker_pct_to_digital(50), 32)
        self.assertEqual(ringd.speaker_pct_to_digital(100), 64)

    def test_parse_evdev_volume_keys(self):
        raw = b"".join(
            [
                ringd.INPUT_EVENT_STRUCT.pack(0, 0, ringd.EV_KEY, ringd.KEY_VOLUMEUP, 1),
                ringd.INPUT_EVENT_STRUCT.pack(0, 0, ringd.EV_KEY, ringd.KEY_VOLUMEUP, 0),
                ringd.INPUT_EVENT_STRUCT.pack(0, 0, ringd.EV_KEY, ringd.KEY_VOLUMEDOWN, 2),
                ringd.INPUT_EVENT_STRUCT.pack(0, 0, 0, 0, 0),
            ]
        )
        self.assertEqual(ringd.parse_volume_key_events(raw), [1, -1])

    def test_outside_call_adjusts_media_without_clobbering_call_volume(self):
        ctrl = self.make_ctrl()
        self.wpctl_pct = 70
        self.assertEqual(ctrl.on_volume_key(-1), 65)
        self.assertEqual(self.wpctl_writes[-1], (65, False))
        self.assertEqual(self.osd_calls[-1], ("Volume", 65))
        self.assertEqual(self.hw_calls, [])
        self.assertEqual(ctrl.call_volumes["earpiece"], 50)
        self.assertFalse(os.path.exists(self.state_path))

    def test_incall_volume_keys_persist_across_calls_and_routes(self):
        ctrl = self.make_ctrl()
        ctrl.handle_dbus_line("{'AudioMode': <uint32 1>}")
        self.assertEqual(self.hw_calls[-1], ("earpiece", 50))
        self.assertEqual(self.wpctl_writes[-1], (50, False))

        # Lower earpiece volume twice: 50 -> 40 -> 30
        self.assertEqual(ctrl.on_volume_key(-1), 40)
        self.assertEqual(ctrl.on_volume_key(-1), 30)
        self.assertEqual(self.hw_calls[-1], ("earpiece", 30))
        self.assertEqual(self.osd_calls[-1], ("Call volume", 30))

        # Switch to speakerphone: starts at speaker default 50, then raise to 60
        ctrl.handle_dbus_line("{'SpeakerState': <uint32 1>}")
        self.assertEqual(self.hw_calls[-1], ("speaker", 50))
        self.assertEqual(ctrl.on_volume_key(1), 60)
        self.assertEqual(self.hw_calls[-1], ("speaker", 60))
        self.assertEqual(self.osd_calls[-1], ("Speaker volume", 60))

        # End call and instantiate a fresh controller (simulating next call / daemon restart)
        ctrl.handle_dbus_line("{'AudioMode': <uint32 0>, 'SpeakerState': <uint32 0>}")
        self.assertEqual(self.hifi_restores, 1)
        with open(self.state_path, "r", encoding="utf-8") as f:
            saved = json.load(f)
        self.assertEqual(saved, {"earpiece": 30, "speaker": 60})

        ctrl2 = self.make_ctrl()
        ctrl2.handle_dbus_line("{'AudioMode': <uint32 1>}")
        self.assertEqual(self.hw_calls[-1], ("earpiece", 30))
        self.assertEqual(self.wpctl_writes[-1], (30, False))

    def test_settings_sound_wpctl_change_syncs_hardware_during_call(self):
        ctrl = self.make_ctrl()
        ctrl.on_audio_mode(1)
        self.hw_calls.clear()

        # Immediate echo of our own wpctl write is ignored.
        self.wpctl_pct = 50
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(self.hw_calls, [])

        # User drags Settings -> Sound slider to 80% during the call.
        self.now += 2.0
        self.wpctl_pct = 80
        self.assertEqual(ctrl.on_sink_change_event(), 80)
        self.assertEqual(self.hw_calls[-1], ("earpiece", 80))
        self.assertEqual(ctrl.call_volumes["earpiece"], 80)

    def test_osd_command_line_parsing(self):
        self.assertEqual(osd_mod.parse_command_line("Call volume\t60\n"), ("Call volume", 60))
        self.assertEqual(osd_mod.parse_command_line("Volume\t120"), ("Volume", 100))
        self.assertIsNone(osd_mod.parse_command_line("   "))

    def test_non_blocking_line_reader_drains_multi_line_burst(self):
        r_fd, w_fd = os.pipe()
        r_file = os.fdopen(r_fd, "rb", buffering=0)
        try:
            reader = ringd.NonBlockingLineReader(r_file)
            os.write(w_fd, b"line1\nline2\npartial")
            lines, eof = reader.read_lines()
            self.assertEqual(lines, ["line1", "line2"])
            self.assertFalse(eof)
            os.write(w_fd, b"_end\n")
            os.close(w_fd)
            w_fd = -1
            lines2, eof2 = reader.read_lines()
            self.assertEqual(lines2, ["partial_end"])
            self.assertTrue(eof2)
        finally:
            r_file.close()
            if w_fd >= 0:
                os.close(w_fd)


if __name__ == "__main__":
    unittest.main()
