"""Private Selkies token table. This does not authorize Chariox Room viewers."""

from contextlib import contextmanager
import fcntl
import importlib.util
import json
import os
from pathlib import Path
import secrets
import time
import urllib.request

import psutil


spec = importlib.util.spec_from_file_location("selkies_lifecycle", Path(__file__).with_name("slice-selkies.py"))
lifecycle = importlib.util.module_from_spec(spec)
spec.loader.exec_module(lifecycle)


class PrivateStreamError(RuntimeError):
    """Only fixed, non-payload diagnostics may use this exception."""


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, fp, code, message, headers, new_url):
        return None


@contextmanager
def locked_state(timeout=None):
    directory = lifecycle.state_directory()
    descriptor = os.open(directory / "lifecycle.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    with os.fdopen(descriptor, "w") as lock:
        if timeout is None:
            fcntl.flock(lock, fcntl.LOCK_EX)
        else:
            deadline = time.monotonic() + timeout
            while True:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        raise PrivateStreamError("private streamer lock timed out")
                    time.sleep(min(0.05, remaining))
        yield directory, lifecycle.read_state(directory)


def publish(directory, record):
    raw_viewers = record.get("viewers")
    viewers_map = raw_viewers if isinstance(raw_viewers, dict) else {}
    viewers = {token: owner for token, owner in viewers_map.items()
               if lifecycle.owned_process(owner) is not None}
    record["viewers"] = viewers
    # Persist first so an uncertain HTTP outcome can be reconciled by close or
    # the next stream. Only the exact live streamer generation is mutated.
    lifecycle.write_state(directory, record)
    request = urllib.request.Request(
        lifecycle.endpoint(record) + "/api/tokens", method="POST",
        data=json.dumps({token: {"role": "viewer", "mk_control": False} for token in viewers}).encode(),
        headers={"Authorization": f"Bearer {record['master_token']}", "Content-Type": "application/json"},
    )
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    with opener.open(request, timeout=2) as response:
        if response.status != 200:
            raise PrivateStreamError("private viewer registration failed")


class ViewerAccess:
    def __init__(self):
        self.token = secrets.token_urlsafe(32)
        self.generation = None
        self.origin = None

    def __enter__(self):
        try:
            with locked_state() as (directory, record):
                # A recorded dead generation is a crash, not an explicit stop
                # (which removes the record). Recover only the streamer, on its
                # original display and port. The lock serializes viewer retries.
                if record is not None and lifecycle.owned_process(record) is None:
                    try:
                        lifecycle.start(directory, port=record["port"], display=record["display"])
                    except BaseException:
                        # Failed startup removes its new process record after
                        # cleanup. Preserve crash-recovery intent for Retry,
                        # but never overwrite a still-recorded generation.
                        if lifecycle.read_state(directory) is None:
                            lifecycle.write_state(directory, record)
                        raise
                    record = lifecycle.read_state(directory)
                if lifecycle.owned_process(record) is None or not lifecycle.healthy(record):
                    raise PrivateStreamError("private streamer is not healthy")
                self.generation = lifecycle.process_key(record)
                self.origin = lifecycle.endpoint(record)
                raw_viewers = record.get("viewers")
                viewers_map = raw_viewers if isinstance(raw_viewers, dict) else {}
                viewers = {token: owner for token, owner in viewers_map.items()
                           if lifecycle.owned_process(owner) is not None}
                if len(viewers) >= 8:
                    raise PrivateStreamError("private streamer viewer capacity reached")
                process = psutil.Process()
                viewers[self.token] = lifecycle.process_record(process)
                record["viewers"] = viewers
                publish(directory, record)
            return self
        except BaseException:
            self.close()
            raise

    def close(self):
        generation = self.generation
        if generation is None:
            return
        self.generation = None
        with locked_state() as (directory, record):
            if (record is None or lifecycle.process_key(record) != generation
                    or lifecycle.owned_process(record) is None):
                return
            raw_viewers = record.get("viewers")
            if isinstance(raw_viewers, dict):
                raw_viewers.pop(self.token, None)
            else:
                record["viewers"] = {}
            publish(directory, record)

    def __exit__(self, *_):
        self.close()
