#!/usr/bin/env python3
"""Unit and real D-Bus signal tests for devices/oneplus6/dev/chariox-dev-call-recorder.py (Row 1434)."""
from __future__ import annotations

import importlib.util
import json
import os
import re
import signal
import sqlite3
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ONEPLUS6_DIR = Path(__file__).resolve().parents[1]
RECORDER_SCRIPT = ONEPLUS6_DIR / "dev" / "chariox-dev-call-recorder.py"
SERVICE_UNIT = ONEPLUS6_DIR / "dev" / "chariox-dev-call-recorder.service"

spec = importlib.util.spec_from_file_location("chariox_dev_call_recorder", str(RECORDER_SCRIPT))
assert spec is not None and spec.loader is not None
rec_mod = importlib.util.module_from_spec(spec)
sys.modules["chariox_dev_call_recorder"] = rec_mod
spec.loader.exec_module(rec_mod)


def check_zero_polling(text: str) -> list[str]:
    violations: list[str] = []
    if re.search(r"mmcli\b.*--voice-list-calls", text):
        violations.append("polls mmcli --voice-list-calls")
    if re.search(r"\bPOLL_INTERVAL_S\b", text):
        violations.append("defines POLL_INTERVAL_S polling interval")
    if re.search(r"while\s+not\s+_STOP", text):
        violations.append("runs while-sleep polling loop")
    return violations


