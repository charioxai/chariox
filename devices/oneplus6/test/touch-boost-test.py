#!/usr/bin/env python3
"""Unit and integration tests for devices/oneplus6/bundle/power/chariox-touch-boost."""
from __future__ import annotations

import importlib.machinery
import importlib.util
import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest

REPO_ONEPLUS6 = pathlib.Path(__file__).resolve().parents[1]
DAEMON_PATH = REPO_ONEPLUS6 / "bundle" / "power" / "chariox-touch-boost"
SERVICE_PATH = REPO_ONEPLUS6 / "bundle" / "power" / "chariox-touch-boost.service"
INSTALLER_PATH = REPO_ONEPLUS6 / "bundle" / "power" / "install-touch-boost.sh"

loader = importlib.machinery.SourceFileLoader("chariox_touch_boost", str(DAEMON_PATH))
spec = importlib.util.spec_from_loader(loader.name, loader)
assert spec is not None
mod = importlib.util.module_from_spec(spec)
sys.modules[loader.name] = mod
loader.exec_module(mod)

SD845_POLICY0_OPPS = (
    "748800 825600 902400 979200 1056000 1132800 1228800 "
    "1324800 1420800 1516800 1612800 1689600 1766400\n"
)
SD845_POLICY4_OPPS = (
    "825600 902400 979200 1056000 1209600 1286400 1363200 1459200 "
    "1612800 1689600 1766400 1843200 1920000 1996800 2092800 2169600 "
    "2246400 2323200 2400000 2476800 2553600 2649600\n"
)


def make_sd845_sysfs(root: pathlib.Path, p0_min: int = 748800, p4_min: int = 825600) -> tuple[pathlib.Path, pathlib.Path]:
    cpufreq = root / "cpufreq"
    p0 = cpufreq / "policy0"
    p4 = cpufreq / "policy4"
    (p0 / "schedutil").mkdir(parents=True)
    (p4 / "schedutil").mkdir(parents=True)

    (p0 / "cpuinfo_min_freq").write_text("748800\n", encoding="utf-8")
    (p0 / "cpuinfo_max_freq").write_text("1766400\n", encoding="utf-8")
    (p0 / "scaling_min_freq").write_text(f"{p0_min}\n", encoding="utf-8")
    (p0 / "scaling_max_freq").write_text("1766400\n", encoding="utf-8")
    (p0 / "scaling_available_frequencies").write_text(SD845_POLICY0_OPPS, encoding="utf-8")
    (p0 / "scaling_governor").write_text("schedutil\n", encoding="utf-8")
    (p0 / "schedutil" / "rate_limit_us").write_text("10000\n", encoding="utf-8")

    (p4 / "cpuinfo_min_freq").write_text("825600\n", encoding="utf-8")
    (p4 / "cpuinfo_max_freq").write_text("2649600\n", encoding="utf-8")
    (p4 / "scaling_min_freq").write_text(f"{p4_min}\n", encoding="utf-8")
    (p4 / "scaling_max_freq").write_text("2649600\n", encoding="utf-8")
    (p4 / "scaling_available_frequencies").write_text(SD845_POLICY4_OPPS, encoding="utf-8")
    (p4 / "scaling_governor").write_text("schedutil\n", encoding="utf-8")
    (p4 / "schedutil" / "up_rate_limit_us").write_text("5000\n", encoding="utf-8")
    (p4 / "schedutil" / "down_rate_limit_us").write_text("40000\n", encoding="utf-8")

    thermal = root / "thermal"
    z0 = thermal / "thermal_zone0"
    z1 = thermal / "thermal_zone1"
    z0.mkdir(parents=True)
    z1.mkdir(parents=True)
    (z0 / "type").write_text("cpu4-gold-usr\n", encoding="utf-8")
    (z0 / "temp").write_text("41000\n", encoding="utf-8")
    (z1 / "type").write_text("battery\n", encoding="utf-8")
    (z1 / "temp").write_text("30700\n", encoding="utf-8")
    return cpufreq, thermal


def pack_event(ev_type: int, code: int, value: int) -> bytes:
    return mod.INPUT_EVENT.pack(0, 0, ev_type, code, value)


def wait_until(predicate, timeout_s: float = 2.0, step_s: float = 0.01) -> bool:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(step_s)
    return bool(predicate())


