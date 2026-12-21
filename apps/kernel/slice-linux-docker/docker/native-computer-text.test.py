"""MP-08/MP-10/MP-11 warm Unicode keeps the physical mapping settle pace."""
import importlib.util
from pathlib import Path
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('native_computer_text', Path(__file__).with_name('native-computer.py'))
native = importlib.util.module_from_spec(spec)
spec.loader.exec_module(native)


class WarmTextPacing(unittest.TestCase):
    def test_ascii_keeps_the_immediate_owned_channel(self):
        connection = object()
        with patch.object(native.keyboard, 'type_text') as typed:
            native.input_action({'kind': 'text', 'text': 'public text'}, connection=connection)
        typed.assert_called_once_with('public text', pace_seconds=0, connection=connection)

    def test_unicode_keeps_the_existing_mapping_delivery_pace(self):
        # The real Chrome regression lost the last emoji of one 128-character
        # block and the first symbols of its successor when mappings recycled.
        connection = object()
        for value in ['x' * 127 + '🌍', '漢字🧪' * 40, 'Café']:
            with self.subTest(value=value), patch.object(native.keyboard, 'type_text') as typed:
                native.input_action({'kind': 'text', 'text': value}, connection=connection)
                typed.assert_called_once_with(value, pace_seconds=0.04, connection=connection)

    def test_one_shot_text_retains_the_admission_pacing_path(self):
        with patch.object(native.keyboard, 'type_text') as typed:
            native.input_action({'kind': 'text', 'text': '世界'})
        typed.assert_called_once_with('世界', before_press=None)

    def test_invalid_keycode_does_not_poison_held_and_booleans_are_rejected(self):
        screen = type('Screen', (), {'width_in_pixels': 1280, 'height_in_pixels': 800})()
        connection = type('Conn', (), {'screen': lambda self: screen, 'sync': lambda self: None})()
        held = {38}
        with patch.object(native.xtest, 'fake_input') as fake_input:
            for bad in [
                {'op': 'input', 'input': {'kind': 'keycode', 'keycode': 999, 'state': 'down'}},
                {'op': 'input', 'input': {'kind': 'keycode', 'keycode': True, 'state': 'down'}},
                {'op': 'input', 'input': {'kind': 'keycode', 'keycode': 38, 'state': 'bogus'}},
            ]:
                with self.assertRaises(ValueError):
                    native.channel_request(bad, held, connection=connection)
            self.assertEqual(held, {38})
            for bad_action in [
                {'kind': 'move', 'x': True, 'y': 10},
                {'kind': 'click', 'x': 10, 'y': 10, 'button': True},
                {'kind': 'drag', 'x': 10, 'y': 10, 'to_x': 9999, 'to_y': 10},
                {'kind': 'scroll', 'x': 10, 'y': 10, 'steps': True},
                {'kind': 'pointer_hold', 'x': 10, 'y': 10, 'button': True, 'duration_ms': 10},
            ]:
                with self.assertRaises(ValueError):
                    native.input_action(bad_action, connection=connection)
            with self.assertRaises(ValueError):
                native.main({'op': 'release', 'codes': [True]}, connection=connection)
            fake_input.assert_not_called()


if __name__ == '__main__':
    unittest.main()
