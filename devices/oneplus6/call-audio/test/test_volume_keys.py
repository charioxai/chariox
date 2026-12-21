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
        self.wpctl_mutes = []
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

        def write_wpctl_mute(muted):
            self.wpctl_muted = bool(muted)
            self.wpctl_mutes.append(bool(muted))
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
            write_wpctl_mute=write_wpctl_mute,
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

    def test_exit_voice_call_restores_hifi_speaker_and_bottom_mic_hardware_gains(self):
        recorded = []
        orig_set = ringd.set_amixer_control
        try:
            ringd.set_amixer_control = lambda name, val: (recorded.append((name, val)) or True)
            self.assertTrue(ringd.restore_hifi_hardware_volume())
        finally:
            ringd.set_amixer_control = orig_set
        self.assertEqual(
            recorded,
            [
                ("Speaker Volume", 5),
                ("Digital Volume", 56),
                ("ADC4 Volume", 20),
                ("DEC7 Volume", 84),
            ],
            "exiting Voice Call must restore stock HiFi speaker and bottom-mic (ADC4/DEC7) gains",
        )
        with open(VOICECALL_UCM_PATH, "r", encoding="utf-8") as f:
            ucm = f.read()
        self.assertIn("cset \"name='ADC4 Volume' 20\"", ucm)
        self.assertIn("cset \"name='DEC7 Volume' 84\"", ucm)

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
        self.assertEqual(saved, {"earpiece": 30, "ringer": 35, "ringer_muted": False, "speaker": 60})

        ctrl2 = self.make_ctrl()
        ctrl2.handle_dbus_line("{'AudioMode': <uint32 1>}")
        self.assertEqual(self.hw_calls[-1], ("earpiece", 30))
        self.assertEqual(self.wpctl_writes[-1], (30, False))

    def test_settings_sound_wpctl_change_syncs_hardware_during_call(self):
        ctrl = self.make_ctrl()
        self.card_route = "earpiece"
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

    def test_sink_change_ignores_non_voice_profile_and_muted_or_zero_sink(self):
        ctrl = self.make_ctrl()
        self.card_route = "earpiece"
        ctrl.on_audio_mode(1)
        self.now += 2.0
        self.wpctl_pct = 80
        self.assertEqual(ctrl.on_sink_change_event(), 80)
        self.hw_calls.clear()

        # Card reverted to HiFi (read_card_route returns None) while audio_mode is still 1:
        # muted or low HiFi Speaker must never poison call-volume.json or RX0 Digital Volume.
        self.card_route = None
        self.now += 2.0
        self.wpctl_pct = 15
        self.wpctl_muted = True
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(ctrl.call_volumes["earpiece"], 80)
        self.assertEqual(self.hw_calls, [])

        # Even while on Voice Call profile, muted=True or pct<=0 must never persist 0%.
        self.card_route = "earpiece"
        self.now += 2.0
        self.wpctl_pct = 75
        self.wpctl_muted = True
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(ctrl.call_volumes["earpiece"], 80)
        self.assertEqual(self.hw_calls, [])

        self.now += 2.0
        self.wpctl_pct = 0
        self.wpctl_muted = False
        self.assertIsNone(ctrl.on_sink_change_event())
        self.assertEqual(ctrl.call_volumes["earpiece"], 80)
        self.assertEqual(self.hw_calls, [])

        with open(self.state_path, "r", encoding="utf-8") as f:
            self.assertEqual(json.load(f)["earpiece"], 80)

    def test_incall_volume_down_clamps_at_10_percent_floor_and_heals_zero_state(self):
        # Persisted 0% from an older build self-heals to CALL_MIN_VOLUME_PCT (10%) on load.
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 0, "speaker": 0}, f)
        ctrl = self.make_ctrl()
        self.assertEqual(ctrl.call_volumes, {"earpiece": 10, "speaker": 0, "ringer": 35})

        self.card_route = "earpiece"
        ctrl.on_audio_mode(1)
        self.assertEqual(ctrl.on_volume_key(1), 20)
        # Holding KEY_VOLUMEDOWN repeatedly stops at 10% and never silences the earpiece to 0%.
        for _ in range(5):
            val = ctrl.on_volume_key(-1)
        self.assertEqual(val, 10)
        self.assertEqual(ctrl.call_volumes["earpiece"], 10)
        self.assertEqual(self.hw_calls[-1], ("earpiece", 10))

        # Media/ringer volume outside a call still allows muting down to 0%.
        ctrl.on_audio_mode(0)
        self.wpctl_pct = 5
        self.assertEqual(ctrl.on_volume_key(-1), 0)

    def test_failed_reload_keeps_last_muted_ringer_and_quiet_routes(self):
        for failure in ("malformed", "missing"):
            with self.subTest(failure=failure):
                with open(self.state_path, "w", encoding="utf-8") as f:
                    json.dump({"earpiece": 30, "speaker": 80, "ringer": 10, "ringer_muted": True}, f)
                ctrl = self.make_ctrl()
                if failure == "malformed":
                    with open(self.state_path, "w", encoding="utf-8") as f:
                        f.write("{")
                else:
                    os.remove(self.state_path)
                ctrl.on_ringing_changed(True)
                self.assertTrue(self.wpctl_muted)
                self.assertEqual(self.wpctl_pct, 10)
                self.assertEqual(ctrl.call_volumes["speaker"], 80)
                ctrl.on_audio_mode(1)
                self.assertEqual(self.hw_calls[-1], ("earpiece", 30))

                ctrl.on_audio_mode(0)
                with open(self.state_path, "w", encoding="utf-8") as f:
                    json.dump({"earpiece": 20, "speaker": 40, "ringer": 5, "ringer_muted": True}, f)
                ctrl.on_ringing_changed(True)
                self.assertTrue(self.wpctl_muted)
                self.assertEqual(self.wpctl_pct, 5)
                self.assertEqual(ctrl.call_volumes["speaker"], 40)
                ctrl.on_audio_mode(1)
                self.assertEqual(self.hw_calls[-1], ("earpiece", 20))

    def test_key_does_not_replace_unreadable_route_state(self):
        ctrl = self.make_ctrl()
        ctrl.on_ringing_changed(True)
        for broken in ('{"earpiece":30,', '[]'):
            with open(self.state_path, "w", encoding="utf-8") as f:
                f.write(broken)
            self.assertIsNone(ctrl.on_volume_key(-1))
            with open(self.state_path, encoding="utf-8") as f:
                self.assertEqual(f.read(), broken)

    def test_call_key_preserves_quieter_ringer_saved_by_settings(self):
        ctrl = self.make_ctrl()
        ctrl.on_audio_mode(1)
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"ringer": 10, "ringer_muted": True}, f)
        ctrl.on_volume_key(-1)
        with open(self.state_path, encoding="utf-8") as f:
            saved = json.load(f)
        self.assertEqual(saved["ringer"], 10)
        self.assertTrue(saved["ringer_muted"])

    def test_ringing_down_uses_quieter_muted_setting_saved_mid_ring(self):
        ctrl = self.make_ctrl()
        ctrl.on_ringing_changed(True)
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 40, "ringer": 15, "ringer_muted": True}, f)
        ctrl.on_volume_key(-1)
        self.assertTrue(self.wpctl_muted)
        with open(self.state_path, encoding="utf-8") as f:
            saved = json.load(f)
        self.assertEqual(saved, {"earpiece": 30, "speaker": 40, "ringer": 5, "ringer_muted": True})

    def test_row_1437_separate_ringer_volume_keys_and_media_restore_on_missed_call(self):
        # Existing phone state with Miguel's quiet earpiece (30) and speaker (80), no ringer key yet.
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 80}, f)

        ctrl = self.make_ctrl()
        self.assertEqual(ctrl.call_volumes["earpiece"], 30)
        self.assertEqual(ctrl.call_volumes["speaker"], 80)
        self.assertEqual(ctrl.call_volumes["ringer"], 35)
        self.assertFalse(ctrl.ringer_muted)

        # User has media at 75% unmuted before incoming call rings.
        self.wpctl_pct = 75
        self.wpctl_muted = False
        ctrl.on_ringing_changed(True)
        self.assertTrue(ctrl.ringing)
        self.assertEqual(self.wpctl_pct, 35)
        self.assertFalse(self.wpctl_muted)

        # Pressing Volume Down while ringing adjusts ringer only (35 -> 25 -> 15 -> 5 -> 0 muted),
        # shows "Ringer volume" OSD, persists to call-volume.json, and NEVER touches earpiece/speaker/media.
        self.assertEqual(ctrl.on_volume_key(-1), 25)
        self.assertEqual(self.osd_calls[-1], ("Ringer volume", 25))
        self.assertEqual(self.wpctl_pct, 25)
        self.assertEqual(ctrl.call_volumes["earpiece"], 30)
        self.assertEqual(ctrl.call_volumes["speaker"], 80)

        self.assertEqual(ctrl.on_volume_key(-1), 15)
        self.assertEqual(ctrl.on_volume_key(-1), 5)
        self.assertEqual(ctrl.on_volume_key(-1), 0)
        self.assertTrue(ctrl.ringer_muted)
        self.assertTrue(self.wpctl_muted)
        self.assertEqual(self.osd_calls[-1], ("Ringer volume", 0))

        # Pressing Volume Up from muted 0% unmutes to 10%.
        self.assertEqual(ctrl.on_volume_key(1), 10)
        self.assertFalse(ctrl.ringer_muted)
        self.assertFalse(self.wpctl_muted)
        self.assertEqual(self.wpctl_pct, 10)

        # Call ends without being answered -> pre-ring media volume (75% unmuted) is restored cleanly.
        ctrl.on_ringing_changed(False)
        self.assertFalse(ctrl.ringing)
        self.assertEqual(self.wpctl_pct, 75)
        self.assertFalse(self.wpctl_muted)

        # Persisted state keeps earpiece=30, speaker=80, ringer=10.
        with open(self.state_path, "r", encoding="utf-8") as f:
            saved = json.load(f)
        self.assertEqual(saved, {"earpiece": 30, "ringer": 10, "ringer_muted": False, "speaker": 80})

    def test_row_1437_answered_call_defers_media_restore_until_call_ends_without_clobbering_earpiece(self):
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 80, "ringer": 25, "ringer_muted": False}, f)

        ctrl = self.make_ctrl()
        # Media was muted at 60% before call arrived.
        self.wpctl_pct = 60
        self.wpctl_muted = True
        ctrl.on_ringing_changed(True)
        # Ringer unmutes to ring at 25%.
        self.assertEqual(self.wpctl_pct, 25)
        self.assertFalse(self.wpctl_muted)

        # Call is answered -> AudioMode flips 0 -> 1 BEFORE on_ringing_changed(False).
        ctrl.on_audio_mode(1)
        self.assertFalse(ctrl.ringing)
        self.assertEqual(self.hw_calls[-1], ("earpiece", 30))
        self.assertEqual(self.wpctl_pct, 30)
        # Ringing stops while in active call: MUST NOT overwrite earpiece (30) with media (60)!
        ctrl.on_ringing_changed(False)
        self.assertEqual(self.wpctl_pct, 30)

        # Call ends (AudioMode 1 -> 0) -> restores original media state (60%, muted=True).
        ctrl.on_audio_mode(0)
        self.assertEqual(self.wpctl_pct, 60)
        self.assertTrue(self.wpctl_muted)
        self.assertIsNotNone(ctrl.next_pending_sync_at())
        self.now += 0.5
        ctrl.maybe_run_pending_sync()
        self.assertEqual(self.wpctl_pct, 60)
        self.assertTrue(self.wpctl_muted)
        self.assertIsNone(ctrl.next_pending_sync_at())

    def test_row_1437_reloads_external_ringer_change_before_next_ring_and_orders_before_fbcli(self):
        ctrl = self.make_ctrl()
        # Simulate Settings/kernel writing a quieter ringer level on disk.
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 80, "ringer": 20, "ringer_muted": False}, f)

        order = []

        class FakeProc:
            pid = 4321

            def poll(self):
                return None

        class FakeScheduler:
            def on_modem_state(self, *_args):
                pass

        def on_ringing(state):
            order.append(("ringer_cb", state))
            ctrl.on_ringing_changed(state)

        def fake_start():
            order.append(("fbcli_start", self.wpctl_pct))
            return FakeProc()

        def fake_stop(_proc):
            order.append(("fbcli_stop", self.wpctl_pct))

        self.wpctl_pct = 80
        proc = ringd.reconcile_modem_calls(
            None,
            0,
            FakeScheduler(),
            list_calls=lambda: (True, False),
            is_gnome_calls_running=lambda: False,
            start_ring_fn=fake_start,
            stop_ring_fn=fake_stop,
            on_ringing_changed=on_ringing,
            log=lambda _m: None,
        )
        self.assertIsNotNone(proc)
        # Ringer volume (20%) MUST be applied BEFORE fbcli starts.
        self.assertEqual(order, [("ringer_cb", True), ("fbcli_start", 20)])

        # Stopping ring stops fbcli FIRST, then restores media volume (80%).
        order.clear()
        proc2 = ringd.reconcile_modem_calls(
            proc,
            0,
            FakeScheduler(),
            list_calls=lambda: (False, False),
            is_gnome_calls_running=lambda: False,
            start_ring_fn=fake_start,
            stop_ring_fn=fake_stop,
            on_ringing_changed=on_ringing,
            log=lambda _m: None,
        )
        self.assertIsNone(proc2)
        self.assertEqual(order, [("fbcli_stop", 20), ("ringer_cb", False)])
        self.assertEqual(self.wpctl_pct, 80)

    def test_row_1437_edge_cases_muted_ringer_start_failure_rapid_recalls_and_manual_override(self):
        # 1. Muted ringer on disk mutes sink while ringing and restores unmuted media afterwards.
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 80, "ringer": 35, "ringer_muted": True}, f)
        ctrl = self.make_ctrl()
        self.wpctl_pct = 70
        self.wpctl_muted = False
        ctrl.on_ringing_changed(True)
        self.assertTrue(self.wpctl_muted)
        ctrl.on_ringing_changed(False)
        self.assertEqual(self.wpctl_pct, 70)
        self.assertFalse(self.wpctl_muted)

        # 2. If fbcli fails to start, media volume is restored and ctrl.ringing resets to False.
        with open(self.state_path, "w", encoding="utf-8") as f:
            json.dump({"earpiece": 30, "speaker": 80, "ringer": 25, "ringer_muted": False}, f)
        self.wpctl_pct = 75
        self.wpctl_muted = False

        class FakeScheduler:
            def on_modem_state(self, *_args):
                pass

        with self.assertRaises(OSError):
            ringd.reconcile_modem_calls(
                None,
                0,
                FakeScheduler(),
                list_calls=lambda: (True, False),
                is_gnome_calls_running=lambda: False,
                start_ring_fn=lambda: (_ for _ in ()).throw(OSError("fbcli missing")),
                on_ringing_changed=ctrl.on_ringing_changed,
                log=lambda _m: None,
            )
        self.assertFalse(ctrl.ringing)
        self.assertEqual(self.wpctl_pct, 75)
        self.assertFalse(self.wpctl_muted)

        # 3. Back-to-back call arriving during the 0.35s post-call media restore window preserves original media (75%).
        ctrl.on_ringing_changed(True)
        ctrl.on_audio_mode(1)
        ctrl.on_ringing_changed(False)
        ctrl.on_audio_mode(0)
        self.assertIsNotNone(ctrl.next_pending_sync_at())
        # Second call arrives immediately before +0.35s fires:
        self.wpctl_pct = 15  # simulate WirePlumber transiently clobbering sink
        ctrl.on_ringing_changed(True)
        self.assertEqual(self.wpctl_pct, 25)
        ctrl.on_ringing_changed(False)
        self.assertEqual(self.wpctl_pct, 75)

        # 4. Manual idle volume key during the 0.35s post-call restore window supersedes the delayed restore.
        ctrl.on_ringing_changed(True)
        ctrl.on_audio_mode(1)
        ctrl.on_ringing_changed(False)
        ctrl.on_audio_mode(0)
        self.assertIsNotNone(ctrl.next_pending_sync_at())
        self.wpctl_pct = 50
        self.assertEqual(ctrl.on_volume_key(-1), 45)
        self.assertIsNone(ctrl.next_pending_sync_at())
        self.now += 0.5
        ctrl.maybe_run_pending_sync()
        self.assertEqual(self.wpctl_pct, 45)

        # 5. Repeated reconcile while still ringing keeps ringing active and never restores media mid-ring.
        class AliveProc:
            pid = 999

            def poll(self):
                return None

        self.wpctl_pct = 80
        proc = ringd.reconcile_modem_calls(
            None,
            0,
            FakeScheduler(),
            list_calls=lambda: (True, False),
            is_gnome_calls_running=lambda: False,
            start_ring_fn=lambda: AliveProc(),
            on_ringing_changed=ctrl.on_ringing_changed,
            log=lambda _m: None,
        )
        self.assertEqual(self.wpctl_pct, 25)
        proc_again = ringd.reconcile_modem_calls(
            proc,
            0,
            FakeScheduler(),
            list_calls=lambda: (True, False),
            is_gnome_calls_running=lambda: False,
            start_ring_fn=lambda: AliveProc(),
            on_ringing_changed=ctrl.on_ringing_changed,
            log=lambda _m: None,
        )
        self.assertIs(proc_again, proc)
        self.assertTrue(ctrl.ringing)
        self.assertEqual(self.wpctl_pct, 25)

    def test_muted_nonzero_ringer_volume_down_preserves_mute_and_volume_up_unmutes(self):
        # Persisted muted ringer with nonzero volume: Volume Down must keep it silent; only Volume Up unmutes.
        with open(self.state_path, "w") as f:
            json.dump({"earpiece": 30, "speaker": 80, "ringer": 35, "ringer_muted": True}, f)
        self.wpctl_pct = 70
        self.wpctl_muted = False
        ctrl = self.make_ctrl()
        ctrl.on_ringing_changed(True)
        self.assertTrue(self.wpctl_muted)

        # Pressing Volume Down lowers stored ringer (35 -> 25) while keeping ringer_muted=True and sink muted.
        self.assertEqual(ctrl.on_volume_key(-1), 25)
        self.assertTrue(ctrl.ringer_muted)
        self.assertTrue(self.wpctl_muted)
        self.assertEqual(self.osd_calls[-1], ("Ringer volume", 0))
        with open(self.state_path) as f:
            saved = json.load(f)
        self.assertEqual(saved, {"earpiece": 30, "speaker": 80, "ringer": 25, "ringer_muted": True})

        # Pressing Volume Up unmutes from 0 -> 10% and makes the sink audible.
        self.assertEqual(ctrl.on_volume_key(+1), 10)
        self.assertFalse(ctrl.ringer_muted)
        self.assertFalse(self.wpctl_muted)
        self.assertEqual(self.wpctl_pct, 10)
        self.assertEqual(self.osd_calls[-1], ("Ringer volume", 10))
        with open(self.state_path) as f:
            saved_up = json.load(f)
        self.assertEqual(saved_up, {"earpiece": 30, "speaker": 80, "ringer": 10, "ringer_muted": False})

        # Ringing ends -> original media volume and unmuted state restored cleanly.
        ctrl.on_ringing_changed(False)
        self.assertEqual(self.wpctl_pct, 70)
        self.assertFalse(self.wpctl_muted)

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
