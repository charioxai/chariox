#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# camera-access.sh --user NAME [--dry-run] [--check [--pid N]] — provisioning step 2b (rows 1157, 2899): the kernel's
# owner can use the cameras, torch, and GPU render node. The kernel runs as NAME's systemd --user service: cameras use
# /dev/media* and /dev/video* (group video), the torch LED brightness file uses group feedbackd, and the Browser's
# private GPU screen uses /dev/dri/renderD* (group render). A user not in those groups gets no camera or stays on CPU.
#   (no flag)   add NAME to each of those groups it exists for and NAME is not in yet (usermod -aG). Idempotent.
#               A group that does not exist yet (feedbackd comes with its package) is skipped and said so.
#   --check     read-only: exit 1 when NAME is missing a group, exit 3 when the group is in /etc/group but the running
#               kernel (--pid N, its MainPID) was started before it and does not hold it. A service keeps the groups it
#               started with; the new group reaches it with the next start of NAME's user manager (reboot, or
#               systemctl restart user@UID.service), which this script never does: it would end the phone's session.
set -euo pipefail
GROUPS_NEEDED=(video feedbackd render)
DRY=0; CHECK=0; U=; PID=
while [[ $# -gt 0 ]]; do
  case "$1" in
    --user) U=${2:?--user needs a name}; shift 2 ;;
    --dry-run) DRY=1; shift ;;
    --check) CHECK=1; shift ;;
    --pid) PID=${2:?--pid needs the process id of the kernel}; shift 2 ;;
    *) echo "usage: camera-access.sh --user NAME [--dry-run] [--check [--pid N]]" >&2; exit 2 ;;
  esac
done
[[ -n $U ]] || { echo "camera-access.sh: --user NAME is required" >&2; exit 2; }
[[ -z $PID || $CHECK == 1 ]] || { echo "camera-access.sh: --pid goes with --check" >&2; exit 2; }
say() { printf '[provision-phone] %s\n' "$*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
id "$U" >/dev/null 2>&1 || { echo "camera-access.sh: no user $U" >&2; exit 2; }
members=" $(id -nG "$U") "
uid=$(id -u "$U")

if (( CHECK )); then
  rc=0
  for g in "${GROUPS_NEEDED[@]}"; do
    gid=$(getent group "$g" | cut -d: -f3 || true)
    if [[ -z $gid ]]; then say "ok: no group $g on this phone: nothing to hold"; continue; fi
    if [[ $members != *" $g "* ]]; then say "FAIL: $U is not in group $g (gid $gid): run provisioning again"; rc=1; continue; fi
    if [[ -n $PID ]]; then
      held=$(awk '/^Groups:/{for(i=2;i<=NF;i++) print $i}' "/proc/$PID/status" 2>/dev/null | grep -cx "$gid" || true)
      if (( held == 0 )); then
        say "NEEDS RESTART: the running kernel (pid $PID) does not hold group $g (gid $gid); restart the user manager of $U (reboot, or systemctl restart user@${uid}.service)"
        (( rc == 1 )) || rc=3
        continue
      fi
    fi
    say "ok: $U is in group $g${PID:+ and the running kernel holds it}"
  done
  exit "$rc"
fi

for g in "${GROUPS_NEEDED[@]}"; do
  if ! getent group "$g" >/dev/null; then say "ok: no group $g yet (its package is not installed): skipped"; continue; fi
  if [[ $members == *" $g "* ]]; then say "ok: $U is in group $g"; continue; fi
  act "add $U to group $g (camera access; reaches the running kernel at the next start of $U's user manager)" usermod -aG "$g" "$U"
done
