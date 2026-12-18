#!/usr/bin/env bash
# Dev phone USB fallback (row 1400): keep a persistent NetworkManager connection "USB" on usb0
# (10.66.0.1/24 shared, IPv6 auto, route metric 1500 below Wi-Fi/mobile data, autoconnect on)
# so a dev phone stays reachable over USB cable whenever Wi-Fi or mobile data is down.
# Never bounces an already-active usb0 connection so a live USB SSH session stays intact.
set -euo pipefail
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
say() { printf '[lockdown] %s\n' "$*"; }
ok() { say "ok: $*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "change: $what"; "$@"; fi; }

ADDR=10.66.0.1/24
METRIC=1500
if ! command -v nmcli >/dev/null 2>&1; then
  ok "no NetworkManager: no USB fallback connection to set"
  exit 0
fi

existing=""
while IFS=: read -r name type; do
  [[ $type == "802-3-ethernet" || $type == "ethernet" ]] || continue
  iface=$(nmcli -t -g connection.interface-name connection show id "$name" 2>/dev/null || true)
  if [[ $iface == "usb0" || $name == "USB" ]]; then
    existing=$name
    break
  fi
done < <(nmcli -t -f NAME,TYPE connection show 2>/dev/null || true)

if [[ -z $existing ]]; then
  act "add persistent USB fallback connection on usb0 ($ADDR, metric $METRIC)" \
    nmcli connection add type ethernet ifname usb0 con-name USB \
      connection.autoconnect yes \
      ipv4.method shared ipv4.addresses "$ADDR" ipv4.route-metric "$METRIC" \
      ipv6.method auto
  exit 0
fi

cur_auto=$(nmcli -t -g connection.autoconnect connection show id "$existing" 2>/dev/null || true)
cur_iface=$(nmcli -t -g connection.interface-name connection show id "$existing" 2>/dev/null || true)
cur_v4m=$(nmcli -t -g ipv4.method connection show id "$existing" 2>/dev/null || true)
cur_v4a=$(nmcli -t -g ipv4.addresses connection show id "$existing" 2>/dev/null || true)
cur_met=$(nmcli -t -g ipv4.route-metric connection show id "$existing" 2>/dev/null || true)
cur_v6m=$(nmcli -t -g ipv6.method connection show id "$existing" 2>/dev/null || true)

if [[ $cur_auto == "yes" && $cur_iface == "usb0" && $cur_v4m == "shared" && $cur_v4a == *"$ADDR"* && $cur_met == "$METRIC" && $cur_v6m == "auto" ]]; then
  ok "USB fallback connection '$existing' keeps usb0 at $ADDR (metric $METRIC, IPv6 auto)"
else
  act "update USB fallback connection '$existing' on usb0 ($ADDR, metric $METRIC, IPv6 auto)" \
    nmcli connection modify id "$existing" \
      connection.interface-name usb0 connection.autoconnect yes \
      ipv4.method shared ipv4.addresses "$ADDR" ipv4.route-metric "$METRIC" \
      ipv6.method auto
fi
