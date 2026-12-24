#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# The kiosk signs in to the phone's local UI with no secret on any command line (/proc/<pid>/cmdline is world-readable).
# Real chariox-kernel (mounted at /kernel/chariox-kernel), its local UI bundle (/web-ui), kiosk-session, kiosk-start,
# headless phoc and Chromium. Then another OS user cannot claim a launch the kiosk's user armed. No network.
set -euo pipefail
bash /src/lockdown.sh --profile product --user mobian --app-url 'https://app.example.test/terminal?ui=os' --headless >/dev/null
install -d -m 755 /usr/local/share/chariox
cp -a /web-ui /usr/local/share/chariox/web-ui
install -d -m 700 -o mobian /run/kiosk /home/mobian/.local/bin /home/mobian/.chariox
ln -sf /kernel/chariox-kernel /home/mobian/.local/bin/chariox-kernel
chown -R mobian /home/mobian/.local
export XDG_RUNTIME_DIR=/run/kiosk WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
export KIOSK_HANDOFF=/run/kiosk-handoff
install -d -m 777 "$KIOSK_HANDOFF"
cd /home/mobian
runuser -u mobian -- env KIOSK_HANDOFF="$KIOSK_HANDOFF" dbus-run-session -- python3 /src/test/kiosk-local-ui-argv.py &
driver=$!
# While the kiosk is signed in: a launch armed by the kiosk's user is refused to another user, then claimed by its own.
for _ in $(seq 1 1200); do [ -e "$KIOSK_HANDOFF/signed-in" ] || [ -e "$KIOSK_HANDOFF/done" ] || ! kill -0 "$driver" 2>/dev/null || sleep 0.1; done
if [ -e "$KIOSK_HANDOFF/signed-in" ]; then
	port=$(cat "$KIOSK_HANDOFF/signed-in")
	session() { runuser -u "$1" -- curl -q -s -o /dev/null -w '%{http_code}' -H 'Sec-Fetch-Site: same-origin' "http://127.0.0.1:$port/v1/local-ui/session"; }
	runuser -u mobian -- /home/mobian/.local/bin/chariox-kernel --local-ui-ticket --url --kiosk >/dev/null
	other=$(session nobody); own=$(session mobian); again=$(session mobian)
	echo "cross-user claim: nobody=$other mobian=$own mobian-again=$again"
	if [ "$other" = 401 ] && [ "$own" = 200 ] && [ "$again" = 401 ]; then
		echo "PASS another OS user cannot claim the kiosk user's launch; it is single-use"
	else
		echo "FAIL launch claim is not bound to the kiosk's OS user"; echo fail > "$KIOSK_HANDOFF/cross-user"
	fi
fi
touch "$KIOSK_HANDOFF/done"
wait "$driver"
[ ! -e "$KIOSK_HANDOFF/cross-user" ]
