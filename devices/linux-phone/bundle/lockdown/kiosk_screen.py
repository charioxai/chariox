# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Control kiosk screen power, power-button lock/wake, and locked idle auto-off (Rows 1385 & 1387)."""
import errno
import fcntl
import json
import os
from pathlib import Path
import socket
import struct
import sys
import time

from kiosk_toplevel import ToplevelWatcher

EV_KEY = 1
EV_ABS = 3
KEY_POWER = 116
BTN_TOUCH = 330
ABS_MT_TRACKING_ID = 57
ABS_MT_POSITION_X = 53
INPUT_EVENT = struct.Struct("llHHi")
# <linux/input.h>: _IOW('E', 0xa0, int) — stamp evdev events with CLOCK_MONOTONIC instead of CLOCK_REALTIME.
EVIOCSCLOCKID = 0x400445A0

SHORT_PRESS_MAX_SECS = 1.5
LOCK_IDLE_OFF_SECS = 7.0
WAKE_ABSORB_MS = 180
WAKE_ABSORB_SECS = WAKE_ABSORB_MS / 1000.0
# Row 3293: maximum hold while waiting for a wake touch to lift so a lost release never wedges the cover.
WAKE_TOUCH_MAX_HOLD_SECS = 10.0
COVER_COMMIT_FALLBACK_MS = 120
LOCK_COVER_MIN_LOCK_AGE_SECS = 3.5
LOCK_COVER_WAKE_PAINT_SECS = 1.0
# Row 1617: how long the glass may stay black for a page that has not drawn the lock or call screen yet.
NEUTRAL_AFTER_SECS = 1.0
# Row 3294: how long the neutral cover may hold a live locked page that never draws the lock screen
# before asking kiosk-start to reload only the browser page (leaving chariox-kernel and Vault untouched).
NEUTRAL_RECOVER_AFTER_SECS = 4.0
NEUTRAL_RECOVER_COOLDOWN_SECS = 30.0
# From the page's word that a frame is out until the compositor has it on the glass.
GLASS_SETTLE_SECS = 0.05
LOCK_POWER_WAKE_COOLDOWN_SECS = 0.25
# A second press of the power key within this time after the first one was let go asks the phone to listen.
TALK_SECOND_PRESS_SECS = 0.35
TOUCH_ACTIVITY_COALESCE_SECS = 0.25
# Row 3293: require a steady far reading after waking before near may pocket-blank,
# and latch wake-long suppression if a faulty sensor flutters right after wake.
PROXIMITY_MIN_FAR_SECS = 0.5
PROXIMITY_FLUTTER_WINDOW_SECS = 2.0
PROXIMITY_FLUTTER_THRESHOLD = 4

MM = "org.freedesktop.ModemManager1"
VOICE = MM + ".Modem.Voice"
# MMCallState: DIALING=1, RINGING_OUT=2, RINGING_IN=3, ACTIVE=4, HELD=5, WAITING=6.
# Wake on incoming ringing call; keep lit while ringing or while any call is active so
# Hang up and Mute stay reachable on the lock screen (proximity still darkens at the ear).
MM_CALL_RINGING_IN = 3
MM_CALL_ACTIVE_STATES = frozenset({1, 2, 4, 5, 6})

WLR_OUTPUT_POWER_MANAGER = "zwlr_output_power_manager_v1"
WLR_OUTPUT_POWER_OFF = 0
WLR_OUTPUT_POWER_ON = 1


def _wl_string(text):
    raw = text.encode("utf-8") + b"\x00"
    pad = (-len(raw)) % 4
    return struct.pack("=I", len(raw)) + raw + (b"\x00" * pad)


def _wl_unpack_string(buf, offset):
    if offset + 4 > len(buf):
        return "", len(buf)
    length = struct.unpack_from("=I", buf, offset)[0]
    offset += 4
    end = offset + length
    text = buf[offset:max(offset, end - 1)].decode("utf-8", errors="replace")
    padded = offset + ((length + 3) & ~3)
    return text, padded


def _wl_message(obj_id, opcode, payload=b""):
    size = 8 + len(payload)
    return struct.pack("=II", obj_id, (size << 16) | opcode) + payload


EXT_IDLE_NOTIFIER = "ext_idle_notifier_v1"
# A use lasts until this long after the last touch or key: long enough that typing is one use, not one write per key.
USE_PAUSE_MS = 1000
SCREEN_SAVER = "org.freedesktop.ScreenSaver"
SCREEN_SAVER_XML = """<node><interface name="org.freedesktop.ScreenSaver">
<method name="Inhibit"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="u" direction="out"/></method>
<method name="UnInhibit"><arg type="u" direction="in"/></method>
</interface></node>"""


class WaylandClient:
    """Minimal zero-dependency Wayland connection."""

    def __init__(self, socket_path=None):
        self._socket_path = socket_path
        self._sock = None
        self._next_id = 2
        self._rx = bytearray()

    def _resolve_socket_path(self):
        if self._socket_path:
            return str(self._socket_path)
        display = os.environ.get("WAYLAND_DISPLAY")
        if not display:
            return None
        if os.path.isabs(display):
            return display
        runtime = os.environ.get("XDG_RUNTIME_DIR")
        if not runtime:
            return None
        return os.path.join(runtime, display)

    def _alloc_id(self):
        obj_id = self._next_id
        self._next_id += 1
        return obj_id

    def close(self):
        if self._sock is not None:
            try:
                self._sock.close()
            except OSError:
                pass
            self._sock = None
        self._next_id = 2
        self._rx.clear()

    def _send(self, data):
        self._sock.sendall(data)

    def _on_event(self, obj_id, opcode, payload):
        """One event of the compositor; raise OSError to give the connection up."""

    def _next_event(self):
        """The next complete event in the buffer as (object, opcode, payload), or None."""
        if len(self._rx) < 8:
            return None
        obj_id, size_op = struct.unpack_from("=II", self._rx, 0)
        size = size_op >> 16
        if size < 8:
            raise OSError("Malformed Wayland message header")
        if len(self._rx) < size:
            return None
        payload = bytes(self._rx[8:size])
        del self._rx[:size]
        if obj_id == 1 and size_op & 0xFFFF == 0:
            raise OSError("Wayland display error event")
        return obj_id, size_op & 0xFFFF, payload

    def _receive(self):
        chunk = self._sock.recv(4096)
        if not chunk:
            raise OSError("Wayland socket closed")
        self._rx.extend(chunk)

    def _roundtrip(self, on_event=None):
        cb_id = self._alloc_id()
        self._send(_wl_message(1, 0, struct.pack("=I", cb_id)))
        while True:
            while (event := self._next_event()) is not None:
                if event[:2] == (cb_id, 0):
                    return
                self._on_event(*event)
                if on_event is not None:
                    on_event(*event)
            self._receive()

    def _connect(self):
        """Connect and return (registry id, {interface: [(name, version), ...]}), or None without a compositor."""
        path = self._resolve_socket_path()
        if not path or not os.path.exists(path):
            return None
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.settimeout(2.0)
        self._sock.connect(path)
        registry_id = self._alloc_id()
        self._send(_wl_message(1, 1, struct.pack("=I", registry_id)))
        offered = {}

        def on_global(obj_id, opcode, payload):
            if obj_id != registry_id or opcode != 0 or len(payload) < 8:
                return
            name = struct.unpack_from("=I", payload, 0)[0]
            iface, pos = _wl_unpack_string(payload, 4)
            if pos + 4 <= len(payload):
                offered.setdefault(iface, []).append((name, struct.unpack_from("=I", payload, pos)[0]))

        self._roundtrip(on_global)
        return registry_id, offered

    def _bind(self, registry_id, name, iface, version):
        obj_id = self._alloc_id()
        self._send(_wl_message(
            registry_id,
            0,
            struct.pack("=I", name) + _wl_string(iface) + struct.pack("=II", version, obj_id),
        ))
        return obj_id


