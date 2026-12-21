"""Unit guards for kernel-browser-xshm.py config, crop-offset, and control-line parsing."""
import ast
import json
import unittest
from pathlib import Path

SOURCE_PATH = Path(__file__).with_name("kernel-browser-xshm.py")


def load_helpers():
    source_text = SOURCE_PATH.read_text()
    tree = ast.parse(source_text)
    wanted = {"validate_start_config", "validate_viewport_offset", "parse_control_line"}
    nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in wanted]
    assert len(nodes) == len(wanted), f"expected {wanted}, got {[n.name for n in nodes]}"
    ctx = {"json": json}
    exec(compile(ast.Module(body=nodes, type_ignores=[]), str(SOURCE_PATH), "exec"), ctx)
    return ctx, source_text


class KernelBrowserXshmGuardsTest(unittest.TestCase):
    def test_validate_start_config_rejects_non_dict_and_bool_fields(self):
        ctx, _ = load_helpers()
        validate = ctx["validate_start_config"]
        for bad in (
            None,
            [],
            {"pid": True, "width": 1280, "height": 720},
            {"pid": 1, "width": 1280, "height": 720},
            {"pid": 42, "width": True, "height": 720},
            {"pid": 42, "width": 1280, "height": "720"},
        ):
            with self.assertRaisesRegex(ValueError, "admission"):
                validate(bad)
        self.assertEqual(validate({"pid": 42, "width": 1280, "height": 720, "desktop": "yes"}), (42, 1280, 720, False))
        self.assertEqual(validate({"pid": 42, "width": 1280, "height": 720, "desktop": True}), (42, 1280, 720, True))

    def test_validate_viewport_offset_rejects_negative_and_oversized_crop(self):
        ctx, _ = load_helpers()
        validate_offset = ctx["validate_viewport_offset"]
        with self.assertRaisesRegex(ValueError, "viewport crop bound"):
            validate_offset(700, 10, 720)
        with self.assertRaisesRegex(ValueError, "viewport crop bound"):
            validate_offset(1200, 0, 720)
        self.assertEqual(validate_offset(720, 0, 720), 0)
        self.assertEqual(validate_offset(800, 8, 720), 72)

    def test_parse_control_line_rejects_malformed_and_non_dict_json(self):
        ctx, source_text = load_helpers()
        parse_line = ctx["parse_control_line"]
        for bad in (b"{broken", b"null", b"[]", b"123", b'"str"'):
            with self.assertRaisesRegex(ValueError, "pool control invalid"):
                parse_line(bad)
        self.assertEqual(parse_line(b'{"wake":true}'), {"wake": True})
        # Ensure finally cleanup uses normalized boolean desktop flag, not raw config.get('desktop').
        self.assertIn("if d and pixmap and not desktop:", source_text)


if __name__ == "__main__":
    unittest.main()
