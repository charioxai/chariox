#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# The cellular failsafe against a real NetworkManager (the phone's version, 1.52) in a Debian trixie container: it starts
# no program while the internet is there, and an outage still switches both radios on again after the set time. No modem
# or Wi-Fi chip is needed: the radio switches are NetworkManager's own.
# Usage: test/cellular-failsafe-container-test.sh [image]
set -uo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
image=${1:-debian:trixie}
# shellcheck disable=SC2016
docker run --rm --privileged -v "$here:/dev1:ro" "$image" bash -c '
  set -u; export DEBIAN_FRONTEND=noninteractive; F=/dev1/bundle/network/chariox-cellular-failsafe; fails=0
  need="network-manager iproute2 dbus python3 python3-gi curl procps"
  dpkg -s $need >/dev/null 2>&1 || { apt-get update -qq && apt-get install -y -qq --no-install-recommends $need; } >/dev/null 2>&1
  check() { local what=$1; shift; if "$@"; then echo "PASS  $what"; else echo "FAIL  $what"; fails=$((fails + 1)); tail -n 4 /tmp/failsafe.log 2>/dev/null | sed "s/^/      /"; fi; }
  within() { local end=$(($(date +%s%N) + $1 * 1000000000)); shift; until "$@"; do (($(date +%s%N) < end)) || return 1; sleep .1; done; }
  # every program the failsafe starts leaves a line
  mkdir -p /log/bin; for p in nmcli curl mmcli; do printf "#!/bin/sh\necho \"$p \$*\" >> /log/started\nexec $(command -v $p || echo /bin/false) \"\$@\"\n" > /log/bin/$p; done; chmod +x /log/bin/*
  # the internet: a web server in its own network behind w0
  unshare -n sleep infinity & sleep .3; N=$(pgrep -f "^sleep infinity")
  ip link add w0 type veth peer name p0 netns $N; nsenter -t $N -n sh -c "ip addr add 10.9.0.1/24 dev p0; ip link set p0 up; ip link set lo up"
  mkdir -p /www && printf "NetworkManager is online" > /www/nm
  online() { nsenter -t $N -n python3 -m http.server -d /www 80 >/dev/null 2>&1 & }
  offline() { pkill -f "http.server -d /www"; }
  printf "[main]\nplugins=keyfile\n[keyfile]\nunmanaged-devices=none\n[connectivity]\nenabled=true\nuri=http://10.9.0.1/nm\nresponse=NetworkManager is online\ninterval=1\ntimeout=1\n" > /etc/NetworkManager/conf.d/99-test.conf
  # with a read-only /sys NetworkManager does not wait for udev, which a container does not have
  mount -o remount,ro /sys; mkdir -p /run/dbus && dbus-daemon --system --fork
  nm_start() { NetworkManager >/tmp/nm.log 2>&1; within 10 sh -c "nmcli -t -g STATE general >/dev/null 2>&1"; }
  nm_stop() { pkill -x NetworkManager; within 10 sh -c "! pgrep -x NetworkManager >/dev/null"; }
  is() { [ "$(nmcli networking connectivity)" = full ]; }; isnt() { ! is; }
  radios() { [ "$(nmcli -t -f WIFI,WWAN radio)" = "$1:$1" ]; }
  airplane() { nmcli radio all off; radios disabled; }
  healthy() { grep -q "\"healthy\": $1" /run/chariox/cellular-failsafe.json 2>/dev/null; }
  start() { : > /log/started; rm -f /run/chariox/cellular-failsafe.json
    PATH=/log/bin:$PATH CHARIOX_FAILSAFE_URL=http://10.9.0.1/nm CHARIOX_CELLULAR_FAILSAFE_SECS=6 CHARIOX_FAILSAFE_POLL_SECS=1 "$@" python3 $F >/tmp/failsafe.log 2>&1 & P=$!; }
  stop() { kill $P; wait $P 2>/dev/null; }
  # The outage began at $1; the radios come on after the set 6 s, not before, and at most 3 s late.
  restored() { local ms; within 14 radios enabled || return 1; ms=$((($(date +%s%N) - $1) / 1000000)); echo "      radios on after $ms ms"; ((ms > 5000 && ms < 9000)); }
  now() { date +%s%N; }
  back() { online; within 10 is; }

  nm_start; online; nmcli connection add type ethernet ifname w0 con-name net ipv4.method manual ipv4.addresses 10.9.0.2/24 ipv4.gateway 10.9.0.1 ipv6.method disabled >/dev/null
  ip route del default dev eth0 2>/dev/null; nmcli device set w0 managed yes; nmcli --wait 10 connection up net >/dev/null
  check "the real NetworkManager is the phone'"'"'s (1.52)" sh -c "nmcli --version | grep -q 1\\.52"
  check "it reaches the internet of the test" within 10 is; ((fails)) && { nmcli device; tail -n 5 /tmp/nm.log; exit 1; }

  start env; check "with internet it reports healthy" within 5 healthy true; : > /log/started; sleep 5
  check "with internet it starts no program (5 s with a 1 s timer)" test ! -s /log/started; sort /log/started | uniq -c
  airplane; offline; within 8 isnt; t=$(now)
  check "an outage is noticed" within 4 healthy false
  check "an outage switches both radios on again after the set time" restored $t
  check "the internet is back" back; check "it reports healthy again" within 4 healthy true
  : > /log/started; sleep 3; check "and starts no program again" test ! -s /log/started

  nm_stop; sleep 2; nm_start; within 10 is; within 4 healthy true; : > /log/started; sleep 3
  check "after a restart of NetworkManager it only listens again" test ! -s /log/started
  airplane; offline; within 8 isnt; t=$(now)
  check "after a restart of NetworkManager an outage switches the radios on again" restored $t
  back; within 4 healthy true
  airplane; offline; within 8 isnt; t=$(now); sleep 3; nm_stop; sleep 1; nm_start
  check "NetworkManager starts with both radios off" radios disabled
  check "an outage with a restart of NetworkManager in it switches the radios on again, on time" restored $t
  stop

  airplane; isnt || echo "the outage of the next case is missing"; t=$(now); start env
  check "started while the internet is gone, it switches the radios on again" restored $t; stop
  airplane; nm_stop; start env; within 4 healthy false; t=$(now); sleep 1; nm_start
  check "started before NetworkManager while the internet is gone, it switches the radios on again" restored $t; stop
  mkdir -p /log/nogi/gi; echo "raise ImportError(1)" > /log/nogi/gi/__init__.py; airplane; t=$(now); start env PYTHONPATH=/log/nogi
  check "without the bus library the timer alone switches the radios on again" restored $t; stop
  ((fails)) && { echo "$fails check(s) failed"; exit 1; }; echo "all checks passed"
'
