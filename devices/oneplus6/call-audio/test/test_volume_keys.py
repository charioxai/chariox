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
VOICECALL_UCM_PATH = os.path.join(
    REPO_ROOT, "devices", "oneplus6", "bundle", "ucm2", "OnePlus", "enchilada", "VoiceCall.conf"
)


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
        self.card_route = None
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
            read_card_route=lambda: self.card_route,
            show_osd=show_osd,
            clock=lambda: self.now,
            log=lambda _m: None,
        )

    def test_hardware_gain_mappings_sane_defaults(self):
        self.assertEqual(ringd.earpiece_pct_to_rx0(0), 0)
        self.assertEqual(ringd.earpiece_pct_to_rx0(50), 77)
        self.assertEqual(ringd.earpiece_pct_to_rx0(70), 84)
        self.assertEqual(ringd.earpiece_pct_to_rx0(100), 94)
        self.assertLess(ringd.earpiece_pct_to_rx0(40), ringd.earpiece_pct_to_rx0(50))
        self.assertEqual(ringd.speaker_pct_to_digital(0), 0)
        self.assertEqual(ringd.speaker_pct_to_digital(50), 32)
        self.assertEqual(ringd.speaker_pct_to_digital(100), 64)

    def test_row_1407_earpiece_volume_uses_analog_pa_and_loud_ucm_defaults(self):
        recorded = []
        orig_set = ringd.set_amixer_control
        try:
            ringd.set_amixer_control = lambda name, val: (recorded.append((name, val)) or True)
            self.assertTrue(ringd.apply_hardware_call_volume("earpiece", 100))
        finally:
            ringd.set_amixer_control = orig_set
        self.assertEqual(
            recorded,
            [("EAR PA Volume", 4), ("RX0 Digital Volume", 94)],
            "earpiece at 100% must drive +6 dB EAR PA (4) and +10 dB RX0 Digital (94)",
        )
        with open(VOICECALL_UCM_PATH, "r", encoding="utf-8") as f:
            ucm = f.read()
        self.assertIn("cset \"name='EAR PA Volume' 4\"", ucm)
        self.assertIn("cset \"name='RX0 Digital Volume' 84\"", ucm)
        self.assertNotIn("cset \"name='EAR PA Volume' 0\"", ucm)
        self.assertNotIn("cset \"name='RX0 Digital Volume' 58\"", ucm)

    def test_row_1407_pactl_card_profile_tracks_speaker_when_callaudiod_stays_zero(self):
        self.assertEqual(
            ringd.parse_active_call_route_from_pactl_cards(
                "Card #42\n\tName: alsa_card.platform-sound\n\tActive Profile: Voice Call (Mic, Speaker)\n"
            ),
            "speaker",
        )
        self.assertEqual(
            ringd.parse_active_call_route_from_pactl_cards(
                "Card #42\n\tName: alsa_card.platform-sound\n\tActive Profile: Voice Call (Earpiece, Mic)\n"
            ),
            "earpiece",
        )
        self.assertIsNone(
            ringd.parse_active_call_route_from_pactl_cards(
                "Card #42\n\tName: alsa_card.platform-sound\n\tActive Profile: HiFi\n"
            )
        )

        ctrl = self.make_ctrl()
        self.card_route = "earpiece"
        ctrl.on_audio_mode(1)
        self.assertEqual(self.hw_calls[-1], ("earpiece", 50))

        # DspCallBridge switches PipeWire card profile to Speaker while callaudiod SpeakerState stays 0.
        self.card_route = "speaker"
        self.assertEqual(ctrl.on_card_profile_change(), "speaker")
        self.assertEqual(ctrl.active_route(), "speaker")
        self.assertEqual(self.hw_calls[-1], ("speaker", 50))
        self.assertEqual(ctrl.on_volume_key(1), 60)
        self.assertEqual(self.hw_calls[-1], ("speaker", 60))
        self.assertEqual(self.osd_calls[-1], ("Speaker volume", 60))

        # Switching back to Earpiece restores the earpiece volume cleanly.
        self.card_route = "earpiece"
        self.assertEqual(ctrl.on_card_profile_change(), "earpiece")
        self.assertEqual(ctrl.active_route(), "earpiece")
        self.assertEqual(self.hw_calls[-1], ("earpiece", 50))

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

    def _start_speaker_call_with_saved_levels(self, earpiece=30, speaker=80):
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": earpiece, "speaker": speaker}, f)
        ctrl = self.make_ctrl()
        self.card_route = "earpiece"
        ctrl.on_audio_mode(1)
        self.now += 0.5
        ctrl.maybe_run_pending_sync()
        self.now += 20.0
        return ctrl

    def _saved_levels(self):
        with open(self.state_path, "r", encoding="utf-8") as f:
            return json.load(f)

    def test_row_1490_route_restore_after_speaker_tap_keeps_saved_speaker_level(self):
        ctrl = self._start_speaker_call_with_saved_levels()

        # Speaker tap: the card profile switches and ringd applies the saved speaker level (80%).
        self.card_route = "speaker"
        self.assertEqual(ctrl.on_card_profile_change(), "speaker")
        ctrl.on_sink_created()
        self.assertEqual(self.hw_calls[-1], ("speaker", 80))
        self.now += 0.4
        ctrl.maybe_run_pending_sync()

        # WirePlumber then restores the shared [Out] Speaker route volume (the media level, 15%).
        self.now += 0.3
        self.wpctl_pct = 15
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(ctrl.call_volumes["speaker"], 80)
        self.assertEqual(self.hw_calls[-1], ("speaker", 80), "ringd must re-apply its own level over the restore")
        self.assertEqual(self.wpctl_writes[-1], (80, False))
        self.assertEqual(self._saved_levels(), {"earpiece": 30, "speaker": 80})

        # A person's Settings change after the switch has settled is still adopted.
        self.now += 3.0
        self.wpctl_pct = 60
        self.assertEqual(ctrl.on_sink_change_event(), 60)
        self.assertEqual(self.hw_calls[-1], ("speaker", 60))
        self.assertEqual(self._saved_levels(), {"earpiece": 30, "speaker": 60})

    def test_row_1490_route_switch_first_seen_by_sink_change_is_not_a_person_change(self):
        # Live 12-21 05:04:14: the card read raced the profile switch, so the first event ringd saw on the
        # new Voice Call speaker sink was WirePlumber's route restore (15%), and ringd saved it as speaker=15.
        ctrl = self._start_speaker_call_with_saved_levels()
        self.card_route = "earpiece"
        self.assertIsNone(ctrl.on_card_profile_change())

        self.card_route = "speaker"
        self.wpctl_pct = 15
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(ctrl.active_route(), "speaker")
        self.assertEqual(ctrl.call_volumes["speaker"], 80)
        self.assertEqual(self.hw_calls[-1], ("speaker", 80))
        self.assertEqual(self.wpctl_writes[-1], (80, False))
        self.assertEqual(self._saved_levels(), {"earpiece": 30, "speaker": 80})

        # A late second restore inside the settle window is overridden, not adopted.
        self.now += 0.5
        ctrl.maybe_run_pending_sync()
        self.now += 0.5
        self.wpctl_pct = 15
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(ctrl.call_volumes["speaker"], 80)
        self.assertEqual(self.hw_calls[-1], ("speaker", 80))

    def test_row_1490_new_call_sink_restore_is_not_adopted(self):
        # A new sink alone (no route read yet) also opens the settle window.
        ctrl = self._start_speaker_call_with_saved_levels()
        self.card_route = None
        ctrl.on_sink_created()
        self.now += 0.5
        ctrl.maybe_run_pending_sync()
        self.now += 0.2
        self.wpctl_pct = 15
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(ctrl.call_volumes["earpiece"], 30)
        self.assertEqual(self.hw_calls[-1], ("earpiece", 30))
        self.assertEqual(self._saved_levels(), {"earpiece": 30, "speaker": 80})

    def test_row_1490_speakerphone_full_volume_reaches_media_gain(self):
        def amp_db(v):
            return 3.0 + 3.0 * v  # MAX98927 Speaker Volume 0..6 = +3..+21 dB

        def digital_db(v):
            return -16.0 + 0.25 * v  # MAX98927 Digital Volume 0..127 = -16..+15.75 dB

        media_db = amp_db(5) + digital_db(56)  # HiFi restore / UCM DisableSequence: +16 dB
        recorded = []
        orig_set = ringd.set_amixer_control
        try:
            ringd.set_amixer_control = lambda name, val: (recorded.append((name, val)) or True)
            for pct in (0, 10, 50, 80, 100):
                recorded.clear()
                self.assertTrue(ringd.apply_hardware_call_volume("speaker", pct))
                amp = dict(recorded)["Speaker Volume"]
                dig = dict(recorded)["Digital Volume"]
                self.assertLessEqual(dig, 64, "no digital boost above 0 dB (avoids digital clipping)")
                if pct == 100:
                    self.assertGreaterEqual(amp_db(amp) + digital_db(dig), media_db)
                    self.assertEqual(recorded, [("Speaker Volume", 5), ("Digital Volume", 64)])
            recorded.clear()
            self.assertTrue(ringd.apply_hardware_call_volume("earpiece", 100))
            self.assertEqual(recorded, [("EAR PA Volume", 4), ("RX0 Digital Volume", 94)])
        finally:
            ringd.set_amixer_control = orig_set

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
