#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Provisioning step 3f. Keep a running service intact when nothing changed.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
ok() { say "ok: $*"; }

tz_unit=chariox-timezone.service
tz_bin=/usr/local/libexec/chariox/chariox-timezone
tz_changed=0
for dest in "$tz_bin" "/etc/systemd/system/$tz_unit"; do
  src="$here/${dest##*/}"
  mode=644; [[ $dest == "$tz_bin" ]] && mode=755
  if ! cmp -s "$src" "$dest" || [[ $(stat -c %a "$dest") != "$mode" ]]; then
    act "install $dest" install -D -m "$mode" "$src" "$dest"
    tz_changed=1
  fi
done
if (( tz_changed )); then act "reload system units" systemctl daemon-reload; fi
if ! systemctl is-enabled --quiet "$tz_unit"; then act "enable $tz_unit" systemctl enable "$tz_unit"; fi
if (( tz_changed )) || ! systemctl is-active --quiet "$tz_unit"; then
  act "start $tz_unit with the installed configuration" systemctl restart "$tz_unit"
else ok "$tz_unit is running"; fi
