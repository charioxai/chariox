# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""MP-08 / MP-11: owned desktop supervisor signal boundaries."""
import importlib.util
import os
from pathlib import Path
import signal
import tempfile
import subprocess
import sys
import time
import unittest
from unittest.mock import patch

SCRIPT = str(Path(__file__).with_name('linux-desktop-session.py'))
# PR_SET_DUMPABLE=0 keeps host crash collectors (e.g. apport) from delaying crashing test children.
NO_CORE_DUMP = (
    'import ctypes; _libc = ctypes.CDLL(None); '
    '_libc.prctl.argtypes = [ctypes.c_int] + [ctypes.c_ulong] * 4; '
    'assert _libc.prctl(4, 0, 0, 0, 0) == 0'
)

spec = importlib.util.spec_from_file_location('session', Path(__file__).with_name('linux-desktop-session.py'))
session = importlib.util.module_from_spec(spec)
spec.loader.exec_module(session)


class SessionTests(unittest.TestCase):
    def test_a_process_whose_name_is_not_utf8_is_identified(self):
        read_text = Path.read_text
        with tempfile.NamedTemporaryFile() as stat:
            stat.write(b'42 (a) \xff) S 7 ' + b'1 ' * 17 + b'987654 0')
            stat.flush()
            with patch.object(session.Path, 'read_text', lambda path, **options: read_text(Path(stat.name), **options)):
                self.assertEqual(session.identity(42), {'pid': 42, 'parent': 7, 'started': '987654'})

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
             f'{NO_CORE_DUMP}; import os, signal; assert "CHARIOX_SUPERVISOR_REPORT_EXIT" not in os.environ; os.kill(os.getpid(), signal.SIGABRT)'],
            env=env, capture_output=True, text=True, timeout=5,
        )
        self.assertEqual(proc.returncode, 128 + signal.SIGABRT)
        self.assertIn('CHARIOX-BROWSER-EXIT signal=SIGABRT code=134', proc.stderr)

    def test_report_exit_waits_for_adopted_child_crash_when_launcher_exits_zero(self):
        import os, subprocess, sys
        script = str(Path(__file__).with_name('linux-desktop-session.py'))
        env = dict(os.environ, CHARIOX_SUPERVISOR_REPORT_EXIT='1')
        child = f'{NO_CORE_DUMP}; import os, signal, time; time.sleep(0.15); os.kill(os.getpid(), signal.SIGABRT)'
        launcher = (
            f'import subprocess, sys; '
            f'subprocess.Popen([sys.executable, "-c", {child!r}]); '
            f'sys.exit(0)'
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
        import os, subprocess, sys
        script = str(Path(__file__).with_name('linux-desktop-session.py'))
        env = dict(os.environ, CHARIOX_SUPERVISOR_REPORT_EXIT='1')
        # Wait for our own Python child to disable core dumps and report ready before sending SIGSEGV,
        # so neither a startup SIGSEGV handler (uutils sleep) nor the host crash collector delays exit.
        child = f'{NO_CORE_DUMP}; import signal; print("ready", flush=True); signal.pause()'
        # The main child leaves an unfinished line and a child that lives on; only then does it end, with code 0.
        main = (
            f'import os, subprocess, sys; '
            f'left = subprocess.Popen([sys.executable, "-c", {child!r}], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True); '
            f'assert left.stdout.readline() == "ready\\n"; '
            f'os.write(2, b"unfinished"); print(os.getpid(), left.pid, flush=True)'
        )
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


def status(pid, name):
    for line in Path(f'/proc/{pid}/status').read_text().splitlines():
        if line.startswith(name+':'):
            return line.split(':', 1)[1].strip()


def children_of(pid):
    return [int(value) for value in Path(f'/proc/{pid}/task/{pid}/children').read_text().split()]


class WaitingTests(unittest.TestCase):
    """The supervisor sleeps until a child ends or it is told to stop."""

    def start(self, *command, code=None, **options):
        first = [sys.executable, '-c', code] if code else [sys.executable, SCRIPT]
        proc = subprocess.Popen([*first, *command], stderr=subprocess.PIPE, text=True,
                                env=dict(os.environ, CHARIOX_SUPERVISOR_REPORT_EXIT='1'), **options)
        self.addCleanup(proc.stderr.close)
        self.addCleanup(proc.wait)
        self.addCleanup(proc.kill)
        return proc

    def until(self, look, what):
        deadline = time.monotonic() + 10
        while not (value := look()):
            self.assertLess(time.monotonic(), deadline, what)
            time.sleep(.01)
        return value

    def child_named(self, proc, name):
        def look():
            for pid in children_of(proc.pid):
                if status(pid, 'Name') == name:
                    return pid
        return self.until(look, f'{name} did not start')

    def test_at_rest_it_is_never_woken(self):
        with_child = self.start('sleep', '60')
        with_adopted = self.start('sh', '-c', 'sleep 60 & exit 0')
        for proc in [with_child, with_adopted]:
            self.child_named(proc, 'sleep')
        self.until(lambda: len(children_of(with_adopted.pid)) == 1, 'the launcher did not end')
        time.sleep(.3)
        wakes = lambda: [int(status(proc.pid, 'voluntary_ctxt_switches')) for proc in [with_child, with_adopted]]
        before = wakes()
        time.sleep(2)
        self.assertEqual([now - then for now, then in zip(wakes(), before)], [0, 0])
        os.kill(self.child_named(with_adopted, 'sleep'), signal.SIGKILL)
        self.assertEqual(with_adopted.wait(timeout=5), 128 + signal.SIGKILL)
        self.assertIn('CHARIOX-BROWSER-EXIT signal=SIGKILL code=137', with_adopted.stderr.read())

    def test_a_child_that_ends_between_the_look_and_the_sleep_is_noticed(self):
        # The child is ended, and seen as ended, after the look that still found it running.
        code = f"""if True:
            import importlib.util, os, signal, sys
            spec = importlib.util.spec_from_file_location('session', {SCRIPT!r})
            session = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(session)
            look = session.reap
            def reap(main_pid=None):
                found = look(main_pid)
                if found == (None, None):
                    os.kill(main_pid, signal.SIGKILL)
                    os.waitid(os.P_PID, main_pid, os.WEXITED | os.WNOWAIT)
                return found
            session.reap = reap
            sys.exit(session.run(['sleep', '60']))
            """
        for _ in range(20):
            self.assertEqual(self.start(code=code).wait(timeout=5), 128 + signal.SIGKILL)

    def test_children_that_end_at_any_moment_are_noticed(self):
        # Many short lives of 0 to 4 ms, the main child's and an adopted one's, each in its own supervisor.
        code = f"""if True:
            import importlib.util, os, signal, sys
            spec = importlib.util.spec_from_file_location('session', {SCRIPT!r})
            session = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(session)
            for turn in range(400):
                nap = f'sleep {{turn % 40 / 10000}}'
                command = ['sh', '-c', nap + '; exit 7' if turn % 2 else '(' + nap + '; exit 7) & exit 0']
                pid = os.fork()
                if not pid:
                    signal.alarm(5)
                    os._exit(session.run(command))
                ended = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
                if ended != 7:
                    sys.exit(f'turn {{turn}}: {{ended}}')
            """
        proc = self.start(code=code)
        _, errors = proc.communicate(timeout=60)
        self.assertEqual(proc.returncode, 0, errors[-300:])

    def test_a_stop_at_rest_is_answered_at_once(self):
        for value in [signal.SIGTERM, signal.SIGINT]:
            proc = self.start('sleep', '60')
            child = self.child_named(proc, 'sleep')
            self.assertEqual(int(status(child, 'SigBlk'), 16) & (1 << signal.SIGTERM - 1 | 1 << signal.SIGCHLD - 1), 0)
            time.sleep(.1)
            asked = time.monotonic()
            proc.send_signal(value)
            self.assertEqual(proc.wait(timeout=5), 128 + signal.SIGTERM)
            self.assertLess(time.monotonic() - asked, .5)
            self.assertFalse(Path(f'/proc/{child}').exists())
            self.assertEqual(proc.stderr.read(), '')

    def test_a_stop_leaves_nothing_over_that_ignores_it(self):
        proc = self.start('sh', '-c', "trap '' TERM; sleep 60 & exec sleep 60")
        self.child_named(proc, 'sleep')
        time.sleep(.1)
        left = [child for pid in children_of(proc.pid) for child in [pid, *children_of(pid)]]
        self.assertEqual(len(left), 2)
        asked = time.monotonic()
        proc.send_signal(signal.SIGTERM)
        self.assertEqual(proc.wait(timeout=5), 128 + signal.SIGTERM)
        self.assertLess(time.monotonic() - asked, 2)
        self.assertEqual([pid for pid in left if Path(f'/proc/{pid}').exists()], [])

    def test_it_stops_when_its_own_parent_ends(self):
        code = f"""if True:
            import subprocess, sys, time
            print(subprocess.Popen([sys.executable, {SCRIPT!r}, 'sleep', '60']).pid, flush=True)
            time.sleep(60)
            """
        parent = self.start(code=code, stdout=subprocess.PIPE)
        self.addCleanup(parent.stdout.close)
        supervisor = int(parent.stdout.readline())
        child = self.until(lambda: [pid for pid in children_of(supervisor) if status(pid, 'Name') == 'sleep'], 'sleep did not start')[0]
        time.sleep(.1)
        parent.kill()
        parent.wait(timeout=5)
        self.until(lambda: not Path(f'/proc/{child}').exists(), 'the child was left over')


if __name__ == '__main__':
    unittest.main()
