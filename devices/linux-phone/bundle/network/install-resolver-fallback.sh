#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Provisioning step 3j (row 1309): a persistent fallback resolver, so a restart never leaves the phone without DNS.
# Writes /etc/systemd/resolved.conf.d/90-chariox-fallback.conf from chariox-resolver-fallback.conf next to this
# script and restarts systemd-resolved only when it changed. CHARIOX_RESOLVED_CONF_DIR replaces the directory (tests).
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
ok() { say "ok: $*"; }
dir=${CHARIOX_RESOLVED_CONF_DIR:-/etc/systemd/resolved.conf.d}
conf=$dir/90-chariox-fallback.conf
if [[ ! -d /run/systemd/system && -z ${CHARIOX_RESOLVED_CONF_DIR:-} ]]; then ok "no systemd: no resolver to set"; exit 0; fi
if [[ -f $conf ]] && cmp -s "$here/chariox-resolver-fallback.conf" "$conf"; then ok "fallback resolver present"; exit 0; fi
act "write $conf (a link with no DNS of its own still resolves, across restarts)" \
  bash -c 'install -D -m 0644 "$1" "$2.new" && mv -f "$2.new" "$2"' _ "$here/chariox-resolver-fallback.conf" "$conf"
if [[ -z ${CHARIOX_RESOLVED_CONF_DIR:-} ]] && systemctl is-active --quiet systemd-resolved.service; then
  act "restart systemd-resolved (fallback resolver)" systemctl restart systemd-resolved.service
fi
