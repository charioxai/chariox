#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Row 1088: verify nm-wifi-powersave.sh writes /etc/NetworkManager/conf.d/55-chariox-wifi-powersave.conf
# idempotently, respects --dry-run and missing NetworkManager conf.d, and is wired into the device
# pack's provision-phone.sh (checked on the tree a pack builds its image from; see ../README.md).
# shellcheck disable=SC2034  # the *_out values are read by the check expressions, which check evaluates
set -uo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
script="$here/bundle/network/nm-wifi-powersave.sh"
source_conf="$here/bundle/network/nm-wifi-powersave.conf"
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

if [ -f "$here/provision-phone.sh" ]; then
  check "provisioning runs nm-wifi-powersave.sh" "grep -q 'bash \"\$here/network/nm-wifi-powersave.sh\"' '$here/provision-phone.sh'"
  check "provisioning refuses a bundle without nm-wifi-powersave files" "grep -q 'network/nm-wifi-powersave.sh network/nm-wifi-powersave.conf' '$here/provision-phone.sh'"
else
  echo "SKIP  no provision-phone.sh here: the provisioning checks run with a device pack over this directory"
fi
check "bundle carries executable script and conf" "[ -x '$script' ] && [ -f '$source_conf' ]"

missing_out=$(CHARIOX_NM_CONF_DIR="$tmp/absent" bash "$script" 2>&1)
check "missing conf.d writes nothing" "grep -q 'no Wi-Fi power save to set' <<< \"\$missing_out\" && [ ! -e '$tmp/absent' ]"

conf_dir="$tmp/conf.d"
mkdir -p "$conf_dir"
target="$conf_dir/55-chariox-wifi-powersave.conf"

dry_out=$(CHARIOX_NM_CONF_DIR="$conf_dir" bash "$script" --dry-run 2>&1)
check "dry-run writes nothing and reports write" "grep -q '^\[provision-phone\] would: write ' <<< \"\$dry_out\" && [ ! -e '$target' ]"

run1_out=$(CHARIOX_NM_CONF_DIR="$conf_dir" bash "$script" 2>&1)
run1_rc=$?
check "run 1 writes 0644 drop-in with wifi.powersave=3" "[ $run1_rc -eq 0 ] && [ \"\$(stat -c %a '$target')\" = '644' ] && grep -qx '\[connection\]' '$target' && grep -qx 'wifi.powersave=3' '$target'"

m1=$(stat -c %Y.%Z "$target")
sleep 1
run2_out=$(CHARIOX_NM_CONF_DIR="$conf_dir" bash "$script" 2>&1)
check "run 2 is idempotent and leaves file untouched" "grep -q 'Wi-Fi power save present' <<< \"\$run2_out\" && [ \"\$(stat -c %Y.%Z '$target')\" = '$m1' ]"

(( fails )) && { echo "$fails check(s) failed"; exit 1; }
echo "all checks passed"
