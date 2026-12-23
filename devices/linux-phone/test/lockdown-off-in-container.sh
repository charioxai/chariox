#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Inside the test container (lockdown-container-test.sh), a fresh one: a dev lockdown, then off, puts back the state
# before it, apart from what off reports it leaves (packages, SSH, the boot backup). Prints PASS/FAIL per check.
set -uo pipefail
L=(bash /src/lockdown.sh --user mobian)
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }
# Content, not times: every file and link lockdown may touch, with its target, mode and checksum; the password states.
snap() {
  find /etc /usr/local /usr/share/plymouth/themes /var/lib/chariox /boot /home/mobian/.config \( -type f -o -type l \) \
    -printf '%p|%l|%m\n' 2>/dev/null | sort | while IFS='|' read -r p l m; do
      if [ -z "$l" ]; then echo "$p|$m|$(sha256sum < "$p" | cut -c1-16)"; else echo "$p|->$l"; fi
    done
  passwd -S root mobian | cut -d' ' -f1,2
}
# What off leaves on purpose: SSH as it is (the dev drop-in), and the shadow backups passwd keeps.
# shellcheck disable=SC2034  # read inside the eval'd check
LEFT='/etc/ssh/sshd_config.d/50-chariox-lockdown.conf\||/etc/(shadow|gshadow|passwd|group)-\|'

install -d -m 0700 /root/.ssh && echo "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKeyOnlyForTheContainerTest0000000000 test" > /root/.ssh/authorized_keys
# An in-shell app link like provision makes, and a dconf profile of the phone shell: off must put both back.
install -d /home/mobian/.config/systemd/user/graphical-session.target.wants
ln -s /home/mobian/.config/systemd/user/chariox-app.service /home/mobian/.config/systemd/user/graphical-session.target.wants/chariox-app.service
chown -R mobian: /home/mobian/.config
install -d /etc/dconf/profile && printf 'user-db:user\n' > /etc/dconf/profile/user
snap > /tmp/s0.txt

"${L[@]}" --profile dev --app-url https://app.example.test > /tmp/on.txt 2>&1; rc=$?
check "dev lockdown exits 0" "[ $rc = 0 ]"
check "dev lockdown changed the system" "! diff -q /tmp/s0.txt <(snap) >/dev/null"
check "password of mobian locked" "[ \"\$(passwd -S mobian | cut -d' ' -f2)\" = L ]"

snap > /tmp/s1.txt
"${L[@]}" --profile off --dry-run > /tmp/off-dry.txt 2>&1; rc=$?
check "off dry run exits 0 and lists changes" "[ $rc = 0 ] && grep -q '^\[lockdown\] would: ' /tmp/off-dry.txt"
check "off dry run changes nothing" "diff -q /tmp/s1.txt <(snap) >/dev/null"

"${L[@]}" --profile off > /tmp/off.txt 2>&1; rc=$?
check "off exits 0" "[ $rc = 0 ]"
snap > /tmp/s2.txt
diff /tmp/s0.txt /tmp/s2.txt > /tmp/off-diff.txt
check "off: the state before lockdown, apart from what it leaves" "! grep -E '^[<>]' /tmp/off-diff.txt | grep -vE \"^[<>] (\$LEFT)\" | grep -q ."
check "off: passwords as before (mobian unlocked, root as it was)" "[ \"\$(grep -E '^(root|mobian) ' /tmp/s0.txt)\" = \"\$(passwd -S root mobian | cut -d' ' -f1,2)\" ] && passwd -S mobian | grep -q '^mobian P '"
check "off: gettys unmasked" "[ \"\$(systemctl is-enabled getty@tty1.service 2>&1)\" != masked ]"
check "off: GRUB as before" "grep -q 'loglevel=7' /etc/default/grub && ! grep -q splash /boot/grub/grub.cfg"
check "off: reports what it leaves" "grep -q 'left as they are' /tmp/off.txt"

"${L[@]}" --profile off > /tmp/off2.txt 2>&1; rc=$?
check "off again changes nothing" "[ $rc = 0 ] && grep -q 'nothing to undo' /tmp/off2.txt && ! grep -qE '^\[lockdown\] (change|would): ' /tmp/off2.txt"

"${L[@]}" --profile product --app-url https://app.example.test > /tmp/product.txt 2>&1
"${L[@]}" --profile off > /tmp/off-product.txt 2>&1; rc=$?
check "off refuses a product lockdown" "[ $rc != 0 ] && grep -q 'only a dev lockdown' /tmp/off-product.txt"

if (( fails )); then
  for f in /tmp/on.txt /tmp/off-dry.txt /tmp/off.txt /tmp/off-diff.txt /tmp/off2.txt /tmp/off-product.txt; do echo "==== $f"; cat "$f"; done
  echo "$fails check(s) failed"; exit 1
fi
echo "==== off: what it changed"; cat /tmp/off.txt
echo "==== off: difference to the state before lockdown"; cat /tmp/off-diff.txt
echo "all off checks passed"
