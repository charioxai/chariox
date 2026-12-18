#!/usr/bin/env bash
# nm-wifi-5ghz.sh [--dry-run] — provisioning step 3k (row 1309): disable Wi-Fi power save via NetworkManager
# so WCN3990 (ath10k_snoc) avoids power-save stalls while keeping 2.4 GHz fallback intact (no band=a lock).
# Writes /etc/NetworkManager/conf.d/51-chariox-wifi-5ghz.conf from nm-wifi-5ghz.conf next to this script and
# reloads NetworkManager when it changed. CHARIOX_NM_CONF_DIR replaces /etc/NetworkManager/conf.d (tests only).
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
dir=${CHARIOX_NM_CONF_DIR:-/etc/NetworkManager/conf.d}
conf=$dir/51-chariox-wifi-5ghz.conf
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
if [[ ! -d $dir ]]; then say "ok: no NetworkManager configuration ($dir): no Wi-Fi power-save policy to set"; exit 0; fi
if [[ -f $conf ]] && cmp -s "$here/nm-wifi-5ghz.conf" "$conf"; then say "ok: NetworkManager Wi-Fi power-save policy present"; exit 0; fi
act "write $conf (Wi-Fi power save off; 2.4 GHz fallback preserved)" \
  bash -c 'install -m 0644 "$1" "$2.new" && mv -f "$2.new" "$2"' _ "$here/nm-wifi-5ghz.conf" "$conf"
if [[ -d /run/systemd/system ]] && systemctl is-active --quiet NetworkManager.service; then
  act "reload NetworkManager (Wi-Fi power-save policy)" systemctl reload NetworkManager.service
fi
