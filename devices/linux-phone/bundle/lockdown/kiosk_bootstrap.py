# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Loopback-first kiosk bootstrap target resolution and readiness probe."""
import http.client
import json
import os
import sys
import threading
from pathlib import Path
from urllib.parse import parse_qs, quote, urlsplit

DEFAULT_LOOPBACK_HOST = "127.0.0.1"
DEFAULT_LOOPBACK_PORT = 43118
DEFAULT_LOOPBACK_PATH = "/v1/kiosk/bootstrap"
DEFAULT_LOOPBACK_URL = f"http://{DEFAULT_LOOPBACK_HOST}:{DEFAULT_LOOPBACK_PORT}{DEFAULT_LOOPBACK_PATH}"

# Bounded short timeout and cooldown aligned with Cloud kiosk-loopback-bootstrap.ts.
DEFAULT_LOOPBACK_PROBE_TIMEOUT_SECS = 1.2
DEFAULT_LOOPBACK_COOLDOWN_SECS = 30.0

LOOPBACK_HOSTS = frozenset({"127.0.0.1", "localhost", "::1"})
_READY_STATUSES = frozenset({200, 204, 405})
_MAX_PRESENCE_BYTES = 65_536


def parse_loopback_bootstrap_url(raw):
    """Validate and normalize an on-device loopback HTTP(S) bootstrap URL.

    Rejects non-loopback hosts, embedded credentials, non-HTTP(S) schemes,
    control characters, and invalid ports.
    """
    if not isinstance(raw, str):
        return None
    trimmed = raw.strip()
    if not trimmed or any(ord(ch) <= 0x20 or ord(ch) == 0x7F for ch in trimmed):
        return None
    try:
        parsed = urlsplit(trimmed)
        port = parsed.port
    except ValueError:
        return None
    scheme = parsed.scheme.lower()
    if scheme not in ("http", "https"):
        return None
    if parsed.username is not None or parsed.password is not None:
        return None
    host = (parsed.hostname or "").lower()
    if host not in LOOPBACK_HOSTS:
        return None
    if port is not None and not (1 <= port <= 65535):
        return None
    fmt_host = f"[{host}]" if ":" in host else host
    netloc = f"{fmt_host}:{port}" if port is not None else fmt_host
    path = parsed.path
    if path in ("", "/") and not parsed.query:
        path = DEFAULT_LOOPBACK_PATH
    elif not path:
        path = "/"
    query = f"?{parsed.query}" if parsed.query else ""
    return f"{scheme}://{netloc}{path}{query}"


def _read_presence_json(path):
    try:
        raw = Path(path).read_bytes()[: _MAX_PRESENCE_BYTES + 1]
    except OSError:
        return None
    if not raw or len(raw) > _MAX_PRESENCE_BYTES:
        return None
    try:
        data = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    return data if isinstance(data, dict) else None


def read_active_kernel_record(home_dir):
    """Return (machine_id, parsed_json_or_None) only when exactly one active kernel file exists."""
    active_dir = Path(home_dir) / ".chariox/kernels/active"
    try:
        matches = sorted(p for p in active_dir.glob("kernel-*.json") if p.is_file())
    except OSError:
        return None
    if len(matches) != 1:
        return None
    path = matches[0]
    return path.stem, _read_presence_json(path)


def bootstrap_url_from_record(record):
    """Derive (loopback_url, is_explicit) from a LocalKernelPresenceRecord dict."""
    if isinstance(record, dict):
        explicit = record.get("kiosk_bootstrap_url")
        if explicit is not None:
            parsed = parse_loopback_bootstrap_url(explicit)
            if parsed is not None:
                return parsed, parsed != DEFAULT_LOOPBACK_URL
        host = record.get("host")
        port = record.get("port")
        if isinstance(host, str) and isinstance(port, int) and not isinstance(port, bool) and 1 <= port <= 65535:
            fmt_host = f"[{host}]" if ":" in host and not host.startswith("[") else host
            parsed = parse_loopback_bootstrap_url(f"http://{fmt_host}:{port}{DEFAULT_LOOPBACK_PATH}")
            if parsed is not None:
                return parsed, parsed != DEFAULT_LOOPBACK_URL
    return DEFAULT_LOOPBACK_URL, False


def local_bootstrap_query_param(base_url, presence_path=None, env_override=None):
    """Return '&local_bootstrap=...' when an explicit/non-default loopback URL is needed, else ''."""
    try:
        existing_qs = parse_qs(urlsplit(base_url).query, keep_blank_values=True)
    except ValueError:
        existing_qs = {}
    if "local_bootstrap" in existing_qs:
        return ""
    if env_override:
        parsed = parse_loopback_bootstrap_url(env_override)
        if parsed is None:
            return ""
        return f"&local_bootstrap={quote(parsed, safe='')}"
    if presence_path:
        record = _read_presence_json(presence_path)
        url, is_explicit = bootstrap_url_from_record(record)
        if is_explicit:
            return f"&local_bootstrap={quote(url, safe='')}"
    return ""


