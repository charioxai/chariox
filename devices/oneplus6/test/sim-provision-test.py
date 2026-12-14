#!/usr/bin/python3
"""Unit tests for devices/oneplus6/bundle/network/chariox-sim-provision (row 1104)."""
import importlib.machinery
import importlib.util
import pathlib
import sys
import unittest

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


if __name__ == "__main__":
    unittest.main()
