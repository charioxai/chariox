#!/usr/bin/env python3
"""Dev-only cellular call recorder for OnePlus 6 / Mobian diagnostics.

Subscribes directly to ModemManager1 D-Bus signals on the system bus
(`org.freedesktop.ModemManager1.Modem.Voice` CallAdded/CallDeleted and
`org.freedesktop.ModemManager1.Call` StateChanged) with zero polling loops and
zero `mmcli` subprocess calls.

Records PipeWire downlink monitor and uplink microphone WAVs via `parecord`
whenever any call enters `active` (MMCallState == 4) until it leaves
active/held or is deleted, then writes an atomic owner-only JSON sidecar with
kernel call_id, audio route/volume snapshots, and `calls.*` lines from the
active kernel daemon log. Not packed into production phone bundles.
"""
from __future__ import annotations

import datetime
import json
import os
import re
import signal
import sqlite3
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Callable

RECORDINGS_DIR = Path(
    os.environ.get(
        "CHARIOX_CALL_RECORDINGS_DIR",
        str(Path.home() / ".chariox" / "dev" / "call-recordings"),
    )
)
DAEMON_LOGS_DIR = Path(
    os.environ.get(
        "CHARIOX_DAEMON_LOGS_DIR",
        str(Path.home() / ".chariox" / "logs"),
    )
)
KERNEL_DB_PATH = Path(
    os.environ.get(
        "CHARIOX_KERNEL_DB_PATH",
        str(Path.home() / ".chariox" / "state" / "kernel.db"),
    )
)

MM_BUS_NAME = "org.freedesktop.ModemManager1"
MM_ROOT_PATH = "/org/freedesktop/ModemManager1"
MM_IFACE_VOICE = "org.freedesktop.ModemManager1.Modem.Voice"
MM_IFACE_CALL = "org.freedesktop.ModemManager1.Call"
DBUS_IFACE_PROPS = "org.freedesktop.DBus.Properties"
DBUS_IFACE_OBJMGR = "org.freedesktop.DBus.ObjectManager"
DBUS_BUS_NAME = "org.freedesktop.DBus"
DBUS_PATH = "/org/freedesktop/DBus"

# ModemManager MMCallState values
MM_CALL_STATE_UNKNOWN = 0
MM_CALL_STATE_DIALING = 1
MM_CALL_STATE_RINGING_OUT = 2
MM_CALL_STATE_RINGING_IN = 3
MM_CALL_STATE_ACTIVE = 4
MM_CALL_STATE_HELD = 5
MM_CALL_STATE_WAITING = 6
MM_CALL_STATE_TERMINATED = 7

# ModemManager MMCallDirection values
MM_DIRECTION_MAP = {
    1: "incoming",
    2: "outgoing",
}


def utc_now() -> datetime.datetime:
    return datetime.datetime.now(datetime.timezone.utc)


def utc_slug(dt: datetime.datetime) -> str:
    return dt.strftime("%Y%m%dT%H%M%SZ")


def run_cmd(argv: list[str], timeout: float = 4.0) -> str:
    try:
        res = subprocess.run(
            argv, capture_output=True, text=True, timeout=timeout, check=False
        )
        return res.stdout or ""
    except (OSError, subprocess.TimeoutExpired):
        return ""


def parse_call_props(path: str, props: dict[str, Any]) -> dict[str, Any]:
    raw_dir = props.get("Direction", 0)
    if isinstance(raw_dir, int):
        direction = MM_DIRECTION_MAP.get(raw_dir, "unknown")
    else:
        direction = str(raw_dir or "unknown").lower()
    raw_state = int(props.get("State", MM_CALL_STATE_UNKNOWN))
    number = str(props.get("Number") or "unknown")
    return {
        "mm_path": path,
        "mm_id": path.rsplit("/", 1)[-1],
        "direction": direction,
        "number": number,
        "state": raw_state,
    }


