#!/usr/bin/env bash
# Row 1309: provisioning step 3k writes NetworkManager's Wi-Fi power-save drop-in without locking out 2.4 GHz.
# Usage: test/nm-wifi-5ghz-container-test.sh [image]
set -uo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
image=${1:-debian:trixie}
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }
check "provisioning runs step 3k" "grep -q 'bash \"\$here/network/nm-wifi-5ghz.sh\"' '$here/provision-phone.sh'"
check "provisioning refuses a bundle without it" "grep -q 'network/nm-wifi-5ghz.sh network/nm-wifi-5ghz.conf' '$here/provision-phone.sh'"
check "the bundle carries executable script and config" "[ -x '$here/bundle/network/nm-wifi-5ghz.sh' ] && [ -f '$here/bundle/network/nm-wifi-5ghz.conf' ]"
out=$(docker run --rm -v "$here/bundle:/image:ro" "$image" bash -c '
  set -u; S=/image/network/nm-wifi-5ghz.sh; C=/etc/NetworkManager/conf.d/51-chariox-wifi-5ghz.conf
  echo "== no NetworkManager"; bash $S; [ -e /etc/NetworkManager ] && echo "WROTE-WITHOUT-NM"
  install -d -m 0755 /etc/NetworkManager/conf.d
  echo "== dry run"; bash $S --dry-run; [ -e $C ] && echo "WROTE-IN-DRY-RUN"
  echo "== run 1"; bash $S; echo "rc=$?"
  echo "== file"; stat -c "mode=%a" $C; cat $C; m1=$(stat -c %Y.%Z $C)
  sleep 1; echo "== run 2"; bash $S; [ "$(stat -c %Y.%Z $C)" = "$m1" ] && echo "UNCHANGED"
' 2>&1)
printf '%s\n' "$out" > /tmp/nm-wifi-5ghz-container.txt
section() { printf '%s\n' "$out" | awk -v s="== $1" '$0==s{f=1;next} /^== /{f=0} f'; }
check "no NetworkManager: nothing written" "section 'no NetworkManager' | grep -q 'no Wi-Fi power-save policy to set' && ! grep -q WROTE-WITHOUT-NM <<< \"\$out\""
check "dry run writes nothing" "section 'dry run' | grep -q '^\[provision-phone\] would: write ' && ! grep -q WROTE-IN-DRY-RUN <<< \"\$out\""
check "run 1 writes the drop-in, mode 644" "section 'run 1' | grep -q 'rc=0' && section 'file' | grep -qx 'mode=644'"
check "disables Wi-Fi power save without pinning band=a" "section 'file' | grep -qx 'wifi\.powersave=2' && ! section 'file' | grep -qE '^band=|^802-11-wireless\.band='"
check "run 2 changes nothing" "section 'run 2' | grep -q 'Wi-Fi power-save policy present' && grep -q UNCHANGED <<< \"\$out\""
(( fails )) && { echo "$fails check(s) failed (container output: /tmp/nm-wifi-5ghz-container.txt)"; exit 1; }
echo "all checks passed"
