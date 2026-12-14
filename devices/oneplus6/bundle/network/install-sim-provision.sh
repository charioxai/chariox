#!/usr/bin/env bash
# Provisioning step 3g. Keep a running SIM hot-swap provisioning service intact when nothing changed.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
ok() { say "ok: $*"; }

sim_unit=chariox-sim-provision.service
sim_bin=/usr/local/libexec/chariox/chariox-sim-provision
sim_changed=0
for dest in "$sim_bin" "/etc/systemd/system/$sim_unit"; do
  src="$here/${dest##*/}"
  mode=644; [[ $dest == "$sim_bin" ]] && mode=755
  if ! cmp -s "$src" "$dest" || [[ $(stat -c %a "$dest") != "$mode" ]]; then
    act "install $dest" install -D -m "$mode" "$src" "$dest"
    sim_changed=1
  fi
done
if (( sim_changed )); then act "reload system units" systemctl daemon-reload; fi
if ! systemctl is-enabled --quiet "$sim_unit"; then act "enable $sim_unit" systemctl enable "$sim_unit"; fi
if (( sim_changed )) || ! systemctl is-active --quiet "$sim_unit"; then
  act "start $sim_unit with the installed configuration" systemctl restart "$sim_unit"
else ok "$sim_unit is running"; fi
