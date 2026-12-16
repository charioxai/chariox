#!/usr/bin/python3
"""Unit tests for devices/oneplus6/bundle/network/chariox-sim-provision (row 1104)."""
import importlib.machinery
import importlib.util
import pathlib
import sys
import unittest
from itertools import count
from types import SimpleNamespace
from unittest.mock import Mock, patch

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "bundle" / "network" / "chariox-sim-provision"
loader = importlib.machinery.SourceFileLoader("chariox_sim_provision", str(SCRIPT))
spec = importlib.util.spec_from_loader(loader.name, loader)
mod = importlib.util.module_from_spec(spec)
sys.modules[loader.name] = mod
loader.exec_module(mod)


SAMPLE_SWAPPED_NO_PRIMARY_GW = """\
[/dev/qrtr0] Successfully got card status
Provisioning applications:
\tPrimary GW:   session doesn't exist
\tPrimary 1X:   session doesn't exist
\tSecondary GW: session doesn't exist
\tSecondary 1X: session doesn't exist
Slot [1]:
\tCard state: 'present'
\tUPIN state: 'not-initialized'
\t\tUPIN retries: '0'
\t\tUPUK retries: '0'
\tApplication [1]:
\t\tApplication type:  'usim (2)'
\t\tApplication state: 'pin1-or-upin-pin-required (3)'
\t\tApplication ID:
\t\t\tA0:00:00:00:87:10:02:FF:49:FF:05:89
\t\tPersonalization state: 'unknown (0)'
Slot [2]:
\tCard state: 'absent'
"""

SAMPLE_SLOT2_ONLY = """\
[/dev/qrtr0] Successfully got card status
Provisioning applications:
\tPrimary GW:   session doesn't exist
Slot [1]:
\tCard state: 'absent'
Slot [2]:
\tCard state: 'present'
\tApplication [1]:
\t\tApplication type:  'sim (1)'
\t\tApplication ID:
\t\t\tA0:00:00:00:09:00:01
\tApplication [2]:
\t\tApplication type:  'usim (2)'
\t\tApplication ID:
\t\t\tA0:00:00:00:87:10:02:FF:FF:FF:FF:89
"""

SAMPLE_NO_SIM = """\
[/dev/qrtr0] Successfully got card status
Provisioning applications:
\tPrimary GW:   session doesn't exist
Slot [1]:
\tCard state: 'absent'
Slot [2]:
\tCard state: 'absent'
"""

SAMPLE_ALREADY_PROVISIONED = """\
[/dev/qrtr0] Successfully got card status
Provisioning applications:
\tPrimary GW:   slot '0', application '0'
Slot [1]:
\tCard state: 'present'
\tApplication [1]:
\t\tApplication type:  'usim (2)'
\t\tApplication ID:
\t\t\tA0:00:00:00:87:10:02:FF:49:FF:05:89
"""


