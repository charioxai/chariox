#!/usr/bin/python3
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Unit tests for devices/linux-phone/bundle/network/chariox-link-watch (row 1309): a fake clock and a fake NetworkManager."""
import importlib.machinery
import importlib.util
import json
import logging
import os
import socket
import pathlib
import sys
import tempfile
import types
import unittest
import unittest.mock

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "bundle" / "network" / "chariox-link-watch"
loader = importlib.machinery.SourceFileLoader("chariox_link_watch", str(SCRIPT))
spec = importlib.util.spec_from_loader(loader.name, loader)
mod = importlib.util.module_from_spec(spec)
sys.modules[loader.name] = mod
loader.exec_module(mod)
Obs = mod.Observation

GOOD = Obs("full", "wlan0", "Home", True, "full", "Mobile data", True, False)
HUNG = Obs("limited", "wlan0", "Home", True, "limited", "Mobile data", True, False)

WIFI = "/org/freedesktop/NetworkManager/Devices/3"
AP = "/org/freedesktop/NetworkManager/AccessPoint/"
WEAK, BETTER = "02:00:00:00:00:05", "02:00:00:00:00:02"


def active_line(path, device=WIFI):
    return f"{device}: org.freedesktop.DBus.Properties.PropertiesChanged ('org.freedesktop.NetworkManager.Device.Wireless', {{'ActiveAccessPoint': <objectpath '{path}'>}}, @as [])"


def state_line(new, old, reason, device=WIFI):
    return f"{device}: org.freedesktop.NetworkManager.Device.StateChanged (uint32 {new}, uint32 {old}, uint32 {reason})"


class FakeSystem:
    """Observations come from a script; a step may change what the next observation says."""

    def __init__(self, observations, fixes=()):
        self.observations = list(observations)
        self.last = self.observations[-1]
        self.fixes = set(fixes)  # step names after which the link is good again
        self.steps = []
        self.clock = 1000.0
        self.slept = 0.0
        self.fixed = False
        self.near = []
        self.told = []  # what the Wi-Fi program was told to leave out, None = nothing
        self.obeys = True
        self.step_open = False
        self.on_purpose = False  # the phone or its Wi-Fi driver leaves the access point itself
        self.self_disconnect = False
        self.self_disconnect_bssid = None
        self.last_sd = (None, None)
        self.active_conn = None
        self.dev_autoconnect = True
        self.radios = (True, True)
        self.in_call = False
        self.screen = True

    def left_on_purpose(self):
        said, self.on_purpose = self.on_purpose, False
        return said

    def last_self_disconnect(self):
        return self.last_sd

    def recent_self_disconnect(self):
        said, bssid = self.self_disconnect, self.self_disconnect_bssid
        self.self_disconnect = False
        return said, bssid

    def active_wifi_connection(self, device):
        return self.active_conn

    def wifi_device_autoconnect(self, device):
        return self.dev_autoconnect

    def wifi_radios(self):
        return self.radios

    def call_active_now(self):
        return self.in_call

    def screen_on(self):
        return self.screen

    def finish_step(self, last=False):
        pass

    def observe(self):
        if self.fixed:
            return GOOD
        if self.observations:
            self.last = self.observations.pop(0)
        return self.last

    def step(self, name, observation):
        self.steps.append(name)
        if name in self.fixes:
            self.fixed = True
        return True, ""

    def access_points(self):
        return list(self.near)

    def wifi_device_path(self, device):
        return WIFI

    def leave_out(self, device, bssid):
        self.told.append(bssid)
        return self.obeys

    def sleep(self, seconds):
        self.clock += seconds
        self.slept += seconds

    def now(self):
        return self.clock

    def poll(self):
        self.clock += mod.POLL_SECS


class LinkWatchTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        mod.HEALTH_FILE = os.path.join(self.dir.name, "run", "link-health.json")

    def run_ticks(self, system, count):
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO) as logs:
            logging.info("start")
            for _ in range(count):
                watcher.tick()
                system.poll()
        return watcher, [line for line in logs.output if "link-watch" in line]

    def health(self):
        return json.loads(pathlib.Path(mod.HEALTH_FILE).read_text())

    def test_a_good_link_takes_no_step(self):
        system = FakeSystem([GOOD] * 10)
        watcher, logs = self.run_ticks(system, 10)
        self.assertEqual(system.steps, [])
        self.assertEqual(self.health()["state"], "ok")

    def test_one_failed_check_is_not_yet_a_hang(self):
        system = FakeSystem([GOOD, HUNG, GOOD, GOOD])
        self.run_ticks(system, 4)
        self.assertEqual(system.steps, [])

    def test_a_hung_wifi_starts_mobile_data_and_reconnects_wifi(self):
        system = FakeSystem([HUNG] * 3, fixes={"reconnect"})
        _, logs = self.run_ticks(system, 3)
        self.assertEqual(system.steps, ["mobile_up", "reconnect"])
        text = "\n".join(logs)
        self.assertIn("step=mobile_up result=ok", text)
        self.assertIn("step=reconnect result=ok", text)
        self.assertIn("internet reachable again", text)
        self.assertEqual(self.health()["state"], "ok")

    def test_the_ladder_climbs_and_fits_in_a_minute(self):
        system = FakeSystem([HUNG] * 20, fixes={"driver"})
        start = system.clock
        self.run_ticks(system, 3)
        self.assertEqual(system.steps, ["mobile_up", "reconnect", "radio", "driver"])
        # First failing check to a repaired link: two polls and the waits after each step.
        elapsed = (mod.DEGRADED_POLLS * mod.POLL_SECS) + system.slept
        self.assertLessEqual(elapsed, 60.0)
        self.assertLessEqual(system.clock - start - mod.POLL_SECS, 60.0)

    def test_a_ladder_that_fails_waits_before_it_repeats(self):
        system = FakeSystem([HUNG] * 200)
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            for _ in range(3):
                watcher.tick()
                system.poll()
            first = list(system.steps)
            self.assertEqual(first, ["mobile_up", "reconnect", "radio", "driver"])
            for _ in range(5):
                watcher.tick()
                system.poll()
            self.assertEqual(system.steps, first, "inside the cooldown nothing new is tried")
            self.assertEqual(self.health()["state"], "offline")
            system.clock += mod.COOLDOWN_SECS
            watcher.tick()
        self.assertGreater(len(system.steps), len(first), "after the cooldown it tries again")

    def test_with_mobile_data_off_it_is_not_switched_on(self):
        off = Obs("limited", "wlan0", "Home", True, "limited", "Mobile data", False, False)
        system = FakeSystem([off] * 3, fixes={"reconnect"})
        _, logs = self.run_ticks(system, 3)
        self.assertNotIn("mobile_up", system.steps)
        self.assertIn("mobile data is off", "\n".join(logs))

    def test_a_phone_without_a_mobile_connection_says_so(self):
        none = Obs("limited", "wlan0", "Home", True, "limited", None, False, False)
        system = FakeSystem([none] * 3, fixes={"reconnect"})
        _, logs = self.run_ticks(system, 3)
        self.assertIn("no mobile data connection exists", "\n".join(logs))

    def test_no_wifi_in_range_only_starts_mobile_data(self):
        alone = Obs("none", "wlan0", None, False, None, "Mobile data", True, False)
        system = FakeSystem([alone] * 3)
        self.run_ticks(system, 3)
        self.assertEqual(system.steps, ["mobile_up"])

    def test_wifi_hung_while_mobile_data_carries_traffic_is_still_repaired(self):
        on_mobile = Obs("full", "wlan0", "Home", True, "limited", "Mobile data", True, True)
        system = FakeSystem([on_mobile] * 3, fixes={"radio"})
        self.run_ticks(system, 3)
        self.assertEqual(system.steps, ["reconnect", "radio"])

    def test_mobile_data_already_up_is_not_started_again(self):
        up = Obs("limited", "wlan0", "Home", True, "limited", "Mobile data", True, True)
        system = FakeSystem([up] * 3, fixes={"reconnect"})
        self.run_ticks(system, 3)
        self.assertNotIn("mobile_up", system.steps)

    def test_a_failing_step_is_logged_and_the_ladder_goes_on(self):
        system = FakeSystem([HUNG] * 3, fixes={"radio"})
        original = system.step

        def step(name, observation):
            ok, detail = original(name, observation)
            return (False, "no carrier") if name == "reconnect" else (ok, detail)

        system.step = step
        _, logs = self.run_ticks(system, 3)
        self.assertIn("step=reconnect result=failed (no carrier)", "\n".join(logs))
        self.assertEqual(system.steps, ["mobile_up", "reconnect", "radio"])

    def test_a_call_in_progress_keeps_wifi_untouched(self):
        on_call = Obs("limited", "wlan0", "Home", True, "limited", "Mobile data", True, False, True)
        system = FakeSystem([on_call] * 6)
        _, logs = self.run_ticks(system, 6)
        self.assertEqual(system.steps, ["mobile_up"], "only mobile data is started during a call")
        self.assertEqual(sum("call is in progress" in line for line in logs), 1, "said once, not every poll")

    def test_the_wifi_ladder_runs_once_the_call_has_ended(self):
        on_call = Obs("limited", "wlan0", "Home", True, "limited", "Mobile data", True, True, True)
        system = FakeSystem([on_call] * 3 + [HUNG] * 4, fixes={"reconnect"})
        self.run_ticks(system, 6)
        self.assertEqual(system.steps[-1], "reconnect")
        self.assertNotIn("radio", system.steps)

    def test_each_failed_ladder_doubles_the_wait_up_to_a_limit(self):
        system = FakeSystem([HUNG] * 500)
        watcher = mod.Watcher(system)
        waits = []
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            for _ in range(2):
                watcher.tick()
                system.poll()
            for _ in range(6):
                before = len(system.steps)
                while len(system.steps) == before:
                    watcher.tick()
                    system.poll()
                    system.clock += 5
                waits.append(round(watcher.cooldown_until - system.clock))
                system.clock = watcher.cooldown_until
        # Each ladder's own duration is inside the cooldown, so compare the cooldown lengths directly.
        self.assertLessEqual(max(waits), mod.MAX_COOLDOWN_SECS)
        self.assertGreater(waits[2], waits[0])
        self.assertGreaterEqual(watcher.failed_ladders, 6)

    def test_the_driver_is_not_reloaded_again_within_half_an_hour(self):
        system = FakeSystem([HUNG] * 500)
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO) as logs:
            logging.info("start")
            for _ in range(2):
                watcher.tick()
                system.poll()
            self.assertEqual(system.steps.count("driver"), 1)
            system.clock = watcher.cooldown_until
            for _ in range(3):
                watcher.tick()
                system.poll()
            self.assertEqual(system.steps.count("driver"), 1, "second ladder skips the driver")
            self.assertIn("step=driver skipped", "\n".join(logs.output))
            system.clock += mod.DRIVER_RELOAD_GAP_SECS
            system.clock = max(system.clock, watcher.cooldown_until)
            for _ in range(3):
                watcher.tick()
                system.poll()
        self.assertEqual(system.steps.count("driver"), 2, "after the gap it may reload again")


    def test_a_wifi_that_stays_hung_while_mobile_data_works_is_repaired_less_and_less(self):
        # The phone is online over mobile data; Wi-Fi is associated but passes nothing and no repair helps.
        on_mobile = Obs("full", "wlan0", "Home", True, "limited", "Mobile data", True, True)
        system = FakeSystem([on_mobile] * 100000)
        watcher = mod.Watcher(system)
        ladders = 0
        start = system.clock
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            before = 0
            while system.clock - start < 3600:
                watcher.tick()
                system.poll()
                if len(system.steps) > before:
                    ladders += 1 if system.steps[before:][0] == "reconnect" else 0
                    before = len(system.steps)
        self.assertLessEqual(ladders, 8, "an hour of a dead Wi-Fi is not 26 ladders")
        self.assertEqual(self.health()["state"], "degraded")
        self.assertGreaterEqual(watcher.failed_ladders, 4)

    def test_a_long_call_with_wifi_hung_logs_the_bad_link_once(self):
        on_call = Obs("full", "wlan0", "Home", True, "limited", "Mobile data", True, True, True)
        system = FakeSystem([on_call] * 200)
        _, logs = self.run_ticks(system, 120)  # ten minutes
        self.assertEqual(sum("link is bad" in line for line in logs), 0)
        self.assertEqual(sum("call is in progress" in line for line in logs), 1)
        self.assertEqual(system.steps, [])

    def test_no_mobile_connection_is_said_once_not_every_poll(self):
        none = Obs("none", "wlan0", None, False, None, None, False, False)
        system = FakeSystem([none] * 50)
        _, logs = self.run_ticks(system, 50)
        self.assertEqual(sum("no mobile data connection exists" in line for line in logs), 1)

    def test_the_real_ladder_stays_near_a_minute(self):
        # Worst case on the phone: the failing checks, each step's own wait and a few seconds of command time each.
        commands = 4 * 6.0
        total = mod.DEGRADED_POLLS * mod.POLL_SECS + sum(mod.STEP_WAIT.values()) + commands
        self.assertLessEqual(total, 65.0)

    def test_reconnect_recovery_completes_under_30_seconds(self):
        # Real-world path: 2 bad polls, reconnect runs and Wi-Fi comes up after 6 s of connecting/DHCP.
        connecting = Obs("none", "wlan0", "Home", False, None, "Mobile data", True, False, wifi_connecting=True)
        good_5g = Obs("full", "wlan0", "Home", True, "full", "Mobile data", True, False, wifi_freq_mhz=5180, wifi_signal=72)
        system = FakeSystem([HUNG, HUNG] + [connecting] * 6 + [good_5g] * 5)
        start = system.clock
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO) as logs:
            watcher.tick()
            system.poll()
            watcher.tick()
        elapsed = system.clock - start
        self.assertEqual(system.steps, ["mobile_up", "reconnect"])
        self.assertLess(elapsed, 30.0)
        self.assertEqual(watcher.failed_ladders, 0)
        self.assertEqual(self.health()["state"], "ok")
        self.assertEqual(self.health()["wifi_band"], "5GHz")
        self.assertEqual(self.health()["wifi_freq_mhz"], 5180)
        self.assertEqual(self.health()["wifi_signal"], 72)
        self.assertIn("internet reachable again", "\n".join(logs.output))

    def test_adaptive_wait_rides_out_11s_dhcp_after_radio_without_false_cooldown(self):
        # Today's OnePlus 6 log showed 11 s from radio-on to DHCP CONNECTED_GLOBAL.
        disconnected = Obs("none", "wlan0", None, False, None, "Mobile data", False, False)
        connecting = Obs("none", "wlan0", "Home", False, None, "Mobile data", False, False, wifi_connecting=True)
        # Reconnect stays hung for 5 observations (escalates early at STEP_SETTLE_SECS=4s), then radio takes 11 s.
        script = (
            [HUNG, HUNG]  # 2 degraded polls trigger ladder
            + [HUNG] * 5  # reconnect immediately settled + still hung -> early escalation at 4 s
            + [disconnected] * 7 + [connecting] * 4 + [GOOD] * 3  # 11 s radio-on + DHCP -> succeeds!
        )
        system = FakeSystem(script)
        start = system.clock
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            system.poll()
            watcher.tick()
        self.assertEqual(system.steps, ["mobile_up", "reconnect", "radio"])
        self.assertLess(system.clock - start, 30.0)
        self.assertEqual(watcher.failed_ladders, 0, "11 s DHCP must finish without tripping a failed ladder")
        self.assertEqual(self.health()["state"], "ok")

    def test_prefers_5ghz_when_healthy_with_cooldown_and_call_guard(self):
        on_24_with_5g = Obs(
            "full", "wlan0", "Koti_B77D", True, "full", "Mobile data", True, False,
            wifi_freq_mhz=2412, wifi_signal=55, preferred_5ghz_bssid="54:83:3A:D8:B7:7E",
        )
        on_call = Obs(
            "full", "wlan0", "Koti_B77D", True, "full", "Mobile data", True, False,
            call_active=True, wifi_freq_mhz=2412, wifi_signal=55, preferred_5ghz_bssid="54:83:3A:D8:B7:7E",
        )
        # During a call: never roam.
        call_sys = FakeSystem([on_call] * 6)
        self.run_ticks(call_sys, 6)
        self.assertEqual(call_sys.steps, [])

        # Healthy without call: roams after ROAM_5GHZ_STABLE_POLLS, then respects cooldown.
        system = FakeSystem([on_24_with_5g] * 10)
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            for _ in range(5):
                watcher.tick()
                system.poll()
            self.assertEqual(system.steps, ["prefer_5ghz"])
            self.assertEqual(self.health()["wifi_band"], "2.4GHz")
            system.clock += mod.ROAM_5GHZ_COOLDOWN_SECS
            for _ in range(mod.ROAM_5GHZ_STABLE_POLLS):
                watcher.tick()
                system.poll()
        self.assertEqual(system.steps, ["prefer_5ghz", "prefer_5ghz"])

    def test_wifi_ladder_does_not_abort_when_wifi_disconnects_while_mobile_or_usb_is_online(self):
        # Mobile data (or usb0) keeps connectivity="full" while wlan0 disconnects/associates during repair.
        hung_online = Obs("full", "wlan0", "Home", True, "none", "Mobile data", True, True)
        disc_online = Obs("full", "wlan0", None, False, None, "Mobile data", True, True)
        conn_online = Obs("full", "wlan0", "Home", False, None, "Mobile data", True, True, wifi_connecting=True)

        # Case 1: reconnect & radio transition through disconnected/connecting back to hung; driver finally fixes it.
        script = (
            [hung_online, hung_online]
            + [disc_online, conn_online] + [hung_online] * 4  # reconnect: does NOT abort on disc/conn; escalates at 4s
            + [disc_online, conn_online] + [hung_online] * 4  # radio: does NOT abort on disc/conn; escalates at 4s
            + [disc_online, conn_online, GOOD]                # driver: succeeds when Wi-Fi itself recovers!
        )
        system = FakeSystem(script)
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            system.poll()
            watcher.tick()
        self.assertEqual(system.steps, ["reconnect", "radio", "driver"])
        self.assertEqual(watcher.failed_ladders, 0)
        self.assertEqual(self.health()["state"], "ok")

        # Case 2: entire ladder leaves wlan0 disconnected while mobile/usb0 stays online -> counts as failed & backs off!
        stuck_disc = FakeSystem([hung_online, hung_online] + [disc_online] * 60)
        watcher2 = mod.Watcher(stuck_disc)
        with self.assertLogs(level=logging.INFO):
            watcher2.tick()
            stuck_disc.poll()
            watcher2.tick()
        self.assertEqual(stuck_disc.steps, ["reconnect", "radio", "driver"])
        self.assertEqual(watcher2.failed_ladders, 1)
        self.assertGreaterEqual(watcher2.cooldown_until - stuck_disc.clock, mod.COOLDOWN_SECS)
        self.assertEqual(self.health()["state"], "degraded")

    def test_wait_for_step_uses_wall_clock_time_when_observe_is_slow(self):
        # Each black-holed observe() takes ~3.5 s (1 s ping + 2 s curl + nmcli); _wait_for_step must bound wall-clock time.
        class SlowObserveSystem(FakeSystem):
            def __init__(self, observations, fixes=()):
                super().__init__(observations, fixes=fixes)
                self.observe_calls = 0

            def observe(self):
                self.observe_calls += 1
                self.clock += 3.5
                return super().observe()

        system = SlowObserveSystem([HUNG] * 40, fixes={"driver"})
        start = system.clock
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            system.poll()
            watcher.tick()
        elapsed = system.clock - start
        self.assertEqual(system.steps, ["mobile_up", "reconnect", "radio", "driver"])
        self.assertLessEqual(elapsed, 35.0, f"slow observe must not inflate step waits (took {elapsed:.1f}s)")
        # 2 initial polls + at most 2 observes for reconnect + 2 for radio + 1 for driver = <= 7 observes total.
        self.assertLessEqual(system.observe_calls, 8)

    def test_wifi_radio_off_cellular_only_never_touches_wifi(self):
        cell_ok = mod.parse_observation(
            "full", "wlan0:wifi:unavailable:\nqrtr0:gsm:connected:Mobile data\n", None, "Mobile data:gsm:yes:yes\n"
        )
        s_ok = FakeSystem([cell_ok] * 5)
        self.run_ticks(s_ok, 5)
        self.assertEqual(s_ok.steps, [])
        self.assertEqual(self.health()["state"], "ok")

        cell_down = mod.parse_observation(
            "none", "wlan0:wifi:unavailable:\nqrtr0:gsm:disconnected:\n", None, "Mobile data:gsm:yes:no\n"
        )
        s_down = FakeSystem([cell_down] * 5)
        self.run_ticks(s_down, 5)
        self.assertEqual(s_down.steps, ["mobile_up"], "cellular-only mode never runs any Wi-Fi step")

    def test_cellular_only_recovery_waits_for_mobile_up_without_spurious_cooldown(self):
        cell_down = Obs("none", "wlan0", None, False, None, "Mobile data", True, False, wifi_radio_on=True, wwan_radio_on=True)
        cell_up = Obs("full", "wlan0", None, False, None, "Mobile data", True, True, wifi_radio_on=True, wwan_radio_on=True)
        # Two degraded polls trigger mobile_up; LTE comes up 3 seconds later inside _recover().
        system = FakeSystem([cell_down, cell_down, cell_down, cell_down, cell_down, cell_up])
        watcher, logs = self.run_ticks(system, 2)
        self.assertEqual(system.steps, ["mobile_up"])
        self.assertFalse(watcher.offline, "cellular recovery within MOBILE_WAIT_SECS must not mark offline")
        self.assertEqual(watcher.failed_ladders, 0, "must not trip failed_ladders / 120s cooldown when mobile_up succeeds")
        self.assertEqual(self.health()["state"], "ok")
        self.assertIn("internet reachable again", "\n".join(logs))

    def test_airplane_mode_leaves_radios_alone_and_avoids_cooldown(self):
        airplane = Obs("none", "wlan0", None, False, None, "Mobile data", True, False, wifi_radio_on=False, wwan_radio_on=False)
        cell_down = Obs("none", "wlan0", None, False, None, "Mobile data", True, False, wifi_radio_on=True, wwan_radio_on=True)
        cell_up = Obs("full", "wlan0", None, False, None, "Mobile data", True, True, wifi_radio_on=True, wwan_radio_on=True)
        system = FakeSystem([airplane, airplane, airplane, cell_down, cell_down, cell_up])
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO) as logs:
            logging.info("start")
            for _ in range(3):
                seen = watcher.tick()
                self.assertEqual(watcher.next_wait_secs(seen), mod.IDLE_WAIT_SECS)
                system.poll()
            self.assertEqual(system.steps, [], "airplane mode must not touch radios or trigger steps")
            self.assertEqual(watcher.failed_ladders, 0)
            self.assertEqual(sum("airplane mode" in line.lower() for line in logs.output), 1)
            # Turning Wi-Fi back on exits airplane mode and allows mobile_up after DEGRADED_POLLS without stale cooldown.
            watcher.tick()
            system.poll()
            watcher.tick()
        self.assertEqual(system.steps, ["mobile_up"])
        self.assertEqual(self.health()["state"], "ok")

    def test_wwan_disabled_with_wifi_on_re_enables_wwan_and_modem_then_mobile_up(self):
        # Exact 14:11Z phone state: Wi-Fi radio ON (not associated), WWAN disabled, Mobile data switch ON.
        wwan_off = Obs("none", "wlan0", None, False, None, "Mobile data", True, False, wifi_radio_on=True, wwan_radio_on=False)
        wwan_on = Obs("none", "wlan0", None, False, None, "Mobile data", True, False, wifi_radio_on=True, wwan_radio_on=True)
        cell_up = Obs("full", "wlan0", None, False, None, "Mobile data", True, True, wifi_radio_on=True, wwan_radio_on=True)
        system = FakeSystem([wwan_off, wwan_off, wwan_off, wwan_on, cell_up])
        watcher, _ = self.run_ticks(system, 2)
        self.assertEqual(system.steps[:2], ["wwan_enable", "mobile_up"])
        self.assertEqual(watcher.failed_ladders, 0)
        self.assertEqual(self.health()["state"], "ok")

    def test_hung_active_mobile_bearer_bounces_via_mobile_reconnect_and_respects_active_call(self):
        stale_on_call = Obs("limited", "wlan0", None, False, None, "Mobile data", True, True, call_active=True, wifi_radio_on=True, wwan_radio_on=True)
        stale_idle = Obs("limited", "wlan0", None, False, None, "Mobile data", True, True, call_active=False, wifi_radio_on=True, wwan_radio_on=True)
        cell_up = Obs("full", "wlan0", None, False, None, "Mobile data", True, True, call_active=False, wifi_radio_on=True, wwan_radio_on=True)
        system = FakeSystem([stale_on_call, stale_on_call, stale_on_call, stale_idle, stale_idle, cell_up])
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO) as logs:
            logging.info("start")
            for _ in range(3):
                seen = watcher.tick()
                if watcher.bad_polls >= mod.DEGRADED_POLLS:
                    self.assertEqual(watcher.next_wait_secs(seen), mod.CALL_WAIT_SECS)
                system.poll()
            self.assertEqual(system.steps, [], "must never bounce active mobile bearer during a call")
            self.assertEqual(watcher.failed_ladders, 0)
            watcher.tick()
        self.assertEqual(system.steps, ["mobile_reconnect"])
        self.assertEqual(watcher.failed_ladders, 0)
        self.assertEqual(self.health()["state"], "ok")
        self.assertIn("call is in progress", "\n".join(logs.output))

    def test_mobile_up_failure_with_wwan_enabled_or_unknown_retries_until_qrtr0_ready(self):
        for initial_wwan in (True, None):
            with self.subTest(initial_wwan=initial_wwan):
                cell_down = Obs(
                    "none", "wlan0", None, False, None, "Mobile data", True, False,
                    wifi_radio_on=True, wwan_radio_on=initial_wwan,
                )
                cell_up = Obs(
                    "full", "wlan0", None, False, None, "Mobile data", True, True,
                    wifi_radio_on=True, wwan_radio_on=True,
                )

                class SlowModemSystem(FakeSystem):
                    def __init__(self):
                        super().__init__([cell_down])
                        self.ready_at = None

                    def step(self, name, observation):
                        self.steps.append(name)
                        if name == "mobile_up":
                            if self.ready_at is None:
                                # Simulate internal modem-enable starting qrtr0 init; ready 4 s later.
                                self.ready_at = self.clock + 4.0
                                return False, "Error: device qrtr0 not available"
                            if self.clock < self.ready_at:
                                return False, "Error: device qrtr0 not available"
                            self.fixed = True
                            return True, ""
                        return True, ""

                    def observe(self):
                        return cell_up if self.fixed else cell_down

                system = SlowModemSystem()
                watcher, logs = self.run_ticks(system, 2)
                self.assertEqual(system.steps, ["mobile_up", "mobile_up", "mobile_up"])
                self.assertFalse(watcher.offline, "delayed qrtr0 readiness must recover within MOBILE_WAIT_SECS")
                self.assertEqual(watcher.failed_ladders, 0, "must not enter 120 s failed-ladder cooldown")
                self.assertEqual(self.health()["state"], "ok")
                self.assertIn("internet reachable again", "\n".join(logs))


class AccessPointGuardTest(unittest.TestCase):
    """An access point that keeps dropping the phone is left out for a while (row 1920)."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        mod.HEALTH_FILE = os.path.join(self.dir.name, "link-health.json")
        self.system = FakeSystem([GOOD])
        self.near(WEAK)
        self.watcher = mod.Watcher(self.system)
        self.guard = self.watcher.guard
        self.logs = []
        handler = logging.Handler()
        handler.emit = lambda record: self.logs.append(record.getMessage())
        root = logging.getLogger()
        old = root.level
        root.addHandler(handler)
        root.setLevel(logging.INFO)
        self.addCleanup(lambda: (root.removeHandler(handler), root.setLevel(old)))
        self.watcher.tick()
        self.assertEqual(self.system.told, [None], "what an earlier run left behind is undone at the start")
        self.system.told.clear()

    def near(self, in_use, others=True):
        self.system.near = [mod.AccessPoint(AP + "5", "Home", WEAK, in_use == WEAK)]
        if others:
            self.system.near.append(mod.AccessPoint(AP + "2", "Home", BETTER, in_use == BETTER))

    def see(self, observation):
        self.system.observations = [observation]
        self.watcher.tick()

    def lose(self, times=1, path=AP + "5", gap=40):
        woke = False
        for _ in range(times):
            self.guard.event(active_line(path))
            saved, self.system.near = self.system.near, [mod.AccessPoint(a.path, a.ssid, a.bssid) for a in self.system.near]
            woke = self.guard.event(active_line("/"))
            self.system.near = saved
            self.system.clock += gap
        return woke

    def move_to_the_better_one(self):
        self.guard.event(active_line(AP + "2"))
        self.near(BETTER)

    def leave_out(self):
        self.see(GOOD)
        self.system.told.clear()
        self.near(WEAK)
        self.assertTrue(self.lose(3))
        self.assertEqual(self.system.told, [WEAK])
        self.move_to_the_better_one()
        self.see(GOOD)
        self.assertEqual(self.guard.left_out, WEAK)
        self.system.told.clear()

    def assert_allowed(self, why):
        self.assertIsNone(self.guard.left_out)
        self.assertEqual(self.system.told[:1], [None])
        self.assertIn(why, [line for line in self.logs if "access point" in line][-1])

    def test_three_losses_leave_it_out_for_half_an_hour_and_say_so_once_without_names(self):
        self.assertFalse(self.lose(2))
        self.assertEqual(self.system.told, [])
        self.assertTrue(self.lose())
        self.assertEqual(self.system.told, [WEAK])
        told = [line for line in self.logs if "access point" in line]
        self.assertEqual(told, ["link-watch: access point left out for 30 min after 3 lost connections in 80 s; another one of the network is used"])
        self.move_to_the_better_one()
        self.system.told.clear()
        self.system.clock = self.guard.until - 2
        self.see(GOOD)
        self.assertEqual(self.system.told, [])
        self.system.clock += 2
        self.see(GOOD)
        self.assert_allowed("the time is over")
        for name in ("Home", WEAK, BETTER):
            self.assertNotIn(name, "\n".join(self.logs))

    def test_losses_far_apart_do_not_add_up(self):
        self.lose(6, gap=mod.LOSS_WINDOW_SECS / 2)
        self.assertEqual(self.system.told, [])

    def test_the_only_access_point_is_never_left_out(self):
        self.near(WEAK, others=False)
        self.lose(10)
        self.system.near.append(mod.AccessPoint(AP + "9", "Neighbour", "02:00:00:00:00:09"))
        self.lose(10)
        self.assertEqual(self.system.told, [])

    def test_a_move_from_one_access_point_to_another_is_not_a_loss(self):
        for _ in range(10):
            self.guard.event(active_line(AP + "5"))
            self.guard.event(active_line(AP + "2"))
        self.assertEqual(self.guard.losses, {})

    def test_ending_the_connection_by_hand_is_not_a_loss(self):
        for _ in range(10):
            self.guard.event(state_line(100, 90, 0))
            self.guard.event(active_line(AP + "5"))
            self.guard.event(state_line(110, 100, 39))
            self.guard.event(active_line("/"))
        self.assertEqual(self.guard.losses, {})

    def lose_on_purpose(self, times):
        for _ in range(times):
            self.guard.event(active_line(AP + "5"))
            self.system.on_purpose = True
            self.near(None)
            self.guard.event(active_line("/"))
            self.system.clock += 40

    def test_leaving_on_purpose_is_not_a_loss(self):
        self.lose_on_purpose(10)
        self.assertEqual((self.system.told, self.guard.losses), ([], {}))
        self.assertIn("not a lost connection", self.logs[-1])
        for name in ("Home", WEAK, BETTER):
            self.assertNotIn(name, "\n".join(self.logs))

    def test_real_losses_count_between_leaves_on_purpose(self):
        for _ in range(2):
            self.lose()
            self.lose_on_purpose(1)
        self.assertEqual(self.system.told, [])
        self.lose()
        self.assertEqual(self.system.told, [WEAK])

    def test_a_leave_on_purpose_before_this_connection_does_not_hide_a_loss(self):
        self.system.on_purpose = True  # it went straight to another one, so no loss was seen then
        self.lose(3)
        self.assertEqual(self.system.told, [WEAK])

    def test_signals_of_other_devices_do_not_count(self):
        self.leave_out()
        self.guard.event(state_line(30, 100, 39, "/org/freedesktop/NetworkManager/Devices/7"))
        self.assertEqual(self.guard.left_out, WEAK)

    def test_it_is_allowed_again_when_the_other_one_is_gone(self):
        self.leave_out()
        self.assertTrue(self.guard.event(active_line("/")), "a loss during the time is looked at now")
        self.near(None)
        self.see(GOOD)
        self.assertEqual(self.guard.left_out, WEAK, "a short gap changes nothing")
        self.assertEqual(self.watcher.next_wait_secs(GOOD), mod.POLL_SECS)
        self.system.clock += mod.ALONE_SECS
        self.see(HUNG)
        self.assert_allowed("no other one can be used")
        self.assertEqual(self.system.steps, [], "before any repair step")

    def test_a_repair_that_starts_sooner_can_use_it_again(self):
        self.leave_out()
        self.guard.event(active_line("/"))
        self.near(None)
        at_step = []
        step = self.system.step
        self.system.step = lambda name, seen: (at_step.append((name, self.guard.left_out)), step(name, seen))[1]
        self.system.fixes = {"reconnect"}
        for _ in range(mod.DEGRADED_POLLS):
            self.see(HUNG)
            self.system.clock += 1
        self.assertEqual([left_out for name, left_out in at_step if name == "reconnect"], [None])
        self.assertIn("link-watch: access point allowed again (no other one can be used)", self.logs)

    def test_it_is_allowed_again_at_once_when_no_other_one_is_in_the_list(self):
        self.leave_out()
        self.near(None, others=False)
        self.see(GOOD)
        self.assert_allowed("no other one can be used")

    def test_a_short_gap_on_the_other_one_changes_nothing(self):
        self.leave_out()
        self.near(None)
        self.see(GOOD)
        self.near(BETTER)
        self.system.clock += 4
        self.see(GOOD)
        self.system.clock += 60
        self.near(None)
        self.see(GOOD)
        self.assertEqual(self.guard.left_out, WEAK)

    def test_changing_the_wifi_by_hand_wins(self):
        self.leave_out()
        self.guard.event(state_line(110, 100, 60))
        self.assert_allowed("changed, switched off or restarted")
        self.leave_out()
        self.see(Obs("full", "wlan0", "Cafe", True, "full", "Mobile data", True, False))
        self.assert_allowed("changed, switched off or restarted")

    def test_airplane_mode_and_a_switched_off_wifi_end_it(self):
        self.leave_out()
        self.guard.event(state_line(20, 100, 2))
        self.assert_allowed("changed, switched off or restarted")
        self.leave_out()
        self.see(Obs("none", "wlan0", None, False, None, "Mobile data", True, False, wifi_radio_on=False, wwan_radio_on=False))
        self.assert_allowed("changed, switched off or restarted")

    def test_when_the_wifi_program_does_not_answer_the_order_is_given_again(self):
        self.leave_out()
        self.system.obeys = False
        self.guard.event(state_line(20, 100, 10))
        self.assertIsNone(self.guard.left_out)
        self.see(GOOD)
        self.system.obeys = True
        self.see(GOOD)
        self.assertEqual(self.system.told, [None, None, None])
        self.see(GOOD)
        self.assertEqual(len(self.system.told), 3, "confirmed once is enough")

    def test_a_failed_order_leaves_nothing_out(self):
        self.system.obeys = False
        self.assertTrue(self.lose(3), "it may have been obeyed all the same (no answer in time), so look again now")
        self.assertIsNone(self.guard.left_out)
        self.assertIn("could not be left out", self.logs[-1])
        self.system.obeys = True
        self.see(GOOD)
        self.assertEqual(self.system.told, [WEAK, None], "and undo it")

    def test_the_access_point_in_use_again_is_not_taken_away(self):
        for _ in range(4):
            self.guard.event(active_line(AP + "5"))
            self.guard.event(active_line("/"))
        self.assertEqual(self.system.told, [], "the list says the phone is already back on it")

    def test_the_5_ghz_nudge_does_not_go_to_the_one_left_out(self):
        self.leave_out()
        slow = Obs("full", "wlan0", "Home", True, "full", wifi_freq_mhz=2412, wifi_signal=50, preferred_5ghz_bssid=WEAK.lower())
        for _ in range(4):
            self.see(slow)
        self.assertEqual(self.system.steps, [])

    def test_ending_the_service_allows_everything_again(self):
        self.leave_out()
        self.guard.close()
        self.assert_allowed("the link watch ends")

    def test_ending_the_service_asks_again_when_the_wifi_program_does_not_answer(self):
        self.leave_out()
        answers = iter([False, False, True])
        self.system.leave_out = lambda _device, bssid: self.system.told.append(bssid) or next(answers)
        self.guard.close()
        self.assertEqual(self.system.told, [None, None, None])
        self.assertTrue(self.guard.clean)

    def test_the_log_says_when_a_later_try_worked(self):
        self.leave_out()
        self.system.obeys = False
        self.guard.before_repair()
        lines = lambda: [line for line in self.logs if "allowed again" in line]
        self.assertEqual(lines()[-1], "link-watch: access point could not be allowed again yet, will be tried again (no other one can be used)")
        before = len(lines())
        self.see(GOOD)
        self.assertEqual(len(lines()), before)
        self.system.obeys = True
        self.see(GOOD)
        self.see(GOOD)
        self.assertEqual(lines()[before:], ["link-watch: access point allowed again (no other one can be used)"])

    def test_a_stop_in_the_middle_of_allowing_is_finished(self):
        self.leave_out()
        obey = self.system.leave_out

        def stopped(_device, _bssid):
            raise SystemExit(0)

        self.system.leave_out = stopped
        with self.assertRaises(SystemExit):
            self.guard.before_repair()
        self.system.leave_out = obey
        self.guard.close()
        self.assertEqual(self.system.told, [None])
        self.assertTrue(self.guard.clean)

    def test_the_service_stop_reaches_only_the_watch_itself(self):
        unit = pathlib.Path(__file__).parents[1] / "bundle/network/chariox-link-watch.service"
        self.assertIn("\nKillMode=mixed\n", unit.read_text())

    def test_the_time_is_kept_and_the_next_look_comes_in_time(self):
        self.leave_out()
        self.system.clock = self.guard.until - 10
        self.assertEqual(self.watcher.next_wait_secs(GOOD), 10)
        self.system.clock = self.guard.until - 1000
        self.assertEqual(self.watcher.next_wait_secs(GOOD), mod.WIFI_IDLE_SECS)


