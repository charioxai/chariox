#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Provisioning step 3i. Keep a running link watch service intact when nothing changed.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
ok() { say "ok: $*"; }

watch_unit=chariox-link-watch.service
watch_bin=/usr/local/libexec/chariox/chariox-link-watch
watch_changed=0
for dest in "$watch_bin" "/etc/systemd/system/$watch_unit"; do
  src="$here/${dest##*/}"
  mode=644; [[ $dest == "$watch_bin" ]] && mode=755
  if ! cmp -s "$src" "$dest" || [[ $(stat -c %a "$dest") != "$mode" ]]; then
    act "install $dest" install -D -m "$mode" "$src" "$dest"
    watch_changed=1
  fi
done
if (( watch_changed )); then act "reload system units" systemctl daemon-reload; fi
if ! systemctl is-enabled --quiet "$watch_unit"; then act "enable $watch_unit" systemctl enable "$watch_unit"; fi
if (( watch_changed )) || ! systemctl is-active --quiet "$watch_unit"; then
  act "start $watch_unit with the installed configuration" systemctl restart "$watch_unit"
else ok "$watch_unit is running"; fi
