#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only

set -Eeuo pipefail

ROOT="${CHARIOX_SLICE_ROOT:-/opt/chariox-slice}"
PRIVATE_RUNTIME_ROOT="$ROOT/private"
if [[ -n "${CHARIOX_SLICE_PRIVATE_ROOT:-}" ]]; then
  PRIVATE_RUNTIME_ROOT="$CHARIOX_SLICE_PRIVATE_ROOT/runtime"
fi
KERNEL_HOME="${CHARIOX_HOME:-$HOME/.chariox}"
LOGS="$ROOT/logs"
if [[ -n "${CHARIOX_SLICE_PRIVATE_ROOT:-}" ]]; then
  LOGS="$CHARIOX_SLICE_PRIVATE_ROOT/runtime/logs"
fi
KERNEL_PORT="${CHARIOX_SLICE_KERNEL_PORT:-43119}"
MCP_PORT="${CHARIOX_SLICE_MCP_PORT:-43120}"
CODEX_PORT_RANGE="${CHARIOX_SLICE_CODEX_PORT_RANGE:-43260-43279}"
OPENCODE_PORT_RANGE="${CHARIOX_SLICE_OPENCODE_PORT_RANGE:-43150-43169}"
PROVIDER_BIND_HOST="${CHARIOX_SLICE_PROVIDER_BIND_HOST:-127.0.0.1}"
RELAY_PORT="${CHARIOX_SLICE_RELAY_PORT:-43130}"
RELAY_URL="${CHARIOX_SLICE_RELAY_URL:-ws://127.0.0.1:$RELAY_PORT}"
RELAY_TOKEN_FILE="${CHARIOX_SLICE_RELAY_TOKEN_FILE:-}"
if [[ -n "$RELAY_TOKEN_FILE" ]]; then
  [[ -f "$RELAY_TOKEN_FILE" ]] || { printf '[slice-runtime] relay token file is missing\n' >&2; exit 1; }
  RELAY_TOKEN="$(cat "$RELAY_TOKEN_FILE")"
else
  RELAY_TOKEN="${CHARIOX_SLICE_RELAY_TOKEN:-slice-local}"
fi
CLOUD_RELAY_CONFIG_JSON="${CHARIOX_SLICE_CLOUD_RELAY_CONFIG_JSON:-}"
CLOUD_RELAY_CONFIG_PATH="${CHARIOX_SLICE_CLOUD_RELAY_CONFIG_PATH:-}"
DAEMON_ALIAS="${CHARIOX_SLICE_DAEMON_ALIAS:-slice:linux}"
DAEMON_ID="${CHARIOX_SLICE_DAEMON_ID:-$DAEMON_ALIAS}"
MACHINE_ID="${CHARIOX_SLICE_MACHINE_ID:-slice:linux}"
MACHINE_ALIAS="${CHARIOX_SLICE_MACHINE_ALIAS:-linux}"
SLICE_ID="${CHARIOX_SLICE_ID:-}"
SLICE_OWNER_KERNEL_ID="${CHARIOX_SLICE_OWNER_KERNEL_ID:-}"
SLICE_OWNER_MACHINE_ID="${CHARIOX_SLICE_OWNER_MACHINE_ID:-}"
SLICE_OWNER_PUBLIC_KEY="${CHARIOX_SLICE_OWNER_PUBLIC_KEY:-}"
CAPABILITY_ISOLATION_ROOT="${CHARIOX_SLICE_CAPABILITY_ISOLATION_ROOT:-$KERNEL_HOME/managed-capabilities}"
BROWSER_DOWNLOAD_DIR="${CHARIOX_BROWSER_DOWNLOAD_DIR:-$HOME/Downloads}"
BROWSER_UPLOAD_ROOTS="${CHARIOX_BROWSER_UPLOAD_ROOTS:-/workspace:$BROWSER_DOWNLOAD_DIR}"
PROVIDER_HOME="${CHARIOX_MANAGED_PROVIDER_HOME:-$HOME/.chariox/provider-home}"
PROVIDER_ISOLATION_PROBE="${CHARIOX_MANAGED_PROVIDER_ISOLATION_PROBE:-0}"
mkdir -p "$LOGS"
mkdir -p "$CAPABILITY_ISOLATION_ROOT"
mkdir -p "$BROWSER_DOWNLOAD_DIR"
mkdir -p "$KERNEL_HOME" /tmp/chariox-slice-state
mkdir -p "$KERNEL_HOME/daemon"
install -d -m 0700 "$PROVIDER_HOME" "$PRIVATE_RUNTIME_ROOT"
# MP-08/MP-10/MP-11: download Cisco's binary at installation, outside the
# source kit/image. A warm restart verifies and reuses the kernel-owned cache.
if [[ "${CHARIOX_SLICE_DISPLAY_MODE:-}" == "headed" && -z "${CHARIOX_BROWSER_DISPLAY_OPENH264:-}" ]]; then
  CHARIOX_BROWSER_DISPLAY_OPENH264="$(python3 "$ROOT/install-display-codec.py" --root "$PRIVATE_RUNTIME_ROOT/display-codecs")"
  export CHARIOX_BROWSER_DISPLAY_OPENH264
