#!/usr/bin/env bash
# Rows 1478 and 1532: the installed kiosk finds a late or restarted kernel (no network in the container).
# Usage: kiosk-kernel-restart-in-container.sh late|restart
set -euo pipefail
bash /src/lockdown.sh --profile product --user mobian --app-url 'https://app.example.test/terminal?ui=os' --headless >/dev/null
install -d -m 755 /usr/local/share/chariox/web-ui
printf '<!doctype html><title>local ui</title>\n' > /usr/local/share/chariox/web-ui/index.html
install -d -m 700 -o mobian /run/kiosk /home/mobian/.local/bin
# Launch stub: what `chariox-kernel --local-ui-ticket --url --kiosk` prints, for the run that owns the endpoint file now.
cat > /home/mobian/.local/bin/chariox-kernel <<'STUB'
#!/bin/sh
[ "$1" = --local-ui-ticket ] || exit 2
port=$(python3 -c 'import json,os,sys; print(json.load(open(os.path.expanduser("~/.chariox/private/local-ui.json")))["port"])' 2>/dev/null) || exit 1
printf 'http://127.0.0.1:%s/terminal?local_ui=1&kiosk=1&machine=m%s\n' "$port" "$$"
STUB
chmod 755 /home/mobian/.local/bin/chariox-kernel
chown -R mobian /home/mobian/.local
export XDG_RUNTIME_DIR=/run/kiosk WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
cd /home/mobian
runuser -u mobian -- dbus-run-session -- python3 /src/test/kiosk-kernel-restart.py "$1"
