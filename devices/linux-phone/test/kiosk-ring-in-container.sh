#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# When the ring program hears that a call is visible (row 1546): the real compositor, screen controller and Chromium.
set -euo pipefail
install -d -m 700 -o mobian /run/kiosk
export XDG_RUNTIME_DIR=/run/kiosk WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
cd /home/mobian
runuser -u mobian -- dbus-run-session -- bash -ec '
  export DBUS_SYSTEM_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS
  phoc -E "sh -c '\''python3 /src/test/kiosk-ring.py; echo \$? > rc'\''" > phoc.log 2>&1 &
  for _ in $(seq 1500); do [ -s rc ] && break; sleep .1; done
  cat ring.log
  exit "$(cat rc)"
'
