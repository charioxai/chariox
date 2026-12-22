import importlib.util
import os
import unittest
from pathlib import Path
from unittest import mock

SPEC = importlib.util.spec_from_file_location(
    "canonical_display",
    Path(__file__).with_name("canonical-display.py"),
)
canonical_display = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(canonical_display)


class CanonicalDisplayGuardsTest(unittest.TestCase):
    def test_dimensions_rejects_booleans_odd_and_out_of_range(self):
        for bad in [(True, 100), (100, False), (63, 100), (101, 100), (4098, 100)]:
            with self.assertRaises(canonical_display.DisplayError):
                canonical_display.dimensions(*bad)
        self.assertEqual(canonical_display.dimensions(1280, 720), (1280, 720))

    def test_resize_rejects_malformed_cvt_modeline_as_display_error(self):
        def fake_run(*args):
            if args[:2] == ("xrandr", "--query"):
                return "screen0 connected 1280x720+0+0\n"
            if args[0] == "cvt":
                return 'Modeline "1280x720R" 74.5\n'
            raise AssertionError(f"unexpected command: {args}")

        with mock.patch.dict(os.environ, {"CHARIOX_SLICE_DISPLAY_SERVER": "Xorg"}), \
             mock.patch.object(canonical_display, "run", side_effect=fake_run):
            with self.assertRaisesRegex(canonical_display.DisplayError, "timing unavailable"):
                canonical_display.resize(1280, 720)

    def test_apply_vnc_rejects_out_of_range_or_non_integer_port(self):
        for bad_port in ("0", "70000", "not-a-port"):
            with mock.patch.dict(os.environ, {"CHARIOX_SLICE_VNC_PORT": bad_port}), \
                 mock.patch.object(canonical_display, "geometry", return_value=(1280, 720)):
                with self.assertRaisesRegex(canonical_display.DisplayError, "VNC port invalid"):
                    canonical_display.apply_vnc(1280, 720)


if __name__ == "__main__":
    unittest.main()