class KernelLogTest(unittest.TestCase):
    """The lines are the ones of the phone's kernel; a socket stands in for /dev/kmsg, one record per read."""

    def setUp(self):
        ours, self.kernel = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        ours.setblocking(False)
        self.addCleanup(self.kernel.close)
        self.addCleanup(ours.close)
        self.system = mod.NmSystem()
        self.system.kernel_log.fd = ours.fileno()

    def says(self, *lines):
        for number, line in enumerate(lines):
            self.kernel.send(f"6,{number},5140900,-;{line}\n SUBSYSTEM=net\n".encode())
        return self.system.left_on_purpose()

    def test_a_channel_change_and_a_wider_access_point_are_on_purpose(self):
        self.assertTrue(self.says("wlan0: driver doesn't support chan-switch with channel contexts", "wlan0: deauthenticated"))
        self.assertFalse(self.says(), "asked once")
        self.assertTrue(self.says("ath10k_snoc 18800000.wifi: vdev 0 runs 20 MHz, the AP has 80 MHz now: connecting again"))

    def test_a_move_of_the_phone_itself_is_on_purpose(self):
        move = "wlan0: disconnect from AP 02:00:00:00:00:02 for new auth to 02:00:00:00:00:05"
        self.assertTrue(self.says(move, "wlan0: authenticated", "wlan0: associated"))
        self.assertFalse(self.says(move, "wlan0: associated", "wlan0: Connection to AP 02:00:00:00:00:05 lost"), "a loss after it counts")
        self.assertTrue(self.says(
            "ath10k_snoc 18800000.wifi: vdev 0 runs 20 MHz, the AP has 80 MHz now: connecting again",
            "wlan0: Connection to AP 02:00:00:00:00:05 lost",
        ), "mac80211 says lost here too")

    def test_other_ends_are_not(self):
        self.assertFalse(self.says(
            "wlan0: Connection to AP 02:00:00:00:00:05 lost",
            "wlan0: AP 02:00:00:00:00:05 appears to change mode (expected VHT, found HT), disconnect",
            "wlan0: deauthenticated from 02:00:00:00:00:05 (Reason: 7=CLASS3_FRAME_FROM_NONASSOC_STA)",
            "ath10k_snoc 18800000.wifi: bandwidth changed, vdev kept",
        ))

    def test_records_that_were_overwritten_are_passed_over(self):
        read = [BrokenPipeError(), b"6,9,1,-;wlan0: driver doesn't support chan-switch with channel contexts\n", BlockingIOError()]
        with unittest.mock.patch.object(mod.os, "read", side_effect=read):
            self.assertTrue(self.system.left_on_purpose())

    def test_without_a_kernel_log_every_loss_counts(self):
        self.system.kernel_log = mod.KernelLog("/nonexistent/kmsg")
        self.assertFalse(self.system.left_on_purpose())


