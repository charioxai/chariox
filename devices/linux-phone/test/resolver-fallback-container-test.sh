#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Row 1309: provisioning step 3j keeps a resolver across restarts. In a Debian trixie container: the step writes the
# drop-in once, systemd reads it, a DNS server set on a link at run time is lost when systemd-resolved restarts (the
# failure this fixes) while the fallback servers are still there afterwards.
# Usage: test/resolver-fallback-container-test.sh [image]
set -uo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
image=${1:-debian:trixie}
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }
check "provisioning runs the step and refuses a bundle without it" \
  "grep -q 'bash \"\$here/network/install-resolver-fallback.sh\"' '$here/provision-phone.sh' && grep -q 'network/install-resolver-fallback.sh network/chariox-resolver-fallback.conf' '$here/provision-phone.sh'"
out=$(docker run --rm --privileged -v "$here/bundle:/image:ro" "$image" bash -c '
  set -u
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq >/dev/null 2>&1 && apt-get install -y -qq systemd systemd-resolved iproute2 dbus >/dev/null 2>&1
  S=/image/network/install-resolver-fallback.sh; D=/etc/systemd/resolved.conf.d
  echo "== dry run"; CHARIOX_RESOLVED_CONF_DIR=$D bash $S --dry-run; [ -e $D/90-chariox-fallback.conf ] && echo "WROTE-IN-DRY-RUN"
  echo "== run 1"; CHARIOX_RESOLVED_CONF_DIR=$D bash $S; echo "rc=$?"
  echo "== file"; stat -c "mode=%a" $D/90-chariox-fallback.conf; grep -E "^FallbackDNS=" $D/90-chariox-fallback.conf
  m1=$(stat -c %Y.%Z $D/90-chariox-fallback.conf); sleep 1
  echo "== run 2"; CHARIOX_RESOLVED_CONF_DIR=$D bash $S; [ "$(stat -c %Y.%Z $D/90-chariox-fallback.conf)" = "$m1" ] && echo "UNCHANGED"
  echo "== systemd reads it"; systemd-analyze cat-config systemd/resolved.conf | grep -E "^FallbackDNS="
  rm -rf /run/systemd/resolve; mkdir -p /run/dbus; dbus-daemon --system --fork >/dev/null 2>&1
  start() { /usr/lib/systemd/systemd-resolved >/tmp/resolved.log 2>&1 & echo $! > /tmp/resolved.pid; for i in $(seq 1 20); do resolvectl status >/dev/null 2>&1 && break; sleep 0.5; done; }
  ip link add usb0 type dummy; ip link set usb0 up
  start
  resolvectl dns usb0 10.66.0.2
  echo "== before restart"; resolvectl status --no-pager | grep -E "Fallback DNS|DNS Servers"
  kill -9 $(cat /tmp/resolved.pid); sleep 1; rm -rf /run/systemd/resolve; start
  echo "== after restart"; resolvectl status --no-pager | grep -E "Fallback DNS|DNS Servers"
' 2>&1)
printf '%s\n' "$out" > /tmp/resolver-fallback-container.txt
section() { printf '%s\n' "$out" | awk -v s="== $1" '$0==s{f=1;next} /^== /{f=0} f'; }
check "a dry run writes nothing and lists the write" "section 'dry run' | grep -q 'would: write ' && ! grep -q WROTE-IN-DRY-RUN <<< \"\$out\""
check "run 1 writes the drop-in, mode 644" "section 'run 1' | grep -q 'rc=0' && section 'file' | grep -qx 'mode=644'"
check "the fallback names public resolvers, never a Chariox address" "section 'file' | grep -q '^FallbackDNS=1.1.1.1 ' && ! section 'file' | grep -qi chariox"
check "run 2 changes nothing" "section 'run 2' | grep -q 'fallback resolver present' && grep -q UNCHANGED <<< \"\$out\""
check "systemd reads the drop-in" "section 'systemd reads it' | grep -q '^FallbackDNS=1.1.1.1'"
check "a server set on the link at run time is there before the restart" "section 'before restart' | grep -q '10.66.0.2'"
check "restarting the resolver forgets the run-time server (the failure)" "! section 'after restart' | grep -q '10.66.0.2'"
check "the fallback servers are still there after the restart" "section 'after restart' | grep -q 'Fallback DNS' && section 'after restart' | grep -q '1.1.1.1'"
(( fails )) && { echo "$fails check(s) failed (container output: /tmp/resolver-fallback-container.txt)"; exit 1; }
echo "all checks passed"
