#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# What the kernel's auto-lock reads (row 1524): the real compositor, screen controller and Chromium, no network.
set -euo pipefail
install -d -m 700 -o mobian /run/kiosk
export XDG_RUNTIME_DIR=/run/kiosk WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
cd /home/mobian
runuser -u mobian -- dbus-run-session -- bash -ec '
  phoc -E "sh -c '\''python3 /src/test/kiosk-use.py; echo \$? > rc'\''" > phoc.log 2>&1 &
  for _ in $(seq 900); do [ -s rc ] && break; sleep .1; done
  cat use.log
  exit "$(cat rc)"
'
