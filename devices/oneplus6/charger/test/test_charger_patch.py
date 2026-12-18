#!/usr/bin/env python3
"""Static and behavioral invariant tests for the OnePlus 6 PMI8998 charger patch."""
import pathlib
import re
import unittest

CHARGER_DIR = pathlib.Path(__file__).resolve().parents[1]
PATCH_PATH = CHARGER_DIR / "patches" / "0001-power-supply-qcom_pmi8998_charger-fix-jeita-inhibit-usbc-health.patch"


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
        # Ensure I_TERM_BIT and AUTO_RECHG_BIT remain in the CHGR_CFG2 mask context (0 = enabled).
        self.assertIn("I_TERM_BIT |", self.patch)
        self.assertIn("AUTO_RECHG_BIT |", self.patch)

    def test_usbc_rp_honored_with_conservative_cap_and_hc_override(self):
        self.assertIn("TYPE_C_STATUS_1", self.added)
        self.assertIn("UFP_TYPEC_RD1P5_BIT | UFP_TYPEC_RD3P0_BIT", self.added)
        self.assertIn("current_ua = CURRENT_MAX_UA;", self.added)
        self.assertIn("USBIN_ICL_OPTIONS", self.added)
        self.assertIn("USBIN_MODE_CHG_BIT", self.added)
        self.assertIn("USBIN_LOAD_CFG", self.added)
        self.assertIn("ICL_OVERRIDE_AFTER_APSD_BIT", self.added)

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


if __name__ == "__main__":
    unittest.main()
