#!/usr/bin/env python3
"""Static and behavioral invariant tests for the OnePlus 6 PMI8998 charger patch and build script."""
import pathlib
import re
import subprocess
import tempfile
import unittest

CHARGER_DIR = pathlib.Path(__file__).resolve().parents[1]
PATCH_PATH = CHARGER_DIR / "patches" / "0001-power-supply-qcom_pmi8998_charger-fix-jeita-inhibit-usbc-health.patch"
BUILD_SCRIPT = CHARGER_DIR / "build-module.sh"


def added_lines(patch_text: str) -> list[str]:
    return [
        line[1:]
        for line in patch_text.splitlines()
        if line.startswith("+") and not line.startswith("+++")
    ]


def removed_lines(patch_text: str) -> list[str]:
    return [
        line[1:]
        for line in patch_text.splitlines()
        if line.startswith("-") and not line.startswith("---")
    ]


class ChargerPatchInvariantsTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.patch = PATCH_PATH.read_text()
        cls.added = "\n".join(added_lines(cls.patch))
        cls.removed = "\n".join(removed_lines(cls.patch))

    def test_patch_targets_only_qcom_pmi8998_charger(self):
        files = re.findall(r"^\+\+\+ b/(.+)$", self.patch, flags=re.MULTILINE)
        self.assertEqual(files, ["drivers/power/supply/qcom_pmi8998_charger.c"])

    def test_jeita_hard_limit_enforced_and_float_voltage_untouched(self):
        # Hard thermal cutoffs MUST remain enabled; float voltage MUST NOT be raised.
        self.assertIn(".addr = JEITA_EN_CFG", self.added)
        self.assertIn(".mask = JEITA_EN_HARDLIMIT_BIT", self.added)
        self.assertIn(".val = JEITA_EN_HARDLIMIT_BIT", self.added)
        self.assertNotIn("FLOAT_VOLTAGE_CFG", self.added)
        self.assertNotIn("FAST_CHARGE_CURRENT_CFG", self.added)

    def test_jeita_cccomp_tapers_safely_to_500ma_instead_of_zero(self):
        self.assertIn("#define JEITA_CCCOMP_CFG\t\t\t\t0x92", self.added)
        self.assertIn(".addr = JEITA_CCCOMP_CFG", self.added)
        self.assertIn(".val = 500000 / CURRENT_SCALE_FACTOR", self.added)

    def test_charger_inhibit_cleared_while_keeping_term_and_autorechg(self):
        self.assertIn(".val = CHARGER_INHIBIT_BIT", self.removed)
        self.assertIn(".val = 0 },", self.added)
        self.assertIn("I_TERM_BIT |", self.patch)
        self.assertIn("AUTO_RECHG_BIT |", self.patch)

    def test_usbc_rp_honored_hc_enforced_and_unplug_resets_override(self):
        self.assertIn("TYPE_C_STATUS_1", self.added)
        self.assertIn("UFP_TYPEC_RD1P5_BIT | UFP_TYPEC_RD3P0_BIT", self.added)
        self.assertIn("current_ua = CURRENT_MAX_UA;", self.added)
        # Explicit smb2_set_current_limit always enforces HC mode + ICL override (even for 500000 uA sysfs writes).
        self.assertNotIn("val != SDP_CURRENT_UA", self.added)
        self.assertIn("USBIN_MODE_CHG_BIT, USBIN_MODE_CHG_BIT", self.added)
        # Separate SDP reset path clears override on init, unplug IRQ, status_change_work(!usb_online), and legacy SDP.
        self.assertIn("static int smb2_reset_current_limit_sdp", self.added)
        self.assertGreaterEqual(self.added.count("smb2_reset_current_limit_sdp(chip)"), 3)
        self.assertIn(".addr = USBIN_LOAD_CFG", self.added)
        self.assertIn(".mask = ICL_OVERRIDE_AFTER_APSD_BIT", self.added)

    def test_health_uses_bitmasks_not_unmasked_switch(self):
        self.assertIn("switch (stat)", self.removed)
        self.assertNotIn("switch (stat)", self.added)
        expected_order = [
            "stat & CHARGER_ERROR_STATUS_BAT_OV_BIT",
            "stat & BAT_TEMP_STATUS_TOO_HOT_BIT",
            "stat & BAT_TEMP_STATUS_TOO_COLD_BIT",
            "stat & BAT_TEMP_STATUS_HOT_SOFT_LIMIT_BIT",
            "stat & BAT_TEMP_STATUS_COLD_SOFT_LIMIT_BIT",
        ]
        positions = [self.added.index(expr) for expr in expected_order]
        self.assertEqual(positions, sorted(positions))

    def test_cross_build_requires_kernel_config(self):
        with tempfile.TemporaryDirectory() as td:
            symvers = pathlib.Path(td) / "Module.symvers"
            symvers.write_text("")
            proc = subprocess.run(
                ["sh", str(BUILD_SCRIPT), "--cross", "out", "work"],
                cwd=td,
                env={
                    "PATH": "/usr/bin:/bin",
                    "SYMVERS": "Module.symvers",
                    "KERNEL_BUILD": "#6.12.49-1 SMP PREEMPT",
                },
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("KERNEL_CONFIG", proc.stderr)


if __name__ == "__main__":
    unittest.main()
