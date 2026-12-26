#!/bin/bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Stop this installation's kernel and remove only unchanged release files.
set -euo pipefail
umask 022
PATH=/usr/bin:/bin:/usr/sbin:/sbin
export PATH

# Empty in the package. Tests render this script with a fake root under which
# every host path, including the launchctl and pkgutil it drives, resolves.
R='@@ROOT@@'
LABEL=dev.chariox.kernel
SUPPORT="$R/Library/Application Support/Chariox"
PACKAGE="$R/usr/local/libexec/chariox"
MANIFEST="$PACKAGE/bin.sha256"
CONTEXT="$R/usr/local/share/chariox/slice-build-context"
CONTEXT_MANIFEST="$PACKAGE/slice-build-context.sha256"
ENROLLMENT_DIR="$SUPPORT/AppRuntime"
AGENT="$R/Library/LaunchAgents/$LABEL.plist"
KERNEL="$R/usr/local/bin/chariox-kernel"
LAUNCHCTL="$R/bin/launchctl"
PKGUTIL="$R/usr/sbin/pkgutil"
ADMISSION_LABEL=dev.chariox.docker-admission-locks
ADMISSION_DAEMON="$R/Library/LaunchDaemons/$ADMISSION_LABEL.plist"

say() { printf '[chariox-uninstall] %s\n' "$*"; }
die() { printf '[chariox-uninstall] error: %s\n' "$*" >&2; exit 1; }
dry_run=0
case "$#:${1:-}" in
  0:) ;;
  1:--dry-run) dry_run=1 ;;
  *) echo "usage: sudo '$0' [--dry-run]" >&2; exit 2 ;;
esac
# act DESCRIPTION COMMAND...: print a change, then make it unless --dry-run.
act() {
  local what=$1; shift
  if [ "$dry_run" = 1 ]; then say "would $what"; return 0; fi
  say "$what"
  "$@" || die "failed to $what"
}
# Removes an emptied directory; one with entries this script does not own stays.
prune() {
  [ -d "$1" ] || return 0
  if [ -n "$(ls -A -- "$1")" ] && [ "$dry_run" = 0 ]; then say "kept $1: it is not empty"; return 0; fi
  act "remove $1" rmdir -- "$1"
}
# Root runs the runtime installer: only while root owns it and every directory
# above it, and no one else can write any of them.
trusted() {
  local path=$1
  while :; do
    [ "$(stat -f %u "$path")" = 0 ] || return 1
    case "$(stat -f %Sp "$path")" in ?????w????|????????w?) return 1 ;; esac
    [ "$path" != / ] || return 0
    path=$(dirname "$path")
  done
}
# Chariox kernels and App workers of any user, by executable path.
running() {
  ps -axo pid=,comm= | while read -r pid comm; do
    case "$comm" in "$KERNEL") printf '%s ' "$pid" ;; esac
  done
}
if [ -z "$R" ]; then
  [ "$(id -u)" = 0 ] || die "run it with sudo"
  [ ! -e "$CONTEXT" ] || trusted "$CONTEXT" || die "$CONTEXT or a directory above it is not root's alone"
fi

# 1. Kernels. A loginwindow runs as each logged-in user.
for uid in $(ps -axo uid=,comm= | awk '$1 != 0 && $2 ~ /\/loginwindow$/ {print $1}' | sort -u); do
  if "$LAUNCHCTL" print "gui/$uid/$LABEL" >/dev/null 2>&1; then
    act "stop the kernel of uid $uid" "$LAUNCHCTL" bootout "gui/$uid/$LABEL"
  fi
done
# App workers run in their own sessions and may outlive their kernel briefly.
for _ in 1 2 3 4 5 6 7 8 9 10; do
  pids=$(running)
  [ -n "$pids" ] && [ "$dry_run" = 0 ] || break
  sleep 1
done
if [ -n "$pids" ]; then
  [ "$dry_run" = 1 ] || die "Chariox processes still run (pids $pids); quit them or log their users out, then rerun"
  say "would refuse: Chariox processes still run (pids $pids)"
fi
[ ! -e "$AGENT" ] || act "remove $AGENT" rm -f -- "$AGENT"


