#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Row 1309: the link watch and the mobile data step against a real NetworkManager (the phone's version, 1.52) in a
# Debian trixie container: the output formats the watch parses, the gsm connection the step creates, and the route
# priority that makes Wi-Fi win and mobile data take over. No modem or Wi-Fi chip is needed.
# Usage: test/link-watch-container-test.sh [image]
set -uo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
image=${1:-debian:trixie}
out=$(docker run --rm --privileged -v "$here:/dev1:ro" "$image" bash -c '
  set -u
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq >/dev/null 2>&1 && apt-get install -y -qq network-manager iproute2 dbus python3 >/dev/null 2>&1
  mkdir -p /run/dbus && dbus-daemon --system --fork >/dev/null 2>&1
  printf "[main]\nplugins=keyfile\n[keyfile]\nunmanaged-devices=none\n" > /etc/NetworkManager/conf.d/99-test.conf
  NetworkManager >/tmp/nm.log 2>&1 &
  for i in $(seq 1 30); do nmcli -t -g STATE general >/dev/null 2>&1 && break; sleep 1; done
  echo "== nmcli version"; nmcli --version
  echo "== step creates the connection (data on)"; bash /dev1/bundle/network/install-mobile-data.sh
  echo "== profile"; nmcli -t -f NAME,TYPE,AUTOCONNECT,ACTIVE connection show
  echo "== metric"; nmcli -t -g ipv4.route-metric,ipv6.route-metric,connection.autoconnect,gsm.auto-config,gsm.home-only connection show id "Mobile data"
  echo "== second run"; bash /dev1/bundle/network/install-mobile-data.sh
  echo "== connectivity"; nmcli networking connectivity check
  echo "== devices"; nmcli -t -f DEVICE,TYPE,STATE,CONNECTION device status
  echo "== device connectivity"; nmcli -t -g GENERAL.IP4-CONNECTIVITY device show lo
  echo "== parse"; python3 - <<PY
import importlib.machinery, importlib.util, subprocess, sys
loader = importlib.machinery.SourceFileLoader("lw", "/dev1/bundle/network/chariox-link-watch")
spec = importlib.util.spec_from_loader(loader.name, loader); mod = importlib.util.module_from_spec(spec); sys.modules[loader.name] = mod; loader.exec_module(mod)
run = lambda *a: subprocess.run(a, capture_output=True, text=True).stdout
seen = mod.parse_observation(
    run("nmcli", "networking", "connectivity", "check"),
    run("nmcli", "-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "device", "status"),
    run("nmcli", "-t", "-g", "GENERAL.IP4-CONNECTIVITY", "device", "show", "lo"),
    run("nmcli", "-t", "-f", "NAME,TYPE,AUTOCONNECT,ACTIVE", "connection", "show"))
print("profile=%s data_on=%s active=%s" % (seen.mobile_profile, seen.mobile_data_on, seen.mobile_active))
print("connectivity=%s" % seen.connectivity)
PY
  echo "== routes"
  ip route del default 2>/dev/null
  ip link add w0 type dummy; ip link set w0 up; ip addr add 192.0.2.2/24 dev w0; ip route add default via 192.0.2.1 dev w0 metric 600
  ip link add m0 type dummy; ip link set m0 up; ip addr add 198.51.100.2/24 dev m0; ip route add default via 198.51.100.1 dev m0 metric 1100
  echo "wifi-first: $(ip route get 8.8.8.8 | head -1)"
  ip route del default dev w0
  echo "wifi-gone: $(ip route get 8.8.8.8 | head -1)"
' 2>&1)
printf '%s\n' "$out" > /tmp/link-watch-container.txt
section() { printf '%s\n' "$out" | awk -v s="== $1" '$0==s{f=1;next} /^== /{f=0} f'; }
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }
check "the real NetworkManager is the phone's (1.52)" "section 'nmcli version' | grep -q '1\.52'"
check "the step creates a gsm connection named Mobile data that autoconnects" "section 'profile' | grep -qx 'Mobile data:gsm:yes:no'"
check "its route metric is 1100 on IPv4 and IPv6, with the carrier APN lookup" "section 'metric' | tr '\n' ' ' | grep -q '1100 .*1100 .*yes .*yes .*yes'"
check "a second run changes nothing" "section 'second run' | grep -q 'keeps Wi-Fi first'"
check "the watch parses a real nmcli connection list into the mobile connection" "section 'parse' | grep -qx 'profile=Mobile data data_on=True active=False'"
check "the watch reads NetworkManager's own internet check" "section 'parse' | grep -qE '^connectivity=(full|limited|portal|none|unknown)$'"
check "device status and connectivity fields come back in the formats it expects" "section 'devices' | grep -q ':' && section 'device connectivity' | grep -qiE 'full|limited|none|unknown|portal'"
check "with both links up the route follows Wi-Fi" "section 'routes' | grep -q '^wifi-first: .* dev w0'"
check "when Wi-Fi goes the route moves to mobile data" "section 'routes' | grep -q '^wifi-gone: .* dev m0'"
(( fails )) && { echo "$fails check(s) failed (container output: /tmp/link-watch-container.txt)"; exit 1; }
echo "all checks passed"
