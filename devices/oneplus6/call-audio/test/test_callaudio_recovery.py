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

    def test_p2_hangup_while_callaudiod_hung_in_call_mode_recovers_without_mode0_signal(self):
        # P2 #1: callaudiod hangs while AudioMode == 1, so hang-up never emits AudioMode=0.
        # Scheduler must still recover back to mode 0 once ModemManager has no active/ringing calls.
        now = [100.0]
        probes = []
        syncs = []
        audio_mode = [1]

        class StubWatchdog:
            def ensure_healthy(self, reason, desired_mode=0):
                probes.append((reason, desired_mode))
                audio_mode[0] = desired_mode
                return True

        sched = ringd.CallAudioHealthScheduler(
            watchdog=StubWatchdog(),
            list_calls=lambda: (False, False),
            sync_mode=lambda: syncs.append(audio_mode[0]),
            clock=lambda: now[0],
        )
        # Call ends on modem, but no AudioMode=0 D-Bus signal ever arrived (audio_mode still 1).
        sched.on_modem_state(ringing=False, active_call=False, audio_mode=audio_mode[0])
        self.assertEqual(probes, [])
        self.assertLessEqual(sched.next_timeout(2.0), 0.4)

        now[0] += 1.6
        sched.on_modem_state(ringing=False, active_call=False, audio_mode=audio_mode[0])
        self.assertEqual(probes, [("post-hangup mode stuck", 0)])
        self.assertEqual(syncs, [0])

    def test_p2_idle_watchdog_recovers_stuck_call_mode_when_no_calls_exist(self):
        now = [100.0]
        probes = []
        syncs = []

        class StubWatchdog:
            def ensure_healthy(self, reason, desired_mode=0):
                probes.append((reason, desired_mode))
                return True

        sched = ringd.CallAudioHealthScheduler(
            watchdog=StubWatchdog(),
            list_calls=lambda: (False, False),
            sync_mode=lambda: syncs.append("synced"),
            clock=lambda: now[0],
        )
        now[0] += 50.0
        sched.tick_timers(audio_mode=1, ring_proc_active=False)
        self.assertEqual(probes, [("idle-watchdog", 0)])
        self.assertEqual(syncs, ["synced"])

    def test_p2_call_waiting_incoming_probe_keeps_call_mode_1(self):
        # P2 #2: Call 1 is active (AudioMode=1) and Call 2 arrives ringing (call waiting).
        # Incoming-call health probe MUST probe mode 1, NEVER mode 0.
        now = [200.0]
        probes = []

        class StubWatchdog:
            def ensure_healthy(self, reason, desired_mode=0):
                probes.append((reason, desired_mode))
                return True

        sched = ringd.CallAudioHealthScheduler(
            watchdog=StubWatchdog(),
            list_calls=lambda: (True, True),
            sync_mode=lambda: None,
            clock=lambda: now[0],
        )
        sched.on_modem_state(ringing=True, active_call=True, audio_mode=1)
        self.assertEqual(probes, [("incoming call", 1)])
        # Subsequent poll during same ringing episode does not re-probe
        sched.on_modem_state(ringing=True, active_call=True, audio_mode=1)
        self.assertEqual(len(probes), 1)

    def test_normal_incoming_call_while_idle_probes_mode_0(self):
        now = [300.0]
        probes = []

        class StubWatchdog:
            def ensure_healthy(self, reason, desired_mode=0):
                probes.append((reason, desired_mode))
                return True

        sched = ringd.CallAudioHealthScheduler(
            watchdog=StubWatchdog(),
            list_calls=lambda: (True, False),
            sync_mode=lambda: None,
            clock=lambda: now[0],
        )
        sched.on_modem_state(ringing=True, active_call=False, audio_mode=0)
        self.assertEqual(probes, [("incoming call", 0)])

    def test_qmi_call_waiting_ringing_in_while_audio_mode_1_keeps_mode_1(self):
        now = [350.0]
        probes = []

        class StubWatchdog:
            def ensure_healthy(self, reason, desired_mode=0):
                probes.append((reason, desired_mode))
                return True

        sched = ringd.CallAudioHealthScheduler(
            watchdog=StubWatchdog(),
            list_calls=lambda: (True, False),
            sync_mode=lambda: None,
            clock=lambda: now[0],
            log=lambda _msg: None,
        )
        # QMI call waiting can momentarily report ringing-in without an active line while AudioMode is 1
        sched.on_modem_state(ringing=True, active_call=False, audio_mode=1)
        self.assertEqual(probes, [("incoming call", 1)])

    def test_parse_modem_call_states_handles_call_waiting(self):
        self.assertEqual(
            ringd.parse_modem_call_states(
                "    /org/freedesktop/ModemManager1/Call/1 (active)\n"
                "    /org/freedesktop/ModemManager1/Call/2 (waiting)\n"
            ),
            (True, True),
        )
        # Real OnePlus 6 QMI quirk: solo (waiting) line implies an active call is present
        self.assertEqual(
            ringd.parse_modem_call_states(
                "    /org/freedesktop/ModemManager1/Call/14 incoming (waiting)\n"
            ),
            (True, True),
        )
        self.assertEqual(
            ringd.parse_modem_call_states(
                "    /org/freedesktop/ModemManager1/Call/1 (held)\n"
                "    /org/freedesktop/ModemManager1/Call/2 (ringing-in)\n"
            ),
            (True, True),
        )
        self.assertEqual(
            ringd.parse_modem_call_states(
                "    /org/freedesktop/ModemManager1/Call/1 (ringing-in)\n"
            ),
            (True, False),
        )
        self.assertEqual(
            ringd.parse_modem_call_states("No calls were found\n"),
            (False, False),
        )

    def test_steady_idle_sleeps_long_with_zero_mmcli_or_busctl_forks(self):
        now = [1000.0]
        list_calls_count = [0]
        probes = []

        class StubWatchdog:
            def ensure_healthy(self, reason, desired_mode=0):
                probes.append((reason, desired_mode))
                return True

        def fake_list_calls():
            list_calls_count[0] += 1
            return (False, False)

        sched = ringd.CallAudioHealthScheduler(
            watchdog=StubWatchdog(),
            list_calls=fake_list_calls,
            sync_mode=lambda: None,
            clock=lambda: now[0],
        )

        # Steady idle: select() sleeps for STEADY_IDLE_INTERVAL_S (300 s), NOT 2 s,
        # and a timeout does NOT poll ModemManager.
        timeout = ringd.compute_select_timeout(
            sched, ring_proc_active=False, audio_mode=0, now=now[0]
        )
        self.assertGreaterEqual(timeout, sched.STEADY_IDLE_INTERVAL_S - 0.01)
        self.assertFalse(ringd.should_check_modem_on_timeout(False, 0, sched))

        # Across 299 s of steady idle, zero mmcli / busctl calls happen.
        now[0] += 299.0
        sched.tick_timers(audio_mode=0, ring_proc_active=False)
        self.assertEqual(list_calls_count[0], 0)
        self.assertEqual(probes, [])

        # Safety-net idle watchdog still runs at STEADY_IDLE_INTERVAL_S (300 s).
        now[0] += 2.0
        sched.tick_timers(audio_mode=0, ring_proc_active=False)
        self.assertEqual(list_calls_count[0], 1)
        self.assertEqual(probes, [("idle-watchdog", 0)])

        # Active ringing or active call retains fast timeout and modem checking.
        self.assertLessEqual(
            ringd.compute_select_timeout(sched, ring_proc_active=True, audio_mode=0, now=now[0]),
            0.4,
        )
        self.assertTrue(ringd.should_check_modem_on_timeout(True, 0, sched))
        self.assertLessEqual(
            ringd.compute_select_timeout(sched, ring_proc_active=False, audio_mode=1, now=now[0]),
            2.0,
        )
        self.assertTrue(ringd.should_check_modem_on_timeout(False, 1, sched))

    def test_modem_dbus_filter_wakes_only_on_voice_call_events(self):
        for call_line in (
            "/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.ModemManager1.Modem.Voice.CallAdded "
            "(objectpath '/org/freedesktop/ModemManager1/Call/5',)",
            "/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.ModemManager1.Modem.Voice.CallDeleted "
            "(objectpath '/org/freedesktop/ModemManager1/Call/5',)",
            "/org/freedesktop/ModemManager1/Call/5: org.freedesktop.ModemManager1.Call.StateChanged (1, 4, 2)",
            "/org/freedesktop/ModemManager1/Call/5: org.freedesktop.DBus.Properties.PropertiesChanged "
            "('org.freedesktop.ModemManager1.Call', {'State': <4>}, @as [])",
            "The name org.freedesktop.ModemManager1 is owned by :1.14",
        ):
            self.assertTrue(ringd.is_modem_call_event(call_line), call_line)

        for noise_line in (
            "/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.ModemManager1.Modem.StateChanged (10, 11, 0)",
            "/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.DBus.Properties.PropertiesChanged "
            "('org.freedesktop.ModemManager1.Modem.Signal', {'Lte': <{'rsrp': <-86.0>}>}, @as [])",
            "/org/freedesktop/ModemManager1/Bearer/0: org.freedesktop.DBus.Properties.PropertiesChanged "
            "('org.freedesktop.ModemManager1.Bearer', {'Stats': <{}>}, @as [])",
            "/org/freedesktop/ModemManager1/Modem/0: org.freedesktop.DBus.Properties.PropertiesChanged "
            "('org.freedesktop.ModemManager1.Modem.Location', {}, @as [])",
        ):
            self.assertFalse(ringd.is_modem_call_event(noise_line), noise_line)

    def test_already_ringing_call_reconciled_on_monitor_start_and_restart(self):
        now = [2000.0]
        probes = []
        stopped = []

        class StubWatchdog:
            def ensure_healthy(self, reason, desired_mode=0):
                probes.append((reason, desired_mode))
                return True

        class FakeRingProc:
            pid = 4242

            def poll(self):
                return None

        started = []

        def fake_start_ring():
            proc = FakeRingProc()
            started.append(proc)
            return proc

        sched = ringd.CallAudioHealthScheduler(
            watchdog=StubWatchdog(),
            list_calls=lambda: (True, False),
            sync_mode=lambda: None,
            clock=lambda: now[0],
            log=lambda _m: None,
        )

        # Call is ALREADY ringing when ringd (or a restarted gdbus monitor) subscribes:
        # reconcile_modem_calls must immediately start fbcli and run the incoming-call health probe.
        ring_proc = ringd.reconcile_modem_calls(
            ring_proc=None,
            audio_mode=0,
            scheduler=sched,
            list_calls=lambda: (True, False),
            is_gnome_calls_running=lambda: False,
            start_ring_fn=fake_start_ring,
            stop_ring_fn=lambda p: stopped.append(p),
            log=lambda _m: None,
        )
        self.assertIsNotNone(ring_proc)
        self.assertEqual(len(started), 1)
        self.assertEqual(probes, [("incoming call", 0)])
        # While ringing, fast 0.4 s timeout stays active so ringtone stops promptly when answered/ended.
        self.assertLessEqual(
            ringd.compute_select_timeout(sched, ring_proc_active=True, audio_mode=0, now=now[0]),
            0.4,
        )

        # Once the call ends, reconcile stops fbcli and steady-idle returns to 300 s / 0 forks.
        ring_proc = ringd.reconcile_modem_calls(
            ring_proc=ring_proc,
            audio_mode=0,
            scheduler=sched,
            list_calls=lambda: (False, False),
            is_gnome_calls_running=lambda: False,
            start_ring_fn=fake_start_ring,
            stop_ring_fn=lambda p: stopped.append(p),
            log=lambda _m: None,
        )
        self.assertIsNone(ring_proc)
        self.assertEqual(len(stopped), 1)
        self.assertGreaterEqual(
            ringd.compute_select_timeout(sched, ring_proc_active=False, audio_mode=0, now=now[0]),
            sched.STEADY_IDLE_INTERVAL_S - 0.01,
        )
        self.assertFalse(ringd.should_check_modem_on_timeout(False, 0, sched, mm_monitor_active=True))
        # If the gdbus monitor itself is down, timeout fallback safely resumes until re-subscribed.
        self.assertTrue(ringd.should_check_modem_on_timeout(False, 0, sched, mm_monitor_active=False))


    def test_row_1490_fbcli_respawn_while_ringing_logs_ringing_started_once(self):
        logs = []

        class ExitedRingProc:
            pid = 1

            def poll(self):
                return 0

        class StubWatchdog:
            def ensure_healthy(self, reason, desired_mode=0):
                return True

        sched = ringd.CallAudioHealthScheduler(
            watchdog=StubWatchdog(),
            list_calls=lambda: (True, False),
            sync_mode=lambda: None,
            clock=lambda: 3000.0,
            log=lambda _m: None,
        )
        started = []

        def fake_start_ring():
            started.append(1)
            return ExitedRingProc()

        ring_proc = None
        for _ in range(4):
            ring_proc = ringd.reconcile_modem_calls(
                ring_proc=ring_proc,
                audio_mode=0,
                scheduler=sched,
                list_calls=lambda: (True, False),
                is_gnome_calls_running=lambda: False,
                start_ring_fn=fake_start_ring,
                stop_ring_fn=lambda p: None,
                log=logs.append,
            )
        self.assertEqual(len(started), 4, "an exited fbcli is still respawned while ringing")
        self.assertEqual(sum("ringing started" in m for m in logs), 1)


if __name__ == "__main__":
    unittest.main()
