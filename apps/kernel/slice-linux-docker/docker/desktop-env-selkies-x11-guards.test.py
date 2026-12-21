"""Unit guards for room-desktop-environment.py, selkies-capture.py, and native-x11.py."""
import importlib.util
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

ROOT = Path(__file__).parent


def load_mod(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / filename)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


desktop_env = load_mod("room_desktop_env_guards", "room-desktop-environment.py")
selkies_capture = load_mod("selkies_capture_guards", "selkies-capture.py")
native_x11 = load_mod("native_x11_guards", "native-x11.py")


class DesktopEnvSelkiesX11GuardsTest(unittest.IsolatedAsyncioTestCase):
    def test_desktop_environment_rejects_relative_root_hardlink_invalid_utf8_and_dbus_separators(self):
        with tempfile.TemporaryDirectory(prefix="brfid-desktop-env-") as tmp:
            root = Path(tmp)
            runtime = root / "runtime"
            runtime.mkdir(mode=0o700)
            addr = runtime / "desktop-session-address"

            # Relative CHARIOX_SLICE_PRIVATE_ROOT is refused.
            with patch.dict(os.environ, {"CHARIOX_SLICE_PRIVATE_ROOT": "relative/root"}, clear=False):
                with self.assertRaisesRegex(ValueError, "private desktop binding"):
                    desktop_env.desktop_environment()

            # Real dbus-run-session format (`unix:path=...,guid=<32 hex>`) is accepted.
            real_dbus = "unix:path=/tmp/dbus-AbCdEf1234,guid=0123456789abcdef0123456789abcdef"
            addr.write_text(real_dbus)
            addr.chmod(0o600)
            with patch.dict(os.environ, {"CHARIOX_SLICE_PRIVATE_ROOT": str(root)}, clear=False):
                env = desktop_env.desktop_environment()
                self.assertEqual(env["DBUS_SESSION_BUS_ADDRESS"], real_dbus)

            # DBus multi-address separators, invalid/unknown params, DEL, and invalid UTF-8 are refused.
            for payload in (
                b"unix:abstract=ok;tcp:host=evil",
                b"unix:path=/tmp/ok,guid=not-32-hex",
                b"unix:path=/tmp/ok,unknown=1",
                b"unix:path=/tmp/ok,abstract=/tmp/other",
                b"unix:abstract=bad\x7fbus",
                b"\xff\xfe",
            ):
                addr.write_bytes(payload)
                addr.chmod(0o600)
                with patch.dict(os.environ, {"CHARIOX_SLICE_PRIVATE_ROOT": str(root)}, clear=False):
                    with self.assertRaisesRegex(ValueError, "invalid desktop binding"):
                        desktop_env.desktop_environment()

            # Hardlinked address file (st_nlink > 1) is refused.
            addr.write_text("unix:abstract=valid-bus")
            addr.chmod(0o600)
            os.link(addr, root / "hardlink-copy")
            with patch.dict(os.environ, {"CHARIOX_SLICE_PRIVATE_ROOT": str(root)}, clear=False):
                with self.assertRaisesRegex(ValueError, "private desktop binding"):
                    desktop_env.desktop_environment()

    async def test_retain_primary_for_viewers_is_idempotent_and_guards_non_dict_captures(self):
        class Server:
            async def _reconfigure_displays_locked(self):
                self.original_calls += 1

            def _active_primary_consumers(self):
                return {"viewer"}

            async def _stop_capture_for_display(self, display_id):
                self.stopped.append(display_id)

        selkies_capture.retain_primary_for_viewers(Server)
        first_fn = Server._reconfigure_displays_locked
        selkies_capture.retain_primary_for_viewers(Server)
        self.assertIs(Server._reconfigure_displays_locked, first_fn)

        srv = Server()
        srv.display_clients = {}
        srv.capture_instances = None
        srv.original_calls = 0
        srv.stopped = []
        await srv._reconfigure_displays_locked()
        self.assertEqual(srv.original_calls, 1)

    def test_native_x11_rejects_missing_display_package(self):
        with patch.dict(os.environ, {"CHARIOX_OWNED_VIRTUAL_DISPLAY": "1"}, clear=False):
            with self.assertRaisesRegex(ValueError, "invalid X11 display module"):
                native_x11.open_display(SimpleNamespace(__package__=None))
            with self.assertRaisesRegex(ValueError, "invalid X11 display module"):
                native_x11.open_display(SimpleNamespace(__package__=""))


if __name__ == "__main__":
    unittest.main()
