#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# The cellular failsafe as the phone runs it: installed by its installer, its own unit under systemd, a real
# NetworkManager with the phone's connectivity check. Only the modem and the internet are stand-ins.
# Usage: test/cellular-failsafe-service-container-test.sh start    the program cannot start for a while (one minute)
#        test/cellular-failsafe-service-container-test.sh outage   airplane mode, the whole five minutes (seven minutes)
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
case ${1:-} in start|outage) part=$1 ;; *) sed -n '6,7s/^# //p' "$0" >&2; exit 64 ;; esac
docker build -q -t chariox-failsafe-test:trixie - >/dev/null <<'DOCKER'
FROM debian:trixie
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends systemd-sysv dbus network-manager iproute2 python3 python3-gi curl
DOCKER
# With a read-only /sys NetworkManager does not wait for udev, and udev itself does not start. A read-only /proc/sys,
# except the container's own network part, keeps the systemd in the container from changing the machine's kernel settings.
box=$(docker run -d --privileged -v "$here:/phone:ro" chariox-failsafe-test:trixie sh -ec '
  mount -o remount,bind,ro /sys
  mount --bind /proc/sys /proc/sys; mount --bind /proc/sys/net /proc/sys/net; mount -o remount,bind,ro /proc/sys
  exec /sbin/init')
trap 'docker rm -f "$box" >/dev/null' EXIT
docker exec -i "$box" bash -s "$part" <<'TEST'
set -uo pipefail
unit=chariox-cellular-failsafe.service; fails=0; log=/var/log/stand-in; since="$(date '+%F %T')"
check() { local what=$1; shift; if "$@"; then echo "PASS  $what"; else echo "FAIL  $what"; fails=$((fails + 1)); journalctl -q -u "$unit" -n 6 -o short-precise --no-pager | sed 's/^/      /'; fi; }
within() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do ((SECONDS < end)) || return 1; sleep .3; done; }
says() { journalctl -q -u "$unit" --since "$since" -o cat --no-pager | grep -q -- "$1"; }
healthy() { grep -q "\"healthy\": $1" /run/chariox/cellular-failsafe.json; }
full() { [ "$(/usr/bin/nmcli networking connectivity)" = full ]; }
radios() { [ "$(/usr/bin/nmcli -t -f WIFI,WWAN radio)" = "$1:$1" ]; }
prop() { systemctl show -p "$1" --value "$unit"; }
at() { awk -v p="$1" 'index($0, p) {print int($1); exit}' "$log"; }

