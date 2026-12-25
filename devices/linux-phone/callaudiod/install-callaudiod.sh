#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Install, check, or roll back the patched callaudiod binary via D-Bus service override.
#
# Never modifies Debian-owned /usr/bin/callaudiod or /usr/share/dbus-1/services/.
# Places the patched binary in /usr/local/libexec/chariox/callaudiod and a D-Bus
# activation override in /usr/local/share/dbus-1/services/org.mobian_project.CallAudio.service.
#
# Usage:
#   install-callaudiod.sh install [--root DIR] [--user USER] [--no-restart]
#   install-callaudiod.sh undo    [--root DIR] [--user USER] [--no-restart]
#   install-callaudiod.sh check   [--root DIR] [--user USER]
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

cmd="${1:-}"
shift || true
case "$cmd" in
  install|undo|check) ;;
  *) echo "usage: install-callaudiod.sh install|undo|check [--root DIR] [--user USER] [--no-restart]" >&2; exit 2 ;;
esac

ROOT=""
TARGET_USER="${CALLAUDIOD_USER:-mobian}"
NO_RESTART=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --root) ROOT=${2:?--root needs a directory}; shift 2 ;;
    --user) TARGET_USER=${2:?--user needs a username}; shift 2 ;;
    --no-restart) NO_RESTART=1; shift ;;
    *) echo "install-callaudiod: unknown argument: $1" >&2; exit 2 ;;
  esac
done

BIN_DEST="${ROOT}/usr/local/libexec/chariox/callaudiod"
SVC_DEST="${ROOT}/usr/local/share/dbus-1/services/org.mobian_project.CallAudio.service"
STATE_DIR="${ROOT}/var/lib/chariox-callaudiod"
KIT_DIR="${STATE_DIR}/kit"

run_as_session() {
  local uid=""
  uid=$(id -u "$TARGET_USER" 2>/dev/null || true)
  if [[ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]]; then
    if [[ -n "$uid" && "$(id -u)" -eq "$uid" ]]; then
      "$@"
      return $?
    fi
  fi
  [[ -n "$uid" ]] || return 1
  local bus="/run/user/${uid}/bus"
  [[ -S "$bus" ]] || return 1
  if [[ "$(id -u)" -eq "$uid" ]]; then
    DBUS_SESSION_BUS_ADDRESS="unix:path=${bus}" XDG_RUNTIME_DIR="/run/user/${uid}" "$@"
  else
    runuser -u "$TARGET_USER" -- env DBUS_SESSION_BUS_ADDRESS="unix:path=${bus}" XDG_RUNTIME_DIR="/run/user/${uid}" "$@"
  fi
}

active_call_present() {
  if ! command -v mmcli >/dev/null 2>&1; then
    return 1
  fi
  local out
  out=$(mmcli -m any --voice-list-calls 2>/dev/null || true)
  echo "$out" | grep -qE '\((ringing-in|ringing-out|dialing|active|held|waiting)\)'
}

query_dbus_callaudiod_pid() {
  local raw=""
  if command -v busctl >/dev/null 2>&1; then
    raw=$(run_as_session busctl --user --timeout=3 call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetConnectionUnixProcessID s org.mobian_project.CallAudio 2>/dev/null || true)
    if [[ "$raw" =~ ^u[[:space:]]+([0-9]+)$ ]]; then
      echo "${BASH_REMATCH[1]}"
      return 0
    fi
  fi
  if command -v gdbus >/dev/null 2>&1; then
    raw=$(run_as_session gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetConnectionUnixProcessID org.mobian_project.CallAudio 2>/dev/null || true)
    if [[ "$raw" =~ uint32[[:space:]]+([0-9]+) ]]; then
      echo "${BASH_REMATCH[1]}"
      return 0
    fi
  fi
  return 1
}

reload_session_dbus() {
  if command -v busctl >/dev/null 2>&1; then
    run_as_session busctl --user --timeout=3 call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ReloadConfig >/dev/null 2>&1 && return 0 || true
  fi
  if command -v gdbus >/dev/null 2>&1; then
    run_as_session gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.ReloadConfig >/dev/null 2>&1 && return 0 || true
  fi
  return 0
}

stop_verified_callaudiod_pid() {
  local pid="$1"
  [[ "$pid" =~ ^[0-9]+$ ]] && (( pid > 1 )) && (( pid != $$ )) || return 1
  local comm=""
  comm=$(cat "/proc/${pid}/comm" 2>/dev/null || true)
  [[ "$comm" == "callaudiod" ]] || return 1
  kill -TERM "$pid" 2>/dev/null || true
  local i
  for i in 1 2 3 4 5 6 7 8 9 10; do
    [[ -r "/proc/${pid}/comm" ]] || return 0
    sleep 0.05
  done
  comm=$(cat "/proc/${pid}/comm" 2>/dev/null || true)
  if [[ "$comm" == "callaudiod" ]]; then
    kill -KILL "$pid" 2>/dev/null || true
  fi
  return 0
}

