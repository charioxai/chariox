"""MP-08 / MP-09 / MP-10 / MP-11: exercise the settled comparison CLI."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from PIL import Image


class FidelityTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.source = Image.new("RGB", (200, 120), "white")
        self.viewer = self.source.copy()

    def compare(self, *args, slots=None, status=0):
        self.source.save(self.root / "source.png")
        self.viewer.save(self.root / "viewer.png")
        command = [sys.executable, Path(__file__).with_name("browser-canvas-fidelity.py").resolve(),
                   "source.png", "viewer.png", "--diff", "diff.png", *args]
        if slots is not None:
            (self.root / "slots.json").write_text(json.dumps(slots))
            command.extend(["--ad-slots", "slots.json"])
        result = subprocess.run(command, cwd=self.root, capture_output=True, text=True)
        self.assertEqual(result.returncode, status, result.stdout + result.stderr)
        if status == 2:
            return result.stderr
        self.assertTrue((self.root / "diff.png").exists())
        return json.loads(result.stdout)

    def test_different_sizes_are_not_resampled(self):
        self.viewer = self.viewer.resize((100, 60))
        self.assertIn("size", self.compare(status=2))

    def test_ordinary_roi(self):
        self.viewer.paste("black", (0, 0, 100, 120))
        result = self.compare("--roi", "0.5", "0", "0.5", "1")
        self.assertEqual(result["pixels"], 12000)
        self.assertTrue(result["passed"])

    def test_common_interior_only_at_retina(self):
        self.viewer.paste("black", (20, 20, 120, 100))
        slots = {"dpr": 2, "source": {"a": [20, 20, 100, 80]}, "viewer": {"a": [22, 20, 100, 80]}}
        result = self.compare(slots=slots, status=1)
        self.assertEqual(result["masked_pixels"], 90 * 72)
        self.assertAlmostEqual(result["mismatch_fraction"], (8000-6480)/(24000-6480))
        self.assertAlmostEqual(result["raw_mismatch_fraction"], 8000/24000)
        self.assertEqual(result["max_slot_delta_css_px"], 1)

    def test_creative_can_differ(self):
        self.viewer.paste("black", (22, 22, 118, 98))
        boxes = {"a": [20, 20, 100, 80]}
        result = self.compare(slots={"dpr": 1, "source": boxes, "viewer": boxes})
        self.assertEqual(result["mismatch_fraction"], 0)

    def test_identical_pixels_cannot_hide_moved_resized_or_missing_slots(self):
        for viewer in ({"a": [25, 20, 100, 80]}, {"a": [17, 20, 106, 80]}, {}, {"b": [20, 20, 100, 80]}):
            with self.subTest(viewer=viewer):
                result = self.compare(slots={"dpr": 2, "source": {"a": [20, 20, 100, 80]},
                                             "viewer": viewer}, status=1)
                self.assertFalse(result["passed"])
                self.assertEqual(result["mismatch_fraction"], 0)

    def test_threshold_uses_the_largest_channel(self):
        self.viewer.paste((239, 255, 255), (0, 0, 200, 120))
        self.viewer.paste((255, 238, 255), (0, 0, 6, 120))
        result = self.compare()
        self.assertEqual(result["mismatch_fraction"], 0.03)
        self.assertEqual(result["masked_pixels"], 0)

    def test_slot_mask_cannot_cover_another_slots_edges(self):
        boxes = {"a": [0, 0, 100, 100], "b": [15, 15, 40, 40]}
        self.assertIn("overlap", self.compare(slots={"dpr": 1, "source": boxes,
                                                     "viewer": boxes}, status=2))

    def test_invalid_slot_cannot_hide_pixels(self):
        for box in ([1, 2, -3, 4], [1, 2, 3.5, 4], [1, 2, 3], [0, 0, 201, 120]):
            with self.subTest(box=box):
                self.assertIn("rectangle", self.compare(slots={"dpr": 1, "source": {"a": box},
                                                               "viewer": {}}, status=2))


if __name__ == "__main__":
    unittest.main()
