#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Provisioning step 3h (row 1309): the phone keeps its Chariox connection without Wi-Fi, so a mobile data
# connection must exist before the first time anyone switches data on. Creates NetworkManager's gsm connection
# "Mobile data" (the one the kernel's data switch and the phone shell use, its APN chosen from the SIM's carrier)
# with a route priority below every Wi-Fi: Wi-Fi stays preferred and mobile data only carries traffic when Wi-Fi
# cannot. Roaming stays off, as in the kernel's own switch (it costs money abroad).
# CHARIOX_PHONE_MOBILE_DATA=on (default) or off sets whether a new connection autoconnects. An existing gsm
# connection is the person's: it keeps its switch and settings and only gains the route priority.
set -euo pipefail
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
ok() { say "ok: $*"; }
# Higher than NetworkManager's Wi-Fi (600) and Ethernet (100); the lowest-metric default route wins.
METRIC=1100
data=${CHARIOX_PHONE_MOBILE_DATA:-on}
case $data in on) auto=yes ;; off) auto=no ;; *) say "CHARIOX_PHONE_MOBILE_DATA must be on or off (got: $data)" >&2; exit 2 ;; esac
if ! command -v nmcli >/dev/null 2>&1; then ok "no NetworkManager: no mobile data connection to set"; exit 0; fi
name=$(nmcli -t -f NAME,TYPE connection show | awk -F: '$2 == "gsm" { print $1; exit }')
if [[ -z $name ]]; then
  act "add the mobile data connection (autoconnect $auto, route metric $METRIC)" \
    nmcli connection add type gsm ifname '' con-name "Mobile data" \
      connection.autoconnect "$auto" gsm.auto-config yes gsm.home-only yes ipv4.route-metric "$METRIC" ipv6.route-metric "$METRIC"
  exit 0
fi
have=$(nmcli -t -g ipv4.route-metric connection show id "$name")
if [[ $have == "$METRIC" ]]; then ok "mobile data connection '$name' keeps Wi-Fi first (route metric $METRIC)"
else act "give '$name' route metric $METRIC (was ${have:-default}) so Wi-Fi stays first" \
  nmcli connection modify id "$name" ipv4.route-metric "$METRIC" ipv6.route-metric "$METRIC"; fi
