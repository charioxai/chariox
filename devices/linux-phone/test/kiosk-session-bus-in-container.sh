#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Starts the installed unit's own command with the real phoc, once with the session bus address in its environment (as
# PAM gives it) and once without: phoc must offer no idle inhibitor, and the session it starts must have the bus.
set -euo pipefail
bash /src/lockdown.sh --profile product --user mobian --app-url https://app.example.test --headless >/dev/null
# The session ends in this stand-in for the keyboard and for Chromium: it writes down the bus it can reach.
cat > /tmp/stand-in <<'SH'
#!/bin/sh
dbus-send --session --print-reply=literal --dest=org.freedesktop.DBus / org.freedesktop.DBus.GetId > "/tmp/out/${0##*/}" 2>&1
sleep 60
SH
chmod 755 /tmp/stand-in
install -m 755 /tmp/stand-in /usr/local/libexec/chariox/kiosk-start
install -m 755 /tmp/stand-in /usr/local/libexec/chariox/kiosk-osk-gate
command=$(sed -n 's/^ExecStart=//p' /etc/systemd/system/chariox-kiosk.service)
for given in yes no; do
  rm -rf /run/kiosk /tmp/out
  install -d -m 700 -o mobian /run/kiosk /tmp/out
  runuser -u mobian -- env GIVEN="$given" COMMAND="$command" CHARIOX_KIOSK_URL=https://app.example.test \
    XDG_RUNTIME_DIR=/run/kiosk WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1 bash -euc '
    cd /tmp
    address=unix:path=/run/kiosk/bus
    bus=$(dbus-daemon --session --address=$address --fork --print-pid)
    id=$(dbus-send --bus=$address --print-reply=literal --dest=org.freedesktop.DBus / org.freedesktop.DBus.GetId)
    unset DBUS_SESSION_BUS_ADDRESS
    if [ "$GIVEN" = yes ]; then export DBUS_SESSION_BUS_ADDRESS=$address; fi
    $COMMAND > /tmp/out/phoc.log 2>&1 &
    phoc=$!
    trap "kill $phoc $bus" EXIT
    for _ in $(seq 100); do [ -s out/kiosk-start ] && [ -s out/kiosk-osk-gate ] && break; sleep .1; done
    [ "$(cat /proc/$phoc/comm)" = phoc ]
    for part in kiosk-start kiosk-osk-gate; do
      [ "$(cat out/$part)" = "$id" ] || { echo "FAIL $part has no session bus (address given: $GIVEN)"; cat out/$part; exit 1; }
    done
    PYTHONPATH=/usr/local/libexec/chariox WAYLAND_DISPLAY=$(basename "$(ls /run/kiosk/wayland-*[0-9])") python3 -c "
import sys
from kiosk_screen import WaylandClient
_, offered = WaylandClient()._connect()
assert \"wl_compositor\" in offered and \"ext_idle_notifier_v1\" in offered, sorted(offered)
if \"zwp_idle_inhibit_manager_v1\" in offered: sys.exit(\"FAIL phoc offers its idle inhibitor (address given: $GIVEN)\")
"'
  echo "ok   phoc has no session bus, its session has (address given: $given)"
done