class OutputPowerClient(WaylandClient):
    """Switches the outputs with zwlr_output_power_manager_v1."""

    def __init__(self, socket_path=None):
        super().__init__(socket_path)
        self._output_powers = []

    def close(self):
        super().close()
        self._output_powers = []

    def _on_event(self, obj_id, opcode, payload):
        if obj_id in self._output_powers and opcode == 1:
            raise OSError("zwlr_output_power_v1 failed")

    def _ensure_connected(self):
        if self._sock is not None and self._output_powers:
            return True
        self.close()
        try:
            connected = self._connect()
            if connected is None:
                return False
            registry_id, offered = connected
            managers = offered.get(WLR_OUTPUT_POWER_MANAGER)
            outputs = offered.get("wl_output")
            if not managers or not outputs:
                self.close()
                return False
            mgr_id = self._bind(registry_id, managers[-1][0], WLR_OUTPUT_POWER_MANAGER, 1)
            for out_name, out_ver in outputs:
                out_id = self._bind(registry_id, out_name, "wl_output", min(out_ver, 2))
                pwr_id = self._alloc_id()
                self._send(_wl_message(mgr_id, 0, struct.pack("=II", pwr_id, out_id)))
                self._output_powers.append(pwr_id)
            self._roundtrip()
            return True
        except OSError:
            self.close()
            return False

    def set_power(self, on):
        mode = WLR_OUTPUT_POWER_ON if on else WLR_OUTPUT_POWER_OFF
        for attempt in range(2):
            if not self._ensure_connected():
                return False
            try:
                for pwr_id in self._output_powers:
                    self._send(_wl_message(pwr_id, 0, struct.pack("=I", mode)))
                self._roundtrip()
                return True
            except OSError:
                self.close()
                if attempt == 1:
                    return False
        return False


class IdleClient(WaylandClient):
    """Hears from ext_idle_notifier_v1 whether anyone uses the seat: the compositor sees every touch, pointer and key,
    whichever page or App it goes to, and says only that there was one."""

    def __init__(self, on_active, socket_path=None):
        super().__init__(socket_path)
        self._on_active = on_active
        self._notification_id = None

    def fileno(self):
        return self._sock.fileno()

    def start(self):
        """False when the compositor does not offer idle notifications."""
        try:
            connected = self._connect()
            if connected is not None:
                registry_id, offered = connected
                notifiers = offered.get(EXT_IDLE_NOTIFIER)
                seats = offered.get("wl_seat")
                if notifiers and seats:
                    notifier_id = self._bind(registry_id, notifiers[0][0], EXT_IDLE_NOTIFIER, 1)
                    seat_id = self._bind(registry_id, seats[0][0], "wl_seat", 1)
                    self._notification_id = self._alloc_id()
                    self._send(_wl_message(
                        notifier_id,
                        1,
                        struct.pack("=III", self._notification_id, USE_PAUSE_MS, seat_id),
                    ))
                    self._roundtrip()
                    return True
        except OSError:
            pass
        self.close()
        return False

    def dispatch(self):
        """Take in what the compositor sent; raises OSError once it is gone."""
        self._receive()
        while (event := self._next_event()) is not None:
            self._on_event(*event)

    def _on_event(self, obj_id, opcode, payload):
        if obj_id == self._notification_id and opcode in (0, 1):  # idled, resumed
            self._on_active(opcode == 1)


class ScreenUse:
    """Whether the screen is in use: someone touches it or types, or a video keeps it on. `uses` counts the starts, so
    the kernel also sees a use that was over before it looked. Unknown until the compositor says so."""

    def __init__(self, changed):
        self._changed = changed
        self._active = None
        self._videos = {}
        self._last_cookie = 0
        self._in_use = None
        self.uses = 0

    def state(self):
        """The fields for the state file: none while unknown, so the kernel then locks after the set time."""
        return {} if self._in_use is None else {"in_use": self._in_use, "uses": self.uses}

    def _update(self):
        in_use = None if self._active is None else self._active or bool(self._videos)
        if in_use == self._in_use:
            return
        self._in_use = in_use
        if in_use:
            self.uses += 1
        self._changed()

    def on_active(self, active):
        self._active = active
        self._update()

    def video_starts(self, owner):
        self._last_cookie += 1
        self._videos[self._last_cookie] = owner
        self._update()
        return self._last_cookie

    def video_ends(self, owner, cookie):
        if self._videos.get(cookie) == owner:
            del self._videos[cookie]
            self._update()

    def owner_gone(self, owner):
        self._videos = {cookie: who for cookie, who in self._videos.items() if who != owner}
        self._update()


def has_capability_bit(hex_mask, bit, bits_per_word=None):
    if bits_per_word is None:
        bits_per_word = struct.calcsize("L") * 8
    if bits_per_word <= 0:
        return False
    words = hex_mask.split()
    word_from_right = bit // bits_per_word
    bit_in_word = bit % bits_per_word
    idx = len(words) - 1 - word_from_right
    if idx < 0:
        return False
    try:
        word = int(words[idx], 16)
    except ValueError:
        return False
    return bool((word >> bit_in_word) & 1)


def discover_input_devices(sys_input_dir="/sys/class/input", dev_input_dir="/dev/input"):
    """Return (power_paths, touch_paths) for discovered hardware power-key and touchscreen evdev nodes."""
    power_paths = []
    touch_paths = []
    sys_root = Path(sys_input_dir)
    if not sys_root.is_dir():
        return power_paths, touch_paths
    for entry in sorted(sys_root.iterdir(), key=lambda p: p.name):
        if not entry.name.startswith("event"):
            continue
        dev_path = Path(dev_input_dir) / entry.name
        if not dev_path.exists():
            continue
        name = ""
        try:
            name = (entry / "device/name").read_text(errors="ignore").strip()
        except OSError:
            pass
        key_caps = ""
        try:
            key_caps = (entry / "device/capabilities/key").read_text(errors="ignore").strip()
        except OSError:
            pass
        abs_caps = ""
        try:
            abs_caps = (entry / "device/capabilities/abs").read_text(errors="ignore").strip()
        except OSError:
            pass
        if name == "pm8941_pwrkey" or has_capability_bit(key_caps, KEY_POWER):
            power_paths.append(dev_path)
        if has_capability_bit(key_caps, BTN_TOUCH) or has_capability_bit(abs_caps, ABS_MT_POSITION_X):
            touch_paths.append(dev_path)
    return power_paths, touch_paths


def parse_lock_state_file(path):
    """Return (chariox_locked, pin_configured) from Chariox's device-lock.json."""
    try:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False, False
    if not isinstance(data, dict):
        return False, False
    pin_configured = bool(data.get("pin_salt_b64")) and bool(data.get("pin_hash_b64"))
    chariox_locked = bool(data.get("chariox_locked"))
    return chariox_locked, pin_configured


def write_screen_state_file(path, blanked, pid=None, use=None, talk_pressed_ms=None, talk_stop_ms=None):
    """Atomically write kiosk screen state JSON for the kernel to observe."""
    target = Path(path)
    payload = {"screen_blanked": bool(blanked), **(use or {})}
    if pid is not None:
        payload["pid"] = int(pid)
    if talk_pressed_ms is not None:
        payload["talk_pressed_ms"] = int(talk_pressed_ms)
    if talk_stop_ms is not None:
        payload["talk_stop_ms"] = int(talk_stop_ms)
    data = (json.dumps(payload) + "\n").encode("utf-8")
    try:
        target.parent.mkdir(parents=True, exist_ok=True)
        tmp = target.with_name(f".{target.name}.tmp.{os.getpid()}")
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        try:
            os.write(fd, data)
        finally:
            os.close(fd)
        os.replace(tmp, target)
    except OSError:
        pass


