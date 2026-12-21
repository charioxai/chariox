#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Prove on real phoc + squeekboard + Chromium that kiosk-osk-gate keeps squeekboard open on
# external sign-in pages, stops it while Chariox's in-app keyboard sentinel (U+2060) is active,
# and brings squeekboard back when navigating from Chariox back to an external sign-in page.
set -euo pipefail
bash /src/lockdown.sh --profile product --user mobian --app-url 'https://app.example.test:8443/terminal?ui=os&top_inset=32' --allow-origin 127.0.0.1 --headless >/dev/null
install -d -m 700 -o mobian /run/kiosk
export XDG_RUNTIME_DIR=/run/kiosk WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
runuser -u mobian -- dbus-run-session -- bash -ec '
  rc_file=$(mktemp)
  trap "rm -f \"$rc_file\"" EXIT
  phoc -E "sh -c '\''python3 /src/test/kiosk-osk-gate-test.py; echo \$? > \"$rc_file\"'\''"
  rc=$(cat "$rc_file")
  exit "${rc:-1}"
'