class WifiBackOnTest(unittest.TestCase):
    """Row 1988: a watch that ends between "radio off" and "radio on" must not leave Wi-Fi off. nmcli and modprobe are stand-ins."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        (self.dir / "bin").mkdir()
        (self.dir / "state").mkdir()
        (self.dir / "wifi").write_text("enabled")
        (self.dir / "wwan").write_text("enabled")
        (self.dir / "driver").write_text("loaded")
        self.script("nmcli", """case "$*" in
*"-f WIFI,WWAN radio") [ ! -e $D/mute ] || exit 1; echo "$(cat $D/wifi):$(cat $D/wwan)" ;;
"radio wifi off") echo disabled > $D/wifi; echo off >> $D/log ;;
"radio wifi on") [ ! -e $D/refuse ] || { echo refused >&2; exit 1; }; echo enabled > $D/wifi; echo on >> $D/log ;;
esac""")
        self.script("modprobe", """if [ "$1" = -r ]; then echo gone > $D/driver; elif [ -e $D/noload ]; then echo "no driver" >&2; exit 1; else echo loaded > $D/driver; fi""")
        for target, name, value in (
            (os.environ, "PATH", f"{self.dir}/bin:{os.environ['PATH']}"),
            (mod, "HEALTH_FILE", str(self.dir / "run/link-health.json")),
            (mod, "STEP_FILE", str(self.dir / "state/wifi-off.json")),
            (mod, "BOOT_ID_FILE", str(self.dir / "boot")),
        ):
            patch = unittest.mock.patch.dict(target, {name: value}) if target is os.environ else unittest.mock.patch.object(target, name, value, create=True)
            patch.start()
            self.addCleanup(patch.stop)
        (self.dir / "boot").write_text("boot-1")
        self.pause = lambda: None
        self.now = 5000.0
        clock = unittest.mock.patch.object(mod, "time", types.SimpleNamespace(sleep=lambda _secs: self.pause(), monotonic=lambda: self.now))
        clock.start()
        self.addCleanup(clock.stop)

    def script(self, name, body):
        path = self.dir / "bin" / name
        path.write_text(f"#!/bin/sh\nD={self.dir}\n{body}\n")
        path.chmod(0o755)

    def says(self, name):
        return (self.dir / name).read_text().strip()

    def put(self, **radios):
        for name, value in radios.items():
            (self.dir / name).write_text(value)

    def run_watch(self, during=None, end=SystemExit(0), hung=True, ticks=1):
        """One run of the service; `during` happens while the watch has Wi-Fi off, then the run ends with `end`."""
        test = self

        class Phone(mod.NmSystem):
            def observe(self):
                on = test.says("wifi") == "enabled"
                return HUNG if hung and on else Obs("full", "wlan0", "Home", on, "full" if on else None, "Mobile data", True, True)

            def leave_out(self, device, bssid):
                return True

            def wifi_device_path(self, device):
                return WIFI

            def access_points(self):
                return []

        def pause():
            if during is not None and test.says("wifi") == "disabled":
                during()
                raise end

        self.pause = pause
        monitor = unittest.mock.Mock()
        monitor.wait.side_effect = [None] * (ticks - 1) + [SystemExit(0)]
        with unittest.mock.patch.object(mod.signal, "signal"), unittest.mock.patch.object(mod, "DEGRADED_POLLS", 1), \
                unittest.mock.patch.object(mod, "LADDER", self.ladder), self.assertLogs(level=logging.INFO) as logs:
            try:
                mod.main([], Phone, lambda: monitor)
            except (SystemExit, KeyboardInterrupt):
                pass
        self.waits = [call.args[0] for call in monitor.wait.call_args_list]
        return "\n".join(line.split(":", 2)[-1] for line in logs.output)

    ladder = ("radio",)

    def crash(self, during=lambda: None):
        """A killed service runs no clean-up at all."""
        with unittest.mock.patch.object(mod.NmSystem, "finish_step", lambda self, last=False: None):
            self.run_watch(during)
        self.assertEqual(self.says("wifi"), "disabled")

    def test_a_stop_in_the_middle_of_a_step_switches_wifi_on_again(self):
        for step in ("radio", "driver"):
            with self.subTest(step):
                self.ladder = (step,)
                logs = self.run_watch(lambda: None)
                self.assertEqual((self.says("wifi"), self.says("driver")), ("enabled", "loaded"))
                self.assertIn(f"Wi-Fi is switched on again (step={step} was interrupted)", logs)
                self.assertFalse(os.path.exists(mod.STEP_FILE))

    def test_the_next_start_after_a_crash_switches_it_on_again(self):
        for step in ("radio", "driver"):
            with self.subTest(step):
                self.ladder = (step,)
                self.crash()
                self.now += 11
                logs = self.run_watch(hung=False)
                self.assertEqual((self.says("wifi"), self.says("driver")), ("enabled", "loaded"))
                self.assertIn("switched on again", logs)
                self.assertFalse(os.path.exists(mod.STEP_FILE))

    def test_also_after_a_restart_of_the_phone_that_kept_it_off(self):
        self.crash()
        self.put(boot="boot-2")
        self.now = 20.0
        self.run_watch(hung=False)
        self.assertEqual(self.says("wifi"), "enabled")

    def test_a_wifi_a_person_switched_off_stays_off(self):
        self.put(wifi="disabled")
        self.run_watch(hung=False, ticks=3)
        self.assertEqual(self.says("wifi"), "disabled")
        self.assertFalse((self.dir / "log").exists(), "no radio order at all")

    def test_switched_off_by_a_person_while_the_repair_runs(self):
        # The watch still believes in the hung Wi-Fi it saw before.
        for step in ("radio", "driver"):
            self.put(wifi="disabled")
            ok, why = mod.NmSystem().step(step, HUNG)
            self.assertEqual((ok, why, self.says("wifi")), (False, mod.WIFI_IS_OFF, "disabled"))
            self.assertFalse(os.path.exists(mod.STEP_FILE))

    def test_airplane_mode_switched_on_in_the_pause_of_a_finished_step(self):
        self.pause = lambda: self.put(wwan="disabled")
        for step in ("radio", "driver"):
            self.put(wifi="enabled", wwan="enabled")
            self.assertEqual(mod.NmSystem().step(step, HUNG), (False, mod.AIRPLANE_MODE))
            self.assertEqual((self.says("wifi"), self.says("driver")), ("disabled", "loaded"))

    def test_the_driver_step_still_runs_when_the_radio_step_could_not_switch_it_on(self):
        (self.dir / "refuse").touch()
        system = mod.NmSystem()
        self.assertEqual(system.step("radio", HUNG), (False, "refused"))
        (self.dir / "refuse").unlink()
        self.assertEqual(system.step("driver", HUNG), (True, ""))
        self.assertEqual((self.says("wifi"), system.step_open), ("enabled", False))

    def test_airplane_mode_that_cannot_be_read_is_not_overruled(self):
        self.pause = lambda: (self.put(wwan="disabled"), (self.dir / "mute").touch())
        system = mod.NmSystem()
        self.assertFalse(system.step("radio", HUNG)[0])
        self.assertEqual((self.says("wifi"), system.step_open), ("disabled", True))
        (self.dir / "mute").unlink()
        system.finish_step()
        self.assertEqual((self.says("wifi"), system.step_open), ("disabled", False))

    def test_airplane_mode_during_the_driver_step_still_counts_as_a_reload(self):
        self.pause = lambda: self.put(wwan="disabled")
        system = mod.NmSystem()
        system.observe, system.leave_out = lambda: HUNG, lambda _device, _bssid: True
        watcher = mod.Watcher(system)
        with unittest.mock.patch.object(mod, "DEGRADED_POLLS", 1), unittest.mock.patch.object(mod, "LADDER", ("driver",)):
            watcher.tick()
        self.assertEqual((self.says("wifi"), self.says("driver")), ("disabled", "loaded"))
        self.assertEqual(watcher.last_driver_reload, self.now, "not again within half an hour")

    def test_a_stop_before_the_note_is_written(self):
        for step in ("radio", "driver"):
            self.ladder = (step,)
            with unittest.mock.patch.object(mod.NmSystem, "_keep_note", side_effect=SystemExit(0)), \
                    unittest.mock.patch.object(mod.AccessPointGuard, "close") as close:
                self.run_watch()
            close.assert_called_once()
            self.assertEqual(self.says("wifi"), "enabled")

    def test_a_ladder_ends_when_a_person_has_switched_wifi_off(self):
        system = FakeSystem([HUNG])
        system.step = lambda name, _seen: (system.steps.append(name), (True, "") if name == "reconnect" else (False, mod.WIFI_IS_OFF))[1]
        watcher = mod.Watcher(system)
        for _ in range(2):
            watcher.tick()
        self.assertEqual(system.steps, ["mobile_up", "reconnect", "radio"])
        self.assertIsNone(watcher.last_driver_reload, "the driver was not reloaded")

    def test_a_person_who_switched_it_on_and_off_long_after_a_crash_wins(self):
        self.ladder = ("driver",)
        self.crash()
        self.now += 3600
        logs = self.run_watch(hung=False, ticks=2)
        self.assertEqual(self.says("driver"), "loaded", "or switching Wi-Fi on by hand would find no Wi-Fi")
        self.assertEqual(self.says("wifi"), "disabled")
        self.assertIn("left as it is", logs)
        self.assertFalse(os.path.exists(mod.STEP_FILE))

    def test_airplane_mode_switched_on_in_the_middle_of_a_step_wins(self):
        plane = lambda: self.put(wwan="disabled")
        for name, end in (("stop", lambda: self.run_watch(plane)), ("crash", lambda: self.crash(plane))):
            with self.subTest(name):
                self.put(wifi="enabled", wwan="enabled")
                end()
                self.assertEqual(self.says("wifi"), "disabled")
                self.run_watch(hung=False, ticks=3)
                self.assertEqual(self.says("wifi"), "disabled", "also at the next start")

    def test_and_wifi_comes_back_when_airplane_mode_ends(self):
        # The kernel noted Wi-Fi as "off before airplane mode", so nobody else switches it on.
        self.run_watch(lambda: self.put(wwan="disabled"))
        self.now += 3600
        self.run_watch(hung=False)
        self.assertEqual((self.says("wifi"), self.waits), ("disabled", [mod.IDLE_WAIT_SECS]), "no quick looks in airplane mode")
        self.put(wwan="enabled")
        system = mod.NmSystem()
        system.finish_step()
        self.assertEqual((self.says("wifi"), system.step_open), ("disabled", True), "the kernel checks its own switches first")
        self.now += mod.POLL_SECS
        system.finish_step()
        self.assertEqual((self.says("wifi"), system.step_open), ("enabled", False))
        self.assertFalse(os.path.exists(mod.STEP_FILE))

    def test_wifi_used_in_airplane_mode_is_switched_on_again(self):
        self.put(wwan="disabled")
        self.run_watch(lambda: None)
        self.assertEqual(self.says("wifi"), "enabled")

    def test_wifi_is_switched_on_even_when_the_driver_does_not_load(self):
        (self.dir / "noload").touch()
        ok, why = mod.NmSystem().step("driver", HUNG)
        self.assertEqual((ok, why, self.says("wifi")), (False, "no driver", "enabled"))

    def test_a_refused_order_is_given_again_soon(self):
        (self.dir / "refuse").touch()
        system = mod.NmSystem()
        self.assertEqual(system.step("radio", HUNG), (False, "refused"))
        watcher = mod.Watcher(system)
        system.observe = lambda: Obs("full", "wlan0", None, False, None, "Mobile data", True, True)
        seen = watcher.tick()
        self.assertLessEqual(watcher.next_wait_secs(seen), mod.POLL_SECS)
        (self.dir / "refuse").unlink()
        watcher.tick()
        self.assertEqual(self.says("wifi"), "enabled")
        self.assertEqual(watcher.next_wait_secs(seen), mod.IDLE_WAIT_SECS)

    def test_a_normal_step_leaves_nothing_behind(self):
        for step in ("radio", "driver"):
            self.assertEqual(mod.NmSystem().step(step, HUNG), (True, ""))
            self.assertEqual((self.says("wifi"), self.says("driver")), ("enabled", "loaded"))
            self.assertFalse(os.path.exists(mod.STEP_FILE))

    def test_a_note_that_cannot_be_written_or_read_does_not_stop_the_repair(self):
        (self.dir / "state").rmdir()
        (self.dir / "state").write_text("not a folder")
        self.assertEqual(mod.NmSystem().step("radio", HUNG), (True, ""))
        (self.dir / "state").unlink()
        (self.dir / "state").mkdir()
        for text in ("", "[]", "{}", '{"step": 1}'):
            pathlib.Path(mod.STEP_FILE).write_text(text)
            self.put(wifi="disabled")
            self.run_watch(hung=False)
            self.assertEqual(self.says("wifi"), "disabled")

    def test_the_unit_keeps_the_note_over_a_restart(self):
        unit = pathlib.Path(__file__).parents[1] / "bundle/network/chariox-link-watch.service"
        self.assertIn("\nStateDirectory=chariox-link-watch\n", unit.read_text())


class ParseTest(unittest.TestCase):
    def test_connectivity_words(self):
        for text, word in [("full\n", "full"), ("4 (full)", "full"), ("limited", "limited"), ("", "unknown"), ("none", "none")]:
            self.assertEqual(mod.parse_connectivity(text), word)

    def test_terse_fields_split_on_unescaped_colons(self):
        self.assertEqual(mod.split_terse(r"Home\:5G:802-11-wireless:yes:no"), ["Home:5G", "802-11-wireless", "yes", "no"])

    def test_observation_from_nmcli_text(self):
        devices = "usb0:ethernet:connected:Wired\nwlan0:wifi:connected:Home\nqrtr0:gsm:disconnected:\n"
        connections = "Home:wifi:yes:yes\nMobile data:gsm:yes:no\n"
        seen = mod.parse_observation("limited", devices, "limited", connections)
        self.assertEqual((seen.wifi_device, seen.wifi_connection, seen.wifi_associated), ("wlan0", "Home", True))
        self.assertEqual((seen.mobile_profile, seen.mobile_data_on, seen.mobile_active), ("Mobile data", True, False))
        self.assertTrue(seen.wifi_hung)
        self.assertFalse(seen.online)

    # Verbatim from the kernel's own tests of the real `mmcli -J` output (apps/kernel/device/src/calls/tests.rs).
    LIST = """{
        "modem.voice.call": [
            "/org/freedesktop/ModemManager1/Call/3",
            "/org/freedesktop/ModemManager1/Call/4"
        ]
    }"""
    RINGING = """{
        "call": {
            "dbus-path": "/org/freedesktop/ModemManager1/Call/3",
            "properties": {
                "number": "+447700900456",
                "direction": "incoming",
                "state": "ringing-in",
                "state-reason": "incoming-new",
                "multiparty": "no",
                "audio-port": "pcm"
            },
            "audio-format": {
                "encoding": "pcm",
                "resolution": "s16le",
                "rate": "16000"
            }
        }
    }"""

    def test_the_call_ids_come_from_the_real_modem_manager_list(self):
        self.assertEqual(mod.parse_call_ids(self.LIST), ["3", "4"])
        self.assertEqual(mod.parse_call_ids('{"modem.voice.call":[]}'), [])
        self.assertEqual(mod.parse_call_ids(""), [])
        self.assertEqual(mod.parse_call_ids("error: no modem"), [])

    def test_a_call_state_comes_from_the_real_call_detail(self):
        self.assertEqual(mod.parse_call_state(self.RINGING), "ringing-in")
        self.assertEqual(mod.parse_call_state(self.RINGING.replace("ringing-in", "active")), "active")
        self.assertEqual(mod.parse_call_state("{}"), "unknown")
        self.assertEqual(mod.parse_call_state(""), "unknown")

    def test_the_real_system_reads_calls_through_mmcli_the_way_the_kernel_does(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        bin_dir = pathlib.Path(tmp.name)
        (bin_dir / "ringing.json").write_text(self.RINGING)
        (bin_dir / "ended.json").write_text(self.RINGING.replace("ringing-in", "terminated").replace("Call/3", "Call/4"))
        (bin_dir / "list.json").write_text(self.LIST)
        script = bin_dir / "mmcli"
        script.write_text(
            "#!/bin/sh\n"
            'case "$*" in\n'
            f'  "-J -m any --voice-list-calls") cat {bin_dir}/list.json ;;\n'
            f'  "-J -o 3") cat {bin_dir}/ringing.json ;;\n'
            f'  "-J -o 4") cat {bin_dir}/ended.json ;;\n'
            "  *) echo \"unexpected: $*\" >&2; exit 2 ;;\n"
            "esac\n"
        )
        script.chmod(0o755)
        saved = os.environ["PATH"]
        os.environ["PATH"] = f"{bin_dir}:{saved}"
        try:
            self.assertEqual(mod.NmSystem().call_states(), ["terminated", "ringing-in"], "newest call first")
            os.environ["PATH"] = "/nonexistent"
            self.assertEqual(mod.NmSystem().call_states(), [])
        finally:
            os.environ["PATH"] = saved

    def fake_mmcli(self, list_output, details, list_rc=0, list_err=""):
        """A stand-in mmcli: `details` maps a call id to (stdout, stderr, rc)."""
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        bin_dir = pathlib.Path(tmp.name)
        (bin_dir / "list.out").write_text(list_output)
        (bin_dir / "list.err").write_text(list_err)
        lines = ["#!/bin/sh", 'case "$*" in',
                 f'  "-J -m any --voice-list-calls") cat {bin_dir}/list.out; cat {bin_dir}/list.err >&2; exit {list_rc} ;;']
        for call, (out, err, rc) in details.items():
            (bin_dir / f"{call}.out").write_text(out)
            (bin_dir / f"{call}.err").write_text(err)
            lines.append(f'  "-J -o {call}") cat {bin_dir}/{call}.out; cat {bin_dir}/{call}.err >&2; exit {rc} ;;')
        lines += ['  *) echo "unexpected: $*" >&2; exit 2 ;;', "esac", ""]
        script = bin_dir / "mmcli"
        script.write_text("\n".join(lines))
        script.chmod(0o755)
        saved = os.environ["PATH"]
        self.addCleanup(os.environ.__setitem__, "PATH", saved)
        os.environ["PATH"] = f"{bin_dir}:{saved}"

    def detail(self, number, state):
        return self.RINGING.replace("ringing-in", state).replace("Call/3", f"Call/{number}")

    def listing(self, *numbers):
        return json.dumps({"modem.voice.call": [f"/org/freedesktop/ModemManager1/Call/{n}" for n in numbers]})

    def test_the_live_call_is_found_when_the_phone_has_made_many_calls(self):
        # ModemManager lists the newest call first: Call/7 is ringing, 6 to 3 ended earlier.
        details = {n: (self.detail(n, "terminated"), "", 0) for n in (6, 5, 4, 3)}
        details[7] = (self.detail(7, "ringing-in"), "", 0)
        self.fake_mmcli(self.listing(7, 6, 5, 4, 3), details)
        states = mod.NmSystem().call_states()
        self.assertIn("ringing-in", states)
        seen = mod.parse_observation("limited", "wlan0:wifi:connected:Home\n", "limited", "", states)
        self.assertTrue(seen.call_active)

    def test_the_newest_calls_are_chosen_by_index_not_by_list_order(self):
        self.fake_mmcli(self.listing(3, 4, 5, 6, 7), {n: (self.detail(n, "terminated" if n < 7 else "active"), "", 0) for n in (3, 4, 5, 6, 7)})
        self.assertIn("active", mod.NmSystem().call_states())

    def test_a_call_whose_detail_cannot_be_read_counts_as_in_progress(self):
        self.fake_mmcli(self.listing(3), {3: ("", "error: timeout waiting for the reply", 1)})
        states = mod.NmSystem().call_states()
        self.assertEqual(states, ["unreadable"])
        seen = mod.parse_observation("limited", "wlan0:wifi:connected:Home\n", "limited", "", states)
        self.assertTrue(seen.call_active)

    def test_a_call_that_ended_between_the_list_and_the_read_is_not_in_progress(self):
        self.fake_mmcli(self.listing(3), {3: ("", "error: couldn't find call at '/org/freedesktop/ModemManager1/Call/3': 'not found in any modem'", 1)})
        self.assertEqual(mod.NmSystem().call_states(), ["gone"])

    def test_no_modem_means_no_call_is_possible(self):
        self.fake_mmcli("", {}, list_rc=1, list_err="error: couldn't find modem")
        self.assertEqual(mod.NmSystem().call_states(), [])
        self.fake_mmcli("", {}, list_rc=1, list_err="error: no modems were found")
        self.assertEqual(mod.NmSystem().call_states(), [])

    def test_a_missing_mmcli_means_no_call_is_possible(self):
        saved = os.environ["PATH"]
        self.addCleanup(os.environ.__setitem__, "PATH", saved)
        os.environ["PATH"] = "/nonexistent"
        self.assertEqual(mod.NmSystem().call_states(), [])

    def test_a_list_that_cannot_be_read_counts_as_in_progress(self):
        self.fake_mmcli("", {}, list_rc=1, list_err="error: something unexpected happened")
        self.assertEqual(mod.NmSystem().call_states(), ["unreadable"])

    def test_a_phone_with_no_call_possible_still_gets_its_wifi_repaired(self):
        # The list fails because no call can exist: no SIM or a locked SIM (no Voice interface) and no ModemManager.
        for message in ("error: modem has no voice capabilities", "error: couldn't find the ModemManager process in the bus"):
            self.fake_mmcli("", {}, list_rc=1, list_err=message)
            states = mod.NmSystem().call_states()
            self.assertEqual(states, [], message)
            seen = mod.parse_observation("limited", "wlan0:wifi:connected:Home\n", "limited", "", states)
            self.assertFalse(seen.call_active, message)
        system = FakeSystem([Obs("limited", "wlan0", "Home", True, "limited", None, False, False, False)] * 3, fixes={"reconnect"})
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            for _ in range(3):
                watcher.tick()
                system.poll()
        self.assertIn("reconnect", system.steps, "the Wi-Fi ladder runs on a phone with no SIM")

    def test_a_list_that_keeps_failing_for_an_unknown_reason_stops_blocking_wifi_after_a_while(self):
        self.fake_mmcli("", {}, list_rc=1, list_err="error: something nobody has seen before")
        now = [1000.0]
        system = mod.NmSystem()
        system.clock = lambda: now[0]
        self.assertEqual(system.call_states(), ["unreadable"], "at first an unreadable list is treated as a call")
        now[0] += mod.UNREADABLE_LIST_GRACE_SECS - 1
        self.assertEqual(system.call_states(), ["unreadable"])
        now[0] += 2
        self.assertEqual(system.call_states(), [], "after the grace it no longer holds Wi-Fi repair back")
        self.fake_mmcli(self.listing(7), {7: (self.detail(7, "active"), "", 0)})
        self.assertEqual(system.call_states(), ["active"], "a readable list is believed again at once")

    def test_a_ringing_or_active_call_blocks_wifi_steps_and_an_ended_one_does_not(self):
        for state in ("dialing", "ringing-in", "ringing-out", "active", "held", "waiting"):
            seen = mod.parse_observation("limited", "wlan0:wifi:connected:Home\n", "limited", "", [state])
            self.assertTrue(seen.call_active, state)
        for states in (["terminated"], ["unknown"], []):
            seen = mod.parse_observation("limited", "wlan0:wifi:connected:Home\n", "limited", "", states)
            self.assertFalse(seen.call_active, states)

    def test_a_disconnected_wifi_is_not_a_hang(self):
        seen = mod.parse_observation("none", "wlan0:wifi:disconnected:\n", None, "")
        self.assertFalse(seen.wifi_associated)
        self.assertFalse(seen.wifi_hung)
        self.assertFalse(seen.wifi_connecting)

    def test_connecting_state_is_parsed_from_nmcli_device_status(self):
        seen = mod.parse_observation("none", "wlan0:wifi:connecting (getting IP configuration):Koti_B77D\n", None, "")
        self.assertFalse(seen.wifi_associated)
        self.assertTrue(seen.wifi_connecting)

    def test_parse_wifi_scan_prefers_strongest_5ghz_same_ssid_and_keeps_24ghz_fallback(self):
        scan = "\n".join([
            r"*:Koti\:B77D:54\:83\:3A\:D8\:B7\:7D:2412 MHz:50",
            r" :OtherNet:AA\:BB\:CC\:DD\:EE\:01:5180 MHz:95",
            r" :Koti\:B77D:54\:83\:3A\:D8\:B7\:7E:5180 MHz:58",
            r" :Koti\:B77D:54\:83\:3A\:D8\:B7\:7F:5500 MHz:68",
        ])
        freq, sig, preferred = mod.parse_wifi_scan(scan)
        self.assertEqual((freq, sig, preferred), (2412, 50, "54:83:3A:D8:B7:7F"))

        # Already on 5 GHz -> no roam suggested.
        on_5g = r"*:Koti_B77D:54\:83\:3A\:D8\:B7\:7F:5500 MHz:68"
        self.assertEqual(mod.parse_wifi_scan(on_5g), (5500, 68, None))

        # 2.4 GHz-only network (no 5 GHz BSSID) -> stays on 2.4 GHz cleanly.
        only_24 = r"*:Cafe24:11\:22\:33\:44\:55\:66:2437 MHz:72"
        self.assertEqual(mod.parse_wifi_scan(only_24), (2437, 72, None))

        # Very weak 5 GHz (< MIN_5GHZ_SIGNAL or huge drop vs strong 2.4 GHz) -> stays on 2.4 GHz.
        weak_5g = "\n".join([
            r"*:Home:11\:22\:33\:44\:55\:66:2437 MHz:88",
            r" :Home:11\:22\:33\:44\:55\:77:5180 MHz:40",
            r" :Home:11\:22\:33\:44\:55\:88:5200 MHz:55",
        ])
        self.assertEqual(mod.parse_wifi_scan(weak_5g), (2437, 88, None))

    def _fake_bins(self, scripts: dict[str, str]) -> pathlib.Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        bin_dir = pathlib.Path(tmp.name)
        for name, body in scripts.items():
            path = bin_dir / name
            path.write_text("#!/bin/sh\n" + body + "\n")
            path.chmod(0o755)
        saved = os.environ["PATH"]
        self.addCleanup(os.environ.__setitem__, "PATH", saved)
        os.environ["PATH"] = f"{bin_dir}:{saved}"
        return bin_dir

    def test_fast_gateway_probe_catches_blackhole_with_usb0_and_never_touches_usb0(self):
        log_file = tempfile.NamedTemporaryFile(delete=False)
        log_file.close()
        self.addCleanup(lambda: os.path.exists(log_file.name) and os.unlink(log_file.name))
        self._fake_bins({
            "nmcli": f"""