within 20 systemctl is-active dbus.service
[ ! -w /proc/sys/kernel/sysrq ] && [ ! -w /sys/kernel ] || { echo "the machine's kernel settings are not protected"; exit 1; }
# The internet: the address the phone asks, answered by a web server in its own network.
ip netns add inet && ip link add w0 type veth peer name p0 netns inet
ip netns exec inet sh -c 'ip addr add 10.9.0.1/24 dev p0; ip link set p0 up; ip link set lo up'
mkdir -p /www && printf 'NetworkManager is online' > /www/nm && echo '10.9.0.1 network-test.debian.org' >> /etc/hosts
printf '[Service]\nExecStart=/usr/sbin/ip netns exec inet python3 -m http.server -d /www 80\n' > /etc/systemd/system/internet.service
# The modem: NetworkManager's radio switch is real; the modem is there once it is enabled, and mobile data brings the internet.
cat > /usr/local/bin/nmcli <<'S'
#!/bin/sh
echo "$(date +%s.%N) nmcli $*" >> /var/log/stand-in
on() { [ "$(/usr/bin/nmcli -g WWAN radio)" = enabled ] && [ -e /var/lib/modem-enabled ]; }
case "$*" in
*"device status") /usr/bin/nmcli "$@"; if on; then echo wwan0:gsm:disconnected; else echo wwan0:gsm:unavailable; fi ;;
*"connection up id Mobile data") on || { echo "No suitable device found (device wwan0 not available)" >&2; exit 4; }; systemctl start internet.service ;;
*) exec /usr/bin/nmcli "$@" ;;
esac
S
cat > /usr/local/bin/mmcli <<'S'
#!/bin/sh
echo "$(date +%s.%N) mmcli $*" >> /var/log/stand-in
[ "$*" = "-m any -e" ] && touch /var/lib/modem-enabled
S
printf '#!/bin/sh\necho "$(date +%%s.%%N) curl $*" >> /var/log/stand-in\nexec /usr/bin/curl "$@"\n' > /usr/local/bin/curl
chmod +x /usr/local/bin/*; : > "$log"
printf '[keyfile]\nunmanaged-devices=none\n' > /etc/NetworkManager/conf.d/99-test.conf
/phone/bundle/network/nm-connectivity.sh >/dev/null; systemctl daemon-reload; systemctl start internet.service; systemctl restart NetworkManager.service
/usr/bin/nmcli connection add type ethernet ifname w0 con-name net ipv4.method manual ipv4.addresses 10.9.0.2/24 ipv4.gateway 10.9.0.1 ipv6.method disabled >/dev/null
/usr/bin/nmcli connection add type gsm ifname '*' con-name 'Mobile data' apn test >/dev/null
ip route del default dev eth0 2>/dev/null; /usr/bin/nmcli --wait 10 connection up net >/dev/null
check "a real NetworkManager reaches the internet of the test" within 30 full; ((fails)) && exit 1
/phone/bundle/network/install-cellular-failsafe.sh; systemd-analyze verify "/etc/systemd/system/$unit"
check "the installed unit runs and reports healthy" within 10 healthy true

if [ "$1" = start ]; then
  check "it is started again after 10 s, without a limit" test "$(prop RestartUSec) $(prop StartLimitIntervalUSec)" = "10s 0"
  # quick tries, to get past systemd's usual limit of 5 in 10 s
  mkdir -p "/run/systemd/system/$unit.d"; printf '[Service]\nRestartSec=100ms\n' > "/run/systemd/system/$unit.d/quick.conf"; systemctl daemon-reload
  tries() { [ "$(prop NRestarts)" -ge 8 ]; }
  not_given_up() { [ "$(prop ActiveState)" != failed ]; }
  missing() { # WHAT PATTERN: the state in which it cannot start holds now
    check "$1 missing at start: it says why" within 15 says "cannot listen to NetworkManager.*$2"
    check "$1 missing at start: it ends" within 5 says "Main process exited, code=exited, status=1"
    check "$1 missing: it tries again more than 8 times" within 30 tries
    check "$1 missing: systemd does not give up" not_given_up
  }
  systemctl stop "$unit" NetworkManager.service dbus.socket dbus.service; systemctl mask --runtime -q dbus.socket dbus.service
  rm -f /run/dbus/system_bus_socket /run/chariox/cellular-failsafe.json; since="$(date '+%F %T')"; systemctl daemon-reload; systemctl start "$unit" 2>/dev/null
  missing "system bus" "system_bus_socket\|onnect"
  systemctl unmask --runtime -q dbus.socket dbus.service; systemctl start dbus.socket dbus.service NetworkManager.service
  check "system bus back: it works again by itself" within 40 healthy true
  systemctl stop "$unit"; mv /usr/lib/python3/dist-packages/gi /root/gi; rm -f /run/chariox/cellular-failsafe.json; since="$(date '+%F %T')"; systemctl start "$unit"
  missing "bus library" "gi"
  mv /root/gi /usr/lib/python3/dist-packages/gi
  check "bus library back: it works again by itself" within 15 healthy true
else
  check "the unit is the phone's own, five minutes" grep -qx Environment=CHARIOX_CELLULAR_FAILSAFE_SECS=300 "/etc/systemd/system/$unit"
  pid=$(prop MainPID); : > "$log"; sleep 35
  check "35 s with internet: it starts no program" test ! -s "$log"
  echo "$(date '+%T') airplane mode on, internet gone"; /usr/bin/nmcli radio all off; systemctl stop internet.service; gone=$(date +%s)
  check "NetworkManager's own check notices it" within 40 healthy false; noticed=$(date +%s); echo "      after $((noticed - gone)) s"
  check "both radios are off" radios disabled
  while (($(date +%s) - noticed < 290)); do sleep 5; done
  check "after 290 s nothing was switched on: airplane mode is respected" sh -c "! grep -q ' on\$\|mmcli\|connection up' $log"
  check "then both radios are on again" within 50 radios enabled
  check "and mobile data brings the internet back" within 40 full
  check "it reports healthy again" within 10 healthy true
  check "the modem was enabled" test -e /var/lib/modem-enabled
  on=$(at "radio wwan on"); on=${on:-0}; echo "      radios on $((on - noticed)) s after the outage was noticed, $((on - gone)) s after it began"
  check "that took the set five minutes and at most one look more" test "$((on - noticed))" -ge 299 -a "$((on - noticed))" -le 340
  : > "$log"; sleep 35; check "35 s with internet: it starts no program again" test ! -s "$log"
  check "the same program ran all the time" test "$(prop MainPID) $(prop NRestarts)" = "$pid 0"
  journalctl -q -u "$unit" --no-pager -o short-iso | sed 's/^/      /'
fi
((fails)) && { echo "$fails check(s) failed"; exit 1; }; echo "all checks passed"
TEST