def resolve_loopback_target(url, home_dir=None, *, env_override=None):
    """Resolve (machine_id, loopback_bootstrap_url) for a phone kiosk URL, or None.

    Requires both kiosk=1 and machine=<self>. Refuses invalid or non-loopback overrides.
    """
    try:
        parsed = urlsplit(url)
        qs = parse_qs(parsed.query, keep_blank_values=True)
    except ValueError:
        return None
    if qs.get("kiosk") != ["1"]:
        return None
    machine = (qs.get("machine") or [""])[0].strip()
    if not machine:
        return None
    if "local_bootstrap" in qs:
        raw_param = (qs.get("local_bootstrap") or [""])[0]
        valid = parse_loopback_bootstrap_url(raw_param)
        return (machine, valid) if valid else None
    if env_override:
        valid = parse_loopback_bootstrap_url(env_override)
        return (machine, valid) if valid else None
    if home_dir:
        active = read_active_kernel_record(home_dir)
        if active is not None and active[0] == machine:
            url_from_rec, _ = bootstrap_url_from_record(active[1])
            return machine, url_from_rec
    return machine, DEFAULT_LOOPBACK_URL


def probe_loopback_readiness(bootstrap_url, machine, *, timeout_secs=DEFAULT_LOOPBACK_PROBE_TIMEOUT_SECS):
    """Perform one bounded direct-loopback HTTP(S) readiness check without proxies or credentials."""
    valid = parse_loopback_bootstrap_url(bootstrap_url)
    if valid is None or not machine:
        return False
    parsed = urlsplit(valid)
    host = parsed.hostname
    port = parsed.port or (443 if parsed.scheme == "https" else 80)
    target_path = parsed.path or "/"
    if parsed.query:
        target_path = f"{target_path}?{parsed.query}"
    timeout = max(0.05, float(timeout_secs))
    conn_cls = http.client.HTTPSConnection if parsed.scheme == "https" else http.client.HTTPConnection
    conn = conn_cls(host, port, timeout=timeout)
    try:
        conn.request(
            "OPTIONS",
            target_path,
            headers={
                "Host": parsed.netloc,
                "Accept": "application/json",
                "X-Chariox-Kiosk-Machine": str(machine),
                "Connection": "close",
            },
        )
        resp = conn.getresponse()
        resp.read(0)
        return resp.status in _READY_STATUSES
    except (OSError, http.client.HTTPException):
        return False
    finally:
        conn.close()


class LoopbackBootstrapCoordinator:
    """Non-blocking loopback readiness probe with bounded cooldown for kiosk-start."""

    def __init__(
        self,
        target,
        *,
        timeout_secs=DEFAULT_LOOPBACK_PROBE_TIMEOUT_SECS,
        cooldown_secs=DEFAULT_LOOPBACK_COOLDOWN_SECS,
        probe_fn=probe_loopback_readiness,
    ):
        self.target = target
        self._timeout_secs = max(0.05, float(timeout_secs))
        self._cooldown_secs = max(0.0, float(cooldown_secs))
        self._probe_fn = probe_fn
        self._lock = threading.Lock()
        self._state = "idle"  # idle | running | ready | failed
        self._cooldown_until = 0.0
        self._generation = 0

    def poll_ready(self, now):
        """Return True if loopback is ready, False to fall back to Cloud, None while probing."""
        if self.target is None:
            return False
        machine, bootstrap_url = self.target
        with self._lock:
            if self._state == "ready":
                self._state = "idle"
                return True
            if self._state == "failed":
                self._state = "idle"
                self._cooldown_until = now + self._cooldown_secs
                return False
            if self._state == "running":
                return None
            if now < self._cooldown_until:
                return False
            self._state = "running"
            generation = self._generation

        def _worker():
            ok = False
            try:
                ok = bool(self._probe_fn(bootstrap_url, machine, timeout_secs=self._timeout_secs))
            except Exception:
                ok = False
            with self._lock:
                if self._generation == generation and self._state == "running":
                    self._state = "ready" if ok else "failed"

        threading.Thread(target=_worker, name="kiosk-loopback-probe", daemon=True).start()
        return None

    def note_browser_launch_failed(self, now):
        """Back off loopback launch attempts when Chromium could not load from local cache/network."""
        with self._lock:
            self._generation += 1
            self._state = "idle"
            self._cooldown_until = now + self._cooldown_secs

    def reset(self):
        """Clear cooldown after manual Retry or Wi-Fi change."""
        with self._lock:
            self._generation += 1
            self._state = "idle"
            self._cooldown_until = 0.0


def _cli(argv):
    if len(argv) >= 2 and argv[0] == "validate":
        valid = parse_loopback_bootstrap_url(argv[1])
        if valid is None:
            print("must be a loopback http(s):// URL without credentials", file=sys.stderr)
            return 2
        print(valid)
        return 0
    if len(argv) >= 2 and argv[0] == "validate-app-url":
        try:
            qs = parse_qs(urlsplit(argv[1]).query, keep_blank_values=True)
        except ValueError:
            print("invalid app URL", file=sys.stderr)
            return 2
        if "local_bootstrap" in qs:
            for value in qs["local_bootstrap"]:
                if parse_loopback_bootstrap_url(value) is None:
                    print("local_bootstrap query parameter must be a loopback http(s):// URL", file=sys.stderr)
                    return 2
        return 0
    if len(argv) >= 3 and argv[0] == "query-param":
        base_url = argv[1]
        presence_path = argv[2] or None
        env_override = argv[3] if len(argv) >= 4 else os.environ.get("CHARIOX_KIOSK_LOCAL_BOOTSTRAP")
        sys.stdout.write(local_bootstrap_query_param(base_url, presence_path, env_override))
        return 0
    print("usage: kiosk_bootstrap.py validate URL | validate-app-url URL | query-param BASE_URL PRESENCE_PATH [OVERRIDE]", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(_cli(sys.argv[1:]))