fi
# A protected layout captures /home/slice, which must never hold provider state.
# Every managed run also binds the shared provider HOME, so default accounts kept
# there would be readable by runs that select another account. Keep them in the
# private root, which managed runs mask; only a run that selects the default
# account receives it, through its own account binding.
default_provider_env=()
if [[ -n "${CHARIOX_SLICE_PRIVATE_ROOT:-}" ]]; then
  DEFAULT_PROVIDER_ROOT="$CHARIOX_SLICE_PRIVATE_ROOT/provider-default"
  install -d -m 0700 "$DEFAULT_PROVIDER_ROOT" "$DEFAULT_PROVIDER_ROOT/codex" "$DEFAULT_PROVIDER_ROOT/claude" "$DEFAULT_PROVIDER_ROOT/antigravity"
  default_provider_env=(CODEX_HOME="$DEFAULT_PROVIDER_ROOT/codex" CLAUDE_CONFIG_DIR="$DEFAULT_PROVIDER_ROOT/claude" CHARIOX_ANTIGRAVITY_GEMINI_DIR="$DEFAULT_PROVIDER_ROOT/antigravity")
fi

case "$PROVIDER_ISOLATION_PROBE" in
  0|1) ;;
  *) printf '[slice-runtime] managed provider isolation probe flag must be 0 or 1\n' >&2; exit 1 ;;
esac

wait_for_screen_session() {
  local session="$1"
  local label="$2"
  local attempt
  for attempt in $(seq 1 20); do
    if screen -ls | grep -E "[.]${session}[[:space:]]" >/dev/null; then
      return 0
    fi
    sleep 0.25
  done
  printf '[slice-runtime] %s failed to stay running in screen session %s\n' "$label" "$session" >&2
  screen -ls >&2 || true
  return 1
}

if [[ ! -f "$KERNEL_HOME/config.toml" ]]; then
  cat >"$KERNEL_HOME/config.toml" <<EOF
[state]
path = "$KERNEL_HOME/daemon/kernel.db"

[credential_vault]
backend = "process_memory"
EOF
fi

screen -S chariox-slice-relay -X quit >/dev/null 2>&1 || true
screen -S chariox-slice-kernel -X quit >/dev/null 2>&1 || true
screen -S chariox-slice-provider-bridge -X quit >/dev/null 2>&1 || true
# A restored container can retain the provider bridge briefly after its screen
# socket has already become stale. Kill only that orphan before rebinding the
# published provider ranges so the first restart is as reliable as a retry.
python3 "$ROOT/runtime-process-owner.py" stop --record "$PRIVATE_RUNTIME_ROOT/bridge-owner.json"
python3 "$ROOT/runtime-process-owner.py" stop --record "$PRIVATE_RUNTIME_ROOT/kernel-owner.json"

if [[ -z "$CLOUD_RELAY_CONFIG_JSON" && -n "$CLOUD_RELAY_CONFIG_PATH" && -f "$CLOUD_RELAY_CONFIG_PATH" ]]; then
  CLOUD_RELAY_CONFIG_JSON="$(cat "$CLOUD_RELAY_CONFIG_PATH")"
fi

if [[ -n "$CLOUD_RELAY_CONFIG_JSON" ]]; then
  printf '%s' "$CLOUD_RELAY_CONFIG_JSON" >"$KERNEL_HOME/daemon/config.json"
  chmod 600 "$KERNEL_HOME/daemon/config.json"
fi