echo "nmcli $*" >> {log_file.name}
case "$*" in
  *"device status") printf 'usb0:ethernet:connected:Wired\\nwlan0:wifi:connected:Koti_B77D\\n' ;;
  *"connection show") printf 'Koti_B77D:wifi:yes:yes\\n' ;;
  *"device show wlan0") printf 'full\\n192.168.1.1\\n' ;;
  *"device wifi list"*) printf '*:Koti_B77D:54\\:83\\:3A\\:D8\\:B7\\:7D:2412 MHz:48\\n :Koti_B77D:54\\:83\\:3A\\:D8\\:B7\\:7E:5180 MHz:64\\n' ;;
  *"connectivity check") printf 'full\\n' ;;
  *) exit 0 ;;
esac
""",
            "mmcli": "echo 'error: no modems were found' >&2; exit 1",
            "iw": f'echo "iw $*" >> {log_file.name}; exit 0',
            "ping": f'echo "ping $*" >> {log_file.name}; exit 1',
            "curl": f'echo "curl $*" >> {log_file.name}; exit 28',
        })
        seen = mod.NmSystem().observe()
        self.assertTrue(seen.online, "usb0 keeps global connectivity full")
        self.assertEqual(seen.wifi_connectivity, "none", "fast probe overrides stale NM full on wlan0")
        self.assertTrue(seen.wifi_hung)
        self.assertEqual(seen.preferred_5ghz_bssid, "54:83:3A:D8:B7:7E")
        calls = pathlib.Path(log_file.name).read_text()
        self.assertIn("ping -I wlan0 -c 1 -W 1 192.168.1.1", calls)
        self.assertIn("curl --interface wlan0", calls)
        self.assertNotIn("usb0", calls)

    def test_icmp_blocked_working_wifi_does_not_false_trigger(self):
        self._fake_bins({
            "nmcli": """
