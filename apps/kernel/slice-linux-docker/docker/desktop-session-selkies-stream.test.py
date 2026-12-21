import asyncio
import importlib.util
import json
import sys
import types
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).parent


def load_mod(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / filename)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


desktop_session = load_mod("linux_desktop_session_guards", "linux-desktop-session.py")


class DesktopSessionSelkiesStreamGuardsTest(unittest.TestCase):
    def test_valid_pid_and_signal_child_reject_bool_and_non_dict(self):
        self.assertFalse(desktop_session.valid_pid(True))
        self.assertFalse(desktop_session.valid_pid(False))
        self.assertFalse(desktop_session.valid_pid(1))
        self.assertTrue(desktop_session.valid_pid(42))
        with self.assertRaisesRegex(ValueError, "invalid owned child PID"):
            desktop_session.signal_child(None, 15)
        with self.assertRaisesRegex(ValueError, "invalid owned child PID"):
            desktop_session.signal_child({"pid": True}, 15)

    def test_children_handles_missing_proc_file_and_non_integer_tokens(self):
        with mock.patch.object(Path, "read_text", side_effect=OSError("gone")):
            self.assertEqual(desktop_session.children(), [])
        with mock.patch.object(Path, "read_text", return_value="not-a-pid 0"):
            self.assertEqual(desktop_session.children(), [])

    def test_connect_viewer_rejects_malformed_and_non_dict_auth_success(self):
        class FakeMsgType:
            TEXT = 1
            CLOSE = 2
            CLOSED = 3
            ERROR = 4

        fake_aiohttp = types.SimpleNamespace(WSMsgType=FakeMsgType)
        fake_viewers = types.SimpleNamespace(
            PrivateStreamError=type("PrivateStreamError", (RuntimeError,), {}),
            ViewerAccess=object,
        )
        with mock.patch.dict(sys.modules, {"aiohttp": fake_aiohttp, "selkies_viewers": fake_viewers}):
            stream_mod = load_mod("slice_selkies_stream_guards", "slice-selkies-stream.py")

        for payload in ("AUTH_SUCCESS,{broken", "AUTH_SUCCESS,null", "AUTH_SUCCESS,[]"):
            closed = False

            class FakeWs:
                close_code = None

                async def receive(self):
                    return types.SimpleNamespace(type=FakeMsgType.TEXT, data=payload)

                async def close(self):
                    nonlocal closed
                    closed = True

            class FakeClient:
                async def ws_connect(self, *args, **kwargs):
                    return FakeWs()

            access = types.SimpleNamespace(origin="http://127.0.0.1:6080", token="tok")
            with self.assertRaises(fake_viewers.PrivateStreamError):
                asyncio.run(stream_mod.connect_viewer(FakeClient(), access))
            self.assertTrue(closed)


if __name__ == "__main__":
    unittest.main()