def audio_snapshot() -> dict[str, Any]:
    info = run_cmd(["pactl", "info"])
    def_sink = ""
    def_src = ""
    for line in info.splitlines():
        if line.startswith("Default Sink:"):
            def_sink = line.split(":", 1)[1].strip()
        elif line.startswith("Default Source:"):
            def_src = line.split(":", 1)[1].strip()

    cards = run_cmd(["pactl", "list", "cards"])
    active_profile = ""
    for line in cards.splitlines():
        s = line.strip()
        if s.startswith("Active Profile:"):
            active_profile = s.split(":", 1)[1].strip()
            break

    sinks_raw = run_cmd(["pactl", "list", "sinks"])
    sources_raw = run_cmd(["pactl", "list", "sources"])

    def parse_nodes(raw: str, prefix: str) -> list[dict[str, str]]:
        nodes = []
        for blk in re.split(rf"(?={prefix} #\d+)", raw):
            if not blk.strip().startswith(prefix):
                continue
            name_m = re.search(r"^\s*Name:\s*(.+)$", blk, re.M)
            mute_m = re.search(r"^\s*Mute:\s*(.+)$", blk, re.M)
            vol_m = re.search(r"^\s*Volume:\s*(.+)$", blk, re.M)
            port_m = re.search(r"^\s*Active Port:\s*(.+)$", blk, re.M)
            state_m = re.search(r"^\s*State:\s*(.+)$", blk, re.M)
            nodes.append(
                {
                    "name": name_m.group(1).strip() if name_m else "",
                    "state": state_m.group(1).strip() if state_m else "",
                    "mute": mute_m.group(1).strip() if mute_m else "",
                    "volume": vol_m.group(1).strip() if vol_m else "",
                    "active_port": port_m.group(1).strip() if port_m else "",
                }
            )
        return nodes

    return {
        "utc": utc_now().isoformat(),
        "active_profile": active_profile,
        "default_sink": def_sink,
        "default_source": def_src,
        "sinks": parse_nodes(sinks_raw, "Sink"),
        "sources": parse_nodes(sources_raw, "Source"),
    }


def pick_voice_sources(snap: dict[str, Any]) -> tuple[str, str]:
    short_sources = run_cmd(["pactl", "list", "short", "sources"])
    names = []
    for line in short_sources.splitlines():
        parts = line.split("\t")
        if len(parts) >= 2:
            names.append(parts[1].strip())

    downlink = ""
    for n in names:
        if "Voice_Call__" in n and n.endswith(".monitor"):
            downlink = n
            break
    if not downlink:
        def_sink = snap.get("default_sink", "")
        if def_sink:
            cand = f"{def_sink}.monitor"
            downlink = (
                cand
                if cand in names
                else next((n for n in names if n.endswith(".monitor")), cand)
            )

    uplink = ""
    for n in names:
        if "Voice_Call__" in n and not n.endswith(".monitor"):
            uplink = n
            break
    if not uplink:
        def_src = snap.get("default_source", "")
        uplink = (
            def_src
            if def_src
            else next((n for n in names if not n.endswith(".monitor")), "")
        )

    return downlink, uplink


def _normalize_number(value: Any) -> str | None:
    if value is None:
        return None
    text = str(value).strip()
    if not text or text.lower() == "unknown":
        return None
    normalized = re.sub(r"[\s().-]+", "", text)
    return normalized or None


def _identity_matches(
    call_info: dict[str, Any] | None,
    *,
    direction: Any = None,
    number: Any = None,
    has_number: bool = False,
    mm_path: Any = None,
) -> bool:
    if not call_info:
        return True
    want_path = call_info.get("mm_path")
    if mm_path and want_path and str(mm_path) != str(want_path):
        return False
    want_dir = str(call_info.get("direction") or "").strip().lower()
    got_dir = str(direction or "").strip().lower()
    if (
        want_dir in ("incoming", "outgoing")
        and got_dir in ("incoming", "outgoing")
        and got_dir != want_dir
    ):
        return False
    if has_number:
        want_num = _normalize_number(call_info.get("number"))
        got_num = _normalize_number(number)
        if want_num != got_num:
            return False
    return True


