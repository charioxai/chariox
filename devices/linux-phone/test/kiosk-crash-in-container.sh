#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Run in a private mount namespace. Exercise the installed session, including its absolute Chromium path.
set -euo pipefail
work=$(mktemp -d)
cd "$work"
export PATH="$work:$PATH" CHARIOX_KIOSK_URL=https://app.example.test XDG_RUNTIME_DIR="$work"
export STABLE_START=$1
ln -s /bin/true squeekboard
cat > chromium <<'BROWSER'
#!/bin/sh
echo launch >> starts
if [ "$(wc -l < starts)" -eq "$STABLE_START" ]; then sleep 11; fi
exit 139
BROWSER
chmod +x chromium
mount --bind "$work/chromium" /usr/bin/chromium
# This crash drill has no compositor. Pass the installed browser command through without the startup screen.
printf '#!/bin/sh\nexec "$@"\n' > start
chmod +x start
mount --bind "$work/start" /usr/local/libexec/chariox/kiosk-start
# Include a shell between phoc and the session, and a second phoc outside its ancestry.
cp /bin/sleep phoc
python3 - <<'PY'
from pathlib import Path
import os, signal, subprocess, time

Path("/proc/self/comm").write_text("phoc")
received = []
def launches():
    return len(Path("starts").read_text().splitlines()) if Path("starts").exists() else 0

def terminated(signum, frame):
    received.append(launches())

signal.signal(signal.SIGTERM, terminated)
other = subprocess.Popen(["./phoc", "60"])
session = subprocess.Popen(["sh", "-c", "/usr/local/libexec/chariox/kiosk-session & echo $! > pid; wait"],
                           stderr=open("journal", "w"))
try:
    expected = int(os.environ["STABLE_START"]) + 5
    deadline = time.monotonic() + 30
    while session.poll() is None and launches() <= expected and time.monotonic() < deadline:
        time.sleep(0.1)
    assert received == [expected] and launches() == expected, (received, launches(), expected)
    assert session.poll() == 0 and other.poll() is None
    log = Path("journal").read_text().splitlines()
    assert len(log) == 1 and "Chromium" in log[0], log
finally:
    if session.poll() is None:
        os.kill(int(Path("pid").read_text()), signal.SIGTERM)
        session.wait(timeout=3)
    other.terminate()
    other.wait(timeout=3)
PY