class ScreenController:
    """Pure state machine for power-button lock/blank, pre-DPMS cover commit, rapid-wake lock cover, and locked idle auto-off."""

    def __init__(
        self,
        *,
        show_cover,
        hide_cover,
        set_display_power,
        schedule_idle,
        cancel_idle,
        schedule_cover_release,
        cancel_cover_release,
        show_neutral=lambda ringing: None,
        talk=lambda on: None,
        schedule_unlocked_blank=lambda secs: None,
        cancel_unlocked_blank=lambda: None,
        stop_talk=lambda: None,
        recover_page=lambda: None,
        schedule_neutral_recover=lambda secs: None,
        cancel_neutral_recover=lambda: None,
        idle_secs=LOCK_IDLE_OFF_SECS,
        short_press_max_secs=SHORT_PRESS_MAX_SECS,
        wake_absorb_secs=WAKE_ABSORB_SECS,
        lock_cover_min_age_secs=LOCK_COVER_MIN_LOCK_AGE_SECS,
        lock_cover_wake_paint_secs=LOCK_COVER_WAKE_PAINT_SECS,
        lock_power_wake_cooldown_secs=LOCK_POWER_WAKE_COOLDOWN_SECS,
        is_proximity_near=lambda: False,
        on_locked_lit_changed=lambda _lit: None,
    ):
        self._show_cover = show_cover
        self._hide_cover = hide_cover
        self._set_display_power = set_display_power
        self._schedule_idle = schedule_idle
        self._cancel_idle = cancel_idle
        self._schedule_cover_release = schedule_cover_release
        self._cancel_cover_release = cancel_cover_release
        self._show_neutral = show_neutral
        self._talk = talk
        self._schedule_unlocked_blank = schedule_unlocked_blank
        self._cancel_unlocked_blank = cancel_unlocked_blank
        self._stop_talk = stop_talk
        self._is_proximity_near = is_proximity_near
        self._on_locked_lit_changed = on_locked_lit_changed
        self._recover_page = recover_page
        self._schedule_neutral_recover = schedule_neutral_recover
        self._cancel_neutral_recover = cancel_neutral_recover
        self.idle_secs = float(idle_secs)
        self.short_press_max_secs = float(short_press_max_secs)
        self.wake_absorb_secs = float(wake_absorb_secs)
        self.lock_cover_min_age_secs = float(lock_cover_min_age_secs)
        self.lock_cover_wake_paint_secs = float(lock_cover_wake_paint_secs)
        self.lock_power_wake_cooldown_secs = float(lock_power_wake_cooldown_secs)
        self.locked = False
        self.pin_configured = False
        self.screen_off = False
        self.display_off = False
        self.cover_visible = False
        self.cover_committed = False
        self.ringing_in = False
        self.call_active = False
        # What the page says it has drawn. A page that never reports leaves the cover to the clock, as before row 1617.
        self.page_reports = False
        self.page_lock = False
        self.page_call = False
        self.page_listens = False
        self.talking = False
        self._talk_started_unlocked = False
        self._saw_page_listens = False
        # The page still said "lock screen" when the phone was unlocked: it has yet to draw the unlocked screen.
        self._page_lock_is_old = False
        self.cover_neutral = False
        self._uncovered_for_call = False
        self._pending_power_off = False
        self._lock_pending = False
        self._locked_at = None
        self._lock_paint_confirmed = False
        self._power_down_at = None
        self._power_down_screen_off = None
        self._short_press_ended_at = None
        self._blanked_by_lock_at = None
        self._idle_deadline = None
        self._cover_release_deadline = None
        self._neutral_recover_deadline = None
        self._last_neutral_recover_at = None
        self._unlocked_blank_deadline = None
        self._absorb_until = 0.0
        self._last_touch_reset = -1e9
        self._wake_touch_active = False
        self._wake_touch_started_at = None
        self._cover_waiting_touch_lift = False
        self._last_locked_lit = False
        self._proximity_last = None
        self._proximity_far_since = None
        self._proximity_changes = []
        self._proximity_suppressed = False

    def _reset_proximity_wake_state(self):
        self._proximity_last = None
        self._proximity_far_since = None
        self._proximity_changes = []
        self._proximity_suppressed = False

    def _sync_locked_lit(self):
        lit = bool(self.locked and not self.screen_off)
        if lit != self._last_locked_lit:
            self._last_locked_lit = lit
            self._on_locked_lit_changed(lit)

    def _holding_wake_touch(self, now):
        if not self._wake_touch_active:
            return False
        started = self._wake_touch_started_at
        if started is not None and (now - started) >= WAKE_TOUCH_MAX_HOLD_SECS:
            self._wake_touch_active = False
            self._wake_touch_started_at = None
            return False
        return True

    def _schedule_wake_touch_hold_timeout(self, now):
        """Ensures the cover still releases after WAKE_TOUCH_MAX_HOLD_SECS if a touch-up is ever missed."""
        self._cover_waiting_touch_lift = True
        started = self._wake_touch_started_at
        remaining = WAKE_TOUCH_MAX_HOLD_SECS if started is None else max(0.001, (started + WAKE_TOUCH_MAX_HOLD_SECS) - now)
        self._cover_release_deadline = now + remaining
        self._schedule_cover_release(remaining)

    @property
    def in_call(self):
        return self.ringing_in or self.call_active

    def _waits_for_page(self):
        """Whether what lies under the cover may still be the unlocked screen."""
        if not self.locked:
            return self._lock_pending and not self.ringing_in
        if not self.page_reports:
            return not self._lock_paint_confirmed and not self.ringing_in
        if self.page_call:
            return not self.in_call
        # Only a ringing call needs its own screen. A running one may be on the lock screen or behind it.
        return self.ringing_in or not self._lock_paint_confirmed

    def _hold_for_page(self, now):
        """Keeps the cover up until the page reports; a page that stays silent leaves a neutral picture, not black."""
        self._cover_release_deadline = now + NEUTRAL_AFTER_SECS
        self._schedule_cover_release(NEUTRAL_AFTER_SECS)

    def _go_neutral(self, now):
        self.cover_neutral = True
        self._show_neutral(self.ringing_in)
        self._arm_idle(now)
        if self.locked and self.page_reports and not self.page_lock and not self.page_call and not self.in_call:
            self._arm_neutral_recover(now)

    def _arm_neutral_recover(self, now):
        if self._neutral_recover_deadline is not None:
            return
        self._neutral_recover_deadline = now + NEUTRAL_RECOVER_AFTER_SECS
        self._schedule_neutral_recover(NEUTRAL_RECOVER_AFTER_SECS)

    def _cancel_neutral_recover_timer(self):
        if self._neutral_recover_deadline is not None:
            self._neutral_recover_deadline = None
            self._cancel_neutral_recover()

    def on_neutral_recover_timeout(self, now):
        if self._neutral_recover_deadline is None or now + 1e-6 < self._neutral_recover_deadline:
            return None
        self._neutral_recover_deadline = None
        if not (
            self.cover_neutral
            and self.locked
            and self.page_reports
            and not self.page_lock
            and not self.page_call
            and not self.in_call
            and not self.screen_off
        ):
            return None
        if (
            self._last_neutral_recover_at is not None
            and (now - self._last_neutral_recover_at) < NEUTRAL_RECOVER_COOLDOWN_SECS
        ):
            return None
        self._last_neutral_recover_at = now
        self._recover_page()
        return "recover_page"

    def _release_when_drawn(self, now):
        """The page has drawn what belongs on the glass."""
        remaining = max(GLASS_SETTLE_SECS, self._absorb_until - now)
        self._cover_release_deadline = now + remaining
        self._schedule_cover_release(remaining)

    def _arm_idle(self, now):
        if self._may_go_dark():
            self._idle_deadline = now + self.idle_secs
            self._last_touch_reset = now
            self._schedule_idle(self.idle_secs)
        else:
            self._disarm_idle()

    def _may_go_dark(self):
        uncovered = not self.cover_visible or self.cover_neutral
        # A page that says the phone listens keeps the screen lit. Without its word the screen goes dark in time, which
        # ends the listening: nobody would see that the phone records.
        return self.locked and not self.screen_off and uncovered and not self.in_call and not self.page_listens

    def _disarm_idle(self):
        self._idle_deadline = None
        self._cancel_idle()

    def _cancel_release(self):
        self._cover_release_deadline = None
        self._cancel_cover_release()

    def _complete_power_off(self, now):
        self._pending_power_off = False
        if not self.display_off:
            if self._set_display_power(False) is False:
                self._wake(now, absorb_touch=False)
                return
            self.display_off = True

    def _hide_cover_now(self):
        self._cancel_release()
        self._cancel_neutral_recover_timer()
        if self.cover_visible:
            self.cover_visible = False
            self.cover_committed = False
            self.cover_neutral = False
            self._hide_cover()

    def _cancel_unlocked_blank_timer(self):
        if self._unlocked_blank_deadline is not None:
            self._unlocked_blank_deadline = None
            self._cancel_unlocked_blank()

    def _end_talk(self):
        self._talk_started_unlocked = False
        self._saw_page_listens = False
        if self.talking:
            self.talking = False
            self._talk(False)

    def _request_blank(self, now):
        self._cancel_unlocked_blank_timer()
        self._end_talk()
        self._disarm_idle()
        self._cancel_release()
        self._wake_touch_active = False
        self._wake_touch_started_at = None
        self._cover_waiting_touch_lift = False
        self._cancel_neutral_recover_timer()
        self._reset_proximity_wake_state()
        self.screen_off = True
        self._sync_locked_lit()
        self._uncovered_for_call = False
        if self.cover_neutral:
            self.cover_neutral = False
            self.cover_committed = False
            self._pending_power_off = True
            self._show_cover()
            return
        if self.cover_visible and self.cover_committed:
            self._complete_power_off(now)
            return
        self._pending_power_off = True
        if not self.cover_visible:
            self.cover_visible = True
            self.cover_committed = False
            self._show_cover()

    def on_cover_committed(self, now):
        if not self.cover_visible:
            return None
        self.cover_committed = True
        if self._pending_power_off and self.screen_off:
            self._complete_power_off(now)
            return "display_off"
        return "committed"

    def _wake(self, now, *, absorb_touch):
        self._reset_proximity_wake_state()
        self.screen_off = False
        self._sync_locked_lit()
        self._pending_power_off = False
        self._blanked_by_lock_at = None
        self._cancel_release()
        self._disarm_idle()

        need_lock_cover = self._waits_for_page()
        hold_cover = bool(absorb_touch) or need_lock_cover
        if hold_cover and not self.cover_visible:
            self.cover_visible = True
            self.cover_committed = False
            self._show_cover()

        if self.display_off:
            self.display_off = False
            self._set_display_power(True)

        if not hold_cover:
            self._hide_cover_now()
            self._arm_idle(now)
            return

        absorb_until = now + (self.wake_absorb_secs if absorb_touch else 0.0)
        self._absorb_until = absorb_until
        if need_lock_cover and self.locked and self.page_reports:
            self._hold_for_page(now)
            return
        if need_lock_cover:
            locked_at = self._locked_at if self._locked_at is not None else now
            release_at = max(
                absorb_until,
                locked_at + self.lock_cover_min_age_secs,
                now + self.lock_cover_wake_paint_secs,
            )
        else:
            release_at = absorb_until
        self._cover_release_deadline = release_at
        self._schedule_cover_release(max(0.0, release_at - now))

    def on_cover_release_timeout(self, now):
        if self.screen_off or not self.cover_visible or self._cover_release_deadline is None:
            return None
        if now + 1e-6 < self._cover_release_deadline:
            return None
        self._cover_release_deadline = None
        if self.locked and self.page_reports:
            if self.page_call and not self.in_call:
                self._go_neutral(now)
                return "neutral"
            if self.page_lock:
                self._lock_paint_confirmed = True
            elif not self.page_call:
                self._go_neutral(now)
                return "neutral"
            self._uncovered_for_call = not self._lock_paint_confirmed
        elif self.locked:
            self._lock_paint_confirmed = True
        if self._holding_wake_touch(now):
            self._schedule_wake_touch_hold_timeout(now)
            return "hold_wake_touch"
        self._cover_waiting_touch_lift = False
        self._lock_pending = False
        self._hide_cover_now()
        self._arm_idle(now)
        return "hide_cover"

    def on_lock_screen_painted(self, now):
        if not (self.locked or self._lock_pending):
            return None
        self._lock_paint_confirmed = True
        self._lock_pending = False
        if self.screen_off or not self.cover_visible:
            return "confirmed"
        if self._holding_wake_touch(now):
            self._schedule_wake_touch_hold_timeout(now)
            return "hold_wake_touch"
        self._cover_waiting_touch_lift = False
        remaining = max(0.0, self._absorb_until - now)
        if remaining <= 1e-6:
            self._hide_cover_now()
            self._arm_idle(now)
            return "hide_cover"
        self._cover_release_deadline = now + remaining
        self._schedule_cover_release(remaining)
        return "reschedule_absorb"

    def on_page_shows(self, report, now):
        """The page's own word on what it has drawn: (lock screen, call screen), or None while no page reports."""
        reported = self.page_reports
        self.page_reports = report is not None
        self.page_lock, self.page_call = report or (False, False)
        self._page_lock_is_old = self._page_lock_is_old and self.page_lock
        if self.page_call:
            self._end_talk()
        if not self.locked:
            return None
        if self.page_lock and not self._page_lock_is_old:
            self._lock_paint_confirmed = True
        if self.screen_off:
            return None
        if not self.cover_visible:
            if self._uncovered_for_call and self.page_reports and self._waits_for_page():
                # The call screen went before the lock screen was drawn: the unlocked screen would show.
                self._uncovered_for_call = False
                self.cover_visible = True
                self.cover_committed = False
                self._show_cover()
                self._hold_for_page(now)
                return "cover_again"
            return None
        if not self.page_reports:
            if reported:
                # The page was closed or loaded anew: nothing of the unlocked screen is left, and the clock decides.
                self._cover_release_deadline = now + self.lock_cover_wake_paint_secs
                self._schedule_cover_release(self.lock_cover_wake_paint_secs)
            return None
        if self._waits_for_page():
            if self.cover_neutral:
                self._cancel_release()
            elif self._cover_release_deadline is None:
                self._hold_for_page(now)
            return None
        self._release_when_drawn(now)
        return "drawn"

    def on_page_listens(self, listens, now):
        """The page's word that it shows the listening/talk panel."""
        if listens == self.page_listens:
            return
        self.page_listens = listens
        if listens and self.talking and self._talk_started_unlocked:
            self._saw_page_listens = True
        elif not listens and self.talking and self._talk_started_unlocked and self._saw_page_listens:
            self._end_talk()
        if self.locked and not self.screen_off:
            self._arm_idle(now)

    def set_initial_lock(self, locked, pin_configured, now):
        self.locked = bool(locked)
        self.pin_configured = bool(pin_configured)
        self._lock_pending = False
        self._locked_at = now if self.locked else None
        self._lock_paint_confirmed = False
        self._reset_proximity_wake_state()
        self._sync_locked_lit()
        if self.locked and not self.screen_off and not self.in_call:
            self._arm_idle(now)

    def on_lock_changed(self, locked, pin_configured, now):
        prev_locked = self.locked
        was_pending = self._lock_pending
        self.locked = bool(locked)
        self.pin_configured = bool(pin_configured)
        if self.locked and not prev_locked:
            self._reset_proximity_wake_state()
        self._sync_locked_lit()
        if self.locked and not prev_locked:
            self._cancel_unlocked_blank_timer()
            if self._talk_started_unlocked:
                self._end_talk()
            self._lock_pending = False
            if self._locked_at is None:
                self._locked_at = now
            # The page can be quicker than the lock file.
            self._lock_paint_confirmed = self.page_lock and not self._page_lock_is_old
            if not self.in_call and not (was_pending and not self.screen_off):
                if not self.screen_off:
                    self._blanked_by_lock_at = now
                self._request_blank(now)
            elif not self.screen_off and not self.cover_visible:
                if self._waits_for_page():
                    # Locked during a call, while one rings or right after it, with something else on the glass: stay
                    # lit, but hide it.
                    self.cover_visible = True
                    self.cover_committed = False
                    self._show_cover()
                    self._cover_release_deadline = now + self.lock_cover_min_age_secs
                    self._schedule_cover_release(self.lock_cover_min_age_secs)
                elif self.in_call:
                    self._uncovered_for_call = not self._lock_paint_confirmed
                else:
                    self._arm_idle(now)
            if self.page_reports and self.cover_visible and not self.screen_off:
                if self._waits_for_page():
                    self._hold_for_page(now)
                else:
                    self._release_when_drawn(now)
        elif not self.locked and prev_locked:
            self._end_talk()
            self._lock_pending = False
            self._locked_at = None
            self._lock_paint_confirmed = False
            self._blanked_by_lock_at = None
            self._uncovered_for_call = False
            self._page_lock_is_old = self.page_lock
            self._disarm_idle()
            self._cancel_release()
            if self.screen_off:
                self._wake(now, absorb_touch=False)
            elif self.cover_visible:
                self._hide_cover_now()
        elif not self.pin_configured:
            self._lock_pending = False

    def on_power_key(self, value, now, *, event_at=None):
        at = now if event_at is None else event_at
        if value == 1:
            first_ended_at, self._short_press_ended_at = self._short_press_ended_at, None
            if (
                first_ended_at is not None
                and 0.0 <= (at - first_ended_at) <= TALK_SECOND_PRESS_SECS
            ):
                self._power_down_at = None
                self._power_down_screen_off = None
                if self._may_talk():
                    self._start_talk(now)
                    return "talk"
                # Row 2544: during a call, still deliver the double-press signal so the kernel
                # shows "Finish the call to talk." without entering talking state or recording.
                self._cancel_unlocked_blank_timer()
                if not self.locked:
                    self._lock_pending = False
                    self._locked_at = None
                self._talk(True)
                if self.screen_off:
                    self._wake(now, absorb_touch=True)
                return "talk_in_call"
            self._power_down_at = at
            self._power_down_screen_off = self.screen_off
            return None
        if value != 0:
            return None
        down_at = self._power_down_at
        started_off = self._power_down_screen_off
        self._power_down_at = None
        self._power_down_screen_off = None
        if down_at is None:
            return None
        if (at - down_at) >= self.short_press_max_secs:
            return "long_press_ignored"
        if not self.locked and not started_off and (self.talking or self.page_listens):
            if self._talk_started_unlocked:
                self._cancel_unlocked_blank_timer()
            self._stop_talk()
            self._end_talk()
            # Remember this release so a second press within TALK_SECOND_PRESS_SECS
            # restarts Talk cleanly instead of falling through as a lone blanking press.
            self._short_press_ended_at = at
            return "stop_talk"
        self._short_press_ended_at = at
        if not started_off:
            # Press began while awake: even if the kernel persisted device-lock.json and
            # on_lock_changed already started blanking before this release reached kiosk,
            # this same release must never wake the display back up.
            self._blanked_by_lock_at = None
            if self.screen_off:
                return "blank"
            if not self.locked and not self.ringing_in:
                # Row 2429 / 2544: on an unlocked phone, hold blanking for the double-press window so a
                # second press talks (or shows the in-call notice) without locking or flashing black;
                # a single press still locks and blanks at the latest TALK_SECOND_PRESS_SECS (0.35 s) after release.
                self._unlocked_blank_deadline = at + TALK_SECOND_PRESS_SECS
                delay = TALK_SECOND_PRESS_SECS - max(0.0, now - at)
                self._schedule_unlocked_blank(max(0.001, delay))
                return "pending_blank"
            if self.locked and (self.talking or self.page_listens):
                self._stop_talk()
            if self.pin_configured and not self.locked:
                self._lock_pending = True
                self._locked_at = now
                self._lock_paint_confirmed = False
            self._request_blank(now)
            return "blank"
        if (
            self._blanked_by_lock_at is not None
            and (at - self._blanked_by_lock_at) < self.lock_power_wake_cooldown_secs
        ):
            self._blanked_by_lock_at = None
            return "blank"
        self._blanked_by_lock_at = None
        if self.screen_off:
            self._wake(now, absorb_touch=True)
            return "wake"
        return "already_awake"

    def on_unlocked_blank_timeout(self, now):
        if self._unlocked_blank_deadline is None:
            return None
        if now + 1e-6 < self._unlocked_blank_deadline:
            return None
        self._unlocked_blank_deadline = None
        if self.locked or self.screen_off or self.talking or self.ringing_in:
            return None
        if self.pin_configured:
            self._lock_pending = True
            self._locked_at = now
            self._lock_paint_confirmed = False
        self._request_blank(now)
        return "blank"

    def _may_talk(self):
        """During a call the power key keeps its one meaning."""
        return not self.ringing_in and not self.page_call

    def _start_talk(self, now):
        """The second press: the phone listens, with the screen lit. Unlocked phones stay unlocked."""
        self._cancel_unlocked_blank_timer()
        self.talking = True
        self._talk_started_unlocked = not self.locked
        self._saw_page_listens = False
        self._talk(True)
        if self._talk_started_unlocked:
            if self.screen_off:
                self._wake(now, absorb_touch=True)
            return
        if self.screen_off:
            self._wake(now, absorb_touch=True)
        else:
            self._arm_idle(now)

    def on_wake_talk(self, now):
        """Accepted 'Hey phone': light the locked panel the same way a double press does."""
        if not self.locked or not self._may_talk():
            return None
        if self.screen_off:
            self._wake(now, absorb_touch=False)
            return "wake_talk"
        if self.cover_visible and not self._waits_for_page():
            self._hide_cover_now()
            self._arm_idle(now)
        else:
            self._arm_idle(now)
        return "already_awake"

    def on_touch(self, is_down, now):
        if self.screen_off:
            if is_down:
                if self._is_proximity_near():
                    return "pocket_blocked"
                self._wake_touch_active = True
                self._wake_touch_started_at = now
                self._cover_waiting_touch_lift = False
                self._wake(now, absorb_touch=True)
                self._last_touch_reset = now
                return "wake"
            return None
        if not is_down and self._wake_touch_active:
            self._wake_touch_active = False
            self._wake_touch_started_at = None
            if self._cover_waiting_touch_lift:
                self._cover_waiting_touch_lift = False
                if self.cover_visible and not self.screen_off and not self._waits_for_page():
                    if self.locked and self.page_reports and not self.page_lock and not self.page_call:
                        self._go_neutral(now)
                        return "neutral"
                    self._lock_pending = False
                    self._hide_cover_now()
                    self._arm_idle(now)
                    return "hide_cover"
            return None
        if self.cover_visible:
            return None
        if self.locked and not self.in_call:
            if (now - self._last_touch_reset) >= TOUCH_ACTIVITY_COALESCE_SECS:
                self._last_touch_reset = now
                self._arm_idle(now)
                return "reset_idle"
        return None

    def on_proximity_changed(self, near, now):
        """Row 3293: blank a lit locked phone only on a real steady far->near change seen after this wake."""
        near = bool(near)
        if self.screen_off:
            return None
        if self._proximity_last is not None and near == self._proximity_last:
            return None
        had_prev = self._proximity_last is not None
        self._proximity_last = near
        if had_prev:
            cutoff = now - PROXIMITY_FLUTTER_WINDOW_SECS
            self._proximity_changes = [t for t in self._proximity_changes if t >= cutoff]
            self._proximity_changes.append(now)
            if len(self._proximity_changes) >= PROXIMITY_FLUTTER_THRESHOLD:
                self._proximity_suppressed = True
                self._proximity_far_since = None
                return None
        if not near:
            if not self._proximity_suppressed:
                self._proximity_far_since = now
            return None
        far_since = self._proximity_far_since
        self._proximity_far_since = None
        if (
            self._proximity_suppressed
            or far_since is None
            or (now - far_since) < PROXIMITY_MIN_FAR_SECS
        ):
            return None
        if self.locked and not self.in_call and not self.talking and not self.page_listens:
            self._request_blank(now)
            return "pocket_blank"
        return None

    def on_idle_timeout(self, now):
        if self._may_go_dark():
            if self._idle_deadline is not None and now + 1e-6 >= self._idle_deadline:
                self._request_blank(now)
                return "blank"
        return None

    def on_call_ringing(self, ringing_in, now):
        return self.on_call_state(ringing_in, self.call_active, now)

    def on_call_state(self, ringing_in, call_active, now):
        ringing_in = bool(ringing_in)
        call_active = bool(call_active)
        if ringing_in == self.ringing_in and call_active == self.call_active:
            return None
        self.ringing_in = ringing_in
        self.call_active = call_active
        if ringing_in:
            self._cancel_unlocked_blank_timer()
            self._end_talk()
            self._disarm_idle()
            if self.screen_off:
                self._wake(now, absorb_touch=False)
                return "wake_call"
            if self.cover_visible and self.page_reports and self._waits_for_page():
                if self.cover_neutral:
                    self._show_neutral(True)
                else:
                    self._hold_for_page(now)
                return "hold_cover"
            if self.cover_visible:
                self._hide_cover_now()
            return "hold_awake"
        if call_active:
            self._disarm_idle()
            if self.cover_neutral:
                self._show_neutral(False)
            if self.cover_visible and not self.screen_off and self.page_reports and not self._waits_for_page():
                self._release_when_drawn(now)
                return "drawn"
            return "hold_awake"
        if self.cover_neutral:
            self._show_neutral(False)
        if self.cover_visible and not self.screen_off and self.page_reports:
            if not self._waits_for_page():
                self._release_when_drawn(now)
                return "drawn"
            if self.cover_neutral:
                self._cancel_release()
            elif self._cover_release_deadline is None or self.page_call:
                self._hold_for_page(now)
        if self._may_go_dark():
            self._arm_idle(now)
            return "arm_idle"
        return None


