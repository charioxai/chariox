# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Minimal Wayland zwlr_foreign_toplevel_manager_v1 client for zero-AT-SPI kiosk startup."""
import errno
import os
import re
import socket
import struct
import time
from urllib.parse import urlsplit

WLR_FOREIGN_TOPLEVEL_MANAGER = "zwlr_foreign_toplevel_manager_v1"

# Seconds a bare host/URL title may remain before it is treated as a stuck error/blocked page
# instead of an in-flight slow navigation or OAuth redirect.
BARE_URL_ERROR_GRACE_SECS = 5.0

# Row 1617 / 1626: invisible marks in the Chariox page's title (packages/ui-shell glass-mark.ts).
# The first says that the page reports at all; lock and call say which full-screen surface is drawn;
# alive toggles periodically while the page's main thread and frame loop are running.
GLASS_REPORT_MARK = "\u2061"
GLASS_LOCK_MARK = "\u2062"
GLASS_CALL_MARK = "\u2063"
GLASS_ALIVE_MARK = "\u2064"
_INVISIBLE_MARKS_RE = re.compile(r"[\u2060-\u2064]+")

# Row 1626: reopen a page that hangs for good after a good start, without closing a slow page or one showing a call.
PAGE_HANG_SECS = 25.0
PAGE_ERROR_REOPEN_SECS = 8.0
PAGE_MISSING_WINDOW_SECS = 10.0

_ERROR_SUBSTRINGS = (
    "chrome-error:",
    "could not start",
    "this site can't be reached",
    "this site can\u2019t be reached",
    "can't reach this page",
    "privacy error",
    "your connection is not private",
    "invalid ssl certificate",
    "is blocked",
    "err_",
    "aw, snap",
    "error response",
    "401 unauthorized",
    "403 forbidden",
    "404 not found",
    "500 internal server error",
    "502 bad gateway",
    "bad gateway",
    "503 service",
    "service unavailable",
    "504 gateway",
    "gateway time-out",
    "gateway timeout",
    "web server is down",
    "connection timed out",
    "520:",
    "521:",
    "522:",
    "523:",
    "524:",
    "525:",
    "526:",
    "cloudflare",
)
_BARE_HOST_OR_URL_RE = re.compile(r"^(?:https?://)?[a-z0-9-]+(?:\.[a-z0-9-]+)+(?::\d+)?(?:/\S*)?$", re.IGNORECASE)


def _wl_string(text):
    raw = text.encode("utf-8") + b"\x00"
    pad = (-len(raw)) % 4
    return struct.pack("=I", len(raw)) + raw + (b"\x00" * pad)


def _wl_unpack_string(buf, offset):
    if offset + 4 > len(buf):
        return "", offset
    slen = struct.unpack_from("=I", buf, offset)[0]
    start = offset + 4
    end = start + slen
    if slen == 0 or end > len(buf):
        return "", len(buf)
    text = buf[start:end - 1].decode("utf-8", errors="replace")
    padded = (slen + 3) & ~3
    return text, start + padded


def _wl_message(obj_id, opcode, payload=b""):
    size = 8 + len(payload)
    return struct.pack("=II", obj_id, (size << 16) | opcode) + payload


def _normalize_title(title):
    cleaned = _INVISIBLE_MARKS_RE.sub("", title or "").strip()
    for suffix in (" - Chromium", " - Google Chrome"):
        if cleaned.endswith(suffix):
            cleaned = cleaned[:-len(suffix)].strip()
    return cleaned


def is_chromium_app_id(app_id, url=""):
    low = (app_id or "").strip().lower()
    if not low:
        return False
    if "chrom" in low:
        return True
    host = (urlsplit(url).hostname or "").lower()
    return bool(host and host in low)


def is_bare_host_or_url_title(title):
    cleaned = _normalize_title(title)
    return bool(cleaned and _BARE_HOST_OR_URL_RE.match(cleaned))