maybe_reactivate_callaudiod() {
  if (( NO_RESTART )) || [[ -n "$ROOT" ]]; then
    echo "install-callaudiod: skipped live reactivation (--no-restart or --root set)"
    return 0
  fi
  reload_session_dbus
  if active_call_present; then
    echo "install-callaudiod: call is active; leaving running callaudiod untouched until next idle activation" >&2
    return 0
  fi
  local pid=""
  pid=$(query_dbus_callaudiod_pid || true)
  if [[ -n "$pid" ]]; then
    stop_verified_callaudiod_pid "$pid" || true
  fi
  if command -v busctl >/dev/null 2>&1; then
    run_as_session busctl --user --timeout=5 get-property org.mobian_project.CallAudio /org/mobian_project/CallAudio org.mobian_project.CallAudio AudioMode >/dev/null 2>&1 || true
  elif command -v gdbus >/dev/null 2>&1; then
    run_as_session gdbus call --session --dest org.mobian_project.CallAudio --object-path /org/mobian_project/CallAudio --method org.freedesktop.DBus.Properties.Get org.mobian_project.CallAudio AudioMode >/dev/null 2>&1 || true
  fi
}

do_install() {
  [[ -x "$script_dir/callaudiod" ]] || { echo "install-callaudiod: missing $script_dir/callaudiod" >&2; exit 1; }
  [[ -f "$script_dir/SHA256SUMS" ]] || { echo "install-callaudiod: missing $script_dir/SHA256SUMS" >&2; exit 1; }
  (cd "$script_dir" && sha256sum -c SHA256SUMS >/dev/null)

  mkdir -p "$(dirname "$BIN_DEST")" "$(dirname "$SVC_DEST")" "$KIT_DIR"
  install -m 0755 "$script_dir/callaudiod" "${BIN_DEST}.new"
  mv -f "${BIN_DEST}.new" "$BIN_DEST"

  cat > "${SVC_DEST}.new" <<'EOF'
[D-BUS Service]
Name=org.mobian_project.CallAudio
Exec=/usr/local/libexec/chariox/callaudiod
EOF
  chmod 0644 "${SVC_DEST}.new"
  mv -f "${SVC_DEST}.new" "$SVC_DEST"

  install -m 0755 "$script_dir/install-callaudiod.sh" "$KIT_DIR/install-callaudiod.sh"
  install -m 0644 "$script_dir/SHA256SUMS" "$KIT_DIR/SHA256SUMS"
  [[ -f "$script_dir/MANIFEST" ]] && install -m 0644 "$script_dir/MANIFEST" "$KIT_DIR/MANIFEST"
  [[ -f "$script_dir/COPYING" ]] && install -m 0644 "$script_dir/COPYING" "$KIT_DIR/COPYING"
  sync

  maybe_reactivate_callaudiod
  echo "install-callaudiod: installed $BIN_DEST and $SVC_DEST"
}

do_undo() {
  rm -f "$SVC_DEST" "$BIN_DEST"
  sync
  maybe_reactivate_callaudiod
  echo "install-callaudiod: removed override; distribution /usr/bin/callaudiod is active again"
}

do_check() {
  local ok=0
  if [[ -x "$BIN_DEST" ]]; then
    echo "binary=$BIN_DEST sha256=$(sha256sum "$BIN_DEST" | awk '{print $1}')"
  else
    echo "binary=absent ($BIN_DEST)"
    ok=1
  fi
  if [[ -f "$SVC_DEST" ]] && grep -qx 'Exec=/usr/local/libexec/chariox/callaudiod' "$SVC_DEST"; then
    echo "service=$SVC_DEST (ok)"
  else
    echo "service=absent-or-mismatch ($SVC_DEST)"
    ok=1
  fi
  if [[ -f "$KIT_DIR/SHA256SUMS" && -x "$BIN_DEST" ]]; then
    local expected got
    expected=$(awk '{print $1}' "$KIT_DIR/SHA256SUMS")
    got=$(sha256sum "$BIN_DEST" | awk '{print $1}')
    if [[ "$expected" == "$got" ]]; then
      echo "checksum=match"
    else
      echo "checksum=mismatch expected=$expected got=$got"
      ok=1
    fi
  fi
  if [[ -z "$ROOT" ]]; then
    local pid="" exe=""
    pid=$(query_dbus_callaudiod_pid || true)
    if [[ -n "$pid" ]]; then
      exe=$(readlink -f "/proc/${pid}/exe" 2>/dev/null || echo unreadable)
      echo "running_pid=$pid running_exe=$exe"
    else
      echo "running_pid=none"
    fi
  fi
  return "$ok"
}

case "$cmd" in
  install) do_install ;;
  undo) do_undo ;;
  check) do_check ;;
esac
