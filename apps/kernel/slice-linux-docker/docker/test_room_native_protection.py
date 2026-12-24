"""MP-08 / MP-11: Room helpers bind the private bus and reuse native admission."""
import importlib.util
import io
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

spec = importlib.util.spec_from_file_location('room_protection', Path(__file__).with_name('room-native-protection.py'))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class RoomProtectionTests(unittest.TestCase):
    def test_root_or_missing_slice_cannot_admit_a_login_desktop(self):
        for uid, env in [(0, {'CHARIOX_SLICE_ID': 'slice'}), (1001, {})]:
            with patch.object(module.os, 'getuid', return_value=uid), patch.dict(module.os.environ, env, clear=True), patch.object(module.os, 'open') as opening:
                with self.assertRaises(ValueError): module.binding()
                opening.assert_not_called()

    def test_wrong_owner_or_public_bus_binding_is_rejected_and_closed(self):
        for owner, mode in [(42, 0o100600), (1001, 0o100644)]:
            with patch.object(module.os, 'getuid', return_value=1001), patch.dict(module.os.environ, {'CHARIOX_SLICE_ID':'slice'}, clear=True), \
                 patch.object(module.os, 'open', return_value=99), patch.object(module.os, 'fstat', return_value=SimpleNamespace(st_mode=mode, st_uid=owner, st_size=10)), \
                 patch.object(module.os, 'read') as read, patch.object(module.os, 'close') as close:
                with self.assertRaises(ValueError): module.binding()
                read.assert_not_called()
                close.assert_called_once_with(99)

    def test_room_input_uses_the_same_native_guard_and_converts_unproved_binding_to_refusal(self):
        processes = [{'pid':42, 'started':'100'}]
        guard = Mock()
        accessibility = SimpleNamespace(input_guard=Mock(return_value=guard))
        with patch.object(module, 'binding', return_value=processes), patch.object(module, 'accessibility', return_value=accessibility):
            self.assertIs(module.input_guard(), guard)
            accessibility.input_guard.assert_called_once_with(processes)
        with patch.object(module, 'binding', side_effect=ValueError('private bus unavailable')):
            with self.assertRaises(module.RoomInputDenied): module.input_guard()

    def test_room_capture_uses_the_exact_native_snapshot_masks(self):
        processes = [{'pid':42, 'started':'100'}]
        tree = {'available':True, 'complete':True, 'protected':False, 'masks':[[20,30,40,50]]}
        accessibility = SimpleNamespace(snapshot=Mock(return_value=tree))
        with patch.object(module, 'binding', return_value=processes), patch.object(module, 'accessibility', return_value=accessibility):
            self.assertIs(module.snapshot(), tree)
            accessibility.snapshot.assert_called_once_with(processes)

    def test_binding_skips_malformed_proc_stat_and_rejects_oversized_bus_read(self):
        self.assertIsNone(module.parse_proc_started(''))
        self.assertIsNone(module.parse_proc_started('42 (truncated'))
        self.assertIsNone(module.parse_proc_started('42 (app) S ' + '0 ' * 18))
        self.assertIsNone(module.parse_proc_started('42 (app) S ' + '0 ' * 18 + 'nan'))
        valid_stat = '42 (my (app)) S ' + ' '.join(str(i) for i in range(1, 19)) + ' 987654 0'
        self.assertEqual(module.parse_proc_started(valid_stat), '987654')

        with patch.object(module.os, 'getuid', return_value=1001), \
             patch.dict(module.os.environ, {'CHARIOX_SLICE_ID': 'slice'}, clear=True), \
             patch.object(module.os, 'open', return_value=77), \
             patch.object(module.os, 'fstat', return_value=SimpleNamespace(st_mode=0o100600, st_uid=1001, st_size=10)), \
             patch.object(module.os, 'read', return_value=b'unix:path=' + b'a' * 503), \
             patch.object(module.os, 'close') as close:
            with self.assertRaises(ValueError):
                module.binding()
            close.assert_called_once_with(77)

        class FakeProcEntry:
            def __init__(self, name, uid, stat_text):
                self.name = name
                self._uid = uid
                self._stat = stat_text.encode(errors='surrogateescape')
            def stat(self):
                return SimpleNamespace(st_uid=self._uid)
            def __truediv__(self, child):
                assert child == 'stat'
                return SimpleNamespace(read_text=lambda **options: io.TextIOWrapper(io.BytesIO(self._stat), **options).read())

        entries = [
            FakeProcEntry('²', 1001, valid_stat),
            FakeProcEntry('1', 1001, valid_stat),
            FakeProcEntry('41', 1001, '41 (dying'),
            FakeProcEntry('42', 1001, valid_stat),
            # A name with a byte that is not UTF-8: the process still belongs to the list.
            FakeProcEntry('43', 1001, valid_stat.replace('app', '\udcff')),
        ]
        with patch.object(module.os, 'getuid', return_value=1001), \
             patch.dict(module.os.environ, {'CHARIOX_SLICE_ID': 'slice'}, clear=True), \
             patch.object(module.os, 'open', return_value=88), \
             patch.object(module.os, 'fstat', return_value=SimpleNamespace(st_mode=0o100600, st_uid=1001, st_size=24)), \
             patch.object(module.os, 'read', return_value=b'unix:path=/tmp/chariox'), \
             patch.object(module.os, 'close') as close, \
             patch.object(module.Path, 'iterdir', return_value=entries):
            self.assertEqual(module.binding(), [{'pid': 42, 'started': '987654'}, {'pid': 43, 'started': '987654'}])
            close.assert_called_once_with(88)


if __name__ == '__main__': unittest.main()