ENDED_CALL_STATES = frozenset({"ended", "missed", "declined", "failed", "terminated"})


def _snapshot_is_ended(snap: dict[str, Any]) -> bool:
    if snap.get("ended_at_ms") is not None:
        return True
    state = snap.get("state")
    if isinstance(state, dict):
        phase = str(state.get("phase") or "").strip().lower()
        return phase in ENDED_CALL_STATES
    if isinstance(state, str):
        return state.strip().lower() in ENDED_CALL_STATES
    return False


def _snapshot_ended_before_start(snap: dict[str, Any], start_ms: int) -> bool:
    ended_at = snap.get("ended_at_ms")
    if ended_at is None:
        return False
    try:
        return int(ended_at) < start_ms - 1_000
    except (ValueError, TypeError):
        return False


def find_kernel_call_id(
    start_ms: int,
    end_ms: int,
    *,
    call_info: dict[str, Any] | None = None,
    require_active: bool = False,
    exclude_call_ids: frozenset[str] | set[str] = frozenset(),
    db_path: Path = KERNEL_DB_PATH,
    logs_dir: Path = DAEMON_LOGS_DIR,
) -> str | None:
    _ = end_ms
    excluded_ids: set[str] = {str(cid) for cid in exclude_call_ids}
    if db_path.exists():
        conn = None
        try:
            conn = sqlite3.connect(
                f"file:{db_path}?mode=ro", uri=True, timeout=1.0
            )
            rows = conn.execute(
                "SELECT call_id, started_at_ms, snapshot_json FROM durable_calls ORDER BY started_at_ms DESC LIMIT 20"
            ).fetchall()
            best_db: tuple[int, str] | None = None
            for cid, ts, snap_raw in rows:
                cid_str = str(cid)
                try:
                    snap = json.loads(snap_raw) if snap_raw else {}
                except (json.JSONDecodeError, TypeError):
                    snap = {}
                if not isinstance(snap, dict):
                    snap = {}
                # Never associate a new recording with a call that already ended before it,
                # nor freeze an already-ended row while the current call is still active.
                if _snapshot_ended_before_start(snap, start_ms) or (
                    require_active and _snapshot_is_ended(snap)
                ):
                    excluded_ids.add(cid_str)
                    continue
                if cid_str in excluded_ids:
                    continue
                if not _identity_matches(
                    call_info,
                    direction=snap.get("direction"),
                    number=snap.get("number"),
                    has_number="number" in snap,
                    mm_path=snap.get("mm_call_path") or snap.get("mm_path"),
                ):
                    continue
                ref_ms = int(snap.get("answered_at_ms") or ts)
                delta = abs(ref_ms - start_ms)
                if delta < 60_000 and (best_db is None or delta < best_db[0]):
                    best_db = (delta, cid_str)
            if best_db is not None:
                return best_db[1]
        except (sqlite3.Error, OSError, ValueError):
            pass
        finally:
            if conn is not None:
                conn.close()
    logs = (
        sorted(
            logs_dir.glob("*-daemon-*.ndjson"),
            key=lambda p: p.stat().st_mtime,
            reverse=True,
        )
        if logs_dir.is_dir()
        else []
    )
    if logs:
        try:
            lines = logs[0].read_text(errors="replace").splitlines()[-400:]
            best_log: tuple[int, int, str] | None = None
            want_path = call_info.get("mm_path") if call_info else None
            for ln in lines:
                if '"call_id"' not in ln:
                    continue
                d = json.loads(ln)
                cid = d.get("call_id")
                if not cid or str(cid) in excluded_ids:
                    continue
                ts = int(d.get("timestamp_ms", 0))
                if not (start_ms - 30_000 <= ts <= start_ms + 10_000):
                    continue
                entry_path = (
                    d.get("mm_call_path")
                    or d.get("mm_path")
                    or d.get("call_path")
                )
                if not _identity_matches(
                    call_info,
                    direction=d.get("direction"),
                    number=d.get("number"),
                    has_number="number" in d,
                    mm_path=entry_path,
                ):
                    continue
                path_rank = 0 if (want_path and entry_path == want_path) else 1
                cand = (path_rank, abs(ts - start_ms), str(cid))
                if best_log is None or cand[:2] < best_log[:2]:
                    best_log = cand
            if best_log is not None:
                return best_log[2]
        except (OSError, json.JSONDecodeError, ValueError, TypeError):
            pass
    return None


