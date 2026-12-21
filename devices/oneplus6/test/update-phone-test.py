# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise the release transaction with real files and an isolated service manager."""
import hashlib
import io
import pathlib
import tempfile
import unittest
from unittest.mock import patch
import sys

PHONE = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PHONE))
import phone_update as update


class Services:
    def __init__(self):
        self.running = {"chariox-kernel", "chariox-kiosk"}
        self.enabled = self.running.copy()
        self.actions = []
        self.failure = None

    def __call__(self, unit, action):
        if action == "is-active":
            return unit in self.running
        if action == "is-enabled":
            return unit in self.enabled
        self.actions.append((unit, action))
        if self.failure == (unit, action):
            self.failure = None
            raise RuntimeError("unit failed")
        if action == "restart":
            self.running.add(unit)
        if action == "stop":
            self.running.discard(unit)
        if action == "enable":
            self.enabled.add(unit)
        if action == "disable":
            self.enabled.discard(unit)


class PhoneUpdate(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)
        self.bundle = self.root / "image"
        self.phone = self.root / "phone"
        self.system = Services()
        for module in (PHONE / "bundle/lockdown").glob("kiosk_*.py"):
            dest = self.bundle / "lockdown" / module.name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(module.read_bytes())
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        for item in self.items:
            src = self.bundle / item.source
            src.parent.mkdir(parents=True, exist_ok=True)
            template = PHONE / "bundle" / item.source
            src.write_bytes(template.read_bytes() if template.is_file() else item.source.encode())
        self.manifest()
        self.program = self.phone / "owner/.local/bin/chariox-kernel"
        self.program.parent.mkdir(parents=True)
        self.program.write_bytes(b"old")
        self.program.chmod(0o751)
        self.helper = self.phone / "usr/local/libexec/chariox/chariox-sim-provision"
        self.unit = self.phone / "etc/systemd/system/chariox-sim-provision.service"

    def manifest(self):
        lines = []
        for f in self.bundle.rglob("*"):
            if f.is_file() and f != self.bundle / "SHA256SUMS":
                lines.append(f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.relative_to(self.bundle)}\n")
        (self.bundle / "SHA256SUMS").write_text("".join(lines))

    def apply(self):
        update.apply(self.bundle, self.items, self.system, owner=None)

    def test_link_watch_and_service_ship_and_roll_back_together(self):
        network = self.bundle / "network"
        (network / "chariox-link-watch").write_bytes(b"#!/usr/bin/python3\n")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        with self.assertRaisesRegex(ValueError, "Missing application files.*chariox-link-watch.service"):
            self.apply()
        self.assertFalse(self.system.actions)
        (network / "chariox-link-watch.service").write_bytes(b"[Unit]\nDescription=Link watch\n")
        for extra in (
            "install-link-watch.sh",
            "install-mobile-data.sh",
            "install-resolver-fallback.sh",
            "chariox-resolver-fallback.conf",
            "nm-wifi-5ghz.sh",
            "nm-wifi-5ghz.conf",
            "install-usb-fallback.sh",
        ):
            (network / extra).write_bytes(extra.encode())
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        program = self.helper.parent / "chariox-link-watch"
        unit = self.unit.parent / "chariox-link-watch.service"
        self.system.failure = ("chariox-link-watch", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertFalse(program.exists())
        self.assertFalse(unit.exists())
        self.assertNotIn("chariox-link-watch", self.system.enabled)
        self.assertNotIn("chariox-link-watch", self.system.running)
        self.apply()
        self.assertEqual(program.read_bytes(), b"#!/usr/bin/python3\n")
        self.assertEqual(program.stat().st_mode & 0o777, 0o755)
        self.assertEqual(unit.read_bytes(), b"[Unit]\nDescription=Link watch\n")
        self.assertEqual(unit.stat().st_mode & 0o777, 0o644)
        self.assertIn("chariox-link-watch", self.system.running & self.system.enabled)
        self.system.actions.clear()
        self.apply()
        self.assertFalse(self.system.actions)

    def test_cellular_failsafe_updates_only_when_installed_and_rolls_back_on_failure(self):
        network = self.bundle / "network"
        (network / "chariox-cellular-failsafe").write_bytes(b"#!/usr/bin/python3\n# v2\n")
        (network / "chariox-cellular-failsafe.service").write_bytes(b"[Unit]\nDescription=Failsafe v2\n")
        (network / "install-cellular-failsafe.sh").write_bytes(b"#!/usr/bin/env bash\n")
        self.manifest()
        # Not installed on phone -> bundle verifies cleanly and does NOT force-enable failsafe.
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        self.apply()
        program = self.helper.parent / "chariox-cellular-failsafe"
        unit = self.unit.parent / "chariox-cellular-failsafe.service"
        self.assertFalse(program.exists())
        self.assertFalse(unit.exists())

        # Already installed on phone -> atomically updates, rolls back on restart failure, then succeeds.
        program.parent.mkdir(parents=True, exist_ok=True)
        unit.parent.mkdir(parents=True, exist_ok=True)
        program.write_bytes(b"#!/usr/bin/python3\n# v1\n")
        program.chmod(0o755)
        unit.write_bytes(b"[Unit]\nDescription=Failsafe v1\n")
        unit.chmod(0o644)
        self.system.running.add("chariox-cellular-failsafe")
        self.system.enabled.add("chariox-cellular-failsafe")
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        self.system.failure = ("chariox-cellular-failsafe", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual(program.read_bytes(), b"#!/usr/bin/python3\n# v1\n")
        self.assertEqual(unit.read_bytes(), b"[Unit]\nDescription=Failsafe v1\n")
        self.apply()
        self.assertEqual(program.read_bytes(), b"#!/usr/bin/python3\n# v2\n")
        self.assertEqual(program.stat().st_mode & 0o777, 0o755)
        self.assertEqual(unit.read_bytes(), b"[Unit]\nDescription=Failsafe v2\n")
        self.assertEqual(unit.stat().st_mode & 0o777, 0o644)

    def test_voice_stream_and_override_ship_and_roll_back_together(self):
        audio = self.bundle / "audio"
        (audio / "chariox-voice-stream").write_bytes(b"stream")
        self.manifest()
        with self.assertRaises(ValueError):
            self.apply()
        self.assertFalse(self.system.actions)
        (audio / "chariox-voice-stream.conf").write_bytes(b"Group=@KIOSK_USER@")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        program = self.helper.parent / "chariox-voice-stream"
        override = self.unit.parent / "q6voiced.service.d/chariox.conf"
        self.system.running.add("q6voiced")
        self.system.enabled.add("q6voiced")
        self.system.failure = ("q6voiced", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertFalse(program.exists())
        self.assertFalse(override.exists())
        self.assertIn("q6voiced", self.system.running)
        self.apply()
        self.assertEqual(program.read_bytes(), b"stream")
        self.assertEqual(program.stat().st_mode & 0o777, 0o755)
        self.assertEqual(override.read_bytes(), b"Group=mobian")
        self.system.actions.clear()
        self.apply()
        self.assertFalse(self.system.actions)

    def test_wifi_module_is_part_of_the_kiosk_transaction(self):
        module = self.bundle / "lockdown/kiosk_wifi.py"
        installed = self.helper.parent / "kiosk_wifi.py"
        module.write_bytes(b"first")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        self.apply()
        self.assertEqual(installed.read_bytes(), b"first")
        self.assertEqual(installed.stat().st_mode & 0o777, 0o644)
        module.write_bytes(b"next")
        self.manifest()
        self.system.failure = ("chariox-kiosk", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual(installed.read_bytes(), b"first")
        self.system.actions.clear()
        self.apply()
        self.assertEqual(installed.read_bytes(), b"next")
        self.assertEqual(self.system.actions, [(None, "daemon-reload"), ("chariox-kiosk", "restart")])
        self.system.actions.clear()
        module.unlink()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        with self.assertRaisesRegex(ValueError, "Missing"):
            self.apply()
        self.assertFalse(self.system.actions)

    def test_imported_kiosk_modules_install_and_roll_back_together(self):
        lockdown = self.bundle / "lockdown"
        (lockdown / "kiosk-start").write_text(
            "from kiosk_bootstrap import LoopbackBootstrapCoordinator\nfrom kiosk_proximity import Proximity\nfrom kiosk_screen import ScreenGuard\nfrom kiosk_toplevel import ToplevelWatcher\nimport kiosk_wifi\n"
        )
        for name in ("kiosk_bootstrap.py", "kiosk_wifi.py", "kiosk_proximity.py", "kiosk_screen.py", "kiosk_toplevel.py"):
            (lockdown / name).write_bytes(b"first")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        self.apply()
        for name in ("kiosk_bootstrap.py", "kiosk_wifi.py", "kiosk_proximity.py", "kiosk_screen.py", "kiosk_toplevel.py"):
            installed = self.helper.parent / name
            self.assertEqual(installed.read_bytes(), b"first")
            self.assertEqual(installed.stat().st_mode & 0o777, 0o644)
        installed = self.helper.parent / "kiosk_screen.py"
        (lockdown / "kiosk_screen.py").write_bytes(b"next")
        self.manifest()
        self.system.failure = ("chariox-kiosk", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual(installed.read_bytes(), b"first")
        self.system.actions.clear()
        self.apply()
        self.assertEqual(installed.read_bytes(), b"next")
        self.assertEqual(self.system.actions, [(None, "daemon-reload"), ("chariox-kiosk", "restart")])

    def test_missing_kiosk_import_stops_before_staging(self):
        lockdown = self.bundle / "lockdown"
        for statement, name in (("from kiosk_bootstrap import LoopbackBootstrapCoordinator", "kiosk_bootstrap.py"),
                                ("from kiosk_proximity import Proximity", "kiosk_proximity.py"),
                                ("from kiosk_screen import ScreenGuard", "kiosk_screen.py"),
                                ("from kiosk_toplevel import ToplevelWatcher", "kiosk_toplevel.py"),
                                ("import kiosk_wifi as wifi", "kiosk_wifi.py")):
            with self.subTest(statement=statement):
                (lockdown / "kiosk-start").write_text(statement)
                (lockdown / name).unlink(missing_ok=True)
                self.manifest()
                self.items = update.release_files("mobian", self.phone / "owner", self.phone,
                                                  kiosk=True, bundle=self.bundle)
                with self.assertRaisesRegex(ValueError, name):
                    self.apply()
                self.assertEqual(self.program.read_bytes(), b"old")
                self.assertFalse(self.system.actions)

    def test_present_import_omitted_from_update_set_is_rejected(self):
        (self.bundle / "lockdown/kiosk-start").write_text("from kiosk_wifi import WifiPanel")
        (self.bundle / "lockdown/kiosk_wifi.py").touch()
        self.manifest()
        self.items = [item for item in self.items if item.source != "lockdown/kiosk_wifi.py"]
        with self.assertRaisesRegex(ValueError, "kiosk_wifi.py"):
            self.apply()
        self.assertEqual(self.program.read_bytes(), b"old")
        self.assertFalse(self.system.actions)

    def test_unclassified_helper_in_a_new_directory_is_rejected(self):
        (self.bundle / "new").mkdir()
        (self.bundle / "new/helper").touch()
        self.manifest()
        with self.assertRaisesRegex(ValueError, "Unmapped"):
            self.apply()
        self.assertFalse(self.system.actions)

    def test_systemd_missing_unit_can_be_installed(self):
        owner = update.pwd.getpwuid(update.os.getuid())
        def run(args, **kw):
            if "show" in args and "LoadState" in args:
                return update.subprocess.CompletedProcess(args, 0, "not-found\n")
            return update.subprocess.CompletedProcess(args, 1, "")
        with patch.object(update.subprocess, "run", run):
            self.assertFalse(update.service_manager(owner)("chariox-sim-provision", "is-enabled"))

    def test_rejects_link_in_existing_installation(self):
        before = self.phone / "untouched"
        self.program.rename(before)
        self.program.symlink_to(before)
        with self.assertRaisesRegex(ValueError, "regular file"):
            self.apply()
        self.assertEqual(before.read_bytes(), b"old")
        self.assertFalse(self.helper.exists())
        self.assertFalse(self.system.actions)

    def test_final_checksum_failure_restores_everything(self):
        def corrupt(unit, action):
            if (unit, action) == ("chariox-kernel", "restart") and self.helper.exists():
                self.helper.write_bytes(b"damaged")
            return self.system(unit, action)
        with self.assertRaisesRegex(RuntimeError, "Installed file verification"):
            update.apply(self.bundle, self.items, corrupt, owner=None)
        self.assertEqual(self.program.read_bytes(), b"old")
        self.assertFalse(self.helper.exists())
        self.assertFalse(self.unit.exists())
        self.assertEqual(self.system.enabled, {"chariox-kernel", "chariox-kiosk"})

    def test_failure_during_replacement_rolls_back(self):
        replace = update.os.replace
        def fail(src, dest):
            if dest == self.program:
                raise OSError("no space")
            replace(src, dest)
        with patch.object(update.os, "replace", fail):
            with self.assertRaisesRegex(OSError, "no space"):
                self.apply()
        self.assertFalse(self.helper.exists())
        self.assertEqual(self.program.read_bytes(), b"old")
        self.assertFalse(list(self.phone.rglob(".phone-update-*")))

    def test_shell_profile_installs_new_app_with_current_address(self):
        entry = self.phone / "usr/share/applications/chariox.desktop"
        entry.parent.mkdir(parents=True)
        entry.write_text("Exec=old --app=https://example.test/terminal?ui=os\n")
        for name in ("chariox.desktop", "chariox-app.service"):
            dest = self.bundle / "app" / name
            dest.parent.mkdir(exist_ok=True)
            dest.write_bytes((PHONE / "bundle/app" / name).read_bytes())
        (self.bundle / "lockdown/kiosk_wifi.py").touch()
        (self.bundle / "lockdown/kiosk_proximity.py").touch()
        (self.bundle / "lockdown/kiosk_screen.py").touch()
        (self.bundle / "lockdown/kiosk_toplevel.py").touch()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=False, bundle=self.bundle)
        self.manifest()
        self.apply()
        command = next(line[5:] for line in entry.read_text().splitlines() if line.startswith("Exec="))
        self.assertIn("/usr/bin/chromium", command)
        self.assertIn("--app=https://example.test/terminal?ui=os", command)
        self.assertIn("ExecStart=" + command, (self.phone / "owner/.config/systemd/user/chariox-app.service").read_text())
        self.assertFalse((self.unit.parent / "chariox-kiosk.service").exists())
        self.assertFalse((self.helper.parent / "kiosk_wifi.py").exists())
        self.assertFalse((self.helper.parent / "kiosk_proximity.py").exists())
        self.assertFalse((self.helper.parent / "kiosk_screen.py").exists())
        self.assertFalse((self.helper.parent / "kiosk_toplevel.py").exists())

    def test_existing_phone_missing_helper_is_repaired_and_idempotent(self):
        self.apply()
        self.assertEqual(self.program.read_bytes(), b"bin/chariox-kernel")
        self.assertIn(b"primary-gw-provisioning", self.helper.read_bytes())
        self.assertIn(str(self.helper.relative_to(self.phone)), self.unit.read_text())
        self.assertIn("chariox-sim-provision", self.system.running & self.system.enabled)
        self.assertIn("User=mobian", (self.unit.parent / "chariox-kiosk.service").read_text())
        self.system.actions.clear()
        self.apply()
        self.assertEqual(self.system.actions, [])

    def test_incomplete_or_corrupt_release_cannot_start(self):
        helper = self.bundle / "network/chariox-sim-provision"
        helper.write_text("changed after packaging")
        with self.assertRaises(ValueError):
            self.apply()
        helper.unlink()
        self.manifest()
        with self.assertRaises(ValueError):
            self.apply()
        self.assertEqual(self.program.read_bytes(), b"old")
        self.assertFalse(self.system.actions)

    def test_new_service_cannot_be_silently_omitted(self):
        (self.bundle / "network/chariox-future.service").touch()
        self.manifest()
        with self.assertRaises(ValueError):
            self.apply()
        self.assertFalse(self.system.actions)

    def test_late_failure_restores_old_modes_files_and_units(self):
        self.system.failure = ("chariox-kernel", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual(self.system.running, {"chariox-kernel", "chariox-kiosk"})
        self.assertEqual(self.system.enabled, self.system.running)
        self.assertEqual([p for p in self.phone.rglob("*") if p.is_file()], [self.program])
        self.assertEqual(self.program.read_bytes(), b"old")
        self.assertEqual(self.program.stat().st_mode & 0o777, 0o751)

    def test_udev_rule_reloads_before_restarts_and_rolls_back(self):
        rule_src = self.bundle / "udev/70-chariox-volume-keys.rules"
        rule_dest = self.phone / "etc/udev/rules.d/70-chariox-volume-keys.rules"
        initial_rule = rule_src.read_bytes()
        self.apply()
        self.assertEqual(rule_dest.read_bytes(), initial_rule)
        self.assertEqual(rule_dest.stat().st_mode & 0o777, 0o644)
        reload_idx = self.system.actions.index((None, "udev-reload"))
        first_restart_idx = next(i for i, (_, act) in enumerate(self.system.actions) if act == "restart")
        self.assertLess(reload_idx, first_restart_idx)

        updated_rule = initial_rule + b'SUBSYSTEM=="input", KERNEL=="event*", ATTRS{name}=="pm8941_pwrkey", TAG+="uaccess"\n'
        rule_src.write_bytes(updated_rule)
        self.manifest()
        self.system.actions.clear()
        self.system.failure = ("chariox-kiosk", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual(rule_dest.read_bytes(), initial_rule)
        self.assertEqual(
            self.system.actions,
            [
                (None, "daemon-reload"),
                (None, "udev-reload"),
                ("chariox-ringd", "restart"),
                ("chariox-kiosk", "restart"),
                (None, "daemon-reload"),
                (None, "udev-reload"),
                ("chariox-ringd", "restart"),
                ("chariox-kiosk", "restart"),
            ],
        )

        self.system.actions.clear()
        self.apply()
        self.assertEqual(rule_dest.read_bytes(), updated_rule)
        self.assertEqual(rule_dest.stat().st_mode & 0o777, 0o644)
        self.assertEqual(
            self.system.actions,
            [
                (None, "daemon-reload"),
                (None, "udev-reload"),
                ("chariox-ringd", "restart"),
                ("chariox-kiosk", "restart"),
                ("chariox-kernel", "restart"),
            ],
        )

        self.system.actions.clear()
        self.apply()
        self.assertEqual(self.system.actions, [])

    def test_udev_reload_runs_udevadm_commands(self):
        owner = update.pwd.getpwuid(update.os.getuid())
        seen = []

        def run(args, **kw):
            seen.append((args, kw.get("check")))
            return update.subprocess.CompletedProcess(args, 0, "")

        with patch.object(update.subprocess, "run", run):
            update.service_manager(owner)(None, "udev-reload")
        self.assertEqual(
            seen,
            [
                (["udevadm", "control", "--reload-rules"], True),
                (["udevadm", "trigger", "--subsystem-match=input"], True),
                (["udevadm", "settle", "--timeout=10"], True),
            ],
        )

    def test_charger_mode_files_ship_with_daemon_reload_without_starting_charger_service(self):
        power_dir = self.bundle / "power"
        power_dir.mkdir(parents=True, exist_ok=True)
        for name in (
            "chariox-charger",
            "chariox-charger-generator",
            "chariox-charger.service",
            "chariox-charger.target",
            "install-charger-mode.sh",
        ):
            (power_dir / name).write_bytes((PHONE / "bundle/power" / name).read_bytes())
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        self.manifest()

        self.apply()
        self.assertTrue((self.phone / "usr/local/libexec/chariox/chariox-charger").is_file())
        self.assertEqual(
            (self.phone / "etc/systemd/system-generators/chariox-charger-generator").stat().st_mode & 0o777,
            0o755,
        )
        self.assertTrue((self.phone / "etc/systemd/system/chariox-charger.service").is_file())
        self.assertTrue((self.phone / "etc/systemd/system/chariox-charger.target").is_file())
        # Must NEVER enable or start chariox-charger during normal phone updates.
        self.assertFalse(any(unit == "chariox-charger" for unit, _ in self.system.actions))

        # Updating only a charger-mode file runs daemon-reload without restarting running services.
        updated_target = (power_dir / "chariox-charger.target").read_bytes() + b"# updated\n"
        (power_dir / "chariox-charger.target").write_bytes(updated_target)
        self.manifest()
        self.system.actions.clear()
        self.apply()
        self.assertEqual(self.system.actions, [(None, "daemon-reload")])
        self.assertEqual(
            (self.phone / "etc/systemd/system/chariox-charger.target").read_bytes(),
            updated_target,
        )

        # Second apply is a no-op.
        self.system.actions.clear()
        self.apply()
        self.assertEqual(self.system.actions, [])

    def test_wireplumber_mic_quantum_rule_ships_reloads_pipewire_and_rolls_back(self):
        rule_template = PHONE / "bundle/audio/51-oneplus6-mic-quantum.conf"
        rule_text = rule_template.read_text(encoding="utf-8")
        self.assertIn('node.name = "alsa_input.platform-sound.HiFi__Mic1__source"', rule_text)
        self.assertIn("node.force-quantum = 2048", rule_text)
        self.assertIn("api.alsa.period-size = 2048", rule_text)
        self.assertNotIn("Voice_Call", rule_text)

        rule_src = self.bundle / "audio/51-oneplus6-mic-quantum.conf"
        rule_src.parent.mkdir(parents=True, exist_ok=True)
        initial_rule = rule_template.read_bytes()
        rule_src.write_bytes(initial_rule)
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        self.manifest()
        rule_dest = self.phone / "etc/wireplumber/wireplumber.conf.d/51-oneplus6-mic-quantum.conf"

        self.apply()
        self.assertEqual(rule_dest.read_bytes(), initial_rule)
        self.assertEqual(rule_dest.stat().st_mode & 0o777, 0o644)
        reload_idx = self.system.actions.index((None, "pipewire-reload"))
        first_restart_idx = next(i for i, (_, act) in enumerate(self.system.actions) if act == "restart")
        self.assertLess(reload_idx, first_restart_idx)

        updated_rule = initial_rule + b"# verified update\n"
        rule_src.write_bytes(updated_rule)
        self.manifest()
        self.system.actions.clear()
        self.system.failure = ("chariox-kiosk", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual(rule_dest.read_bytes(), initial_rule)
        self.assertEqual(
            self.system.actions,
            [
                (None, "daemon-reload"),
                (None, "pipewire-reload"),
                ("chariox-ringd", "restart"),
                ("chariox-kiosk", "restart"),
                (None, "daemon-reload"),
                (None, "pipewire-reload"),
                ("chariox-ringd", "restart"),
                ("chariox-kiosk", "restart"),
            ],
        )

        self.system.actions.clear()
        self.apply()
        self.assertEqual(rule_dest.read_bytes(), updated_rule)
        self.assertEqual(
            self.system.actions,
            [
                (None, "daemon-reload"),
                (None, "pipewire-reload"),
                ("chariox-ringd", "restart"),
                ("chariox-kiosk", "restart"),
            ],
        )

        self.system.actions.clear()
        self.apply()
        self.assertEqual(self.system.actions, [])

        # Failure BEFORE forward pipewire-reload (e.g. daemon-reload fails) restores the file
        # without reloading PipeWire, leaving active audio consumers untouched and connected.
        rule_v3 = updated_rule + b"# v3\n"
        rule_src.write_bytes(rule_v3)
        self.manifest()
        self.system.actions.clear()
        self.system.failure = (None, "daemon-reload")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual(rule_dest.read_bytes(), updated_rule)
        self.assertEqual(
            self.system.actions,
            [
                (None, "daemon-reload"),
                (None, "daemon-reload"),
            ],
        )

        # Failure at pipewire-reload itself (before ANY unit enters touched) still reconnects
        # every previously active audio consumer (chariox-ringd + chariox-kiosk) during rollback.
        self.system.actions.clear()
        self.system.failure = (None, "pipewire-reload")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual(rule_dest.read_bytes(), updated_rule)
        self.assertEqual(
            self.system.actions,
            [
                (None, "daemon-reload"),
                (None, "pipewire-reload"),
                (None, "daemon-reload"),
                (None, "pipewire-reload"),
                ("chariox-ringd", "restart"),
                ("chariox-kiosk", "restart"),
            ],
        )

        # Failure at chariox-ringd restart (before chariox-kiosk enters touched) still reconnects
        # chariox-kiosk during rollback so Chromium's PulseAudio client does not stay dead.
        self.system.actions.clear()
        self.system.failure = ("chariox-ringd", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual(rule_dest.read_bytes(), updated_rule)
        self.assertEqual(
            self.system.actions,
            [
                (None, "daemon-reload"),
                (None, "pipewire-reload"),
                ("chariox-ringd", "restart"),
                (None, "daemon-reload"),
                (None, "pipewire-reload"),
                ("chariox-ringd", "restart"),
                ("chariox-kiosk", "restart"),
            ],
        )

    def test_pipewire_reload_restarts_pipewire_pulse_and_wireplumber_together(self):
        owner = update.pwd.getpwuid(update.os.getuid())
        seen = []

        def run(args, **kw):
            seen.append((args, kw.get("check")))
            return update.subprocess.CompletedProcess(args, 0, "")

        with patch.object(update.subprocess, "run", run):
            update.service_manager(owner)(None, "pipewire-reload")
        self.assertEqual(len(seen), 1)
        args, checked = seen[0]
        self.assertTrue(checked)
        self.assertEqual(
            args[-5:],
            ["--user", "restart", "pipewire.service", "pipewire-pulse.service", "wireplumber.service"],
        )
    def test_kiosk_screen_toplevel_and_squeekboard_layouts_install_and_roll_back(self):
        lockdown = self.bundle / "lockdown"
        (lockdown / "kiosk-start").write_text("import kiosk_screen\nimport kiosk_toplevel\n")
        for name in ("kiosk_screen.py", "kiosk_toplevel.py"):
            (lockdown / name).write_bytes(b"first")
        squeek = lockdown / "squeekboard"
        (squeek / "email").mkdir(parents=True)
        (squeek / "us.yaml").write_bytes(b"base: v1\n")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        with self.assertRaisesRegex(ValueError, "Missing application files.*squeekboard/email/us.yaml"):
            self.apply()
        self.assertFalse(self.system.actions)

        (squeek / "email/us.yaml").write_bytes(b"email: v1\n")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        self.apply()
        kb_dir = self.phone / "usr/local/share/chariox/squeekboard/keyboards"
        self.assertEqual((self.helper.parent / "kiosk_screen.py").read_bytes(), b"first")
        self.assertEqual((self.helper.parent / "kiosk_toplevel.py").read_bytes(), b"first")
        self.assertEqual((kb_dir / "us.yaml").read_bytes(), b"base: v1\n")
        self.assertEqual((kb_dir / "email/us.yaml").read_bytes(), b"email: v1\n")

        (squeek / "us.yaml").write_bytes(b"base: v2\n")
        self.manifest()
        self.system.failure = ("chariox-kiosk", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertEqual((kb_dir / "us.yaml").read_bytes(), b"base: v1\n")

        self.system.actions.clear()
        self.apply()
        self.assertEqual((kb_dir / "us.yaml").read_bytes(), b"base: v2\n")
        self.assertEqual(self.system.actions, [(None, "daemon-reload"), ("chariox-kiosk", "restart")])

    def test_touch_boost_and_camera_access_ship_and_roll_back_together(self):
        power = self.bundle / "power"
        power.mkdir(parents=True, exist_ok=True)
        (power / "chariox-touch-boost").write_bytes(b"#!/usr/bin/python3\n")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        with self.assertRaisesRegex(ValueError, "Missing application files.*chariox-touch-boost.service"):
            self.apply()
        self.assertFalse(self.system.actions)

        (power / "chariox-touch-boost.service").write_bytes(b"[Unit]\nDescription=Touch boost\n")
        (power / "install-touch-boost.sh").write_bytes(b"#!/usr/bin/env bash\n")
        camera = self.bundle / "camera"
        camera.mkdir(parents=True, exist_ok=True)
        (camera / "camera-access.sh").write_bytes(b"#!/usr/bin/env bash\n")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)

        program = self.helper.parent / "chariox-touch-boost"
        unit = self.unit.parent / "chariox-touch-boost.service"
        self.system.failure = ("chariox-touch-boost", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertFalse(program.exists())
        self.assertFalse(unit.exists())
        self.assertNotIn("chariox-touch-boost", self.system.enabled)
        self.assertNotIn("chariox-touch-boost", self.system.running)

        self.apply()
        self.assertEqual(program.read_bytes(), b"#!/usr/bin/python3\n")
        self.assertEqual(program.stat().st_mode & 0o777, 0o755)
        self.assertEqual(unit.read_bytes(), b"[Unit]\nDescription=Touch boost\n")
        self.assertEqual(unit.stat().st_mode & 0o777, 0o644)
        self.assertIn("chariox-touch-boost", self.system.running & self.system.enabled)
        self.system.actions.clear()
        self.apply()
        self.assertFalse(self.system.actions)

    def test_ssc_proximity_ships_and_rolls_back_together(self):
        sensors = self.bundle / "sensors"
        sensors.mkdir(parents=True, exist_ok=True)
        (sensors / "chariox-ssc-proximity").write_bytes(b"#!/usr/bin/python3 -I\n")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        with self.assertRaisesRegex(ValueError, "Missing application files.*chariox-ssc-proximity.service"):
            self.apply()
        self.assertFalse(self.system.actions)

        (sensors / "chariox-ssc-proximity.service").write_bytes(b"[Unit]\nDescription=SSC proximity\n")
        (sensors / "50-chariox-ssc-proximity.conf").write_bytes(b"<busconfig/>\n")
        (sensors / "install-ssc-proximity.sh").write_bytes(b"#!/usr/bin/env bash\n")
        self.manifest()
        self.items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)

        program = self.helper.parent / "chariox-ssc-proximity"
        unit = self.unit.parent / "chariox-ssc-proximity.service"
        dbus_conf = self.phone / "etc/dbus-1/system.d/50-chariox-ssc-proximity.conf"
        self.system.failure = ("chariox-ssc-proximity", "restart")
        with self.assertRaisesRegex(RuntimeError, "unit failed"):
            self.apply()
        self.assertFalse(program.exists())
        self.assertFalse(unit.exists())
        self.assertFalse(dbus_conf.exists())
        self.assertNotIn("chariox-ssc-proximity", self.system.enabled)
        self.assertNotIn("chariox-ssc-proximity", self.system.running)

        self.apply()
        self.assertEqual(program.read_bytes(), b"#!/usr/bin/python3 -I\n")
        self.assertEqual(program.stat().st_mode & 0o777, 0o755)
        self.assertEqual(unit.read_bytes(), b"[Unit]\nDescription=SSC proximity\n")
        self.assertEqual(unit.stat().st_mode & 0o777, 0o644)
        self.assertEqual(dbus_conf.read_bytes(), b"<busconfig/>\n")
        self.assertEqual(dbus_conf.stat().st_mode & 0o777, 0o644)
        self.assertIn("chariox-ssc-proximity", self.system.running & self.system.enabled)
        self.system.actions.clear()
        self.apply()
        self.assertFalse(self.system.actions)

    def test_warns_clearly_when_hexagonrpcd_is_missing_on_sdsp_device(self):
        buf = io.StringIO()
        self.assertFalse(update.warn_missing_sensor_daemon(has_sdsp=False, which=lambda _: None, stream=buf))
        self.assertEqual(buf.getvalue(), "")
        self.assertFalse(update.warn_missing_sensor_daemon(has_sdsp=True, which=lambda _: "/usr/bin/hexagonrpcd", stream=buf))
        self.assertEqual(buf.getvalue(), "")
        self.assertTrue(update.warn_missing_sensor_daemon(has_sdsp=True, which=lambda _: None, stream=buf))
        self.assertIn("hexagonrpcd", buf.getvalue())
        self.assertIn("apt-get install -y --no-install-recommends hexagonrpcd", buf.getvalue())

    def test_every_committed_bundle_file_is_mapped_by_verify_bundle(self):
        bundle_src = PHONE / "bundle"
        for src in sorted(bundle_src.rglob("*")):
            if not src.is_file():
                continue
            rel = src.relative_to(bundle_src)
            dest = self.bundle / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(src.read_bytes())
        for rel in (
            "BUILD_INFO",
            "provision-phone.sh",
            "lockdown.sh",
            "autologin.sh",
            "phone_update.py",
            "call-audio/call-audio-modules.sh",
            "lib/chariox/call-audio/MANIFEST",
            "lib/chariox/call-audio/SHA256SUMS",
            "local-linux/install-user.sh",
            "local-linux/chariox-app-bwrap.apparmor",
        ):
            dest = self.bundle / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            if not dest.exists():
                dest.write_bytes(rel.encode())
        self.manifest()
        items = update.release_files("mobian", self.phone / "owner", self.phone, kiosk=True, bundle=self.bundle)
        update.verify_bundle(self.bundle, items)

    def test_warns_clearly_when_browser_desktop_tools_are_missing(self):
        buf = io.StringIO()
        all_present = update.warn_missing_browser_desktop_tools(which=lambda name: f"/usr/bin/{name}", stream=buf)
        self.assertEqual(all_present, [])
        self.assertEqual(buf.getvalue(), "")

        missing_set = {"Xvfb", "openbox", "dbus-daemon", "setxkbmap", "bwrap"}
        buf_all = io.StringIO()
        missing = update.warn_missing_browser_desktop_tools(
            which=lambda name: None if name in missing_set else f"/usr/bin/{name}",
            stream=buf_all,
        )
        self.assertEqual(
            missing,
            [
                ("Xvfb", "xvfb"),
                ("openbox", "openbox"),
                ("dbus-daemon", "dbus-daemon"),
                ("setxkbmap", "x11-xkb-utils"),
                ("bwrap", "bubblewrap"),
            ],
        )
        warning = buf_all.getvalue()
        self.assertIn("WARNING:", warning)
        for cmd in ("Xvfb", "openbox", "dbus-daemon", "setxkbmap", "bwrap"):
            self.assertIn(cmd, warning)
        self.assertIn(
            "apt-get install -y --no-install-recommends xvfb openbox dbus-daemon x11-xkb-utils bubblewrap",
            warning,
        )

    def test_main_runs_browser_desktop_preflight_warning(self):
        fake_owner = type("Owner", (), {"pw_name": "mobian", "pw_uid": 1000, "pw_gid": 1000, "pw_dir": str(self.phone / "owner")})()
        (self.bundle / "BUILD_INFO").write_text("oss_head=test\n")
        lock_dir = self.phone / "owner/.local/share/chariox"
        lock_dir.mkdir(parents=True, exist_ok=True)
        with (
            patch.object(sys, "argv", ["phone_update.py", "--user", "mobian"]),
            patch.object(update, "__file__", str(self.bundle / "phone_update.py")),
            patch.object(update.pwd, "getpwnam", return_value=fake_owner),
            patch.object(update.os, "getuid", return_value=0),
            patch.object(update, "as_owner", return_value=unittest.mock.MagicMock(__enter__=lambda s: None, __exit__=lambda *a: None)),
            patch.object(update, "release_files", return_value=self.items),
            patch.object(update, "service_manager", return_value=self.system),
            patch.object(update, "apply") as mock_apply,
            patch.object(update, "warn_missing_browser_desktop_tools") as mock_warn,
            patch.object(update, "warn_missing_sensor_daemon") as mock_sensor_warn,
        ):
            update.main()
        mock_warn.assert_called_once_with()
        mock_sensor_warn.assert_called_once_with()
        mock_apply.assert_called_once()


class DevicePackManifest(unittest.TestCase):
    def test_the_update_installs_the_device_pack_manifest_the_kernel_reads(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            bundle = root / "image"
            (bundle / "devices").mkdir(parents=True)
            (bundle / "devices/oneplus6.json").write_bytes((PHONE / "bundle/devices/oneplus6.json").read_bytes())
            items = update.release_files("mobian", root / "phone/owner", root / "phone", kiosk=True, bundle=bundle)
            manifest = [item for item in items if item.source == "devices/oneplus6.json"]
            self.assertEqual(len(manifest), 1)
            self.assertEqual(manifest[0].path, root / "phone/usr/lib/chariox/devices/oneplus6.json")
            self.assertEqual(manifest[0].service, "chariox-kernel")
            self.assertFalse(manifest[0].user)


if __name__ == "__main__":
    unittest.main()