class SimProvisionTests(unittest.TestCase):
    def test_parses_present_usim_with_missing_primary_gw(self) -> None:
        status = mod.parse_card_status(SAMPLE_SWAPPED_NO_PRIMARY_GW)
        self.assertTrue(status.primary_gw_missing)
        app = status.preferred_app()
        self.assertEqual(
            app,
            mod.PresentApp(slot=1, app_type="usim (2)", aid="A0:00:00:00:87:10:02:FF:49:FF:05:89"),
        )

    def test_prefers_usim_in_slot_2_when_slot_1_is_empty(self) -> None:
        status = mod.parse_card_status(SAMPLE_SLOT2_ONLY)
        self.assertTrue(status.primary_gw_missing)
        app = status.preferred_app()
        self.assertEqual(
            app,
            mod.PresentApp(slot=2, app_type="usim (2)", aid="A0:00:00:00:87:10:02:FF:FF:FF:FF:89"),
        )

    def test_no_sim_returns_no_app(self) -> None:
        status = mod.parse_card_status(SAMPLE_NO_SIM)
        self.assertTrue(status.primary_gw_missing)
        self.assertIsNone(status.preferred_app())

    def test_already_provisioned_reports_primary_gw_present(self) -> None:
        status = mod.parse_card_status(SAMPLE_ALREADY_PROVISIONED)
        self.assertFalse(status.primary_gw_missing)
        self.assertIsNotNone(status.preferred_app())

    def test_sim_missing_modem_detection(self) -> None:
        self.assertTrue(mod.is_sim_missing_modem(state=-1, failed_reason=2, sim_path="/"))
        self.assertTrue(mod.is_sim_missing_modem(state=-1, failed_reason=0, sim_path="/"))
        # MM_MODEM_STATE_INITIALIZING (1) with no SIM path yet is not a failed/sim-missing modem.
        self.assertFalse(mod.is_sim_missing_modem(state=1, failed_reason=0, sim_path="/"))
        self.assertFalse(mod.is_sim_missing_modem(state=8, failed_reason=0, sim_path="/org/freedesktop/ModemManager1/SIM/0"))
        self.assertFalse(mod.is_sim_missing_modem(state=2, failed_reason=0, sim_path="/org/freedesktop/ModemManager1/SIM/0"))
        self.assertTrue(mod.modem_has_live_sim(state=2, failed_reason=0, sim_path="/org/freedesktop/ModemManager1/SIM/0"))
        self.assertTrue(mod.modem_has_live_sim(state=8, failed_reason=0, sim_path="/org/freedesktop/ModemManager1/SIM/0"))
        self.assertFalse(mod.modem_has_live_sim(state=-1, failed_reason=2, sim_path="/"))
        self.assertFalse(mod.modem_has_live_sim(state=1, failed_reason=0, sim_path="/"))

    def test_cooldown_prevents_loop_for_same_card_and_resets_on_new_card(self) -> None:
        cd = mod.ProvisionCooldown(cooldown_secs=30.0)
        sim_a = mod.PresentApp(slot=1, app_type="usim (2)", aid="A0:00:01")
        sim_b = mod.PresentApp(slot=1, app_type="usim (2)", aid="A0:00:02")
        self.assertTrue(cd.can_provision(sim_a, 100.0))
        cd.record_provision(sim_a, 100.0)
        self.assertFalse(cd.can_provision(sim_a, 110.0))
        self.assertTrue(cd.can_provision(sim_a, 131.0))
        # Different SIM AID bypasses cooldown immediately.
        self.assertTrue(cd.can_provision(sim_b, 105.0))
        # Restart is allowed at most once per (slot, aid) until cleared.
        self.assertTrue(cd.can_restart_mm(sim_a))
        cd.record_restart_mm(sim_a)
        self.assertFalse(cd.can_restart_mm(sim_a))
        self.assertTrue(cd.can_restart_mm(sim_b))
        cd.clear()
        self.assertTrue(cd.can_restart_mm(sim_a))


