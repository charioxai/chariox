#!/usr/bin/env bash
# Provisioning step 3m. Install the Qualcomm SSC proximity D-Bus bridge (net.hadess.SensorProxy).
# Keeps a running service intact when nothing changed.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
ok() { say "ok: $*"; }

unit=chariox-ssc-proximity.service
bin=/usr/local/libexec/chariox/chariox-ssc-proximity
dbus_conf=/etc/dbus-1/system.d/50-chariox-ssc-proximity.conf
changed=0
unit_changed=0
dbus_changed=0
for dest in "$bin" "/etc/systemd/system/$unit" "$dbus_conf"; do
  src="$here/${dest##*/}"
  mode=644; [[ $dest == "$bin" ]] && mode=755
  if ! cmp -s "$src" "$dest" || [[ $(stat -c %a "$dest") != "$mode" ]]; then
    act "install $dest" install -D -m "$mode" "$src" "$dest"
    changed=1
    [[ $dest == "$dbus_conf" ]] && dbus_changed=1
    [[ $dest == "/etc/systemd/system/$unit" ]] && unit_changed=1
  fi
done
if (( dbus_changed )) && [[ -d /run/systemd/system ]]; then
  act "reload D-Bus system policy" bash -c 'systemctl reload dbus.service 2>/dev/null || true'
fi
if (( changed )) && [[ -d /run/systemd/system ]]; then
  act "reload system units" systemctl daemon-reload
fi
if [[ -e /dev/fastrpc-sdsp && -f /usr/lib/systemd/system/hexagonrpcd.service ]]; then
  if ! systemctl is-enabled --quiet hexagonrpcd.service 2>/dev/null; then
    act "enable hexagonrpcd.service" systemctl enable hexagonrpcd.service
  fi
  if ! systemctl is-active --quiet hexagonrpcd.service 2>/dev/null; then
    act "start hexagonrpcd.service" systemctl start hexagonrpcd.service
  else
    ok "hexagonrpcd.service is running"
  fi
fi
# A changed unit may name another install target: re-enable so no old .wants link stays.
if (( unit_changed )); then
  act "re-enable $unit" systemctl reenable "$unit"
elif ! systemctl is-enabled --quiet "$unit" 2>/dev/null; then
  act "enable $unit" systemctl enable "$unit"
fi
if [[ ! -e /dev/fastrpc-sdsp ]]; then
  ok "$unit installed (skipped start: /dev/fastrpc-sdsp not present)"
elif (( changed )) || ! systemctl is-active --quiet "$unit" 2>/dev/null; then
  act "start $unit with the installed configuration" systemctl restart "$unit"
else
  ok "$unit is running"
fi
