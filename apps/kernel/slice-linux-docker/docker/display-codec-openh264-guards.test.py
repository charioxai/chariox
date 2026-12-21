"""Unit guards for install-display-codec.py and kernel-browser-openh264.py."""
import bz2
import ctypes
import hashlib
import importlib.util
import os
import sys
import tempfile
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


codec = load_mod("install_display_codec_guards", "install-display-codec.py")


class DisplayCodecAndOpenH264GuardsTest(unittest.TestCase):
    def make_pin(self, library=b"codec-bytes", url="https://ciscobinary.openh264.org/libopenh264-test.so.bz2"):
        data = bz2.compress(library)
        return data, {
            "compressed_sha256": hashlib.sha256(data).hexdigest(),
            "library_sha256": hashlib.sha256(library).hexdigest(),
            "url": url,
        }

    def test_checked_library_rejects_bad_types_corrupt_bz2_and_bad_pin_hashes(self):
        data, pin = self.make_pin()
        with self.assertRaisesRegex(ValueError, "input invalid"):
            codec.checked_library("not-bytes", pin)
        with self.assertRaisesRegex(ValueError, "input invalid"):
            codec.checked_library(data, ["not-a-dict"])
        with self.assertRaisesRegex(ValueError, "pin hashes invalid"):
            codec.checked_library(data, {**pin, "library_sha256": "XYZ"})
        bad_bz2 = b"not a valid bz2 stream"
        with self.assertRaisesRegex(ValueError, "decompression failed"):
            codec.checked_library(
                bad_bz2,
                {**pin, "compressed_sha256": hashlib.sha256(bad_bz2).hexdigest()},
            )

    def test_url_and_redirect_validation_reject_query_userinfo_port_and_cross_origin(self):
        bad_urls = [
            "http://ciscobinary.openh264.org/libopenh264-a.so.bz2",
            "https://ciscobinary.openh264.org:444/libopenh264-a.so.bz2",
            "https://user@ciscobinary.openh264.org/libopenh264-a.so.bz2",
            "https://ciscobinary.openh264.org/libopenh264-a.so.bz2?x=1",
            "https://ciscobinary.openh264.org/libopenh264-a.so.bz2#frag",
            "https://ciscobinary.openh264.org/libopenh264-../a.so.bz2",
            "https://ciscobinary.openh264.org/libopenh264-a.so.bz2\n",
            "https://evil.example/libopenh264-a.so.bz2",
        ]
        with tempfile.TemporaryDirectory(prefix="brfid-codec-") as tmp:
            root = Path(tmp)
            with mock.patch.object(codec.urllib.request, "build_opener", side_effect=AssertionError("must not fetch")):
                for bad in bad_urls:
                    _, pin = self.make_pin(url=bad)
                    with self.assertRaisesRegex(ValueError, "Cisco HTTPS display codec URL"):
                        codec.install(root, pin)

        handler = codec._CiscoOriginRedirectHandler()
        req = types.SimpleNamespace(full_url="https://ciscobinary.openh264.org/libopenh264-a.so.bz2")
        with self.assertRaisesRegex(ValueError, "Cisco HTTPS display codec URL"):
            handler.redirect_request(req, None, 302, "Found", {}, "https://evil.example/libopenh264-a.so.bz2")

    def test_openh264_guards_params_adapter_path_closed_handle_and_planes(self):
        fake_av = types.SimpleNamespace(
            video=types.SimpleNamespace(
                frame=types.SimpleNamespace(PictureType=types.SimpleNamespace(I=1, P=2))
            )
        )
        with mock.patch.dict(sys.modules, {"av": fake_av}):
            openh264 = load_mod("kernel_browser_openh264_guards", "kernel-browser-openh264.py")

        # Invalid geometry / bool / non-positive bitrate rejected before loading native library.
        for args in [(True, 16, 1000), (15, 16, 1000), (16, 0, 1000), (16, 16, 0), (16, 16, True)]:
            with self.assertRaisesRegex(ValueError, "screen parameters"):
                openh264.NativeOpenH264(*args)

        # Missing or relative adapter path is refused before dlopen.
        for bad_path in ("", "relative/lib.so", " /opt/lib.so"):
            with mock.patch.dict(os.environ, {"CHARIOX_BROWSER_DISPLAY_OPENH264_ADAPTER": bad_path}, clear=False):
                with self.assertRaisesRegex(ValueError, "adapter path required"):
                    openh264.NativeOpenH264(16, 16, 1000)

        closed_handles = []

        class FakeFn:
            def __init__(self, impl):
                self._impl = impl
                self.argtypes = None
                self.restype = None

            def __call__(self, *args):
                return self._impl(*args)

        class FakeLib:
            def __init__(self):
                self.chariox_h264_version = FakeFn(lambda: 20600)
                self.chariox_h264_create = FakeFn(lambda w, h, b: 0x1234)
                self.chariox_h264_close = FakeFn(lambda h: closed_handles.append(h))
                self.chariox_h264_encode = FakeFn(lambda *args: 4)

        fake_lib = FakeLib()
        with mock.patch.dict(os.environ, {"CHARIOX_BROWSER_DISPLAY_OPENH264_ADAPTER": "/opt/chariox/adapter.so"}, clear=False):
            with mock.patch.object(ctypes, "CDLL", return_value=fake_lib):
                enc = openh264.NativeOpenH264(16, 16, 1000)
                bad_planes_frame = types.SimpleNamespace(
                    width=16, height=16, format=types.SimpleNamespace(name="yuv420p"),
                    pts=0, pict_type=2, planes=[types.SimpleNamespace(buffer_ptr=1, line_size=16)],
                )
                with self.assertRaisesRegex(ValueError, "frame planes"):
                    enc.encode(bad_planes_frame)

                bad_pts_frame = types.SimpleNamespace(
                    width=16, height=16, format=types.SimpleNamespace(name="yuv420p"),
                    pts=-1, pict_type=2, planes=[types.SimpleNamespace(buffer_ptr=1, line_size=16)] * 3,
                )
                with self.assertRaisesRegex(ValueError, "frame pts"):
                    enc.encode(bad_pts_frame)

                enc.close()
                enc.close()
                self.assertEqual(closed_handles, [0x1234])

                ok_frame = types.SimpleNamespace(
                    width=16, height=16, format=types.SimpleNamespace(name="yuv420p"),
                    pts=0, pict_type=2, planes=[types.SimpleNamespace(buffer_ptr=1, line_size=16)] * 3,
                )
                with self.assertRaisesRegex(ValueError, "encoder closed"):
                    enc.encode(ok_frame)


if __name__ == "__main__":
    unittest.main()
