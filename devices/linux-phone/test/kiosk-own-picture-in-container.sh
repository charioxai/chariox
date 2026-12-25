#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# The display program's own picture of a call (row 2352), on a real compositor in the size of a phone's page.
# With a folder as /pictures it leaves each picture there.
set -euo pipefail
install -d -m 700 -o mobian /run/kiosk
export XDG_RUNTIME_DIR=/run/kiosk WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
install -D -m 644 -t /usr/local/share/fonts/chariox /src/bundle/lockdown/fonts/*.ttf
printf '[output:HEADLESS-1]\nmode = 824x1738\nscale = 2\n' > /run/kiosk/phoc.ini
cd /home/mobian
runuser -u mobian -- dbus-run-session -- bash -ec '
  export DBUS_SYSTEM_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS
  phoc -C /run/kiosk/phoc.ini -E "sh -c '\''python3 /src/test/kiosk-own-picture.py > picture.log 2>&1; echo \$? > rc'\''" > phoc.log 2>&1 &
  for _ in $(seq 400); do [ -s rc ] && break; sleep .1; done
  cat picture.log
  exit "$(cat rc)"
'