class StartupTests(unittest.TestCase):
    """Run the actual event handlers with a virtual clock and no system bus or hardware."""

    def simulate(self, card, *, live_at=None, signals=(), modem=None):
        now = 0
        ids = count(1)
        pending = {}
        reads, bindings = [], []
        manager, bus, glib = Mock(), Mock(), Mock()
        callbacks = {}

        def schedule(seconds, callback):
            token = next(ids)
            pending[token] = (now + seconds, callback)
            return token

        def status(_):
            if modem and not bindings:
                return modem(now)
            live = bool(bindings) or (live_at is not None and now >= live_at)
            return True, not live, live

        def read(_):
            reads.append(now)
            return mod.parse_card_status(card(now))

        def activate(_, app):
            bindings.append((now, app.slot))
            return True

        def run():
            nonlocal now
            for second in signals:
                schedule(second, callbacks["object-added"])
            for _ in range(60):
                if not pending:
                    return
                key = min(pending, key=lambda k: pending[k][0])
                now, callback = pending.pop(key)
                self.assertFalse(callback())
            self.fail("unbounded SIM probe loop")

        manager.connect.side_effect = lambda name, fn: callbacks.update({name: fn})
        gio = Mock()
        gio.bus_get_sync.return_value = bus
        gio.DBusObjectManagerClient.new_sync.return_value = manager
        glib.idle_add.side_effect = lambda fn: schedule(0, fn)
        glib.timeout_add_seconds.side_effect = schedule
        glib.source_remove.side_effect = pending.pop
        glib.MainLoop.return_value.run.side_effect = run
        with patch.dict(sys.modules, {"gi.repository": SimpleNamespace(Gio=gio, GLib=glib)}), \
                patch.object(mod.time, "monotonic", lambda: now), \
                patch.multiple(mod, modem_status=status, qmicli_base_args=lambda: ["fixture"],
                               read_card_status=read, activate_primary_gw=activate,
                               clear_primary_gw=Mock(side_effect=AssertionError("unexpected clear"))):
            mod.main()
        bus.call_sync.assert_not_called()
        return reads, bindings

    def test_late_card_without_second_modem_event(self):
        # The card appears before its application is readable.
        def card(now):
            if now < 3:
                return SAMPLE_NO_SIM
            if now < 6:
                return SAMPLE_SWAPPED_NO_PRIMARY_GW.split("Application [1]")[0]
            return SAMPLE_SWAPPED_NO_PRIMARY_GW

        reads, bindings = self.simulate(card)
        self.assertEqual(len(bindings), 1)
        self.assertEqual(bindings[0], (reads[-1], 1))
        self.assertGreaterEqual(reads[-1], 6)

    def test_signals_do_not_stack_timers_or_extend_the_boot_window(self):
        reads, bindings = self.simulate(lambda _: SAMPLE_NO_SIM, signals=(1, 2, 3, 29, 60))
        self.assertEqual(bindings, [])
        self.assertEqual(reads, [0, 1, 2, 3, 4, 8, 12, 16, 20, 24, 28, 29, 60])

    def test_replacement_card_becomes_readable_after_last_modem_event(self):
        def modem(now):
            if now < 60:
                return True, False, True  # registered before the swap
            if now < 63:
                return False, False, False  # removed during re-probe
            return True, True, False  # sim-missing

        def card(now):
            return SAMPLE_NO_SIM if now < 68 else SAMPLE_SWAPPED_NO_PRIMARY_GW

        reads, bindings = self.simulate(card, modem=modem, signals=(60, 63, 64))
        self.assertEqual(bindings, [(71, 1)])
        self.assertEqual(reads, [63, 64, 67, 71])

        reads, bindings = self.simulate(lambda _: SAMPLE_NO_SIM, modem=modem, signals=(60, 63, 64, 95))
        self.assertEqual(bindings, [])
        self.assertEqual(reads, [63, 64, 67, 71, 75, 79, 83, 87, 91, 95])

    def test_ready_card_and_live_locked_card(self):
        self.assertEqual(self.simulate(lambda _: SAMPLE_SWAPPED_NO_PRIMARY_GW), ([0], [(0, 1)]))
        self.assertEqual(self.simulate(lambda _: SAMPLE_NO_SIM, live_at=0), ([], []))
        self.assertEqual(self.simulate(lambda _: SAMPLE_NO_SIM, live_at=1, signals=(1,)), ([0], []))

    def test_empty_tray_stops_and_later_insertion_still_works(self):
        reads, bindings = self.simulate(lambda _: SAMPLE_NO_SIM)
        self.assertGreater(len(reads), 1)
        self.assertLessEqual(max(reads), 30)
        self.assertEqual(bindings, [])

        def card(now):
            return SAMPLE_NO_SIM if now < 60 else SAMPLE_SWAPPED_NO_PRIMARY_GW

        self.assertEqual(self.simulate(card, signals=(60,)), (reads + [60], [(60, 1)]))


if __name__ == "__main__":
    unittest.main()
