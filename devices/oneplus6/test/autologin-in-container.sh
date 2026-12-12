#!/usr/bin/env bash
# Inside the test container (lockdown-container-test.sh), a fresh one: autologin.sh with greetd started on its own
# configuration file (as Mobian's phrog), an existing encrypted login keyring, and a second user without one.
set -uo pipefail
A=(bash /src/autologin.sh)
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }
snap() {
  find /etc/greetd /home -printf '%p|%l|%m|%u\n' 2>/dev/null | sort | while IFS='|' read -r p l m u; do
    if [ -f "$p" ] && [ ! -L "$p" ]; then echo "$p|$m|$u|$(sha256sum < "$p" | cut -c1-16)"; else echo "$p|$l|$m|$u"; fi
  done
}
today=$(date -u +%Y%m%d)
K=/home/mobian/.local/share/keyrings

# greetd started with its own configuration, as Mobian's phrog greeter, with a table autologin replaces.
install -d /etc/systemd/system/greetd.service.d
printf '[Service]\nExecStart=\nExecStart=/usr/sbin/greetd --config /etc/greetd/phrog.toml\n' > /etc/systemd/system/greetd.service.d/phrog.conf
printf '[terminal]\nvt = 7\n\n[initial_session]\ncommand = "other"\nuser = "nobody"\n\n[default_session]\ncommand = "phrog"\nuser = "_greetd"\n' > /etc/greetd/phrog.toml
cp /etc/greetd/phrog.toml /tmp/phrog.toml.orig
# An encrypted login keyring (the binary format's magic, then data autologin must never read or change).
runuser -u mobian -- install -d -m 0700 "$K"
{ printf 'GnomeKeyring\n\r\0\n'; head -c 512 /dev/urandom; } > /tmp/encrypted.keyring
runuser -u mobian -- cp /tmp/encrypted.keyring "$K/login.keyring"
useradd -m second

# shellcheck disable=SC2034  # read inside the eval'd checks
before=$(snap)
"${A[@]}" --user mobian --dry-run > /tmp/dry.txt 2>&1; rc=$?
check "dry run exits 0 and lists every change" "[ $rc = 0 ] && [ \$(grep -c '^\[autologin\] would: ' /tmp/dry.txt) = 5 ]"
check "dry run changes nothing" "[ \"\$(snap)\" = \"\$before\" ]"

"${A[@]}" --user mobian > /tmp/run1.txt 2>&1; rc=$?
check "run 1 exits 0" "[ $rc = 0 ]"
check "greetd configuration found through the unit (--config)" "grep -q 'phrog.toml' /tmp/run1.txt"
check "initial session: phosh-session for mobian" "python3 -c 'import tomllib,sys; c=tomllib.load(open(\"/etc/greetd/phrog.toml\",\"rb\")); sys.exit(0 if c[\"initial_session\"]=={\"command\":\"phosh-session\",\"user\":\"mobian\"} else 1)'"
check "the other greetd tables stay" "python3 -c 'import tomllib,sys; c=tomllib.load(open(\"/etc/greetd/phrog.toml\",\"rb\")); sys.exit(0 if c[\"terminal\"]=={\"vt\":7} and c[\"default_session\"][\"command\"]==\"phrog\" else 1)'"
check "greetd configuration kept once, unchanged" "cmp -s /tmp/phrog.toml.orig /etc/greetd/phrog.toml.pre-autologin-$today"
check "encrypted keyring moved aside unopened (same bytes)" "cmp -s /tmp/encrypted.keyring $K/login.keyring.pre-autologin-$today"
check "the output says the keyring was moved aside" "grep -q 'move mobian.s existing login keyring aside, unopened' /tmp/run1.txt"
check "new login keyring without a password" "[ \"\$(cat $K/login.keyring)\" = \"\$(printf '[keyring]\ndisplay-name=Login\nlock-on-idle=false\nlock-after=false')\" ]"
check "keyring files are mobian's, 0600, in a 0700 directory" "[ \"\$(stat -c '%U %a' $K/login.keyring $K/default $K)\" = \"\$(printf 'mobian 600\nmobian 600\nmobian 700')\" ]"
check "default keyring: login" "[ \"\$(cat $K/default)\" = login ]"

# shellcheck disable=SC2034  # read inside the eval'd checks
after=$(snap)
"${A[@]}" --user mobian > /tmp/run2.txt 2>&1; rc=$?
check "run 2 changes nothing" "[ $rc = 0 ] && ! grep -qE '^\[autologin\] (change|would): ' /tmp/run2.txt && [ \"\$(snap)\" = \"\$after\" ]"
check "the encrypted keyring was moved aside once" "[ \$(ls $K | grep -c pre-autologin) = 1 ]"

"${A[@]}" --user second > /tmp/second.txt 2>&1; rc=$?
check "a user without a keyring gets one, nothing moved aside" "[ $rc = 0 ] && [ -f /home/second/.local/share/keyrings/login.keyring ] && ! grep -q 'aside' /tmp/second.txt"
check "the initial session follows the user" "grep -q 'user = \"second\"' /etc/greetd/phrog.toml && [ \$(ls /etc/greetd | grep -c pre-autologin) = 1 ]"

if (( fails )); then
  for f in /tmp/dry.txt /tmp/run1.txt /tmp/run2.txt /tmp/second.txt; do echo "==== $f"; cat "$f"; done
  echo "$fails check(s) failed"; exit 1
fi
echo "==== autologin dry run"; cat /tmp/dry.txt
echo "==== autologin run 1"; cat /tmp/run1.txt
echo "all autologin checks passed"