PROVIDER_BRIDGE_READY_FILE="/tmp/chariox-slice-provider-bridge-ready.json"
PROVIDER_BRIDGE_LOG="$LOGS/provider-port-bridge.log"
rm -f "$PROVIDER_BRIDGE_READY_FILE"
: >"$PROVIDER_BRIDGE_LOG"
screen -L -Logfile "$PROVIDER_BRIDGE_LOG" -dmS chariox-slice-provider-bridge env \
  CHARIOX_SLICE_PROVIDER_BRIDGE_PORT_RANGES="$CODEX_PORT_RANGE,$OPENCODE_PORT_RANGE" \
  CHARIOX_SLICE_PROVIDER_BRIDGE_READY_FILE="$PROVIDER_BRIDGE_READY_FILE" \
  python3 "$ROOT/runtime-process-owner.py" run --record "$PRIVATE_RUNTIME_ROOT/bridge-owner.json" -- node "$ROOT/provider-port-bridge.mjs"
# screen -dmS returns before its session is listed, so an unlisted session is not yet an exited bridge.
if ! wait_for_screen_session chariox-slice-provider-bridge "provider bridge"; then
  cat "$PROVIDER_BRIDGE_LOG" >&2 || true
  exit 1
fi
for attempt in $(seq 1 40); do
  if [[ -s "$PROVIDER_BRIDGE_READY_FILE" ]]; then
    break
  fi
  if ! screen -ls | grep -E '[.]chariox-slice-provider-bridge[[:space:]]' >/dev/null; then
    printf '[slice-runtime] provider bridge exited before becoming ready\n' >&2
    cat "$PROVIDER_BRIDGE_LOG" >&2 || true
    exit 1
  fi
  sleep 0.25
done
if [[ ! -s "$PROVIDER_BRIDGE_READY_FILE" ]]; then
  printf '[slice-runtime] provider bridge did not become ready\n' >&2
  cat "$PROVIDER_BRIDGE_LOG" >&2 || true
  exit 1
fi

if [[ -z "${CHARIOX_SLICE_RELAY_URL:-}" ]]; then
  (
    # screen retains its launch arguments; credentials belong in inherited env.
    export CHARIOX_RELAY_TOKEN="$RELAY_TOKEN"
    screen -dmS chariox-slice-relay env CHARIOX_RELAY_HOST=0.0.0.0 CHARIOX_RELAY_PORT="$RELAY_PORT" "$ROOT/bin/chariox-relay"
  )
  sleep 1
  wait_for_screen_session chariox-slice-relay relay
fi

KERNEL_LOCAL_AUTH_FILE="$PRIVATE_RUNTIME_ROOT/kernel-local-auth.token"
umask 077

wait_for_kernel_auth_consumption() {
  local attempt
  for attempt in $(seq 1 60); do
    [[ -e "$KERNEL_LOCAL_AUTH_FILE" ]] || return 0
    if ! screen -ls | grep -E '[.]chariox-slice-kernel[[:space:]]' >/dev/null; then
      printf '[slice-runtime] kernel exited before consuming local auth token\n' >&2
      return 1
    fi
    sleep 0.25
  done
  printf '[slice-runtime] kernel did not consume local auth token\n' >&2
  return 1
}

