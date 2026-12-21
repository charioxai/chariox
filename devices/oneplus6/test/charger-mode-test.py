#!/usr/bin/env python3
"""Unit tests for OnePlus 6 offline charger mode (Row 1119)."""
from importlib.machinery import SourceFileLoader
import importlib.util
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
POWER_DIR = Path(__file__).resolve().parents[1] / "bundle/power"


def load_charger_module():
    path = POWER_DIR / "chariox-charger"
    loader = SourceFileLoader("chariox_charger_mod", str(path))
    spec = importlib.util.spec_from_loader("chariox_charger_mod", loader)
    assert spec is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules["chariox_charger_mod"] = mod
    loader.exec_module(mod)
    return mod


CHARGER = load_charger_module()


class ChargerGeneratorTests(unittest.TestCase):
    def run_generator(self, cmdline_text, *, create_target=True):
        with tempfile.TemporaryDirectory(prefix="chariox-charger-gen-") as td:
            root = Path(td)
            normal_dir = root / "normal"
            early_dir = root / "early"
            normal_dir.mkdir()
            early_dir.mkdir()
            cmdline = root / "cmdline"
            cmdline.write_text(cmdline_text, encoding="utf-8")
            target = root / "chariox-charger.target"
            if create_target:
                target.write_text("[Unit]\nDescription=Test\n", encoding="utf-8")
            env = os.environ.copy()
            env["CHARIOX_PROC_CMDLINE"] = str(cmdline)
            env["CHARIOX_CHARGER_TARGET"] = str(target)
            res = subprocess.run(
                ["sh", str(POWER_DIR / "chariox-charger-generator"), str(normal_dir), str(early_dir)],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            link = early_dir / "default.target"
            return link.is_symlink(), (os.readlink(link) if link.is_symlink() else None), str(target)

    def test_diverts_default_target_when_androidboot_mode_charger(self):
        linked, dest, target = self.run_generator(
            "console=ttyMSM0,115200n8 androidboot.mode=charger root=UUID=1234"
        )
        self.assertTrue(linked)
        self.assertEqual(dest, target)

    def test_does_not_divert_on_normal_boot(self):
        linked, _, _ = self.run_generator("console=ttyMSM0,115200n8 root=UUID=1234")
        self.assertFalse(linked)

    def test_respects_explicit_systemd_unit_override(self):
        linked, _, _ = self.run_generator(
            "androidboot.mode=charger systemd.unit=rescue.target"
        )
        self.assertFalse(linked)

    def test_does_not_divert_when_target_file_missing(self):
        linked, _, _ = self.run_generator("androidboot.mode=charger", create_target=False)
        self.assertFalse(linked)


class ChargerMonitorTests(unittest.TestCase):
    def make_supply(self, root: Path, name: str, supply_type: str, online: str):
        d = root / name
        d.mkdir(parents=True, exist_ok=True)
        (d / "type").write_text(supply_type + "\n", encoding="utf-8")
        (d / "online").write_text(online + "\n", encoding="utf-8")

    def test_blank_display_writes_zero_brightness_and_fb_powerdown(self):
        with tempfile.TemporaryDirectory(prefix="chariox-charger-disp-") as td:
            root = Path(td)
            bl = root / "backlight/ae94000.dsi.0"
            bl.mkdir(parents=True)
            (bl / "brightness").write_text("512\n", encoding="utf-8")
            (bl / "bl_power").write_text("0\n", encoding="utf-8")
            fb = root / "graphics/fb0"
            fb.mkdir(parents=True)
            (fb / "blank").write_text("0\n", encoding="utf-8")

            CHARGER.blank_display(
                backlight_dir=str(root / "backlight"),
                graphics_dir=str(root / "graphics"),
                stop_plymouth=False,
            )
            self.assertEqual((bl / "brightness").read_text().strip(), "0")
            self.assertEqual((bl / "bl_power").read_text().strip(), "4")
            self.assertEqual((fb / "blank").read_text().strip(), "4")

    def test_discover_power_key_matches_pm8941_and_key_power_bit_only(self):
        with tempfile.TemporaryDirectory(prefix="chariox-charger-evdev-") as td:
            root = Path(td)
            sys_in = root / "sys-input"
            dev_in = root / "dev-input"
            dev_in.mkdir()

            (sys_in / "event0/device").mkdir(parents=True)
            (sys_in / "event0/device/name").write_text("pm8941_pwrkey\n")
            (dev_in / "event0").write_bytes(b"")

            (sys_in / "event1/device/capabilities").mkdir(parents=True)
            (sys_in / "event1/device/name").write_text("gpio-keys\n")
            # 64-bit word 1 bit 52 -> KEY_POWER (116)
            (sys_in / "event1/device/capabilities/key").write_text("10000000000000 0\n")
            (dev_in / "event1").write_bytes(b"")

            (sys_in / "event2/device/capabilities").mkdir(parents=True)
            (sys_in / "event2/device/name").write_text("s3320-touch\n")
            (sys_in / "event2/device/capabilities/key").write_text("0 0\n")
            (dev_in / "event2").write_bytes(b"")

            found = CHARGER.discover_power_key_devices(str(sys_in), str(dev_in))
            self.assertEqual(found, [dev_in / "event0", dev_in / "event1"])

    def test_unplug_debounces_and_triggers_poweroff(self):
        with tempfile.TemporaryDirectory(prefix="chariox-charger-pwr-") as td:
            ps = Path(td) / "power_supply"
            self.make_supply(ps, "battery", "Battery", "1")
            self.make_supply(ps, "usb", "USB_DCP", "1")

            now = [100.0]
            mon = CHARGER.ChargerMonitor(
                power_supply_dir=str(ps),
                unplug_debounce_secs=2.0,
                startup_grace_secs=6.0,
                clock=lambda: now[0],
                stop_plymouth=False,
            )
            self.assertIsNone(mon.evaluate(100.0))
            self.assertIsNone(mon.evaluate(105.0))

            # Unplug USB -> waits full debounce before poweroff.
            (ps / "usb/online").write_text("0\n")
            self.assertIsNone(mon.evaluate(106.0))
            self.assertIsNone(mon.evaluate(107.5))
            self.assertEqual(mon.evaluate(108.1), "poweroff")

    def test_startup_grace_powers_off_if_charger_never_online(self):
        with tempfile.TemporaryDirectory(prefix="chariox-charger-grace-") as td:
            ps = Path(td) / "power_supply"
            self.make_supply(ps, "battery", "Battery", "1")
            self.make_supply(ps, "usb", "USB", "0")

            mon = CHARGER.ChargerMonitor(
                power_supply_dir=str(ps),
                startup_grace_secs=6.0,
                stop_plymouth=False,
            )
            self.assertIsNone(mon.evaluate(10.0))
            self.assertIsNone(mon.evaluate(15.5))
            self.assertEqual(mon.evaluate(16.0), "poweroff")

    def test_power_key_short_press_ignored_long_press_reboots(self):
        with tempfile.TemporaryDirectory(prefix="chariox-charger-key-") as td:
            ps = Path(td) / "power_supply"
            self.make_supply(ps, "usb", "USB_PD", "1")

            r_fd, w_fd = os.pipe()
            os.set_blocking(r_fd, False)
            try:
                mon = CHARGER.ChargerMonitor(
                    power_supply_dir=str(ps),
                    long_press_secs=1.5,
                    stop_plymouth=False,
                )
                self.assertIsNone(mon.evaluate(10.0))

                # Short press (0.3s) must NOT reboot.
                os.write(w_fd, CHARGER.INPUT_EVENT.pack(0, 0, CHARGER.EV_KEY, CHARGER.KEY_POWER, 1))
                mon._read_input_events(r_fd, 11.0)
                self.assertIsNone(mon.evaluate(11.3))
                os.write(w_fd, CHARGER.INPUT_EVENT.pack(0, 0, CHARGER.EV_KEY, CHARGER.KEY_POWER, 0))
                mon._read_input_events(r_fd, 11.3)
                self.assertIsNone(mon.evaluate(15.0))

                # Long press (>= 1.5s) triggers reboot into normal mode.
                os.write(w_fd, CHARGER.INPUT_EVENT.pack(0, 0, CHARGER.EV_KEY, CHARGER.KEY_POWER, 1))
                mon._read_input_events(r_fd, 20.0)
                self.assertIsNone(mon.evaluate(21.0))
                self.assertEqual(mon.evaluate(21.5), "reboot")
            finally:
                os.close(r_fd)
                os.close(w_fd)


class ChargerInstallScriptTests(unittest.TestCase):
    def test_install_script_dry_run_install_and_idempotency(self):
        with tempfile.TemporaryDirectory(prefix="chariox-charger-inst-") as td:
            env = os.environ.copy()
            env["CHARIOX_ROOT"] = td

            dry = subprocess.run(
                ["bash", str(POWER_DIR / "install-charger-mode.sh"), "--dry-run"],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(dry.returncode, 0, dry.stderr)
            self.assertIn("would: install", dry.stdout)
            self.assertFalse((Path(td) / "usr/local/libexec/chariox/chariox-charger").exists())

            first = subprocess.run(
                ["bash", str(POWER_DIR / "install-charger-mode.sh")],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(first.returncode, 0, first.stderr)
            expected = [
                ("usr/local/libexec/chariox/chariox-charger", 0o755),
                ("etc/systemd/system-generators/chariox-charger-generator", 0o755),
                ("etc/systemd/system/chariox-charger.service", 0o644),
                ("etc/systemd/system/chariox-charger.target", 0o644),
            ]
            for rel, mode in expected:
                p = Path(td) / rel
                self.assertTrue(p.is_file(), f"missing {rel}")
                self.assertEqual(p.stat().st_mode & 0o777, mode, f"wrong mode for {rel}")

            second = subprocess.run(
                ["bash", str(POWER_DIR / "install-charger-mode.sh")],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(second.returncode, 0, second.stderr)
            self.assertNotIn("install ", second.stdout)
            self.assertIn("current", second.stdout)


if __name__ == "__main__":
    unittest.main()
