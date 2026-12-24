#!/usr/bin/python3
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Unit tests for devices/linux-phone/bundle/network/chariox-cellular-failsafe."""
import importlib.machinery
import importlib.util
import json
import logging
import os
import pathlib
import sys
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "bundle" / "network" / "chariox-cellular-failsafe"
loader = importlib.machinery.SourceFileLoader("chariox_cellular_failsafe", str(SCRIPT))
spec = importlib.util.spec_from_loader(loader.name, loader)
mod = importlib.util.module_from_spec(spec)
sys.modules[loader.name] = mod
loader.exec_module(mod)
Snap = mod.Snapshot


class FakeSystem:
    def __init__(self, snapshots):
        self.snapshots = list(snapshots)
        self.last = self.snapshots[-1]
        self.clock = 1000.0
        self.actions = []

    def observe(self):
        if self.snapshots:
            self.last = self.snapshots.pop(0)
        return self.last

    def enable_wwan_and_modem(self):
        self.actions.append("wwan_and_modem")
        return True

    def enable_wifi(self):
        self.actions.append("wifi_on")
        return True

    def wait_for_gsm_device(self, max_wait):
        self.actions.append("wait_gsm")
        return True

    def bring_up_mobile(self, profile, *, ensure_autoconnect=False):
        self.actions.append(("mobile_up", profile, ensure_autoconnect))
        return True

    def now(self):
        return self.clock

    def sleep(self, seconds):
        self.clock += seconds


class FakeGLib:
    """GLib's main loop: each iteration delivers the next change of the watched value, or else lets the timer expire."""

    def __init__(self, watch, changes):
        self.watch, self.changes, self.timers, self.removed = watch, list(changes), [], []
        self.MainContext = self

    def default(self):
        return self

    def timeout_add(self, milliseconds, callback):
        self.timers.append((milliseconds, callback))
        return len(self.timers)

    def source_remove(self, timer):
        self.removed.append(timer)

    def iteration(self, may_block):
        assert may_block, "a loop that does not block would spin"
        if self.changes:
            self.watch.value = self.changes.pop(0)
        elif self.timers:
            self.timers[-1][1]()
        else:
            raise AssertionError("waits for ever: no change and no timer")


class FakeWatch(mod.ConnectivityWatch):
    def __init__(self, value, changes=()):
        self.value, self._glib = value, FakeGLib(self, changes)

    def current(self):
        return self.value


class ConnectivityWatchTest(unittest.TestCase):
    def test_full_waits_for_a_change_without_a_timer(self):
        watch = FakeWatch("full", ["full", "limited"])
        watch.wait("full")
        self.assertEqual((watch.value, watch._glib.timers), ("limited", []))

    def test_networkmanager_leaving_the_bus_ends_the_wait(self):
        watch = FakeWatch("full", ["unknown"])
        watch.wait("full")
        self.assertEqual(watch.value, "unknown")

    def test_an_outage_is_timed_and_other_changes_do_not_end_the_wait(self):
        watch = FakeWatch("limited", ["none", "unknown"])
        watch.wait("limited")
        self.assertEqual([timer[0] for timer in watch._glib.timers], [mod.POLL_SECS * 1000])
        self.assertEqual((watch._glib.changes, watch._glib.removed), ([], []))

    def test_the_return_of_the_internet_ends_the_wait_and_its_timer(self):
        watch = FakeWatch("none", ["full"])
        watch.wait("none")
        self.assertEqual(watch._glib.removed, [1])

    def test_a_change_during_the_look_is_not_missed(self):
        watch = FakeWatch("limited")
        watch.wait("full")  # the look saw full, the value changed while it ran
        self.assertEqual(watch._glib.timers, [])

    def test_the_watched_value_needs_no_program(self):
        system = mod.NmFailsafeSystem(watch=FakeWatch("full"))
        system._run = lambda *argv, **_: self.fail(f"started {argv}")
        self.assertTrue(system.observe().healthy)

    def test_without_the_bus_library_the_timer_alone_is_used(self):
        saved = sys.modules.get("gi")
        self.addCleanup(lambda: sys.modules.pop("gi") if saved is None else sys.modules.__setitem__("gi", saved))
        sys.modules["gi"] = None
        with self.assertLogs(level=logging.WARNING):
            self.assertIsNone(mod.watch_connectivity())
        system, slept = mod.NmFailsafeSystem(), []
        system.sleep = slept.append
        system.wait(Snap(True, "full", "unknown", "unknown"))
        self.assertEqual(slept, [mod.POLL_SECS])


class CellularFailsafeTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        mod.STATE_FILE = os.path.join(self.dir.name, "run", "cellular-failsafe.json")
        mod._LAST_STATE = None

    def state(self):
        return json.loads(pathlib.Path(mod.STATE_FILE).read_text())

    def _fake_bins(self, scripts):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        bin_dir = pathlib.Path(tmp.name)
        for name, body in scripts.items():
            path = bin_dir / name
            path.write_text("#!/bin/sh\n" + body)
            path.chmod(0o755)
        saved = os.environ["PATH"]
        self.addCleanup(os.environ.__setitem__, "PATH", saved)
        os.environ["PATH"] = f"{bin_dir}:{saved}"

    def test_airplane_mode_outage_restores_wwan_modem_wifi_and_mobile_data_at_300s(self):
        # Exact 14:05Z outage: Airplane mode disables both Wi-Fi and WWAN; after 300s,
        # failsafe MUST restore WWAN + modem + Wi-Fi + Mobile data (not only Wi-Fi!).
        airplane = Snap(False, "limited", "disabled", "disabled", "Mobile data", True)
        system = FakeSystem([airplane])
        fs = mod.Failsafe(system, failsafe_secs=300)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            # At 0s..270s in Airplane mode: does NOT fight Airplane mode before 300s threshold.
            for _ in range(10):
                fs.tick()
                system.clock += 30
            self.assertEqual(system.actions, [])
            # At 300s: full failsafe restores WWAN + modem + Wi-Fi + Mobile data.
            fs.tick()
        self.assertEqual(
            system.actions,
            ["wwan_and_modem", "wifi_on", "wait_gsm", ("mobile_up", "Mobile data", False)],
        )

    def test_wifi_enabled_but_disconnected_with_wwan_disabled_still_recovers(self):
        # Exact 14:11Z stuck state: Wi-Fi radio ON (disconnected), WWAN disabled, no internet.
        # Old script returned early on wifi_radio != "disabled" and marked healthy=True!
        stuck = Snap(False, "limited", "enabled", "disabled", "Mobile data", True)
        system = FakeSystem([stuck])
        fs = mod.Failsafe(system, failsafe_secs=300)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            fs.tick()  # t=0s
            self.assertFalse(self.state()["healthy"])
            system.clock += 60
            fs.tick()  # t=60s -> non-airplane kick re-enables WWAN + modem + brings up Mobile data!
        self.assertEqual(
            system.actions,
            ["wwan_and_modem", "wait_gsm", ("mobile_up", "Mobile data", False)],
        )
        self.assertFalse(self.state()["healthy"], "must remain unhealthy until internet actually recovers")

    def test_sustained_outage_with_autoconnect_off_restores_autoconnect_at_300s(self):
        off = Snap(False, "none", "enabled", "disabled", "Mobile data", False)
        system = FakeSystem([off])
        fs = mod.Failsafe(system, failsafe_secs=300)
        with self.assertLogs(level=logging.INFO):
            logging.info("start")
            fs.tick()
            system.clock += 300
            fs.tick()
        self.assertEqual(
            system.actions,
            ["wwan_and_modem", "wifi_on", "wait_gsm", ("mobile_up", "Mobile data", True)],
        )

    def test_healthy_connectivity_skips_curl_and_radio_forks(self):
        log_file = tempfile.NamedTemporaryFile(mode="w+", delete=False)
        log_file.close()
        self.addCleanup(lambda: os.path.exists(log_file.name) and os.unlink(log_file.name))
        self._fake_bins({
            "nmcli": f'echo "nmcli $*" >> {log_file.name}; printf "full\\n"',
            "curl": f'echo "curl $*" >> {log_file.name}; exit 0',
        })
        seen = mod.NmFailsafeSystem().observe()
        self.assertTrue(seen.healthy)
        logged = pathlib.Path(log_file.name).read_text().splitlines()
        self.assertEqual(logged, ["nmcli networking connectivity"])

    def test_nm_failsafe_system_enables_wwan_modem_and_retries_mobile_up(self):
        log_file = tempfile.NamedTemporaryFile(mode="w+", delete=False)
        log_file.close()
        self.addCleanup(lambda: os.path.exists(log_file.name) and os.unlink(log_file.name))
        self._fake_bins({
            "nmcli": f"""
echo "nmcli $*" >> {log_file.name}
case "$*" in
  "radio wwan on") touch "{log_file.name}.wwan"; exit 0 ;;
  *"device status")
    if [ -f "{log_file.name}.wwan" ]; then printf 'qrtr0:gsm:disconnected\\n'; else printf 'qrtr0:gsm:unavailable\\n'; fi
    ;;
  *"connection up id Mobile data")
    if [ -f "{log_file.name}.wwan" ]; then exit 0; fi
    echo "No suitable device found for this connection (device qrtr0 not available)." >&2
    exit 4
    ;;
esac
exit 0
""",
            "mmcli": f'echo "mmcli $*" >> {log_file.name}; exit 0',
        })
        nm = mod.NmFailsafeSystem()
        self.assertTrue(nm.bring_up_mobile("Mobile data", ensure_autoconnect=True))
        lines = pathlib.Path(log_file.name).read_text().splitlines()
        self.assertIn("nmcli connection modify id Mobile data connection.autoconnect yes", lines)
        self.assertIn("nmcli radio wwan on", lines)
        self.assertIn("mmcli -m any -e", lines)
        self.assertEqual(lines.count("nmcli --wait 10 connection up id Mobile data"), 2)


if __name__ == "__main__":
    unittest.main()
