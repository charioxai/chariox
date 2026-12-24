"""MP-08 / MP-11: owned desktop supervisor signal boundaries."""
import importlib.util
from pathlib import Path
import signal
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('session', Path(__file__).with_name('linux-desktop-session.py'))
session = importlib.util.module_from_spec(spec)
spec.loader.exec_module(session)


class SessionTests(unittest.TestCase):
    def test_invalid_targets_never_reach_kill(self):
        with patch.object(session.os, 'kill') as kill:
            for pid in [0, 1, -1, None, float('nan'), float('inf'), 1.1, 2147483648]:
                with self.assertRaises(ValueError):
                    session.signal_child({'pid': pid}, signal.SIGTERM)
            kill.assert_not_called()

    def test_stale_and_foreign_children_never_reach_kill(self):
        item = {'pid': 123, 'started': '456'}
        with patch.object(session.os, 'getpid', return_value=100), patch.object(session.os, 'kill') as kill:
            for current in [None, {'parent': 1, 'started': '456'}, {'parent': 100, 'started': '457'}]:
                with patch.object(session, 'identity', return_value=current):
                    self.assertFalse(session.signal_child(item, signal.SIGTERM))
            kill.assert_not_called()

    def test_exact_direct_child_can_be_signalled(self):
        with patch.object(session.os, 'getpid', return_value=100), patch.object(session, 'identity', return_value={'parent': 100, 'started': '456'}), patch.object(session.os, 'kill') as kill:
            self.assertTrue(session.signal_child({'pid': 123, 'started': '456'}, signal.SIGTERM))
            kill.assert_called_once_with(123, signal.SIGTERM)

    def test_report_exit_emits_signal_and_strips_env_from_child(self):
        import os, subprocess, sys
        script = str(Path(__file__).with_name('linux-desktop-session.py'))
        env = dict(os.environ, CHARIOX_SUPERVISOR_REPORT_EXIT='1')
        proc = subprocess.run(
            [sys.executable, script, sys.executable, '-c',
             'import os, signal; assert "CHARIOX_SUPERVISOR_REPORT_EXIT" not in os.environ; os.kill(os.getpid(), signal.SIGABRT)'],
            env=env, capture_output=True, text=True, timeout=5,
        )
        self.assertEqual(proc.returncode, 128 + signal.SIGABRT)
        self.assertIn('CHARIOX-BROWSER-EXIT signal=SIGABRT code=134', proc.stderr)

    def test_report_exit_waits_for_adopted_child_crash_when_launcher_exits_zero(self):
        import os, subprocess, sys
        script = str(Path(__file__).with_name('linux-desktop-session.py'))
        env = dict(os.environ, CHARIOX_SUPERVISOR_REPORT_EXIT='1')
        launcher = (
            'import os, signal, subprocess, sys; '
            'subprocess.Popen([sys.executable, "-c", "import os, signal, time; time.sleep(0.15); os.kill(os.getpid(), signal.SIGABRT)"]); '
            'sys.exit(0)'
        )
        proc = subprocess.run(
            [sys.executable, script, sys.executable, '-c', launcher],
            env=env, capture_output=True, text=True, timeout=5,
        )
        self.assertEqual(proc.returncode, 128 + signal.SIGABRT)
        self.assertIn('CHARIOX-BROWSER-EXIT signal=SIGABRT code=134', proc.stderr)
        self.assertNotIn('CHARIOX-BROWSER-EXIT code=0', proc.stderr)

    def test_report_exit_ignores_earlier_helper_error_when_main_exits_cleanly(self):
        import os, subprocess, sys
        script = str(Path(__file__).with_name('linux-desktop-session.py'))
        env = dict(os.environ, CHARIOX_SUPERVISOR_REPORT_EXIT='1')
        main_proc = (
            'import subprocess, sys, time; '
            'p = subprocess.Popen([sys.executable, "-c", "import subprocess, sys; subprocess.Popen([sys.executable, \'-c\', \'import sys; sys.exit(9)\']); sys.exit(0)"]); '
            'p.wait(); time.sleep(0.15); sys.exit(0)'
        )
        proc = subprocess.run(
            [sys.executable, script, sys.executable, '-c', main_proc],
            env=env, capture_output=True, text=True, timeout=5,
        )
        self.assertEqual(proc.returncode, 0)
        self.assertIn('CHARIOX-BROWSER-EXIT code=0', proc.stderr)
        self.assertNotIn('CHARIOX-BROWSER-EXIT code=9', proc.stderr)

    def test_each_end_is_reported_at_once_by_pid_also_while_others_live_on(self):
        import os, subprocess, sys, time
        script = str(Path(__file__).with_name('linux-desktop-session.py'))
        env = dict(os.environ, CHARIOX_SUPERVISOR_REPORT_EXIT='1')
        # The main child leaves an unfinished line and a child that lives on; only then does it end, with code 0.
        main = 'import os, subprocess, sys; left = subprocess.Popen(["sleep", "30"], stderr=subprocess.DEVNULL); os.write(2, b"unfinished"); print(os.getpid(), left.pid, flush=True)'
        proc = subprocess.Popen([sys.executable, script, sys.executable, '-c', main], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            pid, left = map(int, proc.stdout.readline().split())
            self.assertEqual(proc.stderr.readline(), 'unfinished\n')
            self.assertEqual(proc.stderr.readline(), f'CHARIOX-BROWSER-ENDED pid={pid} code=0\n')
            self.assertIsNone(proc.poll(), 'the supervisor lives on with the other child')
            os.kill(left, signal.SIGSEGV)
            rest = proc.communicate(timeout=5)[1]
            self.assertIn(f'CHARIOX-BROWSER-ENDED pid={left} signal=SIGSEGV code=139\n', rest)
        finally:
            proc.kill()
            proc.wait()


if __name__ == '__main__':
    unittest.main()