class TestDevCallRecorderDBus(unittest.TestCase):
    def test_zero_polling_guard_catches_legacy_poller_and_passes_dbus_recorder(self) -> None:
        legacy_fixture = (
            "POLL_INTERVAL_S = 0.35\n"
            "while not _STOP:\n"
            "    run_cmd(['mmcli', '-m', 'any', '--voice-list-calls'])\n"
        )
        self.assertEqual(len(check_zero_polling(legacy_fixture)), 3)
        recorder_text = RECORDER_SCRIPT.read_text(encoding="utf-8")
        self.assertEqual(check_zero_polling(recorder_text), [])
        self.assertNotIn("mmcli", recorder_text.split('"""', 2)[-1])

    def test_service_unit_uses_portable_home_specifier(self) -> None:
        unit_text = SERVICE_UNIT.read_text(encoding="utf-8")
        self.assertIn("ExecStart=/usr/bin/python3 -u %h/.local/bin/chariox-dev-call-recorder.py", unit_text)
        self.assertNotIn("/home/mobian", unit_text)

    def test_signal_guard_rejects_system_and_group_pids(self) -> None:
        with mock.patch.object(os, "kill") as fake_kill:
            for bad_pid in (None, False, True, 0, 1, -1, -42):
                self.assertFalse(rec_mod._signal_owned_pid(bad_pid, signal.SIGINT))
            fake_kill.assert_not_called()

    def test_state_machine_lifecycle_held_and_switch(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            rec_dir = Path(td) / "recs"
            started: list[tuple[str, Path]] = []
            stopped: list[str] = []

            calls_db = {
                "/org/freedesktop/ModemManager1/Call/14": {
                    "mm_path": "/org/freedesktop/ModemManager1/Call/14",
                    "mm_id": "14",
                    "direction": "incoming",
                    "number": "555-0100",
                    "state": rec_mod.MM_CALL_STATE_RINGING_IN,
                },
                "/org/freedesktop/ModemManager1/Call/15": {
                    "mm_path": "/org/freedesktop/ModemManager1/Call/15",
                    "mm_id": "15",
                    "direction": "outgoing",
                    "number": "555-0101",
                    "state": rec_mod.MM_CALL_STATE_ACTIVE,
                },
            }

            def fake_start(src: str, wav: Path) -> str:
                wav.write_bytes(b"RIFF\x24\x00\x00\x00WAVEfmt ")
                started.append((src, wav))
                return f"proc:{src}"

            ctrl = rec_mod.CallRecorderController(
                recordings_dir=rec_dir,
                db_path=Path(td) / "missing.db",
                logs_dir=Path(td) / "nologs",
                fetch_call_info=lambda p: calls_db.get(p),
                snapshot_fn=lambda: {"utc": "2026-12-19T17:45:00Z", "active_profile": "Voice Call"},
                pick_sources_fn=lambda _s: ("voice.monitor", "voice.mic"),
                start_rec_fn=fake_start,
                stop_rec_fn=lambda p: stopped.append(str(p)),
                profile_settle_s=0.0,
                post_end_settle_s=0.0,
            )

            self.assertEqual(stat.S_IMODE(rec_dir.stat().st_mode), 0o700)

            # CallAdded while ringing-in does not start recording yet.
            ctrl.on_call_added("/org/freedesktop/ModemManager1/Call/14")
            self.assertIsNone(ctrl.active_rec)
            self.assertEqual(len(started), 0)

            # Ringing-in (3) -> active (4) starts recording both streams.
            calls_db["/org/freedesktop/ModemManager1/Call/14"]["state"] = rec_mod.MM_CALL_STATE_ACTIVE
            ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/14", 3, 4)
            self.assertIsNotNone(ctrl.active_rec)
            self.assertEqual(len(started), 2)

            # Active (4) -> held (5) -> active (4) keeps recording without restarting.
            ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/14", 4, 5)
            ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/14", 5, 4)
            self.assertEqual(len(started), 2)
            self.assertEqual(len(stopped), 0)

            # Switching to another active call stops Call/14 cleanly and starts Call/15.
            ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/15", 2, 4)
            self.assertEqual(len(stopped), 2)
            self.assertEqual(len(started), 4)
            self.assertEqual(ctrl.active_rec["mm"]["mm_path"], "/org/freedesktop/ModemManager1/Call/15")

            # Terminating Call/15 stops recording and writes a second owner-only sidecar.
            ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/15", 4, 7)
            self.assertIsNone(ctrl.active_rec)
            self.assertEqual(len(stopped), 4)

            jsons = sorted(rec_dir.glob("*.json"))
            self.assertEqual(len(jsons), 2)
            for jp in jsons:
                self.assertEqual(stat.S_IMODE(jp.stat().st_mode), 0o600)
            by_path = {json.loads(p.read_text(encoding="utf-8"))["mm_call_path"]: json.loads(p.read_text(encoding="utf-8")) for p in jsons}
            self.assertEqual(by_path["/org/freedesktop/ModemManager1/Call/14"]["stop_reason"], "switched_to:/org/freedesktop/ModemManager1/Call/15")
            self.assertEqual(by_path["/org/freedesktop/ModemManager1/Call/15"]["stop_reason"], "state:4->7")
            self.assertGreater(by_path["/org/freedesktop/ModemManager1/Call/15"]["downlink_bytes"], 0)
            self.assertGreater(by_path["/org/freedesktop/ModemManager1/Call/15"]["uplink_bytes"], 0)

    def test_call_deleted_and_modem_manager_lost_clean_stop(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            rec_dir = Path(td) / "recs"
            stopped: list[str] = []
            ctrl = rec_mod.CallRecorderController(
                recordings_dir=rec_dir,
                db_path=Path(td) / "missing.db",
                logs_dir=Path(td) / "nologs",
                fetch_call_info=lambda p: {
                    "mm_path": p,
                    "mm_id": p.rsplit("/", 1)[-1],
                    "direction": "outgoing",
                    "number": "555-0102",
                    "state": 4,
                },
                snapshot_fn=lambda: {"utc": "2026-12-19T17:45:00Z"},
                pick_sources_fn=lambda _s: ("dl", "ul"),
                start_rec_fn=lambda s, w: (w.write_bytes(b"1234"), f"p:{s}")[1],
                stop_rec_fn=lambda p: stopped.append(str(p)),
                profile_settle_s=0.0,
                post_end_settle_s=0.0,
            )
            ctrl.on_call_added("/org/freedesktop/ModemManager1/Call/20")
            self.assertIsNotNone(ctrl.active_rec)
            ctrl.on_call_deleted("/org/freedesktop/ModemManager1/Call/20")
            self.assertIsNone(ctrl.active_rec)
            self.assertEqual(len(stopped), 2)

            ctrl.on_call_added("/org/freedesktop/ModemManager1/Call/21")
            ctrl.on_modem_manager_lost()
            self.assertIsNone(ctrl.active_rec)
            self.assertEqual(len(stopped), 4)

    def test_concurrent_ringing_call_never_steals_active_recording_metadata(self) -> None:
        """Row 1434 review P2: a second call arriving while Call A is being recorded
        must never overwrite Call A's kernel_call_id or pollute its extracted log lines."""
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            rec_dir = td_path / "recs"
            db_path = td_path / "kernel.db"
            logs_dir = td_path / "logs"
            logs_dir.mkdir()

            conn = sqlite3.connect(str(db_path))
            conn.execute(
                "CREATE TABLE durable_calls (call_id TEXT PRIMARY KEY NOT NULL, started_at_ms INTEGER NOT NULL, snapshot_json TEXT NOT NULL)"
            )
            conn.commit()

            now_ms = int(rec_mod.utc_now().timestamp() * 1000)

            def insert_call(cid: str, started_ms: int, direction: str, number: str, answered_ms: int | None = None) -> None:
                snap = {
                    "call_id": cid,
                    "direction": direction,
                    "number": number,
                    "started_at_ms": started_ms,
                    "answered_at_ms": answered_ms,
                }
                conn.execute(
                    "INSERT INTO durable_calls (call_id, started_at_ms, snapshot_json) VALUES (?, ?, ?)",
                    (cid, started_ms, json.dumps(snap)),
                )
                conn.commit()

            # Scenario 1: Call A is in DB at start; Call B arrives 5 s later while A is active.
            insert_call("call-aaa", now_ms - 500, "incoming", "555-0100", answered_ms=now_ms)
            log_file = logs_dir / "20261220-daemon-1.ndjson"
            log_file.write_text(
                json.dumps({"timestamp_ms": now_ms, "component": "calls.audio", "call_id": "call-aaa", "msg": "start-a"}) + "\n",
                encoding="utf-8",
            )

            calls_db = {
                "/org/freedesktop/ModemManager1/Call/30": {
                    "mm_path": "/org/freedesktop/ModemManager1/Call/30",
                    "mm_id": "30",
                    "direction": "incoming",
                    "number": "555-0100",
                    "state": rec_mod.MM_CALL_STATE_ACTIVE,
                },
                "/org/freedesktop/ModemManager1/Call/31": {
                    "mm_path": "/org/freedesktop/ModemManager1/Call/31",
                    "mm_id": "31",
                    "direction": "incoming",
                    "number": "555-0199",
                    "state": rec_mod.MM_CALL_STATE_ACTIVE,
                },
            }

            ctrl = rec_mod.CallRecorderController(
                recordings_dir=rec_dir,
                db_path=db_path,
                logs_dir=logs_dir,
                fetch_call_info=lambda p: calls_db.get(p),
                snapshot_fn=lambda: {"utc": "2026-12-20T14:00:00Z"},
                pick_sources_fn=lambda _s: ("dl", "ul"),
                start_rec_fn=lambda s, w: (w.write_bytes(b"1234"), f"p:{s}")[1],
                stop_rec_fn=lambda _p: None,
                profile_settle_s=0.0,
                post_end_settle_s=0.0,
            )

            ctrl.on_call_added("/org/freedesktop/ModemManager1/Call/30")
            # Call B rings while Call A is still being recorded.
            insert_call("call-bbb", now_ms + 5_000, "incoming", "555-0199")
            with log_file.open("a", encoding="utf-8") as fh:
                fh.write(
                    json.dumps({"timestamp_ms": now_ms + 5_000, "component": "calls.audio", "call_id": "call-bbb", "msg": "ring-b"}) + "\n"
                )
            ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/30", 4, 7)

            jsons = sorted(rec_dir.glob("*.json"))
            self.assertEqual(len(jsons), 1)
            sidecar_a = json.loads(jsons[0].read_text(encoding="utf-8"))
            self.assertEqual(sidecar_a["kernel_call_id"], "call-aaa")
            self.assertEqual([ln["call_id"] for ln in sidecar_a["calls_audio_lines"]], ["call-aaa"])

            # Scenario 2: Delayed DB write (DB empty at start); both Call C (555-0100) and
            # newer Call D (555-0199) are written before Call C stops. Identity correlation
            # must pick call-ccc rather than newer call-ddd.
            conn.execute("DELETE FROM durable_calls")
            conn.commit()
            log_file.write_text("", encoding="utf-8")
            ctrl.on_call_added("/org/freedesktop/ModemManager1/Call/30")
            insert_call("call-ccc", now_ms - 100, "incoming", "555-0100", answered_ms=now_ms)
            insert_call("call-ddd", now_ms + 4_000, "incoming", "555-0199")
            log_file.write_text(
                "\n".join([
                    json.dumps({"timestamp_ms": now_ms, "component": "calls.audio", "call_id": "call-ccc", "msg": "start-c"}),
                    json.dumps({"timestamp_ms": now_ms + 4_000, "component": "calls.audio", "call_id": "call-ddd", "msg": "ring-d"}),
                ]) + "\n",
                encoding="utf-8",
            )
            ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/30", 4, 7)

            new_jsons = [p for p in sorted(rec_dir.glob("*.json")) if p != jsons[0]]
            self.assertEqual(len(new_jsons), 1)
            sidecar_c = json.loads(new_jsons[0].read_text(encoding="utf-8"))
            self.assertEqual(sidecar_c["kernel_call_id"], "call-ccc")
            self.assertEqual([ln["call_id"] for ln in sidecar_c["calls_audio_lines"]], ["call-ccc"])

            # Scenario 3: Log-only fallback (no DB) when Call B logs later in Call A's interval.
            conn.close()
            db_path.unlink()
            log_file.write_text(
                json.dumps({"timestamp_ms": now_ms, "component": "calls.audio", "call_id": "call-log-a", "direction": "incoming", "number": "555-0100"}) + "\n",
                encoding="utf-8",
            )
            ctrl.on_call_added("/org/freedesktop/ModemManager1/Call/30")
            with log_file.open("a", encoding="utf-8") as fh:
                fh.write(
                    json.dumps({"timestamp_ms": now_ms + 3_000, "component": "calls.audio", "call_id": "call-log-b", "direction": "incoming", "number": "555-0199"}) + "\n"
                )
            ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/30", 4, 7)
            third_jsons = [p for p in sorted(rec_dir.glob("*.json")) if p not in (jsons[0], new_jsons[0])]
            self.assertEqual(len(third_jsons), 1)
            sidecar_log = json.loads(third_jsons[0].read_text(encoding="utf-8"))
            self.assertEqual(sidecar_log["kernel_call_id"], "call-log-a")
            self.assertEqual([ln["call_id"] for ln in sidecar_log["calls_audio_lines"]], ["call-log-a"])

    def test_quick_redial_does_not_freeze_previous_ended_call_id(self) -> None:
        """Row 1434 r2 review P2: when Call A to 555-0100 just ended and quick redial
        Call B to the same number goes active before Call B is persisted, Call B must
        not freeze Call A's ID and must resolve Call B once persisted."""
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            rec_dir = td_path / "recs"
            db_path = td_path / "kernel.db"
            logs_dir = td_path / "logs"
            logs_dir.mkdir()

            conn = sqlite3.connect(str(db_path))
            conn.execute(
                "CREATE TABLE durable_calls (call_id TEXT PRIMARY KEY NOT NULL, started_at_ms INTEGER NOT NULL, snapshot_json TEXT NOT NULL)"
            )
            now_ms = int(rec_mod.utc_now().timestamp() * 1000)

            def insert_call(
                cid: str,
                started_ms: int,
                state: dict[str, str],
                *,
                answered_ms: int | None = None,
                ended_ms: int | None = None,
            ) -> None:
                snap = {
                    "call_id": cid,
                    "direction": "outgoing",
                    "number": "555-0100",
                    "state": state,
                    "started_at_ms": started_ms,
                    "answered_at_ms": answered_ms,
                    "ended_at_ms": ended_ms,
                }
                conn.execute(
                    "INSERT INTO durable_calls (call_id, started_at_ms, snapshot_json) VALUES (?, ?, ?)",
                    (cid, started_ms, json.dumps(snap)),
                )
                conn.commit()

            # Call A ended 5 seconds ago, same number and direction as quick redial Call B.
            insert_call(
                "call-prev-a",
                now_ms - 15_000,
                {"phase": "ended", "reason": "hung_up"},
                answered_ms=now_ms - 14_000,
                ended_ms=now_ms - 5_000,
            )
            log_file = logs_dir / "20261220-daemon-1.ndjson"
            log_file.write_text(
                json.dumps({"timestamp_ms": now_ms - 14_000, "component": "calls.audio", "call_id": "call-prev-a", "msg": "old-a"}) + "\n",
                encoding="utf-8",
            )

            calls_db = {
                "/org/freedesktop/ModemManager1/Call/40": {
                    "mm_path": "/org/freedesktop/ModemManager1/Call/40",
                    "mm_id": "40",
                    "direction": "outgoing",
                    "number": "555-0100",
                    "state": rec_mod.MM_CALL_STATE_ACTIVE,
                }
            }
            ctrl = rec_mod.CallRecorderController(
                recordings_dir=rec_dir,
                db_path=db_path,
                logs_dir=logs_dir,
                fetch_call_info=lambda p: calls_db.get(p),
                snapshot_fn=lambda: {"utc": "2026-12-20T14:10:00Z"},
                pick_sources_fn=lambda _s: ("dl", "ul"),
                start_rec_fn=lambda s, w: (w.write_bytes(b"1234"), f"p:{s}")[1],
                stop_rec_fn=lambda _p: None,
                profile_settle_s=0.0,
                post_end_settle_s=0.0,
            )

            # Call B goes active BEFORE kernel persists call-curr-b.
            ctrl.on_call_added("/org/freedesktop/ModemManager1/Call/40")
            self.assertIsNone(ctrl.active_rec["resolved_call_id"])

            # Kernel persists Call B and writes Call B's audio log before Call B ends.
            insert_call(
                "call-curr-b",
                now_ms - 200,
                {"phase": "ended", "reason": "hung_up"},
                answered_ms=now_ms,
                ended_ms=now_ms + 2_000,
            )
            with log_file.open("a", encoding="utf-8") as fh:
                fh.write(
                    json.dumps({"timestamp_ms": now_ms + 500, "component": "calls.audio", "call_id": "call-curr-b", "msg": "live-b"}) + "\n"
                )
            ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/40", 4, 7)

            jsons = list(rec_dir.glob("*.json"))
            self.assertEqual(len(jsons), 1)
            sidecar = json.loads(jsons[0].read_text(encoding="utf-8"))
            self.assertEqual(sidecar["kernel_call_id"], "call-curr-b")
            self.assertEqual([ln["call_id"] for ln in sidecar["calls_audio_lines"]], ["call-curr-b"])
            conn.close()

    def test_resumed_call_reuses_its_kernel_id_across_a_b_a_switch(self) -> None:
        """Row 1434 r3 review P2: holding Call A, answering Call B, then switching back
        to Call A must keep A's kernel_call_id on A's resumed segment and exclude B's logs."""
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            rec_dir = td_path / "recs"
            db_path = td_path / "kernel.db"
            logs_dir = td_path / "logs"
            logs_dir.mkdir()

            conn = sqlite3.connect(str(db_path))
            conn.execute(
                "CREATE TABLE durable_calls (call_id TEXT PRIMARY KEY NOT NULL, started_at_ms INTEGER NOT NULL, snapshot_json TEXT NOT NULL)"
            )
            now_ms = int(rec_mod.utc_now().timestamp() * 1000)

            def insert_call(cid: str, number: str, started_ms: int) -> None:
                snap = {
                    "call_id": cid,
                    "direction": "incoming",
                    "number": number,
                    "state": {"phase": "active"},
                    "started_at_ms": started_ms,
                    "answered_at_ms": started_ms + 100,
                    "ended_at_ms": None,
                }
                conn.execute(
                    "INSERT INTO durable_calls (call_id, started_at_ms, snapshot_json) VALUES (?, ?, ?)",
                    (cid, started_ms, json.dumps(snap)),
                )
                conn.commit()

            insert_call("call-aaa", "555-0100", now_ms - 500)
            insert_call("call-bbb", "555-0199", now_ms + 500)

            log_file = logs_dir / "20261220-daemon-1.ndjson"
            log_file.write_text(
                "\n".join([
                    json.dumps({"timestamp_ms": now_ms, "component": "calls.audio", "call_id": "call-aaa", "msg": "seg1-a"}),
                    json.dumps({"timestamp_ms": now_ms + 600, "component": "calls.audio", "call_id": "call-bbb", "msg": "seg-b"}),
                    json.dumps({"timestamp_ms": now_ms + 1200, "component": "calls.audio", "call_id": "call-aaa", "msg": "seg2-a"}),
                ]) + "\n",
                encoding="utf-8",
            )

            calls_db = {
                "/org/freedesktop/ModemManager1/Call/50": {
                    "mm_path": "/org/freedesktop/ModemManager1/Call/50",
                    "mm_id": "50",
                    "direction": "incoming",
                    "number": "555-0100",
                    "state": rec_mod.MM_CALL_STATE_ACTIVE,
                },
                "/org/freedesktop/ModemManager1/Call/51": {
                    "mm_path": "/org/freedesktop/ModemManager1/Call/51",
                    "mm_id": "51",
                    "direction": "incoming",
                    "number": "555-0199",
                    "state": rec_mod.MM_CALL_STATE_ACTIVE,
                },
            }

            # Advance stem clock slightly per call segment so distinct sidecar files are written.
            tick = [0]
            base_dt = rec_mod.utc_now()
            def fake_now():
                import datetime
                tick[0] += 1
                return base_dt + datetime.timedelta(seconds=tick[0])

            ctrl = rec_mod.CallRecorderController(
                recordings_dir=rec_dir,
                db_path=db_path,
                logs_dir=logs_dir,
                fetch_call_info=lambda p: calls_db.get(p),
                snapshot_fn=lambda: {"utc": "2026-12-20T14:25:00Z"},
                pick_sources_fn=lambda _s: ("dl", "ul"),
                start_rec_fn=lambda s, w: (w.write_bytes(b"1234"), f"p:{s}")[1],
                stop_rec_fn=lambda _p: None,
                profile_settle_s=0.0,
                post_end_settle_s=0.0,
            )

            with mock.patch.object(rec_mod, "utc_now", side_effect=fake_now):
                # Segment 1: Call A active
                ctrl.on_call_added("/org/freedesktop/ModemManager1/Call/50")
                # Hold A, switch to Call B active
                ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/50", 4, 5)
                ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/51", 3, 4)
                # Hold B, switch back to Call A active
                ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/51", 4, 5)
                ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/50", 5, 4)
                # Terminate held Call B in the background while A is active, then terminate Call A
                ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/51", 5, 7)
                ctrl.on_call_state_changed("/org/freedesktop/ModemManager1/Call/50", 4, 7)

            sidecars = [json.loads(p.read_text(encoding="utf-8")) for p in sorted(rec_dir.glob("*.json"))]
            self.assertEqual(len(sidecars), 3)
            # Seg 1 of A, Seg of B, Seg 2 (resumed) of A
            self.assertEqual([s["kernel_call_id"] for s in sidecars], ["call-aaa", "call-bbb", "call-aaa"])
            self.assertEqual([ln["call_id"] for ln in sidecars[2]["calls_audio_lines"]], ["call-aaa", "call-aaa"])
            self.assertEqual(ctrl.call_ids_by_path, {})
            self.assertEqual(ctrl.ended_call_ids, {"call-aaa", "call-bbb"})
            conn.close()

    def test_real_dbus_session_signal_delivery_and_zero_idle_cpu(self) -> None:
        """Spins up a private D-Bus daemon via dbus-run-session, mocks
        org.freedesktop.ModemManager1 with 28 terminated calls, emits real
        CallAdded and StateChanged signals, and proves single startup ListCalls,
        sidecar write, and near-0% idle CPU."""
        with tempfile.TemporaryDirectory() as td:
            rec_dir = Path(td) / "recs"
            driver = Path(td) / "dbus_driver.py"
            driver.write_text(
                f'''
import json, os, signal, subprocess, sys
from pathlib import Path
from gi.repository import Gio, GLib

MM_NAME = "org.freedesktop.ModemManager1"
OBJMGR_XML = """
<node>
  <interface name="org.freedesktop.DBus.ObjectManager">
    <method name="GetManagedObjects">
      <arg type="a{{oa{{sa{{sv}}}}}}" name="objects" direction="out"/>
    </method>
  </interface>
</node>
"""
VOICE_XML = """
<node>
  <interface name="org.freedesktop.ModemManager1.Modem.Voice">
    <method name="ListCalls">
      <arg type="ao" name="result" direction="out"/>
    </method>
    <signal name="CallAdded"><arg type="o" name="path"/></signal>
    <signal name="CallDeleted"><arg type="o" name="path"/></signal>
  </interface>
</node>
"""
PROPS_XML = """
<node>
  <interface name="org.freedesktop.DBus.Properties">
    <method name="GetAll">
      <arg type="s" name="iface" direction="in"/>
      <arg type="a{{sv}}" name="props" direction="out"/>
    </method>
  </interface>
</node>
"""

conn = Gio.bus_get_sync(Gio.BusType.SESSION, None)
calls = {{f"/org/freedesktop/ModemManager1/Call/{{i}}": {{"State": 7, "Direction": 2, "Number": "555-0100"}} for i in range(28)}}
list_calls_hits = 0

def on_objmgr(_c, _s, _p, _i, method, _params, inv):
    if method == "GetManagedObjects":
        inv.return_value(GLib.Variant("(a{{oa{{sa{{sv}}}}}})", ({{
            "/org/freedesktop/ModemManager1/Modem/0": {{
                "org.freedesktop.ModemManager1.Modem.Voice": {{}}
            }}
        }},)))

def on_voice(_c, _s, _p, _i, method, _params, inv):
    global list_calls_hits
    if method == "ListCalls":
        list_calls_hits += 1
        inv.return_value(GLib.Variant("(ao)", (list(calls.keys()),)))

def on_props(_c, _s, path, _i, method, _params, inv):
    if method == "GetAll":
        info = calls.get(path, {{"State": 7, "Direction": 1, "Number": "555-0100"}})
        inv.return_value(GLib.Variant("(a{{sv}})", ({{
            "State": GLib.Variant("i", info["State"]),
            "Direction": GLib.Variant("i", info["Direction"]),
            "Number": GLib.Variant("s", info["Number"]),
        }},)))

conn.register_object("/org/freedesktop/ModemManager1", Gio.DBusNodeInfo.new_for_xml(OBJMGR_XML).interfaces[0], on_objmgr, None, None)
conn.register_object("/org/freedesktop/ModemManager1/Modem/0", Gio.DBusNodeInfo.new_for_xml(VOICE_XML).interfaces[0], on_voice, None, None)
props_iface = Gio.DBusNodeInfo.new_for_xml(PROPS_XML).interfaces[0]
for cp in list(calls.keys()):
    conn.register_object(cp, props_iface, on_props, None, None)

conn.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
               GLib.Variant("(su)", (MM_NAME, 0)), GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 2000, None)

env = dict(os.environ)
env["CHARIOX_CALL_RECORDER_BUS"] = "session"
env["CHARIOX_CALL_RECORDINGS_DIR"] = {str(rec_dir)!r}
env["CHARIOX_CALL_RECORDER_PROFILE_SETTLE_S"] = "0.0"
env["CHARIOX_CALL_RECORDER_POST_END_SETTLE_S"] = "0.0"
env["CHARIOX_CALL_RECORDER_DRY_RECORD"] = "1"
rec_proc = subprocess.Popen([sys.executable, "-u", {str(RECORDER_SCRIPT)!r}], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

loop = GLib.MainLoop()
new_call_path = "/org/freedesktop/ModemManager1/Call/28"

def read_cpu_ticks(pid):
    parts = Path(f"/proc/{{pid}}/stat").read_text().split()
    return int(parts[13]) + int(parts[14])

cpu_before_idle = [0]
cpu_after_idle = [0]

def step1_measure_idle_start():
    cpu_before_idle[0] = read_cpu_ticks(rec_proc.pid)
    GLib.timeout_add(1500, step2_emit_call)
    return GLib.SOURCE_REMOVE

def step2_emit_call():
    cpu_after_idle[0] = read_cpu_ticks(rec_proc.pid)
    calls[new_call_path] = {{"State": 2, "Direction": 2, "Number": "555-0100"}}
    conn.register_object(new_call_path, props_iface, on_props, None, None)
    conn.emit_signal(None, "/org/freedesktop/ModemManager1/Modem/0", "org.freedesktop.ModemManager1.Modem.Voice", "CallAdded", GLib.Variant("(o)", (new_call_path,)))
    GLib.timeout_add(150, step3_go_active)
    return GLib.SOURCE_REMOVE

def step3_go_active():
    calls[new_call_path]["State"] = 4
    conn.emit_signal(None, new_call_path, "org.freedesktop.ModemManager1.Call", "StateChanged", GLib.Variant("(iiu)", (2, 4, 1)))
    GLib.timeout_add(250, step4_terminate)
    return GLib.SOURCE_REMOVE

def step4_terminate():
    calls[new_call_path]["State"] = 7
    conn.emit_signal(None, new_call_path, "org.freedesktop.ModemManager1.Call", "StateChanged", GLib.Variant("(iiu)", (4, 7, 3)))
    GLib.timeout_add(300, step5_finish)
    return GLib.SOURCE_REMOVE

def step5_finish():
    rec_proc.send_signal(signal.SIGTERM)
    rec_proc.wait(timeout=5)
    loop.quit()
    return GLib.SOURCE_REMOVE

GLib.timeout_add(500, step1_measure_idle_start)
loop.run()
out, err = rec_proc.communicate(timeout=2)
print(json.dumps({{
    "rc": rec_proc.returncode,
    "list_calls_hits": list_calls_hits,
    "idle_cpu_ticks_1_5s": cpu_after_idle[0] - cpu_before_idle[0],
    "stdout": out,
    "stderr": err,
}}))
''',
                encoding="utf-8",
            )
            res = subprocess.run(
                ["dbus-run-session", "--", sys.executable, str(driver)],
                capture_output=True,
                text=True,
                timeout=20,
                check=False,
            )
            self.assertEqual(res.returncode, 0, f"driver failed: stdout={res.stdout} stderr={res.stderr}")
            data = json.loads(res.stdout.strip().splitlines()[-1])
            self.assertEqual(data["rc"], 0, data)
            self.assertEqual(data["list_calls_hits"], 1, data)
            self.assertLessEqual(data["idle_cpu_ticks_1_5s"], 2, data)
            jsons = list(rec_dir.glob("*.json"))
            self.assertEqual(len(jsons), 1, f"expected 1 sidecar json, got {jsons}, stdout={data['stdout']}")
            sidecar = json.loads(jsons[0].read_text(encoding="utf-8"))
            self.assertEqual(sidecar["mm_call_path"], "/org/freedesktop/ModemManager1/Call/28")
            self.assertEqual(sidecar["direction"], "outgoing")
            self.assertEqual(sidecar["stop_reason"], "state:4->7")


if __name__ == "__main__":
    unittest.main(verbosity=2)
