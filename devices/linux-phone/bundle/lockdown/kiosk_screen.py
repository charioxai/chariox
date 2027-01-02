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

from kiosk_own_picture import OwnPicture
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
COVER_COMMIT_FALLBACK_MS = 120
LOCK_COVER_MIN_LOCK_AGE_SECS = 3.5
LOCK_COVER_WAKE_PAINT_SECS = 1.0
# Row 1617: how long the glass may stay black for a page that has not drawn the lock or call screen yet.
NEUTRAL_AFTER_SECS = 1.0
# How long a hung page stays on the neutral picture (with no active call) before kiosk-start restarts Chromium.
PAGE_HANG_RESTART_SECS = 2.0
# A page started 10 s before the lock needed 5.2 s to draw its lock screen on the phone.
DARK_WITHOUT_LOCK_SCREEN_SECS = 8.0
# From the page's word that a frame is out until the compositor has it on the glass.
GLASS_SETTLE_SECS = 0.05
LOCK_POWER_WAKE_COOLDOWN_SECS = 0.25
# A second press of the power key within this time after the first one was let go asks the phone to listen.
TALK_SECOND_PRESS_SECS = 0.35
TOUCH_ACTIVITY_COALESCE_SECS = 0.25

MM = "org.freedesktop.ModemManager1"
VOICE = MM + ".Modem.Voice"
# MMCallState: DIALING=1, RINGING_OUT=2, RINGING_IN=3, ACTIVE=4, HELD=5, WAITING=6.
# Wake on incoming ringing call; keep lit while ringing or while any call is active so
# Hang up and Mute stay reachable on the lock screen (proximity still darkens at the ear).
MM_CALL_RINGING_IN = 3
MM_CALL_ACTIVE_STATES = frozenset({1, 2, 4, 5, 6})

