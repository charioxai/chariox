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
        self.assertEqual(ringd.speaker_pct_to_controls(0), (0, 0))
        self.assertEqual(ringd.speaker_pct_to_controls(100), (3, 64))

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

    # Row 1491 (tracker#386): the MAX98927 speaker amp. "Speaker Volume" 0..6 is +3..+21 dB in 3 dB steps and
    # "Digital Volume" 0..127 is -16..+15.75 dB in 0.25 dB steps (Linux max98927 TLVs).
    @staticmethod
    def speaker_db(amp, digital):
        return (3 + 3 * amp) + (-16 + 0.25 * digital)

    def speaker_controls_at(self, pct):
        recorded = {}
        orig_set = ringd.set_amixer_control
        try:
            ringd.set_amixer_control = lambda name, val: (recorded.__setitem__(name, val) or True)
            self.assertTrue(ringd.apply_hardware_call_volume("speaker", pct))
        finally:
            ringd.set_amixer_control = orig_set
        return recorded["Speaker Volume"], recorded["Digital Volume"]

    def test_row_1491_speaker_volume_down_reaches_a_quiet_floor(self):
        levels = [self.speaker_db(*self.speaker_controls_at(pct)) for pct in range(100, -1, -10)]
        for louder, quieter in zip(levels, levels[1:]):
            self.assertLess(quieter, louder - 1.5, f"each Volume Down step must be clearly quieter: {levels}")
        self.assertLessEqual(levels[-1], -12, f"0% must be the quietest the amp can play: {levels}")

    def test_row_1491_speaker_is_never_louder_than_before_and_keeps_the_amp_at_or_below_12_db(self):
        for pct in range(0, 101):
            amp, digital = self.speaker_controls_at(pct)
            self.assertLessEqual(amp, 3, f"{pct}%: the call never drives the amp above +12 dB")
            self.assertLessEqual(digital, 64, f"{pct}%: no digital gain above 0 dB")
            before = self.speaker_db(3, round(pct / 100 * 64)) if pct > 0 else self.speaker_db(3, 0)
            self.assertLessEqual(self.speaker_db(amp, digital), before + 0.25, f"{pct}% is louder than before")

    def test_row_1491_zero_percent_is_the_quietest_level_on_speaker_and_silences_the_earpiece(self):
        # The q6 voice mixer ignores a 0 written while the card is open (live 06:15Z), so the speaker has no mute:
        # 0% is its quietest setting. The earpiece's RX0 Digital Volume 0 is the codec's mute.
        self.assertEqual(self.speaker_controls_at(0), (0, 0))
        recorded = {}
        orig_set = ringd.set_amixer_control
        try:
            ringd.set_amixer_control = lambda name, val: (recorded.__setitem__(name, val) or True)
            self.assertTrue(ringd.apply_hardware_call_volume("earpiece", 0))
        finally:
            ringd.set_amixer_control = orig_set
        self.assertEqual(recorded.get("RX0 Digital Volume"), 0)
        self.assertNotIn("QUAT_MI2S_RX Voice Mixer VoiceMMode1", recorded)

    def test_row_1491_volume_down_first_after_a_speaker_switch_stays_down_over_the_media_restore(self):
        # phone2's 04:52Z journal: after earpiece -> speaker, WirePlumber restores the shared Speaker port's media
        # level onto the call sink. If a Volume Down press is the first event ringd sees after the switch, that
        # later restore must not become the call level.
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 15}, f)
        self.card_route = "earpiece"
        ctrl = self.make_ctrl()
        ctrl.on_audio_mode(1)
        self.now += 2.0
        ctrl.maybe_run_pending_sync()
        self.card_route = "speaker"  # the switch happens; ringd has not seen a card event yet
        self.now += 0.1
        self.assertEqual(ctrl.on_volume_key(-1), 5)
        self.now += 0.2
        self.wpctl_pct = 80  # WirePlumber restores the media level onto the new call sink
        self.hw_calls.clear()
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(ctrl.call_volumes["speaker"], 5)
        self.assertEqual(self.hw_calls, [], "the restore never reaches the hardware")
        # A later restore event in the settle window is put back at once, and the scheduled re-apply holds the level.
        self.now += 0.3
        self.wpctl_pct = 80
        self.assertIsNone(ctrl.on_sink_change_event())
        ctrl.maybe_run_pending_sync()
        self.assertTrue(self.hw_calls and all(call == ("speaker", 5) for call in self.hw_calls), self.hw_calls)
        self.assertEqual(self.wpctl_pct, 5, "the call sink shows the person's level again")
        with open(self.state_path, "r", encoding="utf-8") as f:
            self.assertEqual(json.load(f)["speaker"], 5, "the restore is never saved as the person's level")
        # After the route has settled, a real Settings -> Sound change is still the person's choice.
        self.now += 2.0
        self.wpctl_pct = 10
        self.assertEqual(ctrl.on_sink_change_event(), 10)
        self.assertEqual(ctrl.call_volumes["speaker"], 10)

    def test_row_1491_a_new_call_sink_holds_the_saved_level_over_the_route_restore(self):
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 15}, f)
        self.card_route = "speaker"
        ctrl = self.make_ctrl()
        ctrl.on_audio_mode(1)
        self.now += 2.0
        ctrl.maybe_run_pending_sync()
        ctrl.on_sink_created()
        self.now += 0.5
        self.wpctl_pct = 80
        self.hw_calls.clear()
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(ctrl.call_volumes["speaker"], 15)
        self.assertEqual(self.hw_calls, [("speaker", 15)])

    def test_row_1492_the_media_level_comes_back_after_a_speaker_call(self):
        # The Speaker port is shared by the call and media, so WirePlumber keeps the last call level as the media
        # level (live 06:16Z: a call ended at 0% left media at 0). The media level before the call comes back.
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 15}, f)
        self.wpctl_pct = 65
        self.card_route = "speaker"
        ctrl = self.make_ctrl()
        ctrl.on_audio_mode(1)
        self.now += 2.0
        ctrl.maybe_run_pending_sync()
        ctrl.on_volume_key(-1)
        ctrl.on_volume_key(-1)
        self.assertEqual(self.wpctl_pct, 0, "the call level is on the shared sink during the call")
        self.card_route = None
        ctrl.on_audio_mode(0)
        self.now += 0.1
        ctrl.maybe_run_pending_sync()
        self.assertEqual(self.wpctl_pct, 0, "not before the media profile is back")
        self.now += 0.5
        ctrl.maybe_run_pending_sync()
        self.assertEqual(self.wpctl_pct, 65, "media is back at its level from before the call")
        self.assertEqual(ctrl.call_volumes["speaker"], 0, "the call level stays saved for the next call")

    def test_row_1492_the_media_level_comes_back_even_when_the_call_start_read_fails(self):
        # Live 07:20Z: at the call's AudioMode 1 the HiFi sink is being swapped, so `wpctl get-volume` reads nothing.
        # The media level ringd last saw while idle is the one put back.
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 15}, f)
        self.wpctl_pct = 65
        ctrl = self.make_ctrl()
        self.assertIsNone(ctrl.on_sink_change_event(), "an idle sink change is not a call level")
        self.wpctl_pct = None  # the read at the call's start fails
        self.card_route = "speaker"
        ctrl.on_audio_mode(1)
        self.wpctl_pct = 15
        self.now += 2.0
        ctrl.maybe_run_pending_sync()
        ctrl.on_volume_key(-1)
        self.card_route = None
        ctrl.on_audio_mode(0)
        self.now += 0.6
        ctrl.maybe_run_pending_sync()
        self.assertEqual(self.wpctl_pct, 65, "media is back at the level ringd last saw before the call")

    def test_row_1492_a_media_volume_key_outside_a_call_is_the_level_kept(self):
        self.wpctl_pct = 40
        ctrl = self.make_ctrl()
        ctrl.on_volume_key(-1)  # media 40 -> 35
        self.wpctl_pct = None
        self.card_route = "earpiece"
        ctrl.on_audio_mode(1)
        self.wpctl_pct = 30
        self.card_route = None
        ctrl.on_audio_mode(0)
        self.now += 0.6
        ctrl.maybe_run_pending_sync()
        self.assertEqual(self.wpctl_pct, 35)

    def test_row_1491_speaker_route_opens_at_the_quietest_level(self):
        with open(VOICECALL_UCM_PATH, "r", encoding="utf-8") as f:
            ucm = f.read()
        speaker = ucm[ucm.index('SectionDevice."Speaker"'):]
        enable = speaker[speaker.index("EnableSequence"):speaker.index("DisableSequence")]
        self.assertIn("cset \"name='Speaker Volume' 0\"", enable, "the call speaker must not start loud before ringd")
        self.assertIn("cset \"name='Digital Volume' 0\"", enable)

    def test_row_1491_pressing_down_on_the_speaker_lowers_the_hardware_gain_every_time(self):
        self.card_route = "speaker"
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 40}, f)
        recorded = []
        orig_set = ringd.set_amixer_control
        try:
            ringd.set_amixer_control = lambda name, val: (recorded.append((name, val)) or True)
            ctrl = ringd.CallVolumeController(
                state_path=self.state_path,
                read_wpctl=lambda: (40, False),
                write_wpctl=lambda pct, unmute=False: True,
                restore_hifi_hw=lambda: True,
                read_card_route=lambda: self.card_route,
                show_osd=lambda _l, _p: None,
                clock=lambda: self.now,
                log=lambda _m: None,
            )
            ctrl.on_audio_mode(1)
            levels = []
            for _ in range(4):
                recorded.clear()
                ctrl.on_volume_key(-1)
                applied = dict(recorded)
                levels.append(self.speaker_db(applied["Speaker Volume"], applied["Digital Volume"]))
        finally:
            ringd.set_amixer_control = orig_set
        for louder, quieter in zip(levels, levels[1:]):
            self.assertLess(quieter, louder, f"each press lowers the speaker: {levels}")
        self.assertLessEqual(levels[-1], -12, f"four presses take 40% to 0%, the speaker's floor: {levels}")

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
