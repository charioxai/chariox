#!/usr/bin/env python3
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Verify OnePlus 6 kiosk Chromium launch disables pinch-zoom and overscroll navigation (Row 1432)."""
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

PHONE = Path(__file__).resolve().parents[1]
KIOSK_SESSION = PHONE / "bundle/lockdown/kiosk-session"
DESKTOP_FILE = PHONE / "bundle/app/chariox.desktop"


def test_kiosk_session_chromium_flags() -> None:
    src = KIOSK_SESSION.read_text(encoding="utf-8")
    subprocess.run(["sh", "-n", str(KIOSK_SESSION)], check=True)
    with tempfile.TemporaryDirectory(prefix="kiosk-pinch-test-") as td:
        tmp = Path(td)
        capture = tmp / "chromium-argv.txt"
        stub_start = tmp / "kiosk-start"
        stub_start.write_text(
            "#!/bin/sh\n"
            f'printf "%s\\n" "$@" > "{capture}"\n'
            "exit 0\n",
            encoding="utf-8",
        )
        stub_start.chmod(0o755)
        stub_osk = tmp / "kiosk-osk-gate"
        stub_osk.write_text("#!/bin/sh\nsleep 30\n", encoding="utf-8")
        stub_osk.chmod(0o755)
        # Run one iteration of the real kiosk-session script with stubbed binaries.
        patched = (
            src.replace("/usr/local/libexec/chariox/kiosk-start", str(stub_start))
            .replace("/usr/local/libexec/chariox/kiosk-osk-gate", str(stub_osk))
            .replace("sleep 1\ndone", "break\ndone")
        )
        runner = tmp / "kiosk-session"
        runner.write_text(patched, encoding="utf-8")
        runner.chmod(0o755)
        env = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(tmp),
            "XDG_RUNTIME_DIR": str(tmp),
            "CHARIOX_KIOSK_URL": "https://app.example.test/terminal?ui=os&kiosk=1",
        }
        subprocess.run(["sh", str(runner)], env=env, check=True, timeout=10)
        argv = capture.read_text(encoding="utf-8").splitlines()
    assert argv[0] == "/usr/bin/chromium", argv
    assert "--disable-pinch" in argv, f"missing --disable-pinch in {argv}"
    assert "--overscroll-history-navigation=0" in argv, f"missing --overscroll-history-navigation=0 in {argv}"
    assert "--touch-events=enabled" in argv, argv


def test_desktop_entry_chromium_flags() -> None:
    lines = DESKTOP_FILE.read_text(encoding="utf-8").splitlines()
    exec_lines = [line.removeprefix("Exec=") for line in lines if line.startswith("Exec=")]
    assert len(exec_lines) == 1, lines
    argv = shlex.split(exec_lines[0])
    assert argv[0] == "/usr/bin/chromium", argv
    assert "--disable-pinch" in argv, f"missing --disable-pinch in {argv}"
    assert "--overscroll-history-navigation=0" in argv, f"missing --overscroll-history-navigation=0 in {argv}"


def main() -> None:
    test_kiosk_session_chromium_flags()
    test_desktop_entry_chromium_flags()
    print("PASS kiosk-pinch-lock-test: 2/2")


if __name__ == "__main__":
    try:
        main()
    except AssertionError as exc:
        print(f"FAIL: {exc}", file=sys.stderr)
        sys.exit(1)