def classify_toplevel_title(title):
    """Return True for a loaded interactive page, False for an explicit error page, None while loading."""
    cleaned = _normalize_title(title)
    if not cleaned:
        return None
    low = cleaned.lower()
    if low in ("untitled", "about:blank", "new tab", "loading..."):
        return None
    for marker in _ERROR_SUBSTRINGS:
        if marker in low:
            return False
    # Bare host/URL titles appear transiently during slow initial navigation or OAuth redirects
    # before Chromium parses <title>; treat them as loading until settled or timed out.
    if _BARE_HOST_OR_URL_RE.match(cleaned):
        return None
    return True


class ToplevelWatcher:
    """Watches phoc's zwlr_foreign_toplevel_manager_v1 without enabling Chromium AT-SPI."""

    def __init__(self, url="", socket_path=None, *, bare_url_grace_secs=BARE_URL_ERROR_GRACE_SECS, clock=time.monotonic):
        self.url = url
        self._socket_path = socket_path
        self._bare_url_grace_secs = bare_url_grace_secs
        self._clock = clock
        self._sock = None
        self._next_id = 2
        self._registry_id = None
        self._manager_id = None
        self._rx = bytearray()
        self._handles = {}
        self._title_seq = 0

    def _alloc_id(self):
        oid = self._next_id
        self._next_id += 1
        return oid

    def _resolve_socket_path(self):
        if self._socket_path:
            return str(self._socket_path)
        runtime_dir = os.environ.get("XDG_RUNTIME_DIR", "")
        display = os.environ.get("WAYLAND_DISPLAY", "")
        if not runtime_dir or not display:
            return None
        return display if os.path.isabs(display) else os.path.join(runtime_dir, display)

    def close(self):
        if self._sock is not None:
            try:
                self._sock.close()
            except OSError:
                pass
            self._sock = None
        self._next_id = 2
        self._registry_id = None
        self._manager_id = None
        self._rx.clear()
        self._handles.clear()

    def _send(self, data):
        self._sock.sendall(data)

    def _ensure_connected(self):
        if self._sock is not None and self._manager_id is not None:
            return True
        self.close()
        path = self._resolve_socket_path()
        if not path or not os.path.exists(path):
            return False
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(2.0)
        try:
            sock.connect(path)
            self._sock = sock
            self._registry_id = self._alloc_id()
            self._send(_wl_message(1, 1, struct.pack("=I", self._registry_id)))
            cb_id = self._alloc_id()
            self._send(_wl_message(1, 0, struct.pack("=I", cb_id)))
            mgr_global = None

            def on_init_event(obj_id, opcode, payload):
                nonlocal mgr_global
                if obj_id == self._registry_id and opcode == 0 and len(payload) >= 8:
                    name = struct.unpack_from("=I", payload, 0)[0]
                    iface, pos = _wl_unpack_string(payload, 4)
                    if pos + 4 <= len(payload):
                        ver = struct.unpack_from("=I", payload, pos)[0]
                        if iface == WLR_FOREIGN_TOPLEVEL_MANAGER:
                            mgr_global = (name, ver)

            self._pump_until_callback(cb_id, on_init_event)
            if not mgr_global:
                self.close()
                return False
            mgr_id = self._alloc_id()
            self._send(_wl_message(
                self._registry_id,
                0,
                struct.pack("=I", mgr_global[0])
                + _wl_string(WLR_FOREIGN_TOPLEVEL_MANAGER)
                + struct.pack("=II", min(mgr_global[1], 3), mgr_id),
            ))
            self._manager_id = mgr_id
            cb2 = self._alloc_id()
            self._send(_wl_message(1, 0, struct.pack("=I", cb2)))
            self._pump_until_callback(cb2, self._handle_event)
            self._sock.setblocking(False)
            return True
        except OSError:
            self.close()
            return False

    def _pump_until_callback(self, cb_id, handler):
        while True:
            while len(self._rx) >= 8:
                obj_id, size_op = struct.unpack_from("=II", self._rx, 0)
                size = size_op >> 16
                opcode = size_op & 0xFFFF
                if size < 8:
                    raise OSError("Malformed Wayland message header")
                if len(self._rx) < size:
                    break
                payload = bytes(self._rx[8:size])
                del self._rx[:size]
                if obj_id == cb_id and opcode == 0:
                    return
                if obj_id == 1 and opcode == 0:
                    raise OSError("Wayland display error event")
                handler(obj_id, opcode, payload)
            chunk = self._sock.recv(4096)
            if not chunk:
                raise OSError("Wayland socket closed")
            self._rx.extend(chunk)

    def _handle_event(self, obj_id, opcode, payload):
        if obj_id == self._manager_id and opcode == 0 and len(payload) >= 4:
            handle_id = struct.unpack_from("=I", payload, 0)[0]
            self._handles[handle_id] = {
                "pending_title": "",
                "pending_app_id": "",
                "pending_activated": False,
                "title": "",
                "app_id": "",
                "activated": False,
                "done": False,
                "bare_title": None,
                "bare_since": None,
            }
            return
        entry = self._handles.get(obj_id)
        if entry is None:
            return
        if opcode == 0:  # title
            entry["pending_title"], _ = _wl_unpack_string(payload, 0)
        elif opcode == 1:  # app_id
            entry["pending_app_id"], _ = _wl_unpack_string(payload, 0)
        elif opcode == 4 and len(payload) >= 4:  # state
            arr_len = struct.unpack_from("=I", payload, 0)[0]
            states = []
            for pos in range(4, min(4 + arr_len, len(payload) - 3), 4):
                states.append(struct.unpack_from("=I", payload, pos)[0])
            entry["pending_activated"] = 2 in states
        elif opcode == 5:  # done
            if entry["pending_title"] != entry["title"]:
                self._title_seq += 1
            entry["title"] = entry["pending_title"]
            entry["app_id"] = entry["pending_app_id"]
            entry["activated"] = entry["pending_activated"]
            entry["done"] = True
            if is_bare_host_or_url_title(entry["title"]):
                norm = _normalize_title(entry["title"])
                if entry["bare_title"] != norm:
                    entry["bare_title"] = norm
                    entry["bare_since"] = self._clock()
            else:
                entry["bare_title"] = None
                entry["bare_since"] = None
        elif opcode == 6:  # closed
            self._handles.pop(obj_id, None)

    def _drain(self):
        if not self._ensure_connected():
            return False
        try:
            while True:
                chunk = self._sock.recv(4096)
                if not chunk:
                    self.close()
                    return False
                self._rx.extend(chunk)
        except BlockingIOError:
            pass
        except OSError as err:
            if err.errno not in (errno.EAGAIN, errno.EWOULDBLOCK):
                self.close()
                return False
        while len(self._rx) >= 8:
            obj_id, size_op = struct.unpack_from("=II", self._rx, 0)
            size = size_op >> 16
            opcode = size_op & 0xFFFF
            if size < 8:
                self.close()
                return False
            if len(self._rx) < size:
                break
            payload = bytes(self._rx[8:size])
            del self._rx[:size]
            if obj_id == 1 and opcode == 0:
                self.close()
                return False
            self._handle_event(obj_id, opcode, payload)
        return True

    def fileno(self):
        """The compositor socket to wait on, or None while the compositor cannot be reached."""
        return self._sock.fileno() if self._ensure_connected() else None

    def glass_report(self):
        """What the Chariox page says it has drawn, as (lock screen, call screen), or None while no page reports."""
        if not self._drain():
            return None
        titles = [h["title"] for h in self._handles.values() if h["done"] and GLASS_REPORT_MARK in h["title"]]
        if not titles:
            return None
        return any(GLASS_LOCK_MARK in t for t in titles), any(GLASS_CALL_MARK in t for t in titles)

    def page_snapshot(self):
        """Current Chromium toplevel health snapshot for post-start hang/error monitoring (Row 1626)."""
        if not self._drain():
            return {
                "connected": False,
                "has_window": False,
                "status": None,
                "reports": False,
                "page_call": False,
                "alive_mark": False,
                "title_seq": self._title_seq,
            }
        candidates = [
            h for h in self._handles.values()
            if h["done"] and is_chromium_app_id(h["app_id"], self.url)
        ]
        candidates.sort(key=lambda h: h["activated"], reverse=True)
        now = self._clock()
        status = None
        for handle in candidates:
            classified = classify_toplevel_title(handle["title"])
            if classified is not None:
                status = classified
                break
            if handle["bare_since"] is not None and (now - handle["bare_since"]) >= self._bare_url_grace_secs:
                status = False
                break
        titles = [h["title"] for h in candidates]
        return {
            "connected": True,
            "has_window": bool(candidates),
            "status": status,
            "reports": any(GLASS_REPORT_MARK in t for t in titles),
            "page_call": any(GLASS_CALL_MARK in t for t in titles),
            "alive_mark": any(GLASS_ALIVE_MARK in t for t in titles),
            "title_seq": self._title_seq,
        }

    def browser_status(self):
        """Return True when Chromium maps a valid page, False on error/stuck page, None while loading."""
        return self.page_snapshot()["status"]