# 3. Binaries, built-in Apps and the slice build context.
if [ -f "$MANIFEST" ]; then
  while read -r sum path; do
    case "$path" in /usr/local/bin/chariox*|/usr/local/share/chariox/apps/*|/usr/local/share/chariox/agent-trigger-gateway/*) ;; *) die "unexpected entry in $MANIFEST: $path" ;; esac
    file="$R$path"
    [ -f "$file" ] && [ ! -L "$file" ] || continue
    now=$(shasum -a 256 "$file")
    if [ "${now%% *}" = "$sum" ]; then
      act "remove $path" rm -f -- "$file"
    else
      say "kept $path: it changed after the package installed it"
    fi
  done < "$MANIFEST"
fi
# The slice build context: one shasum run checks every file of its manifest.
if [ -f "$CONTEXT_MANIFEST" ]; then
  bad=$(grep -v -m 1 -E '^[0-9a-f]{64}  /usr/local/share/chariox/slice-build-context(/\.?[A-Za-z0-9_+-][A-Za-z0-9._+-]*)+$' "$CONTEXT_MANIFEST" || true)
  [ -z "$bad" ] || die "unexpected entry in $CONTEXT_MANIFEST: $bad"
  unchanged=()
  while IFS= read -r line; do
    case "$line" in
      *': OK') unchanged+=("${line%: OK}") ;;
      *': FAILED') say "kept ${line%: FAILED}: it changed after the package installed it" ;;
    esac
  done < <(sed "s|  /|  $R/|" "$CONTEXT_MANIFEST" | shasum -a 256 -c - 2>/dev/null || true)
  [ "${#unchanged[@]}" = 0 ] \
    || act "remove the ${#unchanged[@]} unchanged files of $CONTEXT" rm -f -- "${unchanged[@]}"
fi
if [ -d "$CONTEXT" ]; then
  act "remove the emptied directories of $CONTEXT" find "$CONTEXT" -type d -empty -delete
  [ ! -d "$CONTEXT" ] || [ "$dry_run" = 1 ] || say "kept $CONTEXT: it is not empty"
fi
if [ -d "$R/usr/local/share/chariox/agent-trigger-gateway" ]; then
  act "remove the emptied directories of $R/usr/local/share/chariox/agent-trigger-gateway" find "$R/usr/local/share/chariox/agent-trigger-gateway" -type d -empty -delete
  [ ! -d "$R/usr/local/share/chariox/agent-trigger-gateway" ] || [ "$dry_run" = 1 ] || say "kept $R/usr/local/share/chariox/agent-trigger-gateway: it is not empty"
fi
prune "$R/usr/local/share/chariox/apps"
prune "$R/usr/local/share/chariox"

# 4. The package itself. Keep /tmp admission lock inodes: another installation
# or developer kernel can still hold them, and reboot clears them.
if [ -e "$ADMISSION_DAEMON" ]; then
  if "$LAUNCHCTL" print "system/$ADMISSION_LABEL" >/dev/null 2>&1; then
    act "stop the Docker admission boot daemon" "$LAUNCHCTL" bootout "system/$ADMISSION_LABEL"
  fi
  act "remove $ADMISSION_DAEMON" rm -f -- "$ADMISSION_DAEMON"
fi
for file in "$PACKAGE/provision-docker-admission-locks.py" "$PACKAGE/start-kernel.sh" "$PACKAGE/LICENSE" "$PACKAGE/THIRD_PARTY_LICENSES.md" "$MANIFEST" "$CONTEXT_MANIFEST" "$PACKAGE/uninstall.sh"; do
  [ ! -e "$file" ] || act "remove $file" rm -f -- "$file"
done
[ ! -d "$PACKAGE/staging" ] || act "remove $PACKAGE/staging" rm -rf -- "$PACKAGE/staging"
prune "$PACKAGE"
prune "$SUPPORT"
if "$PKGUTIL" --pkg-info dev.chariox.pkg >/dev/null 2>&1; then
  act "forget the package receipt dev.chariox.pkg" "$PKGUTIL" --forget dev.chariox.pkg
fi
say "done; each user's ~/.chariox is kept"
