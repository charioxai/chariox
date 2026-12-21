#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# No network outside the container. Start without DNS, then make the test origin reachable.
set -euo pipefail
url='https://app.example.test:8443/terminal?ui=os&top_inset=32#start'
bash /src/lockdown.sh --profile product --user mobian --app-url "$url" --headless --page-scale 1.25 >/dev/null
cd /home/mobian
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=app.example.test \
  -addext subjectAltName=DNS:app.example.test,DNS:login.example.test,DNS:accounts.google.fi,DNS:accounts.google.co.uk,DNS:escape.invalid -keyout server.key -out server.crt 2>/dev/null
chown mobian server.key
cp server.crt /usr/local/share/ca-certificates/test.crt
update-ca-certificates >/dev/null
install -d -m 700 -o mobian /run/kiosk
export XDG_RUNTIME_DIR=/run/kiosk WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
# Only root can update the test container's resolver.
(
  until [[ -e resolve ]]; do sleep .1; done
  echo '127.0.0.1 app.example.test login.example.test accounts.google.fi accounts.google.co.uk escape.invalid' >> /etc/hosts
) &
echo $! >>pids
runuser -u mobian -- dbus-run-session -- bash -ec '
  mkdir -p .pki/nssdb .chariox/kernels/active
  touch .chariox/kernels/active/kernel-0123abcd.json
  certutil -N -d sql:.pki/nssdb --empty-password
  certutil -A -d sql:.pki/nssdb -n fixture -t "C,," -i server.crt
  export CHARIOX_KIOSK_URL=$(sed -n "s/^CHARIOX_KIOSK_URL=//p" /etc/chariox/kiosk.env) CHARIOX_KIOSK_PAGE_SCALE=1.25
  CHARIOX_KIOSK_AT_SPI=1 python3 /src/test/kiosk-startup.py
  exec python3 /src/test/kiosk-fast-startup.py
'