class TouchBoostTests(unittest.TestCase):
    def test_sd845_opp_selection(self) -> None:
        with tempfile.TemporaryDirectory(prefix="touch-boost-opp-") as td:
            cpufreq, _ = make_sd845_sysfs(pathlib.Path(td))
            policies = mod.discover_policies(cpufreq)
            by_name = {p.name: p for p in policies}
            self.assertEqual(set(by_name), {"policy0", "policy4"})
            # 80% of 1766400 -> nearest OPP 1420800; 80% of 2649600 -> nearest OPP 2092800.
            self.assertEqual(by_name["policy0"].baseline_min_khz, 748800)
            self.assertEqual(by_name["policy0"].boost_khz, 1420800)
            self.assertEqual(by_name["policy4"].baseline_min_khz, 825600)
            self.assertEqual(by_name["policy4"].boost_khz, 2092800)

    def test_crash_recovery_restores_stuck_scaling_min_freq(self) -> None:
        with tempfile.TemporaryDirectory(prefix="touch-boost-recover-") as td:
            cpufreq, _ = make_sd845_sysfs(pathlib.Path(td), p0_min=1420800, p4_min=2092800)
            policies = mod.discover_policies(cpufreq)
            by_name = {p.name: p for p in policies}
            self.assertEqual(by_name["policy0"].baseline_min_khz, 748800)
            self.assertEqual(by_name["policy4"].baseline_min_khz, 825600)
            # Startup immediately restores stuck floors back to hardware min.
            self.assertEqual(mod.read_int(cpufreq / "policy0" / "scaling_min_freq"), 748800)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "scaling_min_freq"), 825600)

    def test_clamps_boost_and_restore_to_scaling_max_freq(self) -> None:
        with tempfile.TemporaryDirectory(prefix="touch-boost-clamp-") as td:
            cpufreq, _ = make_sd845_sysfs(pathlib.Path(td))
            policies = mod.discover_policies(cpufreq)
            p4 = [p for p in policies if p.name == "policy4"][0]

            # Thermal throttling caps scaling_max_freq below boost_khz.
            (p4.path / "scaling_max_freq").write_text("1612800\n", encoding="utf-8")
            self.assertTrue(p4.apply_boost())
            self.assertEqual(mod.read_int(p4.min_freq_path), 1612800)

            # Extreme throttling lowers scaling_max_freq below baseline_min -> restore clamps safely.
            (p4.path / "scaling_max_freq").write_text("748800\n", encoding="utf-8")
            self.assertFalse(p4.apply_boost())
            self.assertTrue(p4.restore_min())
            self.assertEqual(mod.read_int(p4.min_freq_path), 748800)

    def test_schedutil_rate_limit_tune_and_restore(self) -> None:
        with tempfile.TemporaryDirectory(prefix="touch-boost-su-") as td:
            cpufreq, _ = make_sd845_sysfs(pathlib.Path(td))
            policies = mod.discover_policies(cpufreq)
            originals = mod.tune_schedutil(cpufreq, policies)
            self.assertEqual(mod.read_int(cpufreq / "policy0" / "schedutil" / "rate_limit_us"), 1000)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "schedutil" / "up_rate_limit_us"), 500)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "schedutil" / "down_rate_limit_us"), 10000)
            self.assertEqual(originals[cpufreq / "policy0" / "schedutil" / "rate_limit_us"], 10000)
            self.assertEqual(originals[cpufreq / "policy4" / "schedutil" / "up_rate_limit_us"], 5000)
            self.assertEqual(originals[cpufreq / "policy4" / "schedutil" / "down_rate_limit_us"], 40000)

    def test_thermal_ceiling_skips_and_aborts_boost(self) -> None:
        with tempfile.TemporaryDirectory(prefix="touch-boost-therm-") as td:
            root = pathlib.Path(td)
            cpufreq, thermal = make_sd845_sysfs(root)
            now = [100.0]
            daemon = mod.TouchBoostDaemon(
                cpufreq_root=cpufreq,
                input_root=root / "input",
                thermal_root=thermal,
                boost_ms=250,
                thermal_ceiling_mc=75_000,
                clock=lambda: now[0],
            )
            daemon.policies = mod.discover_policies(cpufreq)
            daemon.thermal_paths = mod.discover_thermal_temp_paths(thermal)

            # Cool (41 C): boost activates.
            daemon.handle_touch_action("down")
            self.assertTrue(daemon.boosted)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "scaling_min_freq"), 2092800)

            # Hot (76 C) during sustained drag (> 1.0 s later): aborts active boost immediately.
            (thermal / "thermal_zone0" / "temp").write_text("76000\n", encoding="utf-8")
            now[0] += 1.2
            daemon.handle_touch_action("move")
            self.assertFalse(daemon.boosted)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "scaling_min_freq"), 825600)
            self.assertEqual(daemon.thermal_skips, 1)

            # New touch while hot is skipped cleanly.
            now[0] += 0.5
            daemon.handle_touch_action("down")
            self.assertFalse(daemon.boosted)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "scaling_min_freq"), 825600)
            self.assertEqual(daemon.thermal_skips, 2)

    def test_classify_input_chunk(self) -> None:
        self.assertEqual(mod.classify_input_chunk(pack_event(mod.EV_KEY, mod.BTN_TOUCH, 1)), "down")
        self.assertEqual(mod.classify_input_chunk(pack_event(mod.EV_KEY, mod.BTN_TOUCH, 0)), "up")
        self.assertEqual(mod.classify_input_chunk(pack_event(mod.EV_ABS, mod.ABS_MT_TRACKING_ID, 7)), "down")
        self.assertEqual(mod.classify_input_chunk(pack_event(mod.EV_ABS, mod.ABS_MT_TRACKING_ID, -1)), "up")
        self.assertEqual(mod.classify_input_chunk(pack_event(mod.EV_ABS, mod.ABS_MT_POSITION_X, 540)), "move")
        # Unrelated hardware key (e.g. volume key) or sync event must NOT trigger boost.
        self.assertIsNone(mod.classify_input_chunk(pack_event(mod.EV_KEY, 115, 1)))
        self.assertIsNone(mod.classify_input_chunk(pack_event(mod.EV_SYN, 0, 0)))

    def test_non_touchscreen_fd_rejected(self) -> None:
        r_fd, w_fd = os.pipe()
        try:
            self.assertFalse(mod.is_touchscreen_fd(r_fd))
        finally:
            os.close(r_fd)
            os.close(w_fd)

    def test_live_epoll_inotify_hotplug_boost_and_expiry(self) -> None:
        with tempfile.TemporaryDirectory(prefix="touch-boost-live-") as td:
            root = pathlib.Path(td)
            cpufreq, thermal = make_sd845_sysfs(root)
            input_dir = root / "input"
            input_dir.mkdir()

            daemon = mod.TouchBoostDaemon(
                cpufreq_root=cpufreq,
                input_root=input_dir,
                thermal_root=thermal,
                boost_ms=250,
                drag_hold_ms=150,
                touch_predicate=lambda _fd: True,
            )
            worker = threading.Thread(target=daemon.run, kwargs={"install_signals": False}, daemon=True)
            worker.start()
            try:
                self.assertTrue(wait_until(lambda: daemon._ep is not None and daemon._inotify is not None))
                # Idle before any touch device exists: zero boosts, floors untouched.
                time.sleep(0.06)
                self.assertEqual(daemon.boost_activations, 0)
                self.assertEqual(mod.read_int(cpufreq / "policy4" / "scaling_min_freq"), 825600)

                # Hot-plug a virtual touch FIFO into input_dir -> inotify attaches it automatically.
                fifo_path = input_dir / "event0"
                os.mkfifo(fifo_path)
                # Open write end in non-blocking loop once daemon opens read end.
                w_fd = -1
                def open_writer() -> bool:
                    nonlocal w_fd
                    try:
                        w_fd = os.open(str(fifo_path), os.O_WRONLY | os.O_NONBLOCK)
                        return True
                    except OSError:
                        return False
                self.assertTrue(wait_until(open_writer, timeout_s=2.0), "inotify failed to attach hot-plugged event0")
                try:
                    os.write(
                        w_fd,
                        pack_event(mod.EV_KEY, mod.BTN_TOUCH, 1) + pack_event(mod.EV_SYN, 0, 0),
                    )
                    self.assertTrue(
                        wait_until(lambda: mod.read_int(cpufreq / "policy4" / "scaling_min_freq") == 2092800),
                        "touch-down did not boost policy4",
                    )
                    self.assertEqual(mod.read_int(cpufreq / "policy0" / "scaling_min_freq"), 1420800)

                    # Wait past 250 ms boost window -> restores both floors automatically.
                    self.assertTrue(
                        wait_until(
                            lambda: daemon.boost_restores == 1
                            and mod.read_int(cpufreq / "policy4" / "scaling_min_freq") == 825600,
                            timeout_s=2.0,
                        ),
                        "boost did not expire back to baseline floor",
                    )
                    self.assertEqual(mod.read_int(cpufreq / "policy0" / "scaling_min_freq"), 748800)
                    self.assertEqual(daemon.boost_activations, 1)
                    self.assertEqual(daemon.boost_restores, 1)
                    # Second touch followed immediately by daemon stop while actively boosted:
                    # cleanup must restore both policies' floors before the 100 ms timer expires.
                    os.write(
                        w_fd,
                        pack_event(mod.EV_KEY, mod.BTN_TOUCH, 1) + pack_event(mod.EV_SYN, 0, 0),
                    )
                    self.assertTrue(
                        wait_until(lambda: mod.read_int(cpufreq / "policy4" / "scaling_min_freq") == 2092800),
                        "second touch-down did not boost policy4",
                    )
                finally:
                    if w_fd >= 0:
                        os.close(w_fd)
            finally:
                daemon._stopping = True
                # Wake epoll via inotify event on input_dir so thread exits immediately while boosted.
                (input_dir / ".wake").write_text("", encoding="utf-8")
                worker.join(timeout=2.0)
                self.assertFalse(worker.is_alive())
            # Cleanup restored both scaling_min_freq floors and schedutil rate limits.
            self.assertEqual(mod.read_int(cpufreq / "policy0" / "scaling_min_freq"), 748800)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "scaling_min_freq"), 825600)
            self.assertEqual(mod.read_int(cpufreq / "policy0" / "schedutil" / "rate_limit_us"), 10000)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "schedutil" / "up_rate_limit_us"), 5000)

    def test_sigterm_exits_cleanly_and_restores_schedutil(self) -> None:
        with tempfile.TemporaryDirectory(prefix="touch-boost-sigterm-") as td:
            root = pathlib.Path(td)
            cpufreq, thermal = make_sd845_sysfs(root)
            input_dir = root / "input"
            input_dir.mkdir()
            with subprocess.Popen(
                [
                    sys.executable,
                    str(DAEMON_PATH),
                    "--cpufreq-root",
                    str(cpufreq),
                    "--input-root",
                    str(input_dir),
                    "--thermal-root",
                    str(thermal),
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ) as proc:
                try:
                    self.assertTrue(
                        wait_until(lambda: mod.read_int(cpufreq / "policy0" / "schedutil" / "rate_limit_us") == 1000),
                        "daemon did not start and tune schedutil",
                    )
                    proc.send_signal(signal.SIGTERM)
                    rc = proc.wait(timeout=3.0)
                    self.assertEqual(rc, 0)
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=2.0)
            self.assertEqual(mod.read_int(cpufreq / "policy0" / "schedutil" / "rate_limit_us"), 10000)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "schedutil" / "up_rate_limit_us"), 5000)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "schedutil" / "down_rate_limit_us"), 40000)
            self.assertEqual(mod.read_int(cpufreq / "policy0" / "scaling_min_freq"), 748800)
            self.assertEqual(mod.read_int(cpufreq / "policy4" / "scaling_min_freq"), 825600)

    def test_installer_dry_run_and_unit_hardening(self) -> None:
        res = subprocess.run(
            ["bash", str(INSTALLER_PATH), "--dry-run"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("chariox-touch-boost", res.stdout)
        unit = SERVICE_PATH.read_text(encoding="utf-8")
        self.assertIn("ConditionPathExists=/sys/devices/system/cpu/cpufreq", unit)
        self.assertIn("ProtectSystem=strict", unit)
        self.assertIn("ReadWritePaths=/sys/devices/system/cpu/cpufreq", unit)
        self.assertIn("KillSignal=SIGTERM", unit)


if __name__ == "__main__":
    unittest.main()