def _default_lock_state_path():
    explicit = os.environ.get("CHARIOX_LOCK_STATE_PATH")
    if explicit:
        return Path(explicit)
    home = os.environ.get("CHARIOX_HOME")
    base = Path(home) if home else (Path.home() / ".chariox")
    return base / "state" / "device-lock.json"


def _default_screen_state_path():
    runtime = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}"
    return Path(runtime) / "chariox-kiosk-screen.json"


class UseWatch:
    """Feeds a ScreenUse from the compositor and from the session bus."""

    def __init__(self, Gio, GLib, use):
        self._Gio = Gio
        self._GLib = GLib
        self._use = use
        self._watched = {}
        self._source = None
        self._idle = IdleClient(use.on_active)
        if self._idle.start():
            use.on_active(True)
            self._source = GLib.io_add_watch(
                self._idle.fileno(),
                GLib.IOCondition.IN | GLib.IOCondition.HUP | GLib.IOCondition.ERR,
                self._compositor_says,
            )
        else:
            print("The compositor does not say whether the screen is in use", file=sys.stderr)
        # Chromium asks the session's screen saver to stay away while a page shows a playing video, and says when the
        # video stops.
        self._name = Gio.bus_own_name(
            Gio.BusType.SESSION, SCREEN_SAVER, Gio.BusNameOwnerFlags.NONE, self._serve, None, None
        )

    def close(self):
        if self._source is not None:
            self._GLib.source_remove(self._source)
            self._source = None
        self._idle.close()
        self._Gio.bus_unown_name(self._name)
        for watch in self._watched.values():
            self._Gio.bus_unwatch_name(watch)
        self._watched.clear()

    def _compositor_says(self, _fd, _condition):
        try:
            self._idle.dispatch()
            return True
        except OSError:
            self._source = None
            self._idle.close()
            self._use.on_active(None)
            return False

    def _serve(self, bus, _name):
        interface = self._Gio.DBusNodeInfo.new_for_xml(SCREEN_SAVER_XML).interfaces[0]
        for path in ("/org/freedesktop/ScreenSaver", "/ScreenSaver"):
            bus.register_object(path, interface, self._call, None, None)

    def _call(self, bus, owner, _path, _interface, method, args, invocation):
        if method != "Inhibit":
            self._use.video_ends(owner, args.unpack()[0])
            invocation.return_value(None)
            return
        if owner not in self._watched:
            # A crashed app never says that its video stopped.
            self._watched[owner] = self._Gio.bus_watch_name_on_connection(
                bus, owner, self._Gio.BusNameWatcherFlags.NONE, None, self._owner_gone
            )
        cookie = self._use.video_starts(owner)
        invocation.return_value(self._GLib.Variant("(u)", (cookie,)))

    def _owner_gone(self, _bus, owner):
        self._Gio.bus_unwatch_name(self._watched.pop(owner))
        self._use.owner_gone(owner)


