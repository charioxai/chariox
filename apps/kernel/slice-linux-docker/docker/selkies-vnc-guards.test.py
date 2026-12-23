import importlib.util
import socket
import struct
import sys
import tempfile
import threading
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


if "psutil" not in sys.modules:
    try:
        import psutil  # noqa: F401
    except ModuleNotFoundError:
        class _FakePsutil(types.ModuleType):
            STATUS_ZOMBIE = "zombie"
            class NoSuchProcess(Exception): pass
            class AccessDenied(Exception): pass
            class Process:
                def __init__(self, pid=None):
                    self.pid = pid or 0
        sys.modules["psutil"] = _FakePsutil("psutil")

slice_selkies = load_mod("slice_selkies_guards", "slice-selkies.py")
selkies_viewers = load_mod("selkies_viewers_guards", "selkies_viewers.py")
canonical_vnc = load_mod("canonical_vnc_guards", "canonical_vnc.py")


class SelkiesVncGuardsTest(unittest.TestCase):
    def test_read_state_handles_corrupt_non_dict_and_symlink(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "process.json").write_text("{broken json")
            self.assertIsNone(slice_selkies.read_state(root))
            (root / "process.json").write_text("[1, 2, 3]")
            self.assertIsNone(slice_selkies.read_state(root))
            target = root / "real.json"
            target.write_text('{"pid": 99}')
            (root / "process.json").unlink()
            (root / "process.json").symlink_to(target)
            with self.assertRaises(OSError):
                slice_selkies.read_state(root)

    def test_owned_process_and_endpoint_reject_bool_and_invalid_ports(self):
        self.assertIsNone(slice_selkies.owned_process(None))
        self.assertIsNone(slice_selkies.owned_process(["bad"]))
        self.assertIsNone(slice_selkies.owned_process({"pid": True}))
        self.assertIsNone(slice_selkies.owned_process({"pid": 1}))
        for bad in ({"port": True}, {"port": 0}, {"port": 70000}, {"port": "6080"}, None):
            with self.assertRaisesRegex(ValueError, "invalid display port"):
                slice_selkies.endpoint(bad)
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(ValueError, "invalid display port"):
                slice_selkies.start(Path(tmp), port=True)

    def test_vnc_geometry_rejects_non_byte_aligned_bpp_and_zero_dimensions(self):
        for width, height, bpp, expected in [
            (0, 720, 32, "invalid private framebuffer geometry"),
            (1280, 720, 15, "unsupported private framebuffer pixel format"),
        ]:
            srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            srv.bind(("127.0.0.1", 0))
            srv.listen(1)
            port = srv.getsockname()[1]

            def serve(s=srv, w=width, h=height, bits=bpp):
                conn, _ = s.accept()
                try:
                    conn.sendall(b"RFB 003.008\n")
                    conn.recv(12)
                    conn.sendall(b"\x01\x01")
                    conn.recv(1)
                    conn.sendall(b"\x00\x00\x00\x00")
                    conn.recv(1)
                    init = struct.pack(">HHB15xI", w, h, bits, 0)
                    conn.sendall(init)
                finally:
                    conn.close()
                    s.close()

            t = threading.Thread(target=serve, daemon=True)
            t.start()
            with self.assertRaisesRegex(canonical_vnc.VncGeometryError, expected):
                canonical_vnc.VncGeometry(port, lambda: 5.0)
            t.join(timeout=2)


if __name__ == "__main__":
    unittest.main()
