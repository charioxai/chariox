"""Minimal Wayland zwlr_foreign_toplevel_manager_v1 client for zero-AT-SPI kiosk startup."""
import errno
import os
import re
import socket
import struct
from urllib.parse import urlsplit

WLR_FOREIGN_TOPLEVEL_MANAGER = "zwlr_foreign_toplevel_manager_v1"

_ERROR_SUBSTRINGS = (
    "chrome-error:",
    "this site can't be reached",
    "this site can\u2019t be reached",
    "privacy error",
    "your connection is not private",
    "is blocked",
    "err_",
    "502 bad gateway",
    "503 service",
    "504 gateway",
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
    cleaned = (title or "").strip()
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


def classify_toplevel_title(title):
    """Return True for a loaded interactive page, False for an error/blocked page, None while loading."""
    cleaned = _normalize_title(title)
    if not cleaned:
        return None
    low = cleaned.lower()
    if low in ("untitled", "about:blank", "new tab", "loading..."):
        return None
    for marker in _ERROR_SUBSTRINGS:
        if marker in low:
            return False
    if _BARE_HOST_OR_URL_RE.match(cleaned):
        return False
    return True


class ToplevelWatcher:
    """Watches phoc's zwlr_foreign_toplevel_manager_v1 without enabling Chromium AT-SPI."""

    def __init__(self, url="", socket_path=None):
        self.url = url
        self._socket_path = socket_path
        self._sock = None
        self._next_id = 2
        self._registry_id = None
        self._manager_id = None
        self._rx = bytearray()
        self._handles = {}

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
            entry["title"] = entry["pending_title"]
            entry["app_id"] = entry["pending_app_id"]
            entry["activated"] = entry["pending_activated"]
            entry["done"] = True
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

    def browser_status(self):
        """Return True when Chromium maps a valid page, False on error/blocked page, None while loading."""
        if not self._drain():
            return None
        candidates = [
            h for h in self._handles.values()
            if h["done"] and is_chromium_app_id(h["app_id"], self.url)
        ]
        if not candidates:
            return None
        candidates.sort(key=lambda h: h["activated"], reverse=True)
        for handle in candidates:
            status = classify_toplevel_title(handle["title"])
            if status is not None:
                return status
        return None