class PageHangWatch:
    """Post-start liveness watchdog for the phone kiosk browser (Row 1626).

    Reopens a browser whose page hangs for good, crashes to an error page, or loses its window,
    while never closing a slow page, a sleeping display, a third-party sign-in page, or a page showing/in a call.
    """

    def __init__(
        self,
        *,
        hang_secs=PAGE_HANG_SECS,
        error_reopen_secs=PAGE_ERROR_REOPEN_SECS,
        missing_window_secs=PAGE_MISSING_WINDOW_SECS,
    ):
        self.hang_secs = float(hang_secs)
        self.error_reopen_secs = float(error_reopen_secs)
        self.missing_window_secs = float(missing_window_secs)
        self._last_seq = None
        self._last_alive_at = None
        self._neutral_since = None
        self._error_since = None
        self._missing_since = None

    def check(self, snapshot, *, screen_off=False, cover_neutral=False, call_active=False, now=None):
        """Return a short reason string when the browser should be reopened, or None while healthy/protected."""
        if now is None:
            now = time.monotonic()
        seq = snapshot.get("title_seq", 0)
        if snapshot.get("page_call") or call_active:
            self._error_since = None
            self._missing_since = None
            self._neutral_since = None
            self._last_seq = seq
            self._last_alive_at = now
            return None
        if not snapshot.get("connected") or screen_off:
            self._neutral_since = None
            if not snapshot.get("connected"):
                self._error_since = None
                self._missing_since = None
            self._last_seq = seq
            self._last_alive_at = now
            return None
        if not snapshot.get("has_window"):
            self._error_since = None
            self._neutral_since = None
            self._last_seq = None
            self._last_alive_at = None
            if self._missing_since is None:
                self._missing_since = now
            if (now - self._missing_since) >= self.missing_window_secs:
                return "window_missing"
            return None
        self._missing_since = None
        if snapshot.get("status") is False:
            self._neutral_since = None
            self._last_seq = None
            self._last_alive_at = None
            if self._error_since is None:
                self._error_since = now
            if (now - self._error_since) >= self.error_reopen_secs:
                return "error_page"
            return None
        self._error_since = None
        if snapshot.get("reports"):
            if self._last_seq is None or seq != self._last_seq:
                self._last_seq = seq
                self._last_alive_at = now
        else:
            self._last_seq = seq
            self._last_alive_at = now
        if cover_neutral:
            if self._neutral_since is None:
                self._neutral_since = now
            if (now - self._neutral_since) >= self.hang_secs:
                return "cover_neutral_stuck"
        else:
            self._neutral_since = None
        if snapshot.get("reports") and self._last_alive_at is not None:
            if (now - self._last_alive_at) >= self.hang_secs:
                return "page_hung"
        return None
