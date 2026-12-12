#!/usr/bin/env python3
"""Unit tests for OnePlus 6 hardware microphone mute sync in chariox-ringd (row 1060)."""
import importlib.machinery
import importlib.util
from pathlib import Path
import unittest

RINGD_PATH = Path(__file__).resolve().parents[2] / "bundle" / "audio" / "chariox-ringd"
_loader = importlib.machinery.SourceFileLoader("chariox_ringd", str(RINGD_PATH))
_spec = importlib.util.spec_from_loader("chariox_ringd", _loader)
ringd = importlib.util.module_from_spec(_spec)
_loader.exec_module(ringd)


class HardwareMicMuteSyncTest(unittest.TestCase):
    def test_parse_amixer_enum_value_reads_oneplus6_tx7_mux(self):
        sample = (
            "numid=1258,iface=MIXER,name='CDC_IF TX7 MUX'\n"
            "  ; type=ENUMERATED,access=rw------,values=1,items=4\n"
            "  ; Item #0 'ZERO'\n"
            "  ; Item #1 'RX_MIX_TX7'\n"
            "  ; Item #2 'DEC7'\n"
            "  ; Item #3 'DEC7_192'\n"
            "  : values=2\n"
        )
        self.assertEqual(ringd.parse_amixer_enum_value(sample), "DEC7")
        self.assertEqual(ringd.parse_amixer_enum_value(sample.replace("values=2", "values=0")), "ZERO")

    def test_mute_cuts_hardware_mux_during_call_and_unmute_restores(self):
        state = {"mux": "DEC7"}
        writes = []

        def write_mux(val):
            writes.append(val)
            state["mux"] = val
            return True

        sync = ringd.HardwareMicMuteSync(read_mux=lambda: state["mux"], write_mux=write_mux, log=lambda _: None)
        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'AudioMode': <uint32 1>}, @as [])")
        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'MicState': <uint32 0>}, @as [])")
        self.assertEqual(state["mux"], "ZERO")
        self.assertEqual(writes, ["ZERO"])

        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'MicState': <uint32 1>}, @as [])")
        self.assertEqual(state["mux"], "DEC7")
        self.assertEqual(writes, ["ZERO", "DEC7"])

    def test_agent_call_already_cut_mic_is_never_uncut_by_unmute(self):
        state = {"mux": "ZERO"}
        writes = []
        sync = ringd.HardwareMicMuteSync(
            read_mux=lambda: state["mux"],
            write_mux=lambda v: (writes.append(v), state.__setitem__("mux", v), True)[2],
            log=lambda _: None,
        )
        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'AudioMode': <uint32 1>}, @as [])")
        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'MicState': <uint32 0>}, @as [])")
        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'MicState': <uint32 1>}, @as [])")
        self.assertEqual(state["mux"], "ZERO")
        self.assertEqual(writes, [])

    def test_call_end_while_muted_restores_hardware_mux(self):
        state = {"mux": "DEC7"}
        writes = []
        sync = ringd.HardwareMicMuteSync(
            read_mux=lambda: state["mux"],
            write_mux=lambda v: (writes.append(v), state.__setitem__("mux", v), True)[2],
            log=lambda _: None,
        )
        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'AudioMode': <uint32 1>}, @as [])")
        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'MicState': <uint32 0>}, @as [])")
        self.assertEqual(state["mux"], "ZERO")
        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'AudioMode': <uint32 0>}, @as [])")
        self.assertEqual(state["mux"], "DEC7")
        self.assertEqual(writes, ["ZERO", "DEC7"])

    def test_mute_outside_call_is_ignored(self):
        state = {"mux": "DEC7"}
        writes = []
        sync = ringd.HardwareMicMuteSync(
            read_mux=lambda: state["mux"],
            write_mux=lambda v: (writes.append(v), state.__setitem__("mux", v), True)[2],
            log=lambda _: None,
        )
        sync.handle_dbus_line("('org.mobian_project.CallAudio', {'MicState': <uint32 0>}, @as [])")
        self.assertEqual(state["mux"], "DEC7")
        self.assertEqual(writes, [])


if __name__ == "__main__":
    unittest.main()