class ScreenGuard:
    """GTK/GLib integration for Rows 1385 & 1387 inside kiosk-start."""

    use = None
    _use_watch = None
    _blanked = False
    _page = None
    _page_source = None
    _unlocked_blank_source = None
    _neutral = None
    _talk_pressed_ms = None
    _last_talk_pressed_ms = 0
    _talk_stop_ms = None
    _last_wake_talk_ms = None

    def __init__(self, *, lock_state_path=None, screen_state_path=None, on_recover_page=None):
        from gi.repository import Gdk, Gio, GLib, Gtk, GtkLayerShell as Layer

        self._Gdk = Gdk
        self._Gio = Gio
        self._GLib = GLib
        self._Gtk = Gtk
        self._Layer = Layer
        self._on_recover_page = on_recover_page

        self.lock_state_path = Path(lock_state_path) if lock_state_path else _default_lock_state_path()
        self.screen_state_path = Path(screen_state_path) if screen_state_path else _default_screen_state_path()
        self.window = self._make_cover()
        self.output_power = OutputPowerClient()
        self._idle_source = None
        self._release_source = None
        self._neutral_recover_source = None
        self._unlocked_blank_source = None
        self._commit_fallback_source = None
        self._commit_idle_source = None
        self._commit_frame_clock = None
        self._commit_after_paint_id = None
        self._awaiting_cover_commit = False
        self._retry_source = None
        self._input_watches = {}
        self._file_monitors = []
        self._modems = None
        self._calls = {}
        self._retry_attempts = 0
        self._proximity = None
        self._pocket_probe_pending = False
        self._touch_contact_down = False
        self._probe_touch_lifted = False

        self.controller = ScreenController(
            show_cover=self._show_cover,
            hide_cover=self._hide_cover,
            set_display_power=self._set_display_power,
            schedule_idle=self._schedule_idle,
            cancel_idle=self._cancel_idle,
            schedule_cover_release=self._schedule_cover_release,
            cancel_cover_release=self._cancel_cover_release,
            show_neutral=self._show_neutral,
            talk=self._talk,
            schedule_unlocked_blank=self._schedule_unlocked_blank,
            cancel_unlocked_blank=self._cancel_unlocked_blank,
            stop_talk=self._stop_talk,
            is_proximity_near=self._is_proximity_near,
            on_locked_lit_changed=self._on_locked_lit_changed,
            recover_page=self._recover_wedged_page,
            schedule_neutral_recover=self._schedule_neutral_recover,
            cancel_neutral_recover=self._cancel_neutral_recover,
        )
        self.use = ScreenUse(self._write_state)
        self._write_state()
        locked, pin_configured = parse_lock_state_file(self.lock_state_path)
        self.controller.set_initial_lock(locked, pin_configured, time.monotonic())
        self._watch_lock_file()
        self._watch_wake_talk_file()
        self._attach_input_devices()
        self._watch_incoming_calls()
        self._use_watch = UseWatch(Gio, GLib, self.use)
        self._page = ToplevelWatcher()
        self._watch_page()

    def set_proximity(self, proximity):
        self._proximity = proximity
        if proximity is not None:
            proximity.set_on_near_changed(
                lambda near: self.controller.on_proximity_changed(near, time.monotonic())
            )
            proximity.set_extra_claim(self.controller.locked and not self.controller.screen_off)

    def _is_proximity_near(self):
        return bool(self._proximity is not None and self._proximity.is_near())

    def _on_locked_lit_changed(self, lit):
        if self._proximity is not None:
            self._proximity.set_extra_claim(lit)

    def _handle_touch(self, is_down):
        now = time.monotonic()
        self._touch_contact_down = bool(is_down)
        if not is_down and self._pocket_probe_pending:
            self._probe_touch_lifted = True
            return
        if is_down and self.controller.screen_off and self._proximity is not None:
            if self._pocket_probe_pending:
                return
            self._pocket_probe_pending = True
            self._probe_touch_lifted = False

            def after_probe(near):
                lifted = self._probe_touch_lifted or not self._touch_contact_down
                self._pocket_probe_pending = False
                self._probe_touch_lifted = False
                if near or not self.controller.screen_off:
                    return
                wake_now = time.monotonic()
                self.controller.on_touch(True, wake_now)
                if lifted:
                    self.controller.on_touch(False, wake_now)

            self._proximity.check_pocket_before_wake(after_probe)
            return
        self.controller.on_touch(is_down, now)

    def _watch_page(self):
        """Follows what the Chariox page says it has drawn (its window title)."""
        GLib = self._GLib
        self._page_source = None
        report = self._page.glass_report()
        fd = self._page.fileno()
        self.controller.on_page_shows(report, time.monotonic())
        self.controller.on_page_listens(self._page.page_listens(), time.monotonic())
        if fd is None:
            self._page_source = GLib.timeout_add_seconds(2, self._watch_page)
        else:
            self._page_source = GLib.io_add_watch(
                fd, GLib.IOCondition.IN | GLib.IOCondition.HUP | GLib.IOCondition.ERR, self._page_says
            )
        return False

    def _page_says(self, fd, condition):
        if condition & (self._GLib.IOCondition.HUP | self._GLib.IOCondition.ERR):
            self._page.close()
        report = self._page.glass_report()
        if self._page.fileno() != fd:
            self._watch_page()
            return False
        self.controller.on_page_shows(report, time.monotonic())
        self.controller.on_page_listens(self._page.page_listens(), time.monotonic())
        return True

    def _write_state(self, blanked=None):
        if blanked is not None:
            self._blanked = blanked
        use = self.use.state() if self.use else None
        write_screen_state_file(
            self.screen_state_path,
            self._blanked,
            pid=os.getpid(),
            use=use,
            talk_pressed_ms=self._talk_pressed_ms,
            talk_stop_ms=self._talk_stop_ms,
        )

    def _talk(self, on):
        if on:
            now_ms = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1_000_000
            self._talk_pressed_ms = max(now_ms, self._last_talk_pressed_ms + 1)
            self._last_talk_pressed_ms = self._talk_pressed_ms
        else:
            self._talk_pressed_ms = None
        self._write_state()

    def _stop_talk(self):
        now_ms = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1_000_000
        if self._talk_stop_ms is not None and now_ms <= self._talk_stop_ms:
            now_ms = self._talk_stop_ms + 1
        self._talk_stop_ms = now_ms
        self._write_state()

    def _wake_talk_path(self):
        return self.screen_state_path.with_name("chariox-kiosk-wake-talk")

    def _sync_wake_talk_file(self, *_):
        try:
            data = json.loads(self._wake_talk_path().read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return
        wake_ms = data.get("wake_talk_ms") if isinstance(data, dict) else None
        if isinstance(wake_ms, int) and wake_ms != self._last_wake_talk_ms:
            self._last_wake_talk_ms = wake_ms
            self.controller.on_wake_talk(time.monotonic())

    def _watch_wake_talk_file(self):
        Gio = self._Gio
        target = self._wake_talk_path()
        try:
            target.parent.mkdir(parents=True, exist_ok=True)
            monitor = Gio.File.new_for_path(str(target.parent)).monitor_directory(
                Gio.FileMonitorFlags.NONE, None
            )
            monitor.connect("changed", self._on_wake_talk_dir_event)
            self._file_monitors.append(monitor)
        except Exception as error:
            print("Cannot watch wake talk directory:", error, file=sys.stderr)

    def _on_wake_talk_dir_event(self, _monitor, file_obj, other_file, _event_type):
        target_name = self._wake_talk_path().name
        names = set()
        if file_obj is not None:
            names.add(file_obj.get_basename())
        if other_file is not None:
            names.add(other_file.get_basename())
        if target_name in names:
            self._sync_wake_talk_file()

    def _make_cover(self):
        Gtk = self._Gtk
        Gdk = self._Gdk
        Layer = self._Layer
        window = Gtk.Window()
        Layer.init_for_window(window)
        Layer.set_layer(window, Layer.Layer.OVERLAY)
        Layer.set_exclusive_zone(window, -1)
        Layer.set_keyboard_mode(window, Layer.KeyboardMode.EXCLUSIVE)
        for edge in (Layer.Edge.TOP, Layer.Edge.BOTTOM, Layer.Edge.LEFT, Layer.Edge.RIGHT):
            Layer.set_anchor(window, edge, True)
        css = Gtk.CssProvider()
        css.load_from_data(b"window { background: #000000; }")
        window.get_style_context().add_provider(css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 2)
        cursor = Gdk.Cursor.new_for_display(window.get_display(), Gdk.CursorType.BLANK_CURSOR)
        window.connect("realize", lambda widget: widget.get_window().set_cursor(cursor))
        window.connect("draw", self._on_cover_draw)
        return window

    def _cancel_cover_commit_wait(self):
        self._awaiting_cover_commit = False
        if self._commit_fallback_source is not None:
            self._GLib.source_remove(self._commit_fallback_source)
            self._commit_fallback_source = None
        if self._commit_idle_source is not None:
            self._GLib.source_remove(self._commit_idle_source)
            self._commit_idle_source = None
        if self._commit_frame_clock is not None and self._commit_after_paint_id is not None:
            try:
                self._commit_frame_clock.disconnect(self._commit_after_paint_id)
            except Exception:
                pass
        self._commit_frame_clock = None
        self._commit_after_paint_id = None

    def set_recover_page(self, callback):
        self._on_recover_page = callback

    def _recover_wedged_page(self):
        if callable(self._on_recover_page):
            self._on_recover_page()

    def _cancel_neutral_recover(self):
        if self._neutral_recover_source is not None:
            self._GLib.source_remove(self._neutral_recover_source)
            self._neutral_recover_source = None

    def _schedule_neutral_recover(self, secs):
        self._cancel_neutral_recover()
        ms = max(1, int(round(secs * 1000)))

        def fire():
            self._neutral_recover_source = None
            self.controller.on_neutral_recover_timeout(time.monotonic())
            return False

        self._neutral_recover_source = self._GLib.timeout_add(ms, fire)

    def _cancel_cover_release(self):
        if self._release_source is not None:
            self._GLib.source_remove(self._release_source)
            self._release_source = None

    def _schedule_cover_release(self, secs):
        self._cancel_cover_release()
        ms = max(1, int(round(secs * 1000)))

        def fire():
            self._release_source = None
            self.controller.on_cover_release_timeout(time.monotonic())
            return False

        self._release_source = self._GLib.timeout_add(ms, fire)

    def _schedule_idle(self, secs):
        self._cancel_idle()
        ms = max(50, int(round(secs * 1000)))

        def fire():
            self._idle_source = None
            self.controller.on_idle_timeout(time.monotonic())
            return False

        self._idle_source = self._GLib.timeout_add(ms, fire)

    def _cancel_idle(self):
        if self._idle_source is not None:
            self._GLib.source_remove(self._idle_source)
            self._idle_source = None

    def _schedule_unlocked_blank(self, secs):
        self._cancel_unlocked_blank()
        ms = max(1, int(round(secs * 1000)))

        def fire():
            self._unlocked_blank_source = None
            self.controller.on_unlocked_blank_timeout(time.monotonic())
            return False

        self._unlocked_blank_source = self._GLib.timeout_add(ms, fire)

    def _cancel_unlocked_blank(self):
        if self._unlocked_blank_source is not None:
            self._GLib.source_remove(self._unlocked_blank_source)
            self._unlocked_blank_source = None

    def _show_neutral(self, ringing):
        """The page does not answer: the clock and the mark instead of black, and that a call is ringing."""
        Gtk = self._Gtk
        if self._neutral is None:
            box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=18, valign=Gtk.Align.CENTER, halign=Gtk.Align.CENTER)
            clock, call = Gtk.Label(), Gtk.Label(label="Incoming call")
            css = Gtk.CssProvider()
            css.load_from_data(b"label { color: #f2f5fa; font: bold 28px Sans; }")
            for label in (clock, call):
                label.get_style_context().add_provider(css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 2)
            for child in (clock, Gtk.Image.new_from_file("/etc/chariox/cx-monogram.png"), call):
                box.add(child)
            self.window.add(box)
            self._neutral = (box, clock, call)
        box, clock, call = self._neutral
        clock.set_text(time.strftime("%H:%M"))
        box.show_all()
        call.set_visible(ringing)

    def _show_cover(self):
        self._cancel_cover_commit_wait()
        if self._neutral is not None:
            self._neutral[0].hide()
        self._awaiting_cover_commit = True
        self.window.show()
        self.window.queue_draw()
        # Safety bound in case no frame clock runs (e.g., headless or disconnected output).
        self._commit_fallback_source = self._GLib.timeout_add(
            COVER_COMMIT_FALLBACK_MS, self._flush_cover_commit
        )

    def _on_cover_draw(self, widget, _cr):
        if not self._awaiting_cover_commit:
            return False
        frame_clock = widget.get_frame_clock() if hasattr(widget, "get_frame_clock") else None
        if frame_clock is not None:
            if self._commit_after_paint_id is None:
                self._commit_frame_clock = frame_clock
                self._commit_after_paint_id = frame_clock.connect(
                    "after-paint", self._on_cover_after_paint
                )
        elif self._commit_idle_source is None:
            self._commit_idle_source = self._GLib.idle_add(self._flush_cover_commit)
        return False

    def _on_cover_after_paint(self, _clock):
        self._flush_cover_commit()

    def _flush_cover_commit(self):
        if not self._awaiting_cover_commit:
            self._cancel_cover_commit_wait()
            return False
        self._cancel_cover_commit_wait()
        display = self.window.get_display()
        if display is not None:
            display.sync()
        self.controller.on_cover_committed(time.monotonic())
        return False

    def _hide_cover(self):
        self._cancel_cover_commit_wait()
        self.window.hide()
        display = self.window.get_display()
        if display is not None:
            display.flush()

    def _set_display_power(self, on):
        if on:
            ok = self.output_power.set_power(True)
            self._write_state(False)
            return ok
        ok = self.output_power.set_power(False)
        self._write_state(bool(ok))
        return ok

    def _sync_lock_file(self, *_):
        locked, pin_configured = parse_lock_state_file(self.lock_state_path)
        self.controller.on_lock_changed(locked, pin_configured, time.monotonic())

    def _watch_lock_file(self):
        Gio = self._Gio
        parent = self.lock_state_path.parent
        try:
            parent.mkdir(parents=True, exist_ok=True)
            dir_monitor = Gio.File.new_for_path(str(parent)).monitor_directory(
                Gio.FileMonitorFlags.NONE, None
            )
            dir_monitor.connect("changed", self._on_lock_dir_event)
            self._file_monitors.append(dir_monitor)
        except Exception as error:
            print("Cannot watch lock state directory:", error, file=sys.stderr)
        try:
            file_monitor = Gio.File.new_for_path(str(self.lock_state_path)).monitor_file(
                Gio.FileMonitorFlags.NONE, None
            )
            file_monitor.connect("changed", self._sync_lock_file)
            self._file_monitors.append(file_monitor)
        except Exception as error:
            print("Cannot watch lock state file:", error, file=sys.stderr)

    def _on_lock_dir_event(self, _monitor, file_obj, other_file, _event_type):
        target_name = self.lock_state_path.name
        names = set()
        if file_obj is not None:
            names.add(file_obj.get_basename())
        if other_file is not None:
            names.add(other_file.get_basename())
        if target_name in names:
            self._sync_lock_file()

    def _attach_input_devices(self):
        GLib = self._GLib
        power_paths, touch_paths = discover_input_devices()
        all_roles = {}
        for path in power_paths:
            all_roles.setdefault(path, set()).add("power")
        for path in touch_paths:
            all_roles.setdefault(path, set()).add("touch")
        missing_any = False
        for path, roles in all_roles.items():
            if path in self._input_watches:
                continue
            try:
                fd = os.open(str(path), os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
            except OSError as err:
                if err.errno in (errno.EACCES, errno.ENOENT):
                    missing_any = True
                continue
            buf = bytearray()
            monotonic = True
            try:
                fcntl.ioctl(fd, EVIOCSCLOCKID, struct.pack("i", time.CLOCK_MONOTONIC))
            except OSError as err:
                monotonic = False
                print(f"Cannot set monotonic clock on {path}: {err}", file=sys.stderr)
            source_id = GLib.io_add_watch(
                fd,
                GLib.IOCondition.IN | GLib.IOCondition.HUP | GLib.IOCondition.ERR,
                self._on_input_ready,
                path,
                roles,
                buf,
                monotonic,
            )
            self._input_watches[path] = (fd, source_id)
        if missing_any or not power_paths:
            self._retry_attempts = min(self._retry_attempts + 1, 4)
            self._schedule_input_reattach()
        else:
            self._retry_attempts = 0

    def _schedule_input_reattach(self, *, reset_attempts=False):
        if reset_attempts:
            self._retry_attempts = 0
        if self._retry_source is not None:
            return
        GLib = self._GLib
        delay = min(15, 2 * (1 << max(0, self._retry_attempts - 1)))

        def retry():
            self._retry_source = None
            self._attach_input_devices()
            return False

        self._retry_source = GLib.timeout_add_seconds(delay, retry)

    def _detach_input(self, path, *, remove_source=True):
        entry = self._input_watches.pop(path, None)
        if entry is None:
            return
        fd, source_id = entry
        if remove_source:
            try:
                self._GLib.source_remove(source_id)
            except Exception:
                pass
        try:
            os.close(fd)
        except OSError:
            pass

    def _on_input_ready(self, fd, condition, path, roles, buf, monotonic=True):
        GLib = self._GLib
        if condition & (GLib.IOCondition.HUP | GLib.IOCondition.ERR):
            self._detach_input(path, remove_source=False)
            self._schedule_input_reattach(reset_attempts=True)
            return False
        try:
            while True:
                chunk = os.read(fd, INPUT_EVENT.size * 32)
                if not chunk:
                    self._detach_input(path, remove_source=False)
                    self._schedule_input_reattach(reset_attempts=True)
                    return False
                buf.extend(chunk)
        except BlockingIOError:
            pass
        except OSError:
            self._detach_input(path, remove_source=False)
            self._schedule_input_reattach(reset_attempts=True)
            return False

        step = INPUT_EVENT.size
        pos = 0
        while pos + step <= len(buf):
            sec, usec, ev_type, code, value = INPUT_EVENT.unpack_from(buf, pos)
            pos += step
            if "power" in roles and ev_type == EV_KEY and code == KEY_POWER:
                event_at = sec + usec / 1_000_000.0 if monotonic else None
                self.controller.on_power_key(value, time.monotonic(), event_at=event_at)
            elif "touch" in roles:
                if ev_type == EV_KEY and code == BTN_TOUCH:
                    self._handle_touch(value != 0)
                elif ev_type == EV_ABS and code == ABS_MT_TRACKING_ID:
                    self._handle_touch(value >= 0)
        if pos:
            del buf[:pos]
        return True

    def _watch_incoming_calls(self):
        Gio = self._Gio
        Gio.DBusObjectManagerClient.new_for_bus(
            Gio.BusType.SYSTEM,
            Gio.DBusObjectManagerClientFlags.DO_NOT_AUTO_START,
            MM,
            "/org/freedesktop/ModemManager1",
            callback=self._modems_ready,
        )

    def _cached(self, proxy, name):
        value = proxy.get_cached_property(name)
        return value.unpack() if value is not None else None

    def _modems_ready(self, _, result):
        Gio = self._Gio
        GLib = self._GLib
        try:
            self._modems = Gio.DBusObjectManagerClient.new_for_bus_finish(result)
        except GLib.Error:
            return
        for sig in ("object-added", "object-removed", "interface-added", "interface-removed"):
            self._modems.connect(sig, self._sync_calls)
        self._modems.connect("interface-proxy-properties-changed", self._modem_changed)
        self._sync_calls()

    def _modem_changed(self, _manager, _obj, interface, _properties, _invalidated):
        if interface.get_interface_name() == VOICE:
            self._sync_calls()

    def _sync_calls(self, *_):
        Gio = self._Gio
        paths = set()
        for modem in self._modems.get_objects():
            voice = modem.get_interface(VOICE)
            if voice:
                paths.update(self._cached(voice, "Calls") or [])
        for path in list(self._calls.keys() - paths):
            del self._calls[path]
        for path in paths - self._calls.keys():
            self._calls[path] = None
            Gio.DBusProxy.new_for_bus(
                Gio.BusType.SYSTEM,
                Gio.DBusProxyFlags.DO_NOT_AUTO_START,
                None,
                MM,
                path,
                MM + ".Call",
                None,
                self._call_ready,
                path,
            )
        self._update_calls()

    def _call_ready(self, _, result, path):
        Gio = self._Gio
        GLib = self._GLib
        try:
            proxy = Gio.DBusProxy.new_for_bus_finish(result)
        except GLib.Error:
            return
        if path in self._calls:
            self._calls[path] = proxy
            proxy.connect("g-properties-changed", self._update_calls)
            self._update_calls()

    def _update_calls(self, *_):
        states = [
            self._cached(proxy, "State")
            for proxy in self._calls.values()
            if proxy
        ]
        ringing = MM_CALL_RINGING_IN in states
        active = any(state in MM_CALL_ACTIVE_STATES for state in states)
        self.controller.on_call_state(ringing, active, time.monotonic())

    def dispose(self):
        self._cancel_idle()
        self._cancel_cover_release()
        self._cancel_unlocked_blank()
        self._cancel_cover_commit_wait()
        if self._retry_source is not None:
            self._GLib.source_remove(self._retry_source)
            self._retry_source = None
        for path in list(self._input_watches):
            self._detach_input(path)
        for monitor in self._file_monitors:
            try:
                monitor.cancel()
            except Exception:
                pass
        self._file_monitors.clear()
        if self.controller.display_off or self.controller.screen_off:
            self.output_power.set_power(True)
        if self._use_watch is not None:
            self._use_watch.close()
        if self._page_source is not None:
            self._GLib.source_remove(self._page_source)
            self._page_source = None
        if self._page is not None:
            self._page.close()
        self.use = None
        self._write_state(False)
        self.output_power.close()
        self.window.destroy()