case "$*" in
  *"device status") printf 'wlan0:wifi:connected:Hotel\\n' ;;
  *"connection show") printf 'Hotel:wifi:yes:yes\\n' ;;
  *"device show wlan0") printf 'full\\n10.0.0.1\\n' ;;
  *"device wifi list"*) printf '*:Hotel:AA\\:BB\\:CC\\:DD\\:EE\\:FF:5180 MHz:70\\n' ;;
  *"connectivity check") printf 'full\\n' ;;
esac
""",
            "mmcli": "echo 'error: no modems were found' >&2; exit 1",
            "iw": "exit 0",
            "ping": "exit 1",
            "curl": "printf 'NetworkManager is online\\n'",
        })
        seen = mod.NmSystem().observe()
        self.assertTrue(seen.online)
        self.assertEqual(seen.wifi_connectivity, "full")
        self.assertFalse(seen.wifi_hung)

    def test_wifi_only_blackhole_skips_redundant_nm_connectivity_check(self):
        log_file = tempfile.NamedTemporaryFile(delete=False)
        log_file.close()
        self.addCleanup(lambda: os.path.exists(log_file.name) and os.unlink(log_file.name))
        self._fake_bins({
            "nmcli": f"""
echo "nmcli $*" >> {log_file.name}
case "$*" in
  *"device status") printf 'wlan0:wifi:connected:Koti_B77D\\n' ;;
  *"connection show") printf 'Koti_B77D:wifi:yes:yes\\n' ;;
  *"device show wlan0") printf 'full\\n192.168.1.1\\n' ;;
  *"device wifi list"*) printf '*:Koti_B77D:54\\:83\\:3A\\:D8\\:B7\\:7D:2412 MHz:35\\n' ;;
  *"connectivity check") printf 'full\\n' ;;