# Datagram sockets in the session's runtime directory (docs/DEVICE_SERVICE_V1.md, section 7).
# Here the kernel says that the page has drawn a call's ringing screen, and who is calling. The window title would say the
# first 200 ms later: Chromium holds every change of a title back that long.
KIOSK_SOCKET_NAME = "chariox-kiosk-screen.sock"
# There the kernel hears which button of this program's own picture was pressed.
PRESS_SOCKET_NAME = "chariox-kiosk-press.sock"
# The device pack's ring program listens here for the call whose Answer button is visible.
RING_SOCKET_NAME = "chariox-ring.sock"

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
        ring_screen_shown=lambda call: None,
        idle_secs=LOCK_IDLE_OFF_SECS,
        short_press_max_secs=SHORT_PRESS_MAX_SECS,
        wake_absorb_secs=WAKE_ABSORB_SECS,
        lock_cover_min_age_secs=LOCK_COVER_MIN_LOCK_AGE_SECS,
        lock_cover_wake_paint_secs=LOCK_COVER_WAKE_PAINT_SECS,
        lock_power_wake_cooldown_secs=LOCK_POWER_WAKE_COOLDOWN_SECS,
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
        self._ring_screen_shown = ring_screen_shown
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
        # The ringing call whose screen the page has drawn, and the one a person can see.
        self.ring_drawn = None
        # The call that rings on the neutral picture, with its buttons.
        self._neutral_ring = None
        self._ring_on_glass = None
        self._panel_lit = True
        # The page still said "lock screen" when the phone was unlocked: it has yet to draw the unlocked screen.
        self._page_lock_is_old = False
        self._page_call_is_old = False
        self.cover_neutral = False
        # Monotonic timestamp when the page failed to draw within NEUTRAL_AFTER_SECS; None while healthy.
        self.page_hung_since = None
        self._last_call_ended_at = 0.0
        # The page's lock screen is lit. While the display is off the page draws it black, and a page that hangs leaves it so.
        self.page_lit = False
        # The cover has waited for the page: only a lit page takes its place now.
        self._cover_held = False
        # The kernel says that a ringing call waits for the person: the page has a call screen to draw.
        self.call_waits = False
        # The neutral picture took a call over from a page that had last said this; None without such a call.
        self._neutral_call_after = None
        self._uncovered_for_call = False
        self._pending_power_off = False
        # Until when this lock may keep the display on for the page's lock screen.
        self._dark_by = None
        self._lock_pending = False
        self._locked_at = None
        self._lock_paint_confirmed = False
        self._power_down_at = None
        self._power_down_screen_off = None
        self._short_press_ended_at = None
        self._blanked_by_lock_at = None
        self._idle_deadline = None
        self._cover_release_deadline = None
        self._unlocked_blank_deadline = None
        self._absorb_until = 0.0
        self._last_touch_reset = -1e9

    @property
    def in_call(self):
        return self.ringing_in or self.call_active

    @property
    def _call_drawn(self):
        return bool((self.page_call and not self._page_call_is_old) or self.ring_drawn)

    def _waits_for_page(self):
        """Whether what lies under the cover may still be the unlocked screen, or a page that has not drawn the call."""
        if not self.locked and self.cover_neutral:
            return self.in_call and not self._call_drawn
        if not self.locked:
            return self._lock_pending and not self.ringing_in
        if not self.page_reports:
            return not self._lock_paint_confirmed and not self.ringing_in
        if self.ring_drawn:
            return False
        if self._neutral_call_after is not None:
            # Answered on the neutral picture: that one can end it, the page has not even noticed the call.
            return True
        if self.page_call:
            if not self.in_call:
                return True
            if not self._page_call_is_old:
                return False
        # Only a ringing call needs its own screen. A running one may be on the lock screen or behind it.
        if self.ringing_in or not self._lock_paint_confirmed:
            return True
        return self._cover_held and not self.page_lit

    def _note_ring_screen(self):
        """Tells the ring program once for each call that its Answer button is visible: lit, on the page or on the neutral picture."""
        if not (self.ringing_in and self._panel_lit) or self.screen_off:
            call = None
        elif self.cover_visible:
            call = self._neutral_ring if self.cover_neutral else None
        else:
            call = self.ring_drawn
        if call and call != self._ring_on_glass:
            self._ring_screen_shown(call)
        self._ring_on_glass = call

    def _hold_for_page(self, now):
        """Keeps the cover up until the page reports; a page that stays silent leaves a neutral picture, not black."""
        self._cover_held = True
        self._cover_release_deadline = now + NEUTRAL_AFTER_SECS
        self._schedule_cover_release(NEUTRAL_AFTER_SECS)

    def _go_neutral(self, now):
        self.cover_neutral = True
        if self.page_hung_since is None:
            self.page_hung_since = now
        if self.in_call:
            self._neutral_call_after = (self.page_lock, self.page_call)
        self._show_neutral(self.ringing_in)
        self._arm_idle(now)

    def needs_page_restart(self, now, after_secs=PAGE_HANG_RESTART_SECS):
        """True once the page has hung past NEUTRAL_AFTER_SECS, no call is active, and after_secs have passed since both the hang and the last call ending."""
        if self.page_hung_since is None or self.in_call:
            return False
        return (now - max(self.page_hung_since, self._last_call_ended_at)) >= after_secs

    def _release_when_drawn(self, now):
        """The page has drawn what belongs on the glass. It is read again with every window event: that postpones nothing."""
        remaining = max(GLASS_SETTLE_SECS, self._absorb_until - now)
        if self._cover_release_deadline is not None and self._cover_release_deadline <= now + remaining:
            return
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

    def _power_off_behind_cover(self, now):
        """The display goes off once the lock screen is on the glass under the cover: in the dark a page cannot draw it, and
        the unlocked screen would be the first picture at the next wake."""
        if self.page_reports and self._waits_for_page():
            if self._dark_by is None:
                self._dark_by = now + DARK_WITHOUT_LOCK_SCREEN_SECS
            if now < self._dark_by:
                self._cover_release_deadline = self._dark_by
                self._schedule_cover_release(self._dark_by - now)
                return "wait_for_lock_screen"
        self._cancel_release()
        self._complete_power_off(now)
        return "display_off"

    def _complete_power_off(self, now):
        self._pending_power_off = False
        if not self.display_off:
            if self._set_display_power(False) is False:
                self._wake(now, absorb_touch=False)
                return
            self.display_off = True

    def _uncover(self, now):
        """Nothing of the unlocked screen is left on the glass. A lock screen that is still black gets as long to light up
        as a covered page gets to answer; then the clock covers it. A call that runs on the own picture stays there on an
        open phone: the page under it has not drawn it, and nobody could end it."""
        if not self.locked and self.in_call and self._neutral_call_after is not None and not self._call_drawn:
            self._cover_with_own_picture(now)
            return "neutral"
        self._hide_cover_now()
        self._arm_idle(now)
        if self.locked and self.page_reports and not self.page_lit:
            self._cover_release_deadline = now + NEUTRAL_AFTER_SECS
            self._schedule_cover_release(NEUTRAL_AFTER_SECS)
        self._expect_call_screen(now)
        return "hide_cover"

    def _expect_call_screen(self, now, *, reset=True):
        """A call rings on a lit page, locked or not: the page gets as long to draw it as under a cover, whatever ran before."""
        if not (self.ringing_in and self.call_waits and self.page_reports) or self.cover_visible:
            return
        if not self._call_drawn:
            if not reset and self._cover_release_deadline is not None:
                return
            self._cover_release_deadline = now + NEUTRAL_AFTER_SECS
            self._schedule_cover_release(NEUTRAL_AFTER_SECS)

    def _cover_silent_page(self, now):
        """The page has had its time on the glass: it is still black, or a call waits that it has not drawn."""
        if self.screen_off or not self.page_reports or self._call_drawn:
            return None
        if not (self.ringing_in and self.call_waits) and (self.page_lit or not self.locked):
            return None
        self._cover_with_own_picture(now)
        return "neutral"

    def _cover_with_own_picture(self, now):
        self._cover_held = True
        if not self.cover_visible:
            self.cover_visible = True
            self.cover_committed = False
            self._show_cover()
        self._go_neutral(now)

    def _hide_cover_now(self):
        self._cancel_release()
        self._cover_held = False
        if self.cover_visible:
            self.cover_visible = False
            self.cover_committed = False
            self.cover_neutral = False
            self._neutral_ring = None
            self._hide_cover()
            self._note_ring_screen()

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
        self.screen_off = True
        self._cover_held = False
        self._uncovered_for_call = False
        if self.cover_neutral:
            self.cover_neutral = False
            self._neutral_ring = None
            self.cover_committed = False
            self._pending_power_off = True
            self._show_cover()
            return
        self._pending_power_off = True
        if self.cover_visible and self.cover_committed:
            self._power_off_behind_cover(now)
            return
        if not self.cover_visible:
            self.cover_visible = True
            self.cover_committed = False
            self._show_cover()

    def on_cover_committed(self, now):
        if not self.cover_visible:
            return None
        self.cover_committed = True
        if self._pending_power_off and self.screen_off:
            return self._power_off_behind_cover(now)
        return "committed"

    def _wake(self, now, *, absorb_touch):
        self.screen_off = False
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
            self._panel_lit = self._set_display_power(True) is not False

        if not hold_cover:
            self._uncover(now)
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
        if self._cover_release_deadline is None:
            return None
        if now + 1e-6 < self._cover_release_deadline:
            return None
        self._cover_release_deadline = None
        if not self.cover_visible:
            return self._cover_silent_page(now)
        if self.screen_off:
            if not self._pending_power_off:
                return None
            self._complete_power_off(now)
            return "display_off"
        if self.locked and self.page_reports:
            if self.page_call and not self.in_call:
                self._go_neutral(now)
                return "neutral"
            if self.page_lock:
                self._lock_paint_confirmed = True
            if self._waits_for_page():
                self._go_neutral(now)
                return "neutral"
            self._uncovered_for_call = not self._lock_paint_confirmed
        elif self.locked:
            self._lock_paint_confirmed = True
        self._lock_pending = False
        return self._uncover(now)

    def on_lock_screen_painted(self, now):
        if not (self.locked or self._lock_pending):
            return None
        self._lock_paint_confirmed = True
        self._lock_pending = False
        if self.screen_off or not self.cover_visible:
            return "confirmed"
        remaining = max(0.0, self._absorb_until - now)
        if remaining <= 1e-6:
            return self._uncover(now)
        self._cover_release_deadline = now + remaining
        self._schedule_cover_release(remaining)
        return "reschedule_absorb"

    def on_page_shows(self, report, now):
        """The page's own word on what it has drawn: (lock screen, call screen), or None while no page reports."""
        reported = self.page_reports
        prev = (self.page_lock, self.page_call)
        self.page_reports = report is not None
        self.page_lock, self.page_call = report or (False, False)
        if report is not None and (not reported or (self.page_lock, self.page_call) != prev):
            self.page_hung_since = None
        if self._neutral_call_after != (self.page_lock, self.page_call):
            self._neutral_call_after = None
        self._page_lock_is_old = self._page_lock_is_old and self.page_lock
        self._page_call_is_old = self._page_call_is_old and self.page_call
        if self.page_call:
            self._end_talk()
        if not self.locked:
            if self.cover_neutral and not self._waits_for_page():
                self._release_when_drawn(now)
                return "drawn"
            self._expect_call_screen(now, reset=False)
            return None
        if self.page_lock and not self._page_lock_is_old:
            self._lock_paint_confirmed = True
        if self.screen_off:
            return self._power_off_behind_cover(now) if self._pending_power_off and self.cover_committed else None
        if not self.cover_visible:
            if self._uncovered_for_call and self.page_reports and self._waits_for_page():
                # The call screen went before the lock screen was drawn: the unlocked screen would show.
                self._uncovered_for_call = False
                self.cover_visible = True
                self.cover_committed = False
                self._show_cover()
                self._hold_for_page(now)
                return "cover_again"
            self._expect_call_screen(now, reset=False)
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

    def on_page_lit(self, lit, now):
        """The page's word that its lock screen is lit, not the black one of a display that is off."""
        if lit == self.page_lit:
            return
        self.page_lit = lit
        if lit:
            self.page_hung_since = None
        if lit and self._cover_held and self.locked and not self.screen_off and not self._waits_for_page():
            self._release_when_drawn(now)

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

    def on_ring_screen_drawn(self, call, now):
        """`call` rings and the page has drawn its screen, with the Answer button; None once no such call rings."""
        if call == self.ring_drawn:
            return None
        self.ring_drawn = call
        if call:
            self.page_hung_since = None
            self._page_call_is_old = False
        elif self.ringing_in and self.call_waits:
            self._page_call_is_old = self.page_call
        self._note_ring_screen()
        if not self.cover_visible and not self.screen_off:
            if not call:
                self._expect_call_screen(now)
            return None
        if not (self.locked or self.cover_neutral) or not self.cover_visible or self.screen_off:
            return None
        if call:
            self._release_when_drawn(now)
            return "drawn"
        if self.page_reports and self._waits_for_page() and not self.cover_neutral:
            self._hold_for_page(now)
            return "hold_cover"
        return None

    def set_initial_lock(self, locked, pin_configured, now):
        self.locked = bool(locked)
        self.pin_configured = bool(pin_configured)
        self._lock_pending = False
        self._locked_at = now if self.locked else None
        self._lock_paint_confirmed = False
        if self.locked and not self.screen_off and not self.in_call:
            self._arm_idle(now)

    def on_lock_changed(self, locked, pin_configured, now):
        prev_locked = self.locked
        was_pending = self._lock_pending
        self.locked = bool(locked)
        self.pin_configured = bool(pin_configured)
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
            self._dark_by = None
            self._locked_at = None
            self._lock_paint_confirmed = False
            self._blanked_by_lock_at = None
            self._uncovered_for_call = False
            self._page_lock_is_old = self.page_lock
            self._disarm_idle()
            self._cancel_release()
            if self.screen_off:
                self._wake(now, absorb_touch=False)
            else:
                self._uncover(now)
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
                self._dark_by = None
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
            self._dark_by = None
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
                self._wake(now, absorb_touch=True)
                self._last_touch_reset = now
                return "wake"
            return None
        if self.cover_visible:
            return None
        if self.locked and not self.in_call:
            if (now - self._last_touch_reset) >= TOUCH_ACTIVITY_COALESCE_SECS:
                self._last_touch_reset = now
                self._arm_idle(now)
                return "reset_idle"
        return None

    def on_idle_timeout(self, now):
        if self._may_go_dark():
            if self._idle_deadline is not None and now + 1e-6 >= self._idle_deadline:
                self._request_blank(now)
                return "blank"
        return None

    def on_neutral_ring_screen(self, call):
        """The neutral picture shows this call with its buttons, or None when it shows something else."""
        self._neutral_ring = call
        self._note_ring_screen()

    def on_call_waits(self, waits, now):
        """The kernel's word that a ringing call waits for the person."""
        if waits == self.call_waits:
            return
        self.call_waits = waits
        if waits and self.page_call and not self.ring_drawn:
            self._page_call_is_old = True
        self._expect_call_screen(now)

    def on_call_ringing(self, ringing_in, now):
        return self.on_call_state(ringing_in, self.call_active, now)

    def on_call_state(self, ringing_in, call_active, now):
        ringing_in = bool(ringing_in)
        call_active = bool(call_active)
        if ringing_in == self.ringing_in and call_active == self.call_active:
            return None
        was_in_call = self.in_call
        self.ringing_in = ringing_in
        self.call_active = call_active
        if not self.in_call:
            if was_in_call:
                self._last_call_ended_at = now
            self._neutral_call_after = None
        if not ringing_in and self._neutral_call_after is None:
            self._page_call_is_old = False
        self._note_ring_screen()
        if ringing_in:
            if was_in_call and self.page_call and not self.ring_drawn:
                self._page_call_is_old = True
            self._cancel_unlocked_blank_timer()
            self._end_talk()
            self._disarm_idle()
            if self.screen_off:
                self._wake(now, absorb_touch=False)
                return "wake_call"
            if self.cover_visible and self.page_reports and self._waits_for_page():
                if self.cover_neutral:
                    self._neutral_call_after = (self.page_lock, self.page_call)
                    self._show_neutral(True)
                else:
                    self._hold_for_page(now)
                return "hold_cover"
            if self.cover_visible:
                self._hide_cover_now()
            self._expect_call_screen(now)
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
            if not self.locked or (self.page_reports and not self._waits_for_page()):
                # The lit lock screen or the open phone lies under the call: no clock of our own in between.
                return self._uncover(now)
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


