#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# nm-wifi-powersave.sh [--dry-run] — provisioning step (row 1088): enable NetworkManager 802.11
# Wi-Fi power save (wifi.powersave=3) so WCN3990 enters DTIM sleep on idle OnePlus 6 links.
# Writes /etc/NetworkManager/conf.d/55-chariox-wifi-powersave.conf from nm-wifi-powersave.conf
# next to this script and reloads NetworkManager when it changed.
# CHARIOX_NM_CONF_DIR replaces /etc/NetworkManager/conf.d (tests only).
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
dir=${CHARIOX_NM_CONF_DIR:-/etc/NetworkManager/conf.d}
conf=$dir/55-chariox-wifi-powersave.conf
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
if [[ ! -d $dir ]]; then say "ok: no NetworkManager configuration ($dir): no Wi-Fi power save to set"; exit 0; fi
if [[ -f $conf ]] && cmp -s "$here/nm-wifi-powersave.conf" "$conf"; then say "ok: NetworkManager Wi-Fi power save present"; exit 0; fi
act "write $conf (enable 802.11 Wi-Fi power save on idle links)" \
  bash -c 'install -m 0644 "$1" "$2.new" && mv -f "$2.new" "$2"' _ "$here/nm-wifi-powersave.conf" "$conf"
if [[ -d /run/systemd/system ]] && systemctl is-active --quiet NetworkManager.service; then
  act "reload NetworkManager (Wi-Fi power save)" systemctl reload NetworkManager.service
fi