esac
""",
            "mmcli": "echo 'error: no modems were found' >&2; exit 1",
            "iw": "exit 0",
            "ping": "exit 1",
            "curl": "exit 28",
        })
        seen = mod.NmSystem().observe()
        self.assertFalse(seen.online)
        self.assertTrue(seen.wifi_hung)
        self.assertNotIn("connectivity check", pathlib.Path(log_file.name).read_text())

    def test_prefer_5ghz_step_uses_wpa_cli_roam_and_detects_fail_stdout(self):
        log_file = tempfile.NamedTemporaryFile(delete=False)
        log_file.close()
        self.addCleanup(lambda: os.path.exists(log_file.name) and os.unlink(log_file.name))
        obs = Obs(
            "full", "wlan0", "Koti_B77D", True, "full",
            wifi_freq_mhz=2412, wifi_signal=50, preferred_5ghz_bssid="54:83:3A:D8:B7:7E",
        )
        self._fake_bins({"wpa_cli": f'echo "$*" >> {log_file.name}; echo OK'})
        ok, detail = mod.NmSystem().step("prefer_5ghz", obs)
        self.assertTrue(ok)
        self.assertEqual(detail, "")
        self.assertIn("-i wlan0 roam 54:83:3A:D8:B7:7E", pathlib.Path(log_file.name).read_text())

        self._fake_bins({"wpa_cli": "echo FAIL; exit 0"})
        ok, detail = mod.NmSystem().step("prefer_5ghz", obs)
        self.assertFalse(ok)
        self.assertEqual(detail, "FAIL")

    def test_the_wifi_program_is_told_through_a_socket_it_can_reach(self):
        with tempfile.TemporaryDirectory() as run:
            saved, mod.HEALTH_FILE = mod.HEALTH_FILE, os.path.join(run, "link-health.json")
            self.addCleanup(setattr, mod, "HEALTH_FILE", saved)
            log = os.path.join(run, "log")
            self._fake_bins({"wpa_cli": f'printf "[%s]" "$@" >> {log}; echo >> {log}; echo OK'})
            self.assertTrue(mod.NmSystem().leave_out("wlan0", WEAK))
            self.assertTrue(mod.NmSystem().leave_out("wlan0", None))
            self.assertEqual(pathlib.Path(log).read_text().splitlines(), [
                f"[-s][{run}][-i][wlan0][set][disallow_aps][bssid {WEAK}]",
                f"[-s][{run}][-i][wlan0][set][disallow_aps][]",
            ])
            self._fake_bins({"wpa_cli": "echo FAIL"})
            self.assertFalse(mod.NmSystem().leave_out("wlan0", WEAK))

    def test_no_address_and_no_network_name_in_the_log_when_a_command_hangs_or_fails(self):
        seen = Obs("full", "wlan0", "Home", True, "full", preferred_5ghz_bssid=WEAK.lower())
        self._fake_bins({"wpa_cli": "exec sleep 5", "nmcli": "exec sleep 5"})
        for error in (None, PermissionError(13, "no")):
            system = mod.NmSystem()
            with unittest.mock.patch.object(mod, "PROBE_TIMEOUT_SECS", 0.05), unittest.mock.patch.object(mod, "COMMAND_TIMEOUT_SECS", 0.05), \
                    unittest.mock.patch.object(mod.NmSystem._run, "__kwdefaults__", {"check": False, "timeout": 0.05}), \
                    unittest.mock.patch.object(mod.subprocess, "run", side_effect=error, wraps=None if error else mod.subprocess.run), \
                    self.assertLogs(level=logging.INFO) as logs:
                system.leave_out("wlan0", WEAK)
                for name in ("prefer_5ghz", "reconnect"):
                    logging.info("%s", system.step(name, seen))
            text = "\n".join(logs.output)
            self.assertNotIn(WEAK.lower(), text.lower())
            self.assertNotIn("Home", text)
            self.assertIn("wpa_cli", text)
            self.assertIn("connection up id", text)

    def test_the_access_point_list_is_parsed(self):
        text = (
            "*:Ko\\:ti:02\\:00\\:00\\:00\\:00\\:05:/org/freedesktop/NetworkManager/AccessPoint/5\n"
            " ::02\\:00\\:00\\:00\\:00\\:0a:/org/freedesktop/NetworkManager/AccessPoint/6\n"
            "broken\n"
        )
        self.assertEqual(mod.parse_access_points(text), [
            mod.AccessPoint(AP + "5", "Ko:ti", WEAK, True),
            mod.AccessPoint(AP + "6", "", "02:00:00:00:00:0A", False),
        ])

    def test_captive_portal_with_icmp_blocked_is_preserved(self):
        self._fake_bins({
            "nmcli": """
case "$*" in
  *"device status") printf 'wlan0:wifi:connected:Airport\\n' ;;
  *"connection show") printf 'Airport:wifi:yes:yes\\n' ;;
  *"device show wlan0") printf 'portal\\n10.0.0.1\\n' ;;
  *"device wifi list"*) printf '*:Airport:AA\\:BB\\:CC\\:DD\\:EE\\:FF:5180 MHz:70\\n' ;;
  *"connectivity check") printf 'portal\\n' ;;
esac
""",
            "mmcli": "echo 'error: no modems were found' >&2; exit 1",
            "iw": "exit 0",
            "ping": "exit 1",
            "curl": "printf '<html>Sign in</html>\\n'",
        })
        seen = mod.NmSystem().observe()
        self.assertEqual(seen.wifi_connectivity, "portal")
        self.assertFalse(seen.wifi_hung)

    def test_steady_idle_cellular_and_5ghz_wifi_never_fork_mmcli(self):
        log_file = tempfile.NamedTemporaryFile(delete=False)
        log_file.close()
        self.addCleanup(lambda: os.path.exists(log_file.name) and os.unlink(log_file.name))
        # Case 1: cellular-only steady idle (Wi-Fi radio off / unavailable)
        self._fake_bins({
            "nmcli": """
case "$*" in
  *"device status") printf 'wlan0:wifi:unavailable:\\nqrtr0:gsm:connected:Mobile data\\n' ;;
  *"connection show") printf 'Mobile data:gsm:yes:yes\\n' ;;
  *"connectivity check") printf 'full\\n' ;;
esac
""",
            "mmcli": f'echo "mmcli $*" >> {log_file.name}; exit 0',
        })
        seen_cell = mod.NmSystem().observe()
        self.assertTrue(seen_cell.online)
        self.assertFalse(seen_cell.wifi_associated)
        self.assertEqual(pathlib.Path(log_file.name).read_text(), "", "cellular-only observe must not fork mmcli")

        # Case 2: healthy 5 GHz Wi-Fi (no roam target, not hung)
        self._fake_bins({
            "nmcli": """
case "$*" in
  *"device status") printf 'wlan0:wifi:connected:Home5G\\n' ;;
  *"connection show") printf 'Home5G:wifi:yes:yes\\nMobile data:gsm:yes:no\\n' ;;
  *"device show wlan0") printf 'full\\n192.168.1.1\\n' ;;
  *"device wifi list"*) printf '*:Home5G:AA\\:BB\\:CC\\:DD\\:EE\\:FF:5180 MHz:72\\n' ;;
  *"connectivity check") printf 'full\\n' ;;
esac
""",
            "mmcli": f'echo "mmcli $*" >> {log_file.name}; exit 0',
            "iw": "exit 0",
            "ping": "exit 0",
        })
        seen_5g = mod.NmSystem().observe()
        self.assertTrue(seen_5g.online)
        self.assertFalse(seen_5g.wifi_hung)
        self.assertEqual(pathlib.Path(log_file.name).read_text(), "", "healthy 5 GHz observe must not fork mmcli")

    def test_is_nm_link_event_filters_access_point_noise(self):
        self.assertFalse(
            mod.is_nm_link_event(
                "/org/freedesktop/NetworkManager/AccessPoint/42: org.freedesktop.DBus.Properties.PropertiesChanged "
                "('org.freedesktop.NetworkManager.AccessPoint', {'Strength': <byte 64>}, @as [])"
            )
        )
        self.assertFalse(
            mod.is_nm_link_event(
                "/org/freedesktop/NetworkManager/Devices/2: org.freedesktop.NetworkManager.Device.Wireless.AccessPointAdded "
                "(objectpath '/org/freedesktop/NetworkManager/AccessPoint/99',)"
            )
        )
        for line in (
            "/org/freedesktop/NetworkManager: org.freedesktop.NetworkManager.StateChanged (uint32 20,)",
            "/org/freedesktop/NetworkManager: org.freedesktop.DBus.Properties.PropertiesChanged "
            "('org.freedesktop.NetworkManager', {'Connectivity': <uint32 2>}, @as [])",
            "/org/freedesktop/NetworkManager/Devices/2: org.freedesktop.DBus.Properties.PropertiesChanged "
            "('org.freedesktop.NetworkManager.Device', {'Ip4Connectivity': <uint32 2>}, @as [])",
            "/org/freedesktop/NetworkManager/Devices/3: org.freedesktop.NetworkManager.Device.StateChanged (100, 30, 0)",
        ):
            self.assertTrue(mod.is_nm_link_event(line), line)

    def test_event_driven_wait_zero_idle_polls_and_instant_dbus_reaction(self):
        import threading
        import time as _time

        r_fd, w_fd = os.pipe()
        self.addCleanup(lambda: (os.close(r_fd), os.close(w_fd)))
        mon = mod.NetworkEventMonitor(fd=r_fd)

        # 1. Noisy AccessPoint signal updates must NOT wake wait() early.
        os.write(
            w_fd,
            b"/org/freedesktop/NetworkManager/AccessPoint/7: org.freedesktop.DBus.Properties.PropertiesChanged "
            b"('org.freedesktop.NetworkManager.AccessPoint', {'Strength': <byte 58>}, @as [])\n",
        )
        t0 = _time.monotonic()
        woke = mon.wait(0.08)
        elapsed = _time.monotonic() - t0
        self.assertFalse(woke)
        self.assertGreaterEqual(elapsed, 0.06)

        # 2. A real NetworkManager StateChanged signal wakes wait() immediately (well before 5 s timeout).
        def emit_signal():
            _time.sleep(0.03)
            os.write(
                w_fd,
                b"/org/freedesktop/NetworkManager: org.freedesktop.NetworkManager.StateChanged (uint32 20,)\n",
            )

        thread = threading.Thread(target=emit_signal, daemon=True)
        thread.start()
        t1 = _time.monotonic()
        woke = mon.wait(5.0)
        elapsed_sig = _time.monotonic() - t1
        thread.join(timeout=1.0)
        self.assertTrue(woke)
        self.assertLess(elapsed_sig, 0.5)

    def test_next_wait_secs_uses_long_idle_fallback_and_fast_degraded_polling(self):
        cell_ok = Obs("full", "wlan0", None, False, None, "Mobile data", True, True)
        cell_down = Obs("none", "wlan0", None, False, None, "Mobile data", True, False)
        wifi_ok = Obs("full", "wlan0", "Home", True, "full", "Mobile data", True, False, wifi_freq_mhz=5180)
        wifi_24_roam = Obs(
            "full", "wlan0", "Home", True, "full", "Mobile data", True, False,
            wifi_freq_mhz=2412, wifi_signal=55, preferred_5ghz_bssid="54:83:3A:D8:B7:7E",
        )
        system = FakeSystem([cell_ok])
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            self.assertEqual(watcher.next_wait_secs(watcher.tick()), mod.IDLE_WAIT_SECS)

        # Healthy Wi-Fi uses WIFI_IDLE_SECS; pending 5 GHz roam confirmation uses POLL_SECS.
        s_wifi = FakeSystem([wifi_ok, wifi_24_roam])
        w_wifi = mod.Watcher(s_wifi)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            self.assertEqual(w_wifi.next_wait_secs(w_wifi.tick()), mod.WIFI_IDLE_SECS)
            self.assertEqual(w_wifi.next_wait_secs(w_wifi.tick()), mod.POLL_SECS)

        # Degraded first poll uses fast POLL_SECS so cellular failover still triggers immediately.
        s_down = FakeSystem([cell_ok, cell_down, cell_down])
        w_down = mod.Watcher(s_down)
        waits = []

        def fake_wait(secs):
            waits.append(secs)
            return True  # immediate D-Bus signal wakes loop without waiting for IDLE_WAIT_SECS

        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            mod.run_loop(w_down, fake_wait, max_iterations=3)
        self.assertEqual(waits, [mod.IDLE_WAIT_SECS, mod.POLL_SECS])
        self.assertEqual(s_down.steps, ["mobile_up"])

    def test_write_health_skips_identical_rewrites(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        old_file = mod.HEALTH_FILE
        mod.HEALTH_FILE = os.path.join(tmp.name, "link-health.json")
        self.addCleanup(setattr, mod, "HEALTH_FILE", old_file)
        mod.write_health({"state": "ok", "internet": "full"})
        ino1 = os.stat(mod.HEALTH_FILE).st_ino
        mod.write_health({"state": "ok", "internet": "full"})
        ino2 = os.stat(mod.HEALTH_FILE).st_ino
        self.assertEqual(ino1, ino2, "identical health snapshot must not churn temp files")
        mod.write_health({"state": "degraded", "internet": "limited"})
        ino3 = os.stat(mod.HEALTH_FILE).st_ino
        self.assertNotEqual(ino2, ino3, "changed health snapshot must atomically replace file")

    def test_is_nm_link_event_wakes_on_wwan_enabled_changes(self):
        line = (
            "/org/freedesktop/NetworkManager: org.freedesktop.DBus.Properties.PropertiesChanged "
            "('org.freedesktop.NetworkManager', {'WwanEnabled': <false>}, @as [])"
        )
        self.assertTrue(mod.is_nm_link_event(line))

    def test_nm_system_wwan_enable_mobile_up_fallback_and_mobile_reconnect(self):
        log_file = tempfile.NamedTemporaryFile(mode="w+", delete=False)
        log_file.close()
        self.addCleanup(lambda: os.path.exists(log_file.name) and os.unlink(log_file.name))
        self._fake_bins({
            "nmcli": f"""
echo "nmcli $*" >> {log_file.name}
case "$*" in
  *"connection up id Mobile data")
    if [ -f "{log_file.name}.wwan_on" ]; then exit 0; fi
    echo "Error: Connection activation failed: No suitable device found for this connection (device qrtr0 not available)." >&2
    exit 4
    ;;
  "radio wwan on")
    touch "{log_file.name}.wwan_on"
    exit 0
    ;;
