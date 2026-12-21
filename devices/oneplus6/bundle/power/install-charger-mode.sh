#!/usr/bin/env bash
# Provisioning step 3m (Row 1119). Install offline charger mode so powering off
# the OnePlus 6 while plugged in stays dark and charges instead of booting back
# into normal mode when Qualcomm ABL passes androidboot.mode=charger.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
DRY=0; [[ ${1:-} == --dry-run ]] && DRY=1
ROOT=${CHARIOX_ROOT:-}
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
ok() { say "ok: $*"; }

FILES=(
  "chariox-charger|$ROOT/usr/local/libexec/chariox/chariox-charger|755"
  "chariox-charger-generator|$ROOT/etc/systemd/system-generators/chariox-charger-generator|755"
  "chariox-charger.service|$ROOT/etc/systemd/system/chariox-charger.service|644"
  "chariox-charger.target|$ROOT/etc/systemd/system/chariox-charger.target|644"
)

changed=0
for spec in "${FILES[@]}"; do
  IFS='|' read -r name dest mode <<<"$spec"
  src="$here/$name"
  if [[ -f $dest ]] && cmp -s "$src" "$dest" && [[ $(stat -c %a "$dest") == "$mode" ]]; then
    ok "$dest current"
  else
    act "install $dest" install -D -m "$mode" "$src" "$dest"
    changed=1
  fi
done
if (( changed )) && [[ -z $ROOT && -d /run/systemd/system ]]; then
  act "reload system units" systemctl daemon-reload
fi