def extract_daemon_call_lines(
    start_ms: int,
    end_ms: int,
    kernel_call_id: str | None,
    *,
    logs_dir: Path = DAEMON_LOGS_DIR,
) -> list[dict[str, Any]]:
    logs = (
        sorted(
            logs_dir.glob("*-daemon-*.ndjson"),
            key=lambda p: p.stat().st_mtime,
            reverse=True,
        )
        if logs_dir.is_dir()
        else []
    )
    if not logs:
        return []
    out = []
    try:
        with open(logs[0], "r", errors="replace") as f:
            for ln in f:
                if "calls." not in ln:
                    continue
                try:
                    d = json.loads(ln)
                except json.JSONDecodeError:
                    continue
                ts = int(d.get("timestamp_ms", 0))
                if ts < start_ms - 10_000 or ts > end_ms + 10_000:
                    continue
                comp = str(d.get("component", ""))
                if not comp.startswith("calls."):
                    continue
                if (
                    kernel_call_id
                    and d.get("call_id")
                    and d.get("call_id") != kernel_call_id
                ):
                    continue
                out.append(d)
    except (OSError, ValueError, TypeError):
        pass
    return out[-500:]


def start_parecord(source: str, wav_path: Path) -> subprocess.Popen | None:
    if not source:
        return None
    try:
        return subprocess.Popen(
            [
                "parecord",
                "--file-format=wav",
                "--channels=1",
                "--rate=16000",
                "--format=s16le",
                "-d",
                source,
                str(wav_path),
            ],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except OSError:
        return None


def _signal_owned_pid(pid: int, sig: int) -> bool:
    """Reject PID 0, 1, or negative process-group targets before signaling."""
    if not isinstance(pid, int) or isinstance(pid, bool) or pid <= 1:
        return False
    try:
        os.kill(pid, sig)
        return True
    except ProcessLookupError:
        return False


def stop_parecord(proc: subprocess.Popen | None) -> None:
    if proc is None or proc.poll() is not None:
        return
    pid = getattr(proc, "pid", None)
    if not _signal_owned_pid(pid, signal.SIGINT):
        return
    try:
        proc.wait(timeout=3.0)
    except subprocess.TimeoutExpired:
        _signal_owned_pid(pid, signal.SIGTERM)
        try:
            proc.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            _signal_owned_pid(pid, signal.SIGKILL)
            try:
                proc.wait(timeout=1.0)
            except subprocess.TimeoutExpired:
                pass


def _write_private_json(path: Path, payload: dict[str, Any]) -> None:
    tmp_path = path.with_name(f".{path.name}.tmp")
    fd = os.open(str(tmp_path), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(json.dumps(payload, indent=2) + "\n")
            fh.flush()
            os.fsync(fh.fileno())
    except BaseException:
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise
    os.replace(tmp_path, path)


class CallRecorderController:
    """Event-driven state machine for active call recording (zero polling)."""

    def __init__(
        self,
        *,
        recordings_dir: Path = RECORDINGS_DIR,
        db_path: Path = KERNEL_DB_PATH,
        logs_dir: Path = DAEMON_LOGS_DIR,
        fetch_call_info: Callable[[str], dict[str, Any] | None],
        snapshot_fn: Callable[[], dict[str, Any]] = audio_snapshot,
        pick_sources_fn: Callable[[dict[str, Any]], tuple[str, str]] = pick_voice_sources,
        start_rec_fn: Callable[[str, Path], Any] = start_parecord,
        stop_rec_fn: Callable[[Any], None] = stop_parecord,
        profile_settle_s: float = 0.35,
        post_end_settle_s: float = 1.0,
    ) -> None:
        self.recordings_dir = recordings_dir
        self.db_path = db_path
        self.logs_dir = logs_dir
        self.fetch_call_info = fetch_call_info
        self.snapshot_fn = snapshot_fn
        self.pick_sources_fn = pick_sources_fn
        self.start_rec_fn = start_rec_fn
        self.stop_rec_fn = stop_rec_fn
        self.profile_settle_s = profile_settle_s
        self.post_end_settle_s = post_end_settle_s
        self.active_rec: dict[str, Any] | None = None
        self.call_ids_by_path: dict[str, str] = {}
        self.ended_call_ids: set[str] = set()
        self.recordings_dir.mkdir(parents=True, exist_ok=True)
        try:
            os.chmod(self.recordings_dir, 0o700)
        except OSError:
            pass

    def _excluded_call_ids(self, *, except_path: str | None = None) -> set[str]:
        excluded = set(self.ended_call_ids)
        for path, cid in self.call_ids_by_path.items():
            if path != except_path:
                excluded.add(cid)
        return excluded

    def _retire_call_path(self, call_path: str) -> None:
        cid = self.call_ids_by_path.pop(call_path, None)
        if cid is not None:
            self.ended_call_ids.add(cid)

    def _retire_all_calls(self) -> None:
        self.ended_call_ids.update(self.call_ids_by_path.values())
        self.call_ids_by_path.clear()

    def on_call_added(self, call_path: str) -> None:
        if self.active_rec is None or self.active_rec["mm"]["mm_path"] != call_path:
            self._retire_call_path(call_path)
        info = self.fetch_call_info(call_path)
        if not info:
            return
        if info.get("state") == MM_CALL_STATE_ACTIVE:
            self._start_recording(info)

    def on_call_state_changed(
        self, call_path: str, old_state: int, new_state: int
    ) -> None:
        if new_state == MM_CALL_STATE_ACTIVE:
            if (
                self.active_rec is not None
                and self.active_rec["mm"]["mm_path"] == call_path
            ):
                return
            info = self.fetch_call_info(call_path) or {
                "mm_path": call_path,
                "mm_id": call_path.rsplit("/", 1)[-1],
                "direction": "unknown",
                "number": "unknown",
                "state": new_state,
            }
            if (
                self.active_rec is not None
                and self.active_rec["mm"]["mm_path"] != call_path
            ):
                self._stop_recording(reason=f"switched_to:{call_path}")
            self._start_recording(info)
            return

        if new_state in (MM_CALL_STATE_ACTIVE, MM_CALL_STATE_HELD):
            return

        if (
            self.active_rec is not None
            and self.active_rec["mm"]["mm_path"] == call_path
        ):
            self._stop_recording(reason=f"state:{old_state}->{new_state}")
        else:
            self._retire_call_path(call_path)

    def on_call_deleted(self, call_path: str) -> None:
        if (
            self.active_rec is not None
            and self.active_rec["mm"]["mm_path"] == call_path
        ):
            self._stop_recording(reason="call_deleted")
        else:
            self._retire_call_path(call_path)

    def on_modem_manager_lost(self) -> None:
        if self.active_rec is not None:
            self._stop_recording(reason="modem_manager_lost")
        self._retire_all_calls()

    def shutdown(self) -> None:
        if self.active_rec is not None:
            self._stop_recording(reason="shutdown")
        self._retire_all_calls()

    def _start_recording(self, current: dict[str, Any]) -> None:
        if self.active_rec is not None:
            return
        if self.profile_settle_s > 0:
            time.sleep(self.profile_settle_s)
        start_dt = utc_now()
        start_ms = int(start_dt.timestamp() * 1000)
        snap_start = self.snapshot_fn()
        dl_src, ul_src = self.pick_sources_fn(snap_start)
        slug = utc_slug(start_dt)
        call_path = current["mm_path"]
        resolved_kcid = self.call_ids_by_path.get(call_path)
        if resolved_kcid is None:
            resolved_kcid = find_kernel_call_id(
                start_ms,
                start_ms,
                call_info=current,
                require_active=True,
                exclude_call_ids=self._excluded_call_ids(except_path=call_path),
                db_path=self.db_path,
                logs_dir=self.logs_dir,
            )
            if resolved_kcid is not None:
                self.call_ids_by_path[call_path] = resolved_kcid
        kcid = resolved_kcid or f"mm-call-{current['mm_id']}"
        safe_cid = re.sub(r"[^A-Za-z0-9_.-]+", "_", kcid)
        direction = re.sub(r"[^A-Za-z0-9_-]+", "_", current["direction"])
        stem = f"{slug}__{safe_cid}__{direction}"
        dl_wav = self.recordings_dir / f"{stem}__downlink.wav"
        ul_wav = self.recordings_dir / f"{stem}__uplink.wav"
        dl_proc = self.start_rec_fn(dl_src, dl_wav)
        ul_proc = self.start_rec_fn(ul_src, ul_wav)
        self.active_rec = {
            "mm": current,
            "start_dt": start_dt,
            "start_ms": start_ms,
            "stem": stem,
            "resolved_call_id": resolved_kcid,
            "initial_call_id": kcid,
            "snap_start": snap_start,
            "dl_src": dl_src,
            "ul_src": ul_src,
            "dl_wav": dl_wav,
            "ul_wav": ul_wav,
            "dl_proc": dl_proc,
            "ul_proc": ul_proc,
        }
        print(
            f"chariox-dev-call-recorder: START {stem} mm={current['mm_path']} dl={dl_src} ul={ul_src}",
            flush=True,
        )

    def _stop_recording(self, *, reason: str) -> None:
        rec = self.active_rec
        if rec is None:
            return
        self.active_rec = None
        end_dt = utc_now()
        end_ms = int(end_dt.timestamp() * 1000)
        snap_end = self.snapshot_fn()
        self.stop_rec_fn(rec["dl_proc"])
        self.stop_rec_fn(rec["ul_proc"])
        if self.post_end_settle_s > 0:
            time.sleep(self.post_end_settle_s)
        # Preserve an already-correlated kernel call ID; only retry correlation if
        # start ran before the kernel persisted the call row.
        is_switch = reason.startswith("switched_to:")
        call_path = rec["mm"]["mm_path"]
        resolved_kcid = rec["resolved_call_id"]
        if resolved_kcid is None:
            resolved_kcid = find_kernel_call_id(
                rec["start_ms"],
                end_ms,
                call_info=rec["mm"],
                require_active=is_switch,
                exclude_call_ids=self._excluded_call_ids(except_path=call_path),
                db_path=self.db_path,
                logs_dir=self.logs_dir,
            )
            if resolved_kcid is not None:
                self.call_ids_by_path[call_path] = resolved_kcid
        if not is_switch:
            self._retire_call_path(call_path)
            if resolved_kcid is not None:
                self.ended_call_ids.add(resolved_kcid)
        kcid = resolved_kcid or rec["initial_call_id"]
        daemon_lines = extract_daemon_call_lines(
            rec["start_ms"], end_ms, resolved_kcid, logs_dir=self.logs_dir
        )
        dl_wav: Path = rec["dl_wav"]
        ul_wav: Path = rec["ul_wav"]
        sidecar = {
            "kernel_call_id": kcid,
            "mm_call_path": rec["mm"]["mm_path"],
            "direction": rec["mm"]["direction"],
            "number": rec["mm"]["number"],
            "stop_reason": reason,
            "start_utc": rec["start_dt"].isoformat(),
            "end_utc": end_dt.isoformat(),
            "duration_s": round((end_ms - rec["start_ms"]) / 1000.0, 2),
            "downlink_wav": dl_wav.name,
            "downlink_bytes": dl_wav.stat().st_size if dl_wav.exists() else 0,
            "downlink_source": rec["dl_src"],
            "uplink_wav": ul_wav.name,
            "uplink_bytes": ul_wav.stat().st_size if ul_wav.exists() else 0,
            "uplink_source": rec["ul_src"],
            "start_audio": rec["snap_start"],
            "end_audio": snap_end,
            "calls_audio_lines": daemon_lines,
        }
        json_path = self.recordings_dir / f"{rec['stem']}.json"
        _write_private_json(json_path, sidecar)
        print(
            f"chariox-dev-call-recorder: SAVED {json_path.name} reason={reason} dl={sidecar['downlink_bytes']}B ul={sidecar['uplink_bytes']}B lines={len(daemon_lines)}",
            flush=True,
        )


def _dbus_call_props(conn: Any, call_path: str) -> dict[str, Any] | None:
    from gi.repository import Gio, GLib

    try:
        res = conn.call_sync(
            MM_BUS_NAME,
            call_path,
            DBUS_IFACE_PROPS,
            "GetAll",
            GLib.Variant("(s)", (MM_IFACE_CALL,)),
            GLib.VariantType("(a{sv})"),
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )
        props = res.unpack()[0]
        return parse_call_props(call_path, props)
    except GLib.Error:
        return None


def _sync_existing_active_calls_once(
    conn: Any, controller: CallRecorderController
) -> None:
    """One-shot initial sync on startup / ModemManager restart (never polled)."""
    from gi.repository import Gio, GLib

    try:
        managed = conn.call_sync(
            MM_BUS_NAME,
            MM_ROOT_PATH,
            DBUS_IFACE_OBJMGR,
            "GetManagedObjects",
            None,
            GLib.VariantType("(a{oa{sa{sv}}})"),
            Gio.DBusCallFlags.NONE,
            3000,
            None,
        ).unpack()[0]
    except GLib.Error:
        return

    for obj_path, ifaces in managed.items():
        if MM_IFACE_VOICE not in ifaces:
            continue
        try:
            calls = conn.call_sync(
                MM_BUS_NAME,
                obj_path,
                MM_IFACE_VOICE,
                "ListCalls",
                None,
                GLib.VariantType("(ao)"),
                Gio.DBusCallFlags.NONE,
                3000,
                None,
            ).unpack()[0]
        except GLib.Error:
            continue
        for call_path in calls:
            info = _dbus_call_props(conn, call_path)
            if info and info.get("state") == MM_CALL_STATE_ACTIVE:
                controller.on_call_added(call_path)
                return


def run_dbus_daemon() -> int:
    from gi.repository import Gio, GLib

    bus_kind = (
        os.environ.get("CHARIOX_CALL_RECORDER_BUS", "system").strip().lower()
    )
    bus_type = (
        Gio.BusType.SESSION if bus_kind == "session" else Gio.BusType.SYSTEM
    )
    conn = Gio.bus_get_sync(bus_type, None)

    profile_settle_s = float(
        os.environ.get("CHARIOX_CALL_RECORDER_PROFILE_SETTLE_S", "0.35")
    )
    post_end_settle_s = float(
        os.environ.get("CHARIOX_CALL_RECORDER_POST_END_SETTLE_S", "1.0")
    )
    dry_recorder = os.environ.get("CHARIOX_CALL_RECORDER_DRY_RECORD", "") == "1"

    def _dry_start(source: str, wav_path: Path) -> None:
        wav_path.write_bytes(b"RIFF\x24\x00\x00\x00WAVEfmt ")
        return None

    controller = CallRecorderController(
        recordings_dir=RECORDINGS_DIR,
        db_path=KERNEL_DB_PATH,
        logs_dir=DAEMON_LOGS_DIR,
        fetch_call_info=lambda p: _dbus_call_props(conn, p),
        snapshot_fn=(
            lambda: {
                "utc": utc_now().isoformat(),
                "active_profile": "Voice Call",
                "default_sink": "mock",
                "default_source": "mock",
                "sinks": [],
                "sources": [],
            }
        )
        if dry_recorder
        else audio_snapshot,
        pick_sources_fn=(lambda _s: ("mock.monitor", "mock.mic"))
        if dry_recorder
        else pick_voice_sources,
        start_rec_fn=_dry_start if dry_recorder else start_parecord,
        stop_rec_fn=(lambda _p: None) if dry_recorder else stop_parecord,
        profile_settle_s=profile_settle_s,
        post_end_settle_s=post_end_settle_s,
    )

    def _on_call_added(_c, _sender, _obj, _iface, _sig, params):
        (call_path,) = params.unpack()
        controller.on_call_added(str(call_path))

    def _on_call_deleted(_c, _sender, _obj, _iface, _sig, params):
        (call_path,) = params.unpack()
        controller.on_call_deleted(str(call_path))

    def _on_state_changed(_c, _sender, obj_path, _iface, _sig, params):
        old_state, new_state, _reason = params.unpack()
        controller.on_call_state_changed(
            str(obj_path), int(old_state), int(new_state)
        )

    def _on_name_owner_changed(_c, _sender, _obj, _iface, _sig, params):
        name, old_owner, new_owner = params.unpack()
        if name != MM_BUS_NAME:
            return
        if old_owner and not new_owner:
            controller.on_modem_manager_lost()
        elif new_owner:
            _sync_existing_active_calls_once(conn, controller)

    subs = [
        conn.signal_subscribe(
            MM_BUS_NAME,
            MM_IFACE_VOICE,
            "CallAdded",
            None,
            None,
            Gio.DBusSignalFlags.NONE,
            _on_call_added,
        ),
        conn.signal_subscribe(
            MM_BUS_NAME,
            MM_IFACE_VOICE,
            "CallDeleted",
            None,
            None,
            Gio.DBusSignalFlags.NONE,
            _on_call_deleted,
        ),
        conn.signal_subscribe(
            MM_BUS_NAME,
            MM_IFACE_CALL,
            "StateChanged",
            None,
            None,
            Gio.DBusSignalFlags.NONE,
            _on_state_changed,
        ),
        conn.signal_subscribe(
            DBUS_BUS_NAME,
            DBUS_BUS_NAME,
            "NameOwnerChanged",
            DBUS_PATH,
            MM_BUS_NAME,
            Gio.DBusSignalFlags.NONE,
            _on_name_owner_changed,
        ),
    ]

    _sync_existing_active_calls_once(conn, controller)

    loop = GLib.MainLoop()

    def _quit_loop() -> bool:
        loop.quit()
        return GLib.SOURCE_REMOVE

    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, _quit_loop)
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGINT, _quit_loop)

    print(
        f"chariox-dev-call-recorder: watching ModemManager D-Bus signals ({bus_kind}) -> {RECORDINGS_DIR}",
        flush=True,
    )
    try:
        loop.run()
    finally:
        for sid in subs:
            conn.signal_unsubscribe(sid)
        controller.shutdown()
    return 0


def main() -> int:
    if "--self-test" in sys.argv:
        snap = audio_snapshot()
        dl, ul = pick_voice_sources(snap)
        print(
            json.dumps(
                {
                    "ok": True,
                    "mode": "dbus-signals",
                    "active_profile": snap["active_profile"],
                    "downlink_pick": dl,
                    "uplink_pick": ul,
                    "recordings_dir": str(RECORDINGS_DIR),
                }
            )
        )
        return 0
    return run_dbus_daemon()


if __name__ == "__main__":
    raise SystemExit(main())