esac
exit 0
""",
            "mmcli": f'echo "mmcli $*" >> {log_file.name}; exit 0',
        })
        obs = Obs("none", "wlan0", None, False, None, "Mobile data", True, False, wifi_radio_on=True, wwan_radio_on=False)
        nm = mod.NmSystem()
        ok, _ = nm.step("wwan_enable", obs)
        self.assertTrue(ok)
        lines = pathlib.Path(log_file.name).read_text().splitlines()
        self.assertIn("nmcli radio wwan on", lines)
        self.assertIn("mmcli -m any -e", lines)

        # mobile_up automatic fallback when qrtr0 is unavailable and wwan_radio_on was unknown/stale.
        os.unlink(f"{log_file.name}.wwan_on")
        pathlib.Path(log_file.name).write_text("")
        obs_unknown = Obs("none", "wlan0", None, False, None, "Mobile data", True, False, wifi_radio_on=True, wwan_radio_on=None)
        ok2, _ = nm.step("mobile_up", obs_unknown)
        self.assertTrue(ok2)
        lines2 = pathlib.Path(log_file.name).read_text().splitlines()
        self.assertIn("nmcli radio wwan on", lines2)
        self.assertIn("mmcli -m any -e", lines2)
        self.assertEqual(lines2.count("nmcli --wait 0 connection up id Mobile data"), 2)

        # mobile_reconnect bounces connection down then up.
        pathlib.Path(log_file.name).write_text("")
        obs_active = Obs("limited", "wlan0", None, False, None, "Mobile data", True, True, wifi_radio_on=True, wwan_radio_on=True)
        ok3, _ = nm.step("mobile_reconnect", obs_active)
        self.assertTrue(ok3)
        self.assertEqual(
            pathlib.Path(log_file.name).read_text().splitlines(),
            ["nmcli connection down id Mobile data", "nmcli --wait 0 connection up id Mobile data"],
        )

    def test_nm_system_observe_reads_radio_and_calls_for_hung_mobile_but_not_healthy_idle(self):
        log_file = tempfile.NamedTemporaryFile(mode="w+", delete=False)
        log_file.close()
        self.addCleanup(lambda: os.path.exists(log_file.name) and os.unlink(log_file.name))
        self._fake_bins({
            "nmcli": f"""
echo "nmcli $*" >> {log_file.name}
case "$*" in
  *"device status") printf 'wlan0:wifi:disconnected:\\nqrtr0:gsm:connected:Mobile data\\n' ;;
  *"connection show") printf 'Mobile data:gsm:yes:yes\\n' ;;
  *"connectivity check") printf 'limited\\n' ;;
  *"radio") printf 'enabled:disabled\\n' ;;
esac
""",
            "mmcli": f'echo "mmcli $*" >> {log_file.name}; printf \'{{"modem.voice.call":[]}}\'; exit 0',
        })
        seen = mod.NmSystem().observe()
        self.assertEqual((seen.wifi_radio_on, seen.wwan_radio_on), (True, False))
        self.assertFalse(seen.airplane_mode)
        logged = pathlib.Path(log_file.name).read_text()
        self.assertIn("nmcli -t -f WIFI,WWAN radio", logged)
        self.assertIn("mmcli -J -m any --voice-list-calls", logged)

        # Healthy cellular idle must NOT fork nmcli radio or mmcli.
        pathlib.Path(log_file.name).write_text("")
        self._fake_bins({
            "nmcli": f"""
echo "nmcli $*" >> {log_file.name}
case "$*" in
  *"device status") printf 'wlan0:wifi:unavailable:\\nqrtr0:gsm:connected:Mobile data\\n' ;;
  *"connection show") printf 'Mobile data:gsm:yes:yes\\n' ;;
  *"connectivity check") printf 'full\\n' ;;
esac
""",
            "mmcli": f'echo "mmcli $*" >> {log_file.name}; exit 0',
        })
        seen_ok = mod.NmSystem().observe()
        self.assertTrue(seen_ok.online)
        logged_ok = pathlib.Path(log_file.name).read_text()
        self.assertNotIn("radio", logged_ok)
        self.assertNotIn("mmcli", logged_ok)

    def test_nm_system_mobile_up_fallback_recovers_when_qrtr0_initializes_seconds_later(self):
        state_dir = tempfile.TemporaryDirectory()
        self.addCleanup(state_dir.cleanup)
        log_file = pathlib.Path(state_dir.name) / "cmds.log"
        clock_file = pathlib.Path(state_dir.name) / "clock"
        enabled_file = pathlib.Path(state_dir.name) / "modem_enabled_at"
        connected_file = pathlib.Path(state_dir.name) / "connected"
        clock_file.write_text("1000.0")
        old_health = mod.HEALTH_FILE
        mod.HEALTH_FILE = os.path.join(state_dir.name, "link-health.json")
        self.addCleanup(setattr, mod, "HEALTH_FILE", old_health)

        # WWAN starts enabled, but modem is disabled; mmcli -m any -e starts initialization and
        # qrtr0 only becomes usable 4 seconds later, so both immediate attempts inside the first
        # step("mobile_up") fail and _wait_for_mobile must retry once qrtr0 settles.
        self._fake_bins({
            "nmcli": f"""
echo "nmcli $*" >> {log_file}
now=$(cat "{clock_file}")
case "$*" in
  *"device status")
    if [ -f "{connected_file}" ]; then
      printf 'wlan0:wifi:disconnected:\\nqrtr0:gsm:connected:Mobile data\\n'
    else
      printf 'wlan0:wifi:disconnected:\\nqrtr0:gsm:unavailable:\\n'
    fi
    ;;
  *"connection show")
    if [ -f "{connected_file}" ]; then
      printf 'Mobile data:gsm:yes:yes\\n'
    else
      printf 'Mobile data:gsm:yes:no\\n'
    fi
    ;;
  *"connectivity check")
    if [ -f "{connected_file}" ]; then
      printf 'full\\n'
    else
      printf 'none\\n'
    fi
    ;;
  *"radio")
    printf 'enabled:enabled\\n'
    ;;
  *"connection up id Mobile data")
    if [ -f "{enabled_file}" ]; then
      enabled_at=$(cat "{enabled_file}")
      ready=$(python3 -c "print(1 if float('$now') - float('$enabled_at') >= 4.0 else 0)")
      if [ "$ready" = "1" ]; then
        touch "{connected_file}"
        exit 0
      fi
    fi
    echo "Error: Connection activation failed: No suitable device found for this connection (device qrtr0 not available)." >&2
    exit 4
    ;;
esac
exit 0
""",
            "mmcli": f"""
echo "mmcli $*" >> {log_file}
if [ ! -f "{enabled_file}" ]; then
  cat "{clock_file}" > "{enabled_file}"
