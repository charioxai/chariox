#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Row 1309: provisioning step 3h creates the mobile data connection with a route priority below Wi-Fi. Runs the
# step script against a stand-in nmcli that keeps its connections in a file and logs every change.
# Usage: test/mobile-data-test.sh
set -uo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
S=$here/bundle/network/install-mobile-data.sh
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }
mkdir -p "$work/bin"
cat > "$work/bin/nmcli" <<'NM'
#!/usr/bin/env bash
# Stand-in: $STATE holds "name:type:route-metric:autoconnect" lines, $LOG every changing call.
set -u
args="$*"
case $args in
  "-t -f NAME,TYPE connection show") awk -F: '{ print $1 ":" $2 }' "$STATE" ;;
  "-t -g ipv4.route-metric connection show id "*) name=${args#-t -g ipv4.route-metric connection show id }
    awk -F: -v n="$name" '$1 == n { print $3 }' "$STATE" ;;
  "connection add "*) echo "add $args" >> "$LOG"; printf 'Mobile data:gsm:%s:%s\n' \
      "$(sed -n 's/.*ipv4.route-metric \([0-9]*\).*/\1/p' <<< "$args")" "$(sed -n 's/.*connection.autoconnect \([a-z]*\).*/\1/p' <<< "$args")" >> "$STATE" ;;
  "connection modify "*) echo "modify $args" >> "$LOG" ;;
  *) echo "unexpected nmcli $args" >> "$LOG"; exit 1 ;;
esac
NM
chmod +x "$work/bin/nmcli"
run() { STATE=$work/state LOG=$work/log PATH=$work/bin:$PATH CHARIOX_PHONE_MOBILE_DATA=${DATA:-} bash "$S" "$@" 2>&1; }
reset() { : > "$work/state"; : > "$work/log"; }

reset; out=$(DATA= run)
check "a phone with no mobile connection gets one" "grep -q '^add connection add type gsm ' $work/log"
check "it is the connection the kernel's data switch uses (id Mobile data, carrier APN)" "grep -q \"con-name Mobile data\" $work/log && grep -q 'gsm.auto-config yes' $work/log"
check "data is on by default" "grep -q 'connection.autoconnect yes' $work/log"
check "roaming stays off, as in the kernel's own connection" "grep -q 'gsm.home-only yes' $work/log"
check "its route priority sits below Wi-Fi (metric 1100 > 600)" "grep -q 'ipv4.route-metric 1100 ipv6.route-metric 1100' $work/log"
out=$(DATA= run); check "a second run adds nothing" "[ \$(grep -c '^add' $work/log) = 1 ] && grep -q 'keeps Wi-Fi first' <<< \"\$out\""

reset; DATA=off run >/dev/null
check "CHARIOX_PHONE_MOBILE_DATA=off creates it switched off" "grep -q 'connection.autoconnect no' $work/log"

reset; printf 'Mobile data:gsm::no\n' > "$work/state"; DATA=on run >/dev/null
check "a person's own connection keeps its switch" "! grep -q '^add' $work/log && ! grep -q autoconnect $work/log"
check "it only gains the route priority" "grep -q 'modify connection modify id Mobile data ipv4.route-metric 1100 ipv6.route-metric 1100' $work/log"

reset; out=$(DATA= run --dry-run)
check "a dry run changes nothing and says what it would do" "[ ! -s $work/log ] && grep -q 'would: add the mobile data connection' <<< \"\$out\""

reset; out=$(DATA=sometimes run); rc=$?
check "an unknown setting is refused" "[ $rc = 2 ] && [ ! -s $work/log ] && grep -q 'must be on or off' <<< \"\$out\""

out=$(env -i PATH=/nonexistent /bin/bash "$S" 2>&1)
check "without NetworkManager it says so and does nothing" "grep -q 'no NetworkManager' <<< \"\$out\""

check "provisioning runs the step and refuses a bundle without it" \
  "grep -q 'bash \"\$here/network/install-mobile-data.sh\"' $here/provision-phone.sh && grep -q 'network/install-mobile-data.sh' $here/provision-phone.sh"
(( fails )) && { echo "$fails check(s) failed"; exit 1; }
echo "all checks passed"
