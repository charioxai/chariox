#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# nm-connectivity.sh [--dry-run] — provisioning step 3e (row 1086): NetworkManager checks that each network
# reaches the internet. A Wi-Fi without upstream is then "limited" and gives the default route to a network
# that has one (mobile data), so the phone's Chariox connection follows. Writes
# /etc/NetworkManager/conf.d/50-chariox-connectivity.conf from nm-connectivity.conf next to this script and
# reloads NetworkManager when it changed. Without NetworkManager there is nothing to set.
# CHARIOX_NM_CONF_DIR replaces /etc/NetworkManager/conf.d (tests only).
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
dir=${CHARIOX_NM_CONF_DIR:-/etc/NetworkManager/conf.d}
conf=$dir/50-chariox-connectivity.conf
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
if [[ ! -d $dir ]]; then say "ok: no NetworkManager configuration ($dir): no connectivity check to set"; exit 0; fi
if [[ -f $conf ]] && cmp -s "$here/nm-connectivity.conf" "$conf"; then say "ok: NetworkManager connectivity check present"; exit 0; fi
act "write $conf (NetworkManager checks the internet; a Wi-Fi without it gives way to mobile data)" \
  bash -c 'install -m 0644 "$1" "$2.new" && mv -f "$2.new" "$2"' _ "$here/nm-connectivity.conf" "$conf"
if [[ -d /run/systemd/system ]] && systemctl is-active --quiet NetworkManager.service; then
  act "reload NetworkManager (connectivity check)" systemctl reload NetworkManager.service
fi
