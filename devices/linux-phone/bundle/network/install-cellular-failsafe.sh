#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Opt-in cellular failsafe installer for dev/demo handsets. Keep a running service intact when nothing changed.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
ok() { say "ok: $*"; }

unit=chariox-cellular-failsafe.service
bin=/usr/local/libexec/chariox/chariox-cellular-failsafe
changed=0
for dest in "$bin" "/etc/systemd/system/$unit"; do
  src="$here/${dest##*/}"
  mode=644; [[ $dest == "$bin" ]] && mode=755
  if ! cmp -s "$src" "$dest" || [[ $(stat -c %a "$dest") != "$mode" ]]; then
    act "install $dest" install -D -m "$mode" "$src" "$dest"
    changed=1
  fi
done
if (( changed )); then act "reload system units" systemctl daemon-reload; fi
if ! systemctl is-enabled --quiet "$unit"; then act "enable $unit" systemctl enable "$unit"; fi
if (( changed )) || ! systemctl is-active --quiet "$unit"; then
  act "start $unit with the installed configuration" systemctl restart "$unit"
else ok "$unit is running"; fi