fi
exit 0
""",
        })

        class DeterministicNmSystem(mod.NmSystem):
            def __init__(self):
                super().__init__()
                self._clock = 1000.0

            def now(self):
                return self._clock

            def sleep(self, seconds):
                self._clock += seconds
                clock_file.write_text(f"{self._clock:.3f}")

            def poll(self):
                self.sleep(mod.POLL_SECS)

        nm = DeterministicNmSystem()
        watcher = mod.Watcher(nm)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            watcher.tick()
            nm.poll()
            watcher.tick()

        self.assertFalse(watcher.offline)
        self.assertEqual(watcher.failed_ladders, 0)
        self.assertEqual(json.loads(pathlib.Path(mod.HEALTH_FILE).read_text())["state"], "ok")
        lines = log_file.read_text().splitlines()
        self.assertIn("mmcli -m any -e", lines)
        self.assertGreaterEqual(lines.count("nmcli --wait 0 connection up id Mobile data"), 3)


class SavedWifiRetryTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        mod.HEALTH_FILE = os.path.join(self.dir.name, "run", "link-health.json")
        self.saved_home = mod.SavedWifi("Home", True, False, 1798100000)
        self.ap5 = mod.AccessPoint(AP + "5", "Home", WEAK, False)
        self.ap24 = mod.AccessPoint(AP + "2", "Home", BETTER, False)

    def health(self):
        return json.loads(pathlib.Path(mod.HEALTH_FILE).read_text())

    def _obs(self, *, associated=False, conn=None, connecting=False, online=True, radio_on=True, wwan_on=True,
             call_active=False, dev_auto=True, profiles=None):
        return Obs(
            "full" if online else "none",
            "wlan0",
            conn,
            associated,
            "full" if associated else None,
            "Mobile data",
            True,
            online and not associated,
            call_active=call_active,
            wifi_connecting=connecting,
            wifi_radio_on=radio_on,
            wwan_radio_on=wwan_on,
            wifi_device_autoconnect=dev_auto,
            wifi_profiles=tuple(profiles if profiles is not None else [self.saved_home]),
        )

    def _trigger_no_secrets(self, watcher, system, *, old_state=mod.DEVICE_ACTIVATED, self_disc=True, bssid=WEAK):
        system.self_disconnect = self_disc
        system.self_disconnect_bssid = bssid
        watcher.on_event(state_line(mod.DEVICE_NEED_AUTH, old_state, mod.REASON_SUPPLICANT_DISCONNECT))
        woke = watcher.on_event(state_line(mod.DEVICE_FAILED, mod.DEVICE_NEED_AUTH, mod.REASON_NO_SECRETS))
        self.assertTrue(woke)

    def test_kernel_self_disconnect_excludes_bad_ap_and_retries_soon_even_on_call_with_mobile_online(self):
        connected = self._obs(associated=True, conn="Home", call_active=True)
        disc = self._obs(associated=False, conn=None, online=True, call_active=True)
        system = FakeSystem([connected, disc, disc, connected])
        system.near = [self.ap5, self.ap24]
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO) as logs:
            watcher.tick()
            self._trigger_no_secrets(watcher, system, self_disc=True, bssid=WEAK)
            watcher.tick()
            self.assertEqual(watcher.guard.left_out, WEAK)
            self.assertIn(WEAK, system.told)
            self.assertLessEqual(watcher.next_wait_secs(disc), 5.0)
            system.clock += mod.SAVED_WIFI_RETRY_SECS[0]
            watcher.tick()
            self.assertEqual(system.steps, ["wifi_up"])
            self.assertEqual(watcher.guard.left_out, WEAK)
            watcher.tick()
        self.assertFalse(watcher.retry.active)
        self.assertEqual(watcher.guard.left_out, WEAK)
        self.assertIsNone(watcher.guard.holding_for_retry)
        text = "\n".join(logs.output)
        self.assertNotIn("Home", text)
        self.assertNotIn(WEAK.lower(), text.lower())
        self.assertFalse(self.health()["wifi_auth_ask"])

    def test_single_ap_is_never_excluded_but_still_retried_with_growing_pauses(self):
        connected = self._obs(associated=True, conn="Home")
        disc = self._obs(associated=False, conn=None)
        system = FakeSystem([connected] + [disc] * 20)
        system.near = [self.ap5]
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            self._trigger_no_secrets(watcher, system, self_disc=True, bssid=WEAK)
            watcher.tick()
            self.assertIsNone(watcher.guard.left_out)
            self.assertEqual(system.told, [None])
            waits = []
            for _ in range(4):
                w = watcher.next_wait_secs(disc)
                waits.append(w)
                system.clock += w
                watcher.tick()
        self.assertEqual(system.steps, ["wifi_up"] * 4)
        self.assertEqual(waits, list(mod.SAVED_WIFI_RETRY_SECS[:4]))
        self.assertTrue(watcher.retry.active)

    def test_exclusion_ends_when_time_is_over_or_other_half_is_gone(self):
        connected = self._obs(associated=True, conn="Home")
        disc = self._obs(associated=False, conn=None)
        system = FakeSystem([connected, disc, disc])
        system.near = [self.ap5, self.ap24]
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            self._trigger_no_secrets(watcher, system, self_disc=True, bssid=WEAK)
            watcher.tick()
            self.assertEqual(watcher.guard.left_out, WEAK)
            system.near = [self.ap5]
            watcher.tick()
            self.assertIsNone(watcher.guard.left_out)
            self.assertIsNone(system.told[-1])

        system2 = FakeSystem([connected, disc, disc])
        system2.near = [self.ap5, self.ap24]
        watcher2 = mod.Watcher(system2)
        with self.assertLogs(level=logging.INFO):
            watcher2.tick()
            self._trigger_no_secrets(watcher2, system2, self_disc=True, bssid=WEAK)
            watcher2.tick()
            self.assertEqual(watcher2.guard.left_out, WEAK)
            system2.clock += mod.LEAVE_OUT_SECS + 1
            watcher2.tick()
            self.assertIsNone(watcher2.guard.left_out)

    def test_never_worked_wrong_key_is_not_retried_so_person_is_asked(self):
        never_used = mod.SavedWifi("Cafe", True, False, 0)
        disc = self._obs(associated=False, conn=None, profiles=[never_used])
        system = FakeSystem([disc] * 5)
        system.active_conn = "Cafe"
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            self._trigger_no_secrets(watcher, system, old_state=mod.DEVICE_CONFIG, self_disc=False, bssid=WEAK)
            watcher.tick()
            system.clock += 30
            watcher.tick()
        self.assertFalse(watcher.retry.active)
        self.assertEqual(system.steps, [])

    def test_changed_router_key_asks_after_three_non_self_failures_and_keeps_quiet_retries(self):
        connected = self._obs(associated=True, conn="Home")
        disc = self._obs(associated=False, conn=None)
        system = FakeSystem([connected] + [disc] * 10)
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            self._trigger_no_secrets(watcher, system, self_disc=False, bssid=WEAK)
            watcher.tick()
            self.assertFalse(watcher.retry.ask_user)
            self.assertFalse(self.health()["wifi_auth_ask"])
            self._trigger_no_secrets(watcher, system, old_state=mod.DEVICE_CONFIG, self_disc=False, bssid=WEAK)
            watcher.tick()
            self.assertFalse(watcher.retry.ask_user)
            self._trigger_no_secrets(watcher, system, old_state=mod.DEVICE_CONFIG, self_disc=False, bssid=WEAK)
            watcher.tick()
            self.assertTrue(watcher.retry.ask_user)
            self.assertTrue(self.health()["wifi_auth_ask"])
            self.assertGreaterEqual(watcher.next_wait_secs(disc), mod.SAVED_WIFI_QUIET_RETRY_SECS[0])
            system.clock += mod.SAVED_WIFI_QUIET_RETRY_SECS[0]
            watcher.tick()
            self.assertEqual(system.steps, ["wifi_up"])

    def test_ap_added_screen_on_and_call_end_restart_retries_immediately(self):
        connected = self._obs(associated=True, conn="Home", call_active=True)
        disc_call = self._obs(associated=False, conn=None, call_active=True)
        disc_done = self._obs(associated=False, conn=None, call_active=False)

        system = FakeSystem([connected, disc_call, disc_done])
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            self._trigger_no_secrets(watcher, system, self_disc=True, bssid=WEAK)
            watcher.tick()
            watcher.retry.attempt = 5
            watcher.retry.next_try_at = system.clock + 120.0
            watcher.tick()
        self.assertEqual(system.steps, ["wifi_up"])

        system2 = FakeSystem([connected, disc_done, disc_done])
        system2.screen = False
        watcher2 = mod.Watcher(system2)
        with self.assertLogs(level=logging.INFO):
            watcher2.tick()
            self._trigger_no_secrets(watcher2, system2, self_disc=True, bssid=WEAK)
            watcher2.tick()
            watcher2.retry.attempt = 5
            watcher2.retry.next_try_at = system2.clock + 120.0
            self.assertFalse(watcher2.retry.screen_woke())
            system2.screen = True
            self.assertTrue(watcher2.retry.screen_woke())
            watcher2.tick()
        self.assertEqual(system2.steps, ["wifi_up"])

        system3 = FakeSystem([connected, disc_done, disc_done])
        system3.near = [self.ap5]
        watcher3 = mod.Watcher(system3)
        with self.assertLogs(level=logging.INFO):
            watcher3.tick()
            self._trigger_no_secrets(watcher3, system3, self_disc=True, bssid=WEAK)
            watcher3.tick()
            watcher3.retry.attempt = 5
            watcher3.retry.next_try_at = system3.clock + 120.0
            system3.near = [self.ap5, self.ap24]
            woke = watcher3.on_event(
                f"{WIFI}: org.freedesktop.NetworkManager.Device.Wireless.AccessPointAdded (objectpath '{AP}2',)"
            )
            self.assertTrue(woke)
            watcher3.tick()
        self.assertEqual(system3.steps, ["wifi_up"])

    def test_user_choices_always_win_and_hold_across_watcher_restart(self):
        connected = self._obs(associated=True, conn="Home")
        disc = self._obs(associated=False, conn=None)

        s = FakeSystem([connected, disc, disc])
        s.near = [self.ap5, self.ap24]
        w = mod.Watcher(s)
        with self.assertLogs(level=logging.INFO):
            w.tick()
            self._trigger_no_secrets(w, s, self_disc=True, bssid=WEAK)
            w.tick()
            self.assertTrue(w.retry.active)
            w.on_event(state_line(mod.DEVICE_DISCONNECTED, mod.DEVICE_ACTIVATED, mod.REASON_USER_REQUESTED))
            s.clock += 10
            w.tick()
        self.assertFalse(w.retry.active)
        self.assertIsNone(w.guard.left_out)
        self.assertEqual(s.steps, [])

        s = FakeSystem([connected, disc, self._obs(associated=False, conn=None, dev_auto=False)])
        w = mod.Watcher(s)
        with self.assertLogs(level=logging.INFO):
            w.tick()
            self._trigger_no_secrets(w, s, self_disc=True, bssid=WEAK)
            w.tick()
            s.clock += 10
            w.tick()
        self.assertFalse(w.retry.active)
        self.assertEqual(s.steps, [])

        s = FakeSystem([connected, disc, self._obs(associated=False, conn=None, radio_on=False, wwan_on=True)])
        w = mod.Watcher(s)
        with self.assertLogs(level=logging.INFO):
            w.tick()
            self._trigger_no_secrets(w, s, self_disc=True, bssid=WEAK)
            w.tick()
            s.clock += 10
            w.tick()
        self.assertFalse(w.retry.active)
        self.assertEqual(s.steps, [])

        s = FakeSystem([connected, disc, self._obs(associated=False, conn=None, radio_on=False, wwan_on=False)])
        w = mod.Watcher(s)
        with self.assertLogs(level=logging.INFO):
            w.tick()
            self._trigger_no_secrets(w, s, self_disc=True, bssid=WEAK)
            w.tick()
            s.clock += 10
            w.tick()
        self.assertFalse(w.retry.active)
        self.assertEqual(s.steps, [])

        no_auto = mod.SavedWifi("Home", False, False, 1798100000)
        s = FakeSystem([connected, self._obs(associated=False, conn=None, profiles=[no_auto])])
        w = mod.Watcher(s)
        with self.assertLogs(level=logging.INFO):
            w.tick()
            self._trigger_no_secrets(w, s, self_disc=True, bssid=WEAK)
            w.tick()
            s.clock += 10
            w.tick()
        self.assertFalse(w.retry.active)
        self.assertEqual(s.steps, [])

        s = FakeSystem([connected, disc, self._obs(associated=False, conn="Work", connecting=True)])
        w = mod.Watcher(s)
        with self.assertLogs(level=logging.INFO):
            w.tick()
            self._trigger_no_secrets(w, s, self_disc=True, bssid=WEAK)
            w.tick()
            s.clock += 10
            w.tick()
        self.assertFalse(w.retry.active)
        self.assertEqual(s.steps, [])

        s_reboot = FakeSystem([disc, disc, disc])
        w_reboot = mod.Watcher(s_reboot)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            for _ in range(3):
                w_reboot.tick()
                s_reboot.clock += 10
        self.assertEqual(s_reboot.steps, [])
        self.assertFalse(w_reboot.retry.active)

    def test_kernel_log_recognises_corrupt_beacon_mode_change_and_bssid(self):
        ours, kernel = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        ours.setblocking(False)
        self.addCleanup(kernel.close)
        self.addCleanup(ours.close)
        system = mod.NmSystem()
        system.kernel_log.fd = ours.fileno()
        for num, line in enumerate((
            f"wlan0: associating to AP {WEAK.lower()} with corrupt beacon",
            "wlan0: VHT information is missing, disabling VHT",
            "wlan0: AP appears to change mode (expected VHT, found HT), disconnect",
        )):
            kernel.send(f"6,{num},1000,-;{line}\n".encode())
        self_disc, bssid = system.recent_self_disconnect()
        self.assertTrue(self_disc)
        self.assertEqual(bssid, WEAK)

    def test_kernel_log_vht_missing_alone_is_not_a_self_disconnect(self):
        ours, kernel = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        ours.setblocking(False)
        self.addCleanup(kernel.close)
        self.addCleanup(ours.close)
        system = mod.NmSystem()
        system.kernel_log.fd = ours.fileno()
        for num, line in enumerate((
            f"wlan0: associating to AP {WEAK.lower()} with corrupt beacon",
            "wlan0: VHT information is missing, disabling VHT",
        )):
            kernel.send(f"6,{num},1000,-;{line}\n".encode())
        self_disc, bssid = system.recent_self_disconnect()
        self.assertFalse(self_disc)
        self.assertEqual(bssid, WEAK)

    def test_screen_on_reads_backlight_and_kiosk_state_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            bl = pathlib.Path(tmp) / "panel0"
            bl.mkdir()
            (bl / "bl_power").write_text("4\n")
            (bl / "actual_brightness").write_text("0\n")
            old_bl, old_sf = mod.BACKLIGHT_DIR, mod.SCREEN_STATE_FILE
            mod.BACKLIGHT_DIR, mod.SCREEN_STATE_FILE = tmp, ""
            self.addCleanup(setattr, mod, "BACKLIGHT_DIR", old_bl)
            self.addCleanup(setattr, mod, "SCREEN_STATE_FILE", old_sf)
            nm = mod.NmSystem()
            self.assertFalse(nm.screen_on())
            (bl / "bl_power").write_text("0\n")
            (bl / "actual_brightness").write_text("120\n")
            self.assertTrue(nm.screen_on())

    def test_stale_last_connected_conn_never_steals_no_secrets_from_another_network(self):
        connected = self._obs(associated=True, conn="Home")
        never_used_cafe = mod.SavedWifi("Cafe", True, False, 0)
        disc = self._obs(associated=False, conn=None, profiles=[self.saved_home, never_used_cafe])
        system = FakeSystem([connected, disc, disc, disc])
        system.near = [self.ap5, self.ap24]
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            # User was on Home, now tries joining Cafe (wrong key) while still/just disconnected.
            system.active_conn = "Cafe"
            self._trigger_no_secrets(watcher, system, old_state=mod.DEVICE_CONFIG, self_disc=False, bssid=WEAK)
            watcher.tick()
            system.clock += 10
            watcher.tick()
        self.assertFalse(watcher.retry.active)
        self.assertEqual(system.steps, [])

        # Even if active_wifi_connection already cleared to None on a non-activated attempt, never fall back to stale Home.
        system2 = FakeSystem([connected, disc, disc, disc])
        watcher2 = mod.Watcher(system2)
        watcher2.tick()
        watcher2.tick()
        system2.active_conn = None
        watcher2.on_event(state_line(mod.DEVICE_NEED_AUTH, mod.DEVICE_CONFIG, mod.REASON_SUPPLICANT_DISCONNECT))
        watcher2.on_event(state_line(mod.DEVICE_FAILED, mod.DEVICE_NEED_AUTH, mod.REASON_NO_SECRETS))
        watcher2.tick()
        system2.clock += 10
        watcher2.tick()
        self.assertFalse(watcher2.retry.active)
        self.assertEqual(system2.steps, [])

    def test_recent_self_disconnect_is_consumed_so_later_wrong_key_is_not_misclassified(self):
        ours, kernel = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        ours.setblocking(False)
        self.addCleanup(kernel.close)
        self.addCleanup(ours.close)
        clock = [1000.0]
        system = mod.NmSystem()
        system.now = lambda: clock[0]
        system.kernel_log.fd = ours.fileno()
        for num, line in enumerate((
            f"wlan0: associating to AP {WEAK.lower()} with corrupt beacon",
            "wlan0: AP appears to change mode (expected VHT, found HT), disconnect",
        )):
            kernel.send(f"6,{num},1000,-;{line}\n".encode())
        first_disc, first_bssid = system.recent_self_disconnect()
        self.assertTrue(first_disc)
        self.assertEqual(first_bssid, WEAK)
        clock[0] += 2.0
        second_disc, _ = system.recent_self_disconnect()
        self.assertFalse(second_disc)

    def test_link_health_publishes_self_disconnect_and_scoped_auth_ask(self):
        ours, kernel = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        ours.setblocking(False)
        self.addCleanup(kernel.close)
        self.addCleanup(ours.close)
        nm = mod.NmSystem()
        nm.kernel_log.fd = ours.fileno()
        for num, line in enumerate((
            f"wlan0: associating to AP {WEAK.lower()} with corrupt beacon",
            "wlan0: AP appears to change mode (expected VHT, found HT), disconnect",
        )):
            kernel.send(f"6,{num},1000,-;{line}\n".encode())
        sd_at_ms, sd_bssid = nm.last_self_disconnect()
        self.assertIsInstance(sd_at_ms, int)
        self.assertGreater(sd_at_ms, 0)
        self.assertEqual(sd_bssid, WEAK)

        connected = self._obs(associated=True, conn="Home")
        disc = self._obs(associated=False, conn=None)
        system = FakeSystem([connected] + [disc] * 8)
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            system.last_sd = (1798100001234, WEAK)
            watcher.on_event(state_line(mod.DEVICE_NEED_AUTH, mod.DEVICE_ACTIVATED, mod.REASON_SUPPLICANT_DISCONNECT))
            health = self.health()
            self.assertEqual(health.get("wifi_self_disconnect_at_ms"), 1798100001234)
            self.assertEqual(health.get("wifi_self_disconnect_bssid"), WEAK)
            self.assertIsNone(health.get("wifi_auth_ask_connection"))
            for old_s in (mod.DEVICE_ACTIVATED, mod.DEVICE_CONFIG, mod.DEVICE_CONFIG):
                self._trigger_no_secrets(watcher, system, old_state=old_s, self_disc=False, bssid=WEAK)
                watcher.tick()
            health = self.health()
            self.assertTrue(health["wifi_auth_ask"])
            self.assertEqual(health.get("wifi_auth_ask_connection"), "Home")

    def test_offline_call_end_restarts_retries_and_first_gsm_profile_wins(self):
        seen = mod.parse_observation(
            "none",
            "wlan0:wifi:disconnected:\n",
            None,
            "Primary SIM:gsm:yes:no\nBackup SIM:gsm:no:no\nHome:802-11-wireless:yes:no:1798100000\n",
        )
        self.assertEqual(seen.mobile_profile, "Primary SIM")
        self.assertTrue(seen.mobile_data_on)

        connected = self._obs(associated=True, conn="Home", online=True, call_active=False)
        disc_offline = self._obs(associated=False, conn=None, online=False, call_active=False)
        system = FakeSystem([connected, disc_offline, disc_offline])
        system.in_call = True
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            self._trigger_no_secrets(watcher, system, self_disc=True, bssid=WEAK)
            watcher.tick()
            watcher.retry.attempt = 5
            watcher.retry.next_try_at = system.clock + 120.0
            system.in_call = False
            watcher.tick()
        self.assertIn("wifi_up", system.steps)

    def test_connecting_conn_captured_at_prepare_survives_fast_need_auth_to_disconnected_teardown(self):
        connected = self._obs(associated=True, conn="Home")
        disc = self._obs(associated=False, conn=None)
        system = FakeSystem([connected, disc, disc, disc])
        watcher = mod.Watcher(system)
        with self.assertLogs(level=logging.INFO):
            watcher.tick()
            # Re-activation after disconnect: NM enters PREPARE with Home active, then fails NEED_AUTH -> FAILED -> DISCONNECTED
            # within milliseconds so active_wifi_connection is already None by the time NEED_AUTH is queried.
            watcher.on_event(state_line(mod.DEVICE_DISCONNECTED, mod.DEVICE_DEACTIVATING, 0))
            system.active_conn = "Home"
            watcher.on_event(state_line(mod.DEVICE_PREPARE, mod.DEVICE_DISCONNECTED, 0))
            system.active_conn = None
            watcher.on_event(state_line(mod.DEVICE_NEED_AUTH, mod.DEVICE_CONFIG, mod.REASON_SUPPLICANT_DISCONNECT))
            watcher.on_event(state_line(mod.DEVICE_FAILED, mod.DEVICE_NEED_AUTH, mod.REASON_NO_SECRETS))
            watcher.tick()
            system.clock += mod.SAVED_WIFI_RETRY_SECS[0]
            watcher.tick()
        self.assertTrue(watcher.retry.active)
        self.assertEqual(watcher.retry.connection, "Home")
        self.assertEqual(system.steps, ["wifi_up"])


if __name__ == "__main__":
    unittest.main()
