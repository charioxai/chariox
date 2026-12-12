#!/usr/bin/env python3
"""Unit tests for Row 1067: automatic recovery from a hung/wedged callaudiod in chariox-ringd."""
import importlib.machinery
import importlib.util
import os
import unittest

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", "..", ".."))
RINGD_PATH = os.path.join(REPO_ROOT, "devices", "oneplus6", "bundle", "audio", "chariox-ringd")


def load_ringd():
    loader = importlib.machinery.SourceFileLoader("chariox_ringd_rec", RINGD_PATH)
    spec = importlib.util.spec_from_loader("chariox_ringd_rec", loader)
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


ringd = load_ringd()


class CallAudioRecoveryTest(unittest.TestCase):
    def test_healthy_callaudiod_never_restarted(self):
        killed = []
        calls = []
        wd = ringd.CallAudioWatchdog(
            select_mode=lambda mode, timeout_s=1.5: (calls.append((mode, timeout_s)), True)[1],
            get_pid=lambda: 1234,
            kill_pid=lambda pid: killed.append(pid),
            wait_card=lambda _t: True,
            query_mode=lambda: 0,
            has_active_call=lambda: False,
            sleep=lambda _s: None,
            log=lambda _m: None,
        )
        self.assertTrue(wd.ensure_healthy("incoming call", desired_mode=0))
        self.assertEqual(killed, [])
        self.assertEqual(wd.recoveries, 0)
        self.assertEqual(calls, [(0, 1.0)])

    def test_hung_callaudiod_restarted_by_exact_pid_and_retried_before_answer(self):
        state = {"pid": 93902, "hung": True}
        killed = []
        select_calls = []

        def fake_select(mode, timeout_s=1.5):
            select_calls.append((mode, state["pid"]))
            return not state["hung"]

        def fake_kill(pid):
            killed.append(pid)
            state["pid"] = None

        def fake_query_mode():
            if state["pid"] is None:
                state["pid"] = 140001
                state["hung"] = False
            return 0

        wd = ringd.CallAudioWatchdog(
            select_mode=fake_select,
            get_pid=lambda: state["pid"],
            kill_pid=fake_kill,
            wait_card=lambda _t: True,
            query_mode=fake_query_mode,
            has_active_call=lambda: False,
            sleep=lambda _s: None,
            log=lambda _m: None,
        )
        self.assertTrue(wd.ensure_healthy("incoming call", desired_mode=0))
        self.assertEqual(killed, [93902])
        self.assertEqual(select_calls, [(0, 93902), (0, 140001)])
        self.assertEqual(wd.recoveries, 1)

    def test_hung_callaudiod_switches_to_call_mode_if_call_already_active(self):
        state = {"pid": 55555, "hung": True}
        select_calls = []

        def fake_select(mode, timeout_s=1.5):
            select_calls.append((mode, state["pid"]))
            return not state["hung"]

        def fake_kill(pid):
            state["pid"] = None

        def fake_query_mode():
            state["pid"] = 55556
            state["hung"] = False
            return 0

        wd = ringd.CallAudioWatchdog(
            select_mode=fake_select,
            get_pid=lambda: state["pid"],
            kill_pid=fake_kill,
            wait_card=lambda _t: True,
            query_mode=fake_query_mode,
            has_active_call=lambda: True,
            sleep=lambda _s: None,
            log=lambda _m: None,
        )
        self.assertTrue(wd.ensure_healthy("incoming call", desired_mode=0))
        self.assertEqual(select_calls, [(0, 55555), (1, 55556)])
        self.assertEqual(wd.recoveries, 1)

    def test_terminate_refuses_non_callaudiod_or_invalid_pids(self):
        self.assertFalse(ringd.terminate_verified_callaudiod(0))
        self.assertFalse(ringd.terminate_verified_callaudiod(1))
        self.assertFalse(ringd.terminate_verified_callaudiod(-5))
        self.assertFalse(ringd.terminate_verified_callaudiod(os.getpid()))


if __name__ == "__main__":
    unittest.main()
