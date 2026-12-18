#!/usr/bin/env bash
# Row 1157: provisioning step 2b puts the kernel's owner in the groups that open the cameras (video) and the torch
# (feedbackd). Runs the step script in a Debian trixie container the way provision-phone.sh runs it, plus static
# checks that provisioning calls it and requires it. Usage: test/camera-access-container-test.sh [image]
set -uo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
image=${1:-debian:trixie}
fails=0
check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fails=$((fails + 1)); fi; }
check "provisioning runs the camera step (2b)" "grep -q 'bash \"\$here/camera/camera-access.sh\" --user \"\$U\"' '$here/provision-phone.sh'"
check "provisioning refuses a bundle without it" "grep -q 'camera/camera-access.sh; do' '$here/provision-phone.sh'"
check "the camera step runs before the owner's user manager is started (lingering)" "[ \$(grep -n 'camera/camera-access.sh\" --user' '$here/provision-phone.sh' | head -1 | cut -d: -f1) -lt \$(grep -n 'enable lingering for' '$here/provision-phone.sh' | head -1 | cut -d: -f1) ]"
check "a pending restart is repeated in the final lines" "grep -q '\[\[ -n \$CAMERA \]\] && say' '$here/provision-phone.sh'"
check "provisioning checks the running kernel at the end" "grep -q 'camera-access.sh\" --user \"\$U\" --check --pid' '$here/provision-phone.sh'"
check "the bundle carries it (pack-bundle.sh archives bundle/ whole)" "[ -x '$here/bundle/camera/camera-access.sh' ] && grep -q 'devices/oneplus6/bundle' '$here/pack-bundle.sh'"
out=$(docker run --rm -v "$here/bundle:/image:ro" "$image" bash -c '
  set -u; S=/image/camera/camera-access.sh
  groupadd feedbackd; useradd -m mobian; useradd -m bare
  members() { id -nG "$1" | tr " " "\n" | grep -xE "video|feedbackd" | sort | tr "\n" " "; }
  echo "== before"; echo "mobian: [$(members mobian)]"
  echo "== dry run"; bash $S --user mobian --dry-run; echo "mobian: [$(members mobian)]"
  echo "== run 1"; bash $S --user mobian; echo "rc=$?"; echo "mobian: [$(members mobian)]"
  echo "== run 2"; bash $S --user mobian; echo "rc=$?"; echo "mobian: [$(members mobian)]"
  echo "== no feedbackd package"; groupdel feedbackd; bash $S --user bare; echo "rc=$?"; echo "bare: [$(members bare)]"
  groupadd feedbackd; usermod -aG feedbackd mobian
  echo "== check missing"; bash $S --user bare --check; echo "rc=$?"
  echo "== check ok"; bash $S --user mobian --check; echo "rc=$?"
  echo "== check running kernel without the groups"
  setpriv --reuid=mobian --regid=mobian --clear-groups sleep 60 & P=$!; sleep 1
  bash $S --user mobian --check --pid $P; echo "rc=$?"; kill $P
  echo "== check running kernel with the groups"
  setpriv --reuid=mobian --regid=mobian --groups "$(getent group video | cut -d: -f3),$(getent group feedbackd | cut -d: -f3)" sleep 60 & P=$!; sleep 1
  bash $S --user mobian --check --pid $P; echo "rc=$?"; kill $P
  echo "== bad use"; bash $S 2>&1; echo "rc=$?"; bash $S --user nobody-here 2>&1; echo "rc=$?"
' 2>&1)
printf '%s\n' "$out" > /tmp/camera-access-container.txt
section() { printf '%s\n' "$out" | awk -v s="== $1" '$0==s{f=1;next} /^== /{f=0} f'; }
check "the user starts outside both groups" "section before | grep -qx 'mobian: \[\]'"
check "dry run names the change and makes none" "section 'dry run' | grep -q '^\[provision-phone\] would: add mobian to group video' && section 'dry run' | grep -qx 'mobian: \[\]'"
check "run 1 adds the user to video and feedbackd" "section 'run 1' | grep -qx 'rc=0' && section 'run 1' | grep -qx 'mobian: \[feedbackd video \]'"
check "run 2 changes nothing" "section 'run 2' | grep -q 'ok: mobian is in group video' && ! section 'run 2' | grep -q 'add mobian' && section 'run 2' | grep -qx 'mobian: \[feedbackd video \]'"
check "a group whose package is not installed is skipped, video still added" "section 'no feedbackd package' | grep -q 'no group feedbackd yet' && section 'no feedbackd package' | grep -qx 'bare: \[video \]'"
check "check fails for a user outside a group" "section 'check missing' | grep -q 'FAIL: bare is not in group feedbackd' && section 'check missing' | grep -qx 'rc=1'"
check "check passes for a user in the groups" "section 'check ok' | grep -qx 'rc=0'"
check "check says a running kernel without the groups needs a restart (rc 3)" "section 'check running kernel without the groups' | grep -q 'NEEDS RESTART: the running kernel' && section 'check running kernel without the groups' | grep -qx 'rc=3'"
check "check passes when the running kernel holds both" "section 'check running kernel with the groups' | grep -q 'and the running kernel holds it' && section 'check running kernel with the groups' | grep -qx 'rc=0'"
check "bad use is refused with rc 2" "section 'bad use' | grep -c '^rc=2' | grep -qx 2"
(( fails )) && { echo "$fails check(s) failed (container output: /tmp/camera-access-container.txt)"; exit 1; }
echo "all checks passed"