# Start the slice kernel with a fresh single-use local auth token. Extra
# arguments are environment assignments for this kernel only.
start_slice_kernel() {
  dd if=/dev/urandom bs=48 count=1 status=none | base64 | tr -d '\n' >"$KERNEL_LOCAL_AUTH_FILE"
  chmod 600 "$KERNEL_LOCAL_AUTH_FILE"
  KERNEL_LOCAL_AUTH_TOKEN="$(cat "$KERNEL_LOCAL_AUTH_FILE")"
  : >"$LOGS/kernel.log"
  chmod 600 "$LOGS/kernel.log"
  (
    if [[ -z "$CLOUD_RELAY_CONFIG_JSON" ]]; then
      export CHARIOX_RELAY_URL="$RELAY_URL" CHARIOX_RELAY_TOKEN="$RELAY_TOKEN"
    fi
    screen -L -Logfile "$LOGS/kernel.log" -dmS chariox-slice-kernel env \
      SHELL=/bin/bash \
      "${default_provider_env[@]}" \
      CHARIOX_KERNEL_PORT="$KERNEL_PORT" \
      CHARIOX_MCP_PORT="$MCP_PORT" \
      CHARIOX_CODEX_PORT_RANGE="$CODEX_PORT_RANGE" \
      CHARIOX_CODEX_BIND_HOST="$PROVIDER_BIND_HOST" \
      CHARIOX_OPENCODE_PORT_RANGE="$OPENCODE_PORT_RANGE" \
      CHARIOX_OPENCODE_BIND_HOST="$PROVIDER_BIND_HOST" \
      CHARIOX_DAEMON_ID="$DAEMON_ID" \
      CHARIOX_DAEMON_ALIAS="$DAEMON_ALIAS" \
      CHARIOX_MACHINE_ID="$MACHINE_ID" \
      CHARIOX_MACHINE_ALIAS="$MACHINE_ALIAS" \
      CHARIOX_SLICE_ID="$SLICE_ID" \
      CHARIOX_SLICE_OWNER_KERNEL_ID="$SLICE_OWNER_KERNEL_ID" \
      CHARIOX_SLICE_OWNER_MACHINE_ID="$SLICE_OWNER_MACHINE_ID" \
      CHARIOX_MANAGED_SLICE_RELAY_OWNER_PUBLIC_KEY="$SLICE_OWNER_PUBLIC_KEY" \
      CHARIOX_CAPABILITY_ISOLATION_ROOT="$CAPABILITY_ISOLATION_ROOT" \
      CHARIOX_BROWSER_CONTROLLER_SCRIPT="$ROOT/browser-controller.mjs" \
      CHARIOX_BROWSER_IMPORT_MODULE="$ROOT/browser-session-import/production-destination.mjs" \
      CHARIOX_BROWSER_DOWNLOAD_DIR="$BROWSER_DOWNLOAD_DIR" \
      CHARIOX_BROWSER_UPLOAD_ROOTS="$BROWSER_UPLOAD_ROOTS" \
      CHARIOX_MANAGED_PROVIDER_ISOLATION=1 \
      CHARIOX_MANAGED_PROVIDER_HOME="$PROVIDER_HOME" \
      CHARIOX_MANAGED_PROVIDER_BWRAP="/usr/local/libexec/chariox/managed-provider-bwrap" \
      CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE="$KERNEL_LOCAL_AUTH_FILE" \
      CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT=1 \
      CHARIOX_OS_NAME="Linux slice" \
      CHARIOX_ACCEPT_REMOTE_LEASES=1 \
      "$@" \
      python3 "$ROOT/runtime-process-owner.py" run --record "$PRIVATE_RUNTIME_ROOT/kernel-owner.json" -- "$ROOT/bin/chariox-kernel"
  )
  sleep 1
  wait_for_screen_session chariox-slice-kernel kernel
  wait_for_kernel_auth_consumption
}

provider_probe_result="/workspace/.chariox-managed-isolation-probe.result"
if [[ "$PROVIDER_ISOLATION_PROBE" == "1" ]]; then
  real_codex="$(command -v codex)"
  [[ -x "$real_codex" ]] || { printf '[slice-runtime] real Codex executable is unavailable\n' >&2; exit 1; }
  # The probe kernel runs Codex through the probe wrapper; it must not become
  # the long-lived slice kernel, or every real Codex launch would hit the probe.
  start_slice_kernel \
    CHARIOX_ACCEPT_REMOTE_LEASES=0 \
    CHARIOX_CODEX_BIN="$ROOT/managed-provider-isolation-probe-wrapper.sh" \
    CHARIOX_MANAGED_ISOLATION_REAL_PROVIDER="$real_codex" \
    CHARIOX_MANAGED_ISOLATION_PROBE_WORKSPACE="/workspace" \
    CHARIOX_MANAGED_ISOLATION_PROBE_RESULT="$provider_probe_result"
  provider_probe_log="$LOGS/managed-provider-isolation-probe.log"
  if ! CHARIOX_KERNEL_URL="ws://127.0.0.1:$KERNEL_PORT" \
    CHARIOX_KERNEL_LOCAL_AUTH_TOKEN="$KERNEL_LOCAL_AUTH_TOKEN" \
    CHARIOX_PROBE_PACKAGE_JSON="/opt/chariox-toolchain/package.json" \
    node "$ROOT/managed-provider-isolation-probe.mjs" >"$provider_probe_log" 2>&1; then
    printf '[slice-runtime] managed provider isolation probe failed\n' >&2
    cat "$provider_probe_log" >&2
    screen -S chariox-slice-kernel -X quit >/dev/null 2>&1 || true
    unset KERNEL_LOCAL_AUTH_TOKEN
    exit 1
  fi
  cat "$provider_probe_log"
  # Stop the probe kernel and any Codex app-server it launched before the real start.
  python3 "$ROOT/runtime-process-owner.py" stop --record "$PRIVATE_RUNTIME_ROOT/kernel-owner.json"
  screen -S chariox-slice-kernel -X quit >/dev/null 2>&1 || true
  screen -wipe >/dev/null 2>&1 || true
fi
start_slice_kernel
unset KERNEL_LOCAL_AUTH_TOKEN
screen -ls | sed -n '/chariox-slice-/p'