def _runtime_dir():
    return Path(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}")


def _default_screen_state_path():
    return _runtime_dir() / "chariox-kiosk-screen.json"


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
    _kiosk_socket = None
    _kiosk_source = None
    _own_picture = None
    # The kernel's last word on the calls, and whether the page wore a dark look when it last said so.
    _told_calls = ()
    _dark = False
    _talk_pressed_ms = None
    _last_talk_pressed_ms = 0
    _talk_stop_ms = None
    _last_wake_talk_ms = None
    _ringing_calls = frozenset()
    # The last call whose ringing screen the page has drawn, also when the kernel saw the call before this program did.
    _drawn_call = None

    def __init__(self, *, lock_state_path=None, screen_state_path=None, status_height=0, page_scale=1.0):
        from gi.repository import Gdk, Gio, GLib, Gtk, GtkLayerShell as Layer

        self._Gdk = Gdk
        self._Gio = Gio
        self._GLib = GLib
        self._Gtk = Gtk
        self._Layer = Layer

        self.lock_state_path = Path(lock_state_path) if lock_state_path else _default_lock_state_path()
        self.screen_state_path = Path(screen_state_path) if screen_state_path else _default_screen_state_path()
        self.ring_socket_path = _runtime_dir() / RING_SOCKET_NAME
        self.press_socket_path = _runtime_dir() / PRESS_SOCKET_NAME
        self.window = self._make_cover()
        self._own_picture = OwnPicture(self.window, self._press, status_height=status_height, page_scale=page_scale)
        self.output_power = OutputPowerClient()
        self._idle_source = None
        self._release_source = None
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
            ring_screen_shown=self._ring_screen_shown,
        )
        self.use = ScreenUse(self._write_state)
        self._write_state()
        locked, pin_configured = parse_lock_state_file(self.lock_state_path)
        self.controller.set_initial_lock(locked, pin_configured, time.monotonic())
        self._watch_lock_file()
        self._watch_wake_talk_file()
        self._attach_input_devices()
        self._watch_incoming_calls()
        self._listen_to_kernel(_runtime_dir() / KIOSK_SOCKET_NAME)
        self._use_watch = UseWatch(Gio, GLib, self.use)
        self._page = ToplevelWatcher()
        self._watch_page()

    def _watch_page(self):
        """Follows what the Chariox page says it has drawn (its window title)."""
        GLib = self._GLib
        self._page_source = None
        report = self._page.glass_report()
        fd = self._page.fileno()
        self.controller.on_page_lit(self._page.page_lit(), time.monotonic())
        self.controller.on_page_shows(report, time.monotonic())
        self.controller.on_page_listens(self._page.page_listens(), time.monotonic())
        self._note_look()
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
        self.controller.on_page_lit(self._page.page_lit(), time.monotonic())
        self.controller.on_page_shows(report, time.monotonic())
        self.controller.on_page_listens(self._page.page_listens(), time.monotonic())
        self._note_look()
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
        # Black on the glass, but not opaque by its own word: under a layer that calls itself opaque phoc lets no maximized
        # window draw, and the page could never draw the lock or call screen that this cover waits for.
        css.load_from_data(b"window { background: rgba(0, 0, 0, 0.999); }")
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
        """The page does not answer: the call, or the clock, instead of black."""
        # The modem's word on the call comes first here: the kernel's may still name a call that has ended.
        if ringing or self.controller.call_active:
            call = next((call for call in self._told_calls if ringing == (call["answered_at_ms"] is None)), None)
            if call is None and ringing and self._own_picture.rings:
                # Kernel answered the call before ModemManager D-Bus caught up: show the answered call directly.
                answered = next((c for c in self._told_calls if c["answered_at_ms"] is not None), None)
                if answered is not None:
                    call = answered
                    ringing = False
        else:
            call = None
        if (
            call is None
            and (ringing or self.controller.call_active)
            and getattr(self._own_picture, "shows_call", self._own_picture.rings)
        ):
            # ModemManager and kernel momentarily disagreed on Answer or Hang up; keep the current call picture instead of flashing the clock.
            return
        self._own_picture.show(ringing=ringing, call=call, dark=self._dark)
        self.controller.on_neutral_ring_screen(call["modem_call"] if self._own_picture.rings else None)

    def _note_look(self):
        dark = self._page.page_dark()
        if dark is not None:
            self._dark = dark

    def _press(self, action, call_id):
        return self._tell_kernel({action: call_id})

    def _tell_kernel(self, word):
        """Never waits. Returns whether a kernel listens."""
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM | socket.SOCK_NONBLOCK) as kernel:
            try:
                kernel.sendto(json.dumps(word).encode(), str(self.press_socket_path))
            except OSError as error:
                print("The kernel could not be told:", error, file=sys.stderr)
                return False
        return True

    def _show_cover(self):
        self._cancel_cover_commit_wait()
        self._own_picture.hide()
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
        self._own_picture.hide()
        display = self.window.get_display()
        if display is not None:
            display.flush()

    def _ring_screen_shown(self, call):
        """Tells the ring program which call has its Answer button on the glass. Never waits; without it nothing happens."""
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM | socket.SOCK_NONBLOCK) as ring_program:
            try:
                ring_program.sendto(call.encode(), str(self.ring_socket_path))
            except FileNotFoundError:
                pass  # this device has no ring program
            except OSError as error:
                print("The ring program was not told that the call is visible:", error, file=sys.stderr)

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
                    self.controller.on_touch(value != 0, time.monotonic())
                elif ev_type == EV_ABS and code == ABS_MT_TRACKING_ID:
                    self.controller.on_touch(value >= 0, time.monotonic())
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
        states = {
            path.rsplit("/", 1)[1]: self._cached(proxy, "State")
            for path, proxy in self._calls.items()
            if proxy
        }
        before = self._ringing_calls
        self._ringing_calls = {call for call, state in states.items() if state == MM_CALL_RINGING_IN}
        if self._drawn_call in before - self._ringing_calls:
            self._drawn_call = None  # ModemManager counts its calls from 0 again after a restart
            self._update_ring_screen()
        active = any(state in MM_CALL_ACTIVE_STATES for state in states.values())
        self.controller.on_call_state(bool(self._ringing_calls), active, time.monotonic())
        self._update_ring_screen()

    def _update_ring_screen(self):
        drawn = self._drawn_call if self._drawn_call in self._ringing_calls else None
        self.controller.on_ring_screen_drawn(drawn, time.monotonic())

    def _listen_to_kernel(self, path):
        self._kiosk_socket = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM | socket.SOCK_NONBLOCK)
        try:
            path.unlink(missing_ok=True)
            self._kiosk_socket.bind(str(path))
            path.chmod(0o600)
        except OSError as error:
            print("The kernel cannot say who calls, nor when the call's screen is drawn; the window title says that later:", error, file=sys.stderr)
            self._kiosk_socket.close()
            self._kiosk_socket = None
            return
        self._kiosk_source = self._GLib.io_add_watch(self._kiosk_socket.fileno(), self._GLib.IOCondition.IN, self._kernel_says)
        if self.press_socket_path.exists():
            self._tell_kernel("started")

    def _kernel_says(self, _fd, _condition):
        try:
            word = json.loads(self._kiosk_socket.recv(65536))
        except BlockingIOError:
            return True
        if "drawn" in word:
            self._drawn_call = word["drawn"]
            self._update_ring_screen()
        else:
            self._told_calls = word["calls"]
            if self._drawn_call is not None and not any(
                call.get("modem_call") == self._drawn_call and call.get("answered_at_ms") is None
                for call in self._told_calls
            ):
                self._drawn_call = None
                self._update_ring_screen()
            self.controller.on_call_waits(any(call["card"] for call in self._told_calls), time.monotonic())
            if self.controller.cover_neutral:
                self._show_neutral(self.controller.ringing_in)
        return True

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
        if self._kiosk_source is not None:
            self._GLib.source_remove(self._kiosk_source)
            self._kiosk_source = None
        if self._kiosk_socket is not None:
            path = self._kiosk_socket.getsockname()
            self._kiosk_socket.close()
            self._kiosk_socket = None
            Path(path).unlink(missing_ok=True)
        self.use = None
        self._write_state(False)
        self.output_power.close()
        self.window.destroy()
