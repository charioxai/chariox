#!/usr/bin/env bash
# Row 1086: provisioning step 3e writes NetworkManager's connectivity check. Runs the step script in a Debian
# trixie container the way provision-phone.sh runs it (from the unpacked image layout), plus static checks that
# provisioning calls it and requires it. Usage: test/nm-connectivity-container-test.sh [image]
set -uo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
image=${1:-debian:trixie}
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }
check "provisioning runs the network step (3e)" "grep -q 'bash \"\$here/network/nm-connectivity.sh\"' '$here/provision-phone.sh'"
check "provisioning refuses a bundle without it" "grep -q 'network/nm-connectivity.sh network/nm-connectivity.conf; do' '$here/provision-phone.sh'"
check "the bundle carries it (pack-bundle.sh archives bundle/ whole)" "[ -x '$here/bundle/network/nm-connectivity.sh' ] && [ -f '$here/bundle/network/nm-connectivity.conf' ] && grep -q 'devices/oneplus6/bundle\"' '$here/pack-bundle.sh'"
out=$(docker run --rm -v "$here/bundle:/image:ro" "$image" bash -c '
  set -u; S=/image/network/nm-connectivity.sh; C=/etc/NetworkManager/conf.d/50-chariox-connectivity.conf
  echo "== no NetworkManager"; bash $S; [ -e /etc/NetworkManager ] && echo "WROTE-WITHOUT-NM"
  install -d -m 0755 /etc/NetworkManager/conf.d
  echo "== dry run"; bash $S --dry-run; [ -e $C ] && echo "WROTE-IN-DRY-RUN"
  echo "== run 1"; bash $S; echo "rc=$?"
  echo "== file"; stat -c "mode=%a" $C; cat $C; m1=$(stat -c %Y.%Z $C)
  sleep 1; echo "== run 2"; bash $S; [ "$(stat -c %Y.%Z $C)" = "$m1" ] && echo "UNCHANGED"
' 2>&1)
printf '%s\n' "$out" > /tmp/nm-connectivity-container.txt
section() { printf '%s\n' "$out" | awk -v s="== $1" '$0==s{f=1;next} /^== /{f=0} f'; }
check "no NetworkManager: nothing written, said so" "section 'no NetworkManager' | grep -q 'no connectivity check to set' && ! grep -q WROTE-WITHOUT-NM <<< \"\$out\""
check "dry run writes nothing and lists the write" "section 'dry run' | grep -q '^\[provision-phone\] would: write ' && ! grep -q WROTE-IN-DRY-RUN <<< \"\$out\""
check "run 1 writes the drop-in" "section 'run 1' | grep -q 'rc=0' && section 'file' | grep -qx 'mode=644'"
check "the check is on, every 20 s" "section 'file' | grep -qx '\[connectivity\]' && section 'file' | grep -qx 'enabled=true' && section 'file' | grep -qx 'interval=20'"
check "an unanswered check times out in 5 s, leaving 5 s for route selection" "section file | grep -qx 'timeout=5'"
check "it asks Debian's endpoint, never a Chariox address" "section 'file' | grep -qx 'uri=http://network-test.debian.org/nm' && section 'file' | grep -qx 'response=NetworkManager is online' && ! section 'file' | grep -i '^uri=' | grep -qi chariox"
check "run 2 changes nothing" "section 'run 2' | grep -q 'connectivity check present' && grep -q UNCHANGED <<< \"\$out\""
(( fails )) && { echo "$fails check(s) failed (container output: /tmp/nm-connectivity-container.txt)"; exit 1; }
echo "all checks passed"
