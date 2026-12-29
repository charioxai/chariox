#!/bin/bash -p
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only

set -Eeuo pipefail

# MP-08/MP-11: image production and slice execution use one configured engine.
# bash -p ignores inherited shell startup/functions before this script runs.
for slice_override in BUILDX_BUILDER BUILDX_HOST BUILDKIT_HOST BASH_ENV ENV CDPATH GLOBIGNORE; do
  if [[ -n "${!slice_override+x}" ]]; then
    printf '[slice-linux] slice engine ignores caller override %s\n' "$slice_override" >&2
    unset "$slice_override"
  fi
done
export -n SHELLOPTS BASHOPTS
if [[ -n "${CHARIOX_SLICE_MANAGED_DOCKER_HOST:-}" ]]; then
  export DOCKER_HOST="$CHARIOX_SLICE_MANAGED_DOCKER_HOST"
fi
if [[ -n "${DOCKER_HOST:-}" ]]; then
  if [[ -n "${DOCKER_CONTEXT+x}" ]]; then
    printf '[slice-linux] slice engine ignores caller override DOCKER_CONTEXT\n' >&2
    unset DOCKER_CONTEXT
  fi
fi

unset IFS
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd -P)"

# The Path-1 extension helper supplies only its pinned local socket. Caller
# Docker config and credential helpers remain available after it drops UID.
docker() {
  # Interactive terminals retain their inherited TTY and user-controlled wait.
  if [[ "$1" == exec && " $* " == *" -it "* ]]; then
    if [[ -n "${CHARIOX_SLICE_MANAGED_DOCKER_HOST:-}" ]]; then
      command /usr/bin/docker --host "$CHARIOX_SLICE_MANAGED_DOCKER_HOST" "$@"
    else
      command docker "$@"
    fi
    return
  fi
  # Raw noninteractive Docker calls are control operations; builds opt in below.
  run_with_timeout 30 docker "$@"
}

hash_stdin() {
  if command -v sha256sum >/dev/null 2>&1; then
    run_with_timeout 20 sha256sum | awk '{ print $1 }'
    return
  fi
  run_with_timeout 20 shasum -a 256 | awk '{ print $1 }'
}

runtime_source_revision() {
  if [[ -n "${CHARIOX_SLICE_LOCAL_DEV_OWNER_UID:-}" ]]; then
    [[ "$CHARIOX_SLICE_LOCAL_DEV_OWNER_UID" =~ ^[0-9]+$ \
      && "${CHARIOX_SLICE_LOCAL_DEV_RUNTIME_REVISION:-}" =~ ^(sha256:)?[a-f0-9]{64}$ ]] || {
      echo "local DEV worker runtime revision pin is unavailable" >&2
      return 1
    }
    printf '%s\n' "$CHARIOX_SLICE_LOCAL_DEV_RUNTIME_REVISION"
    return
  fi
  if [[ "${CHARIOX_SLICE_BUILD_CONTEXT_DIGEST:-}" =~ ^sha256:[a-f0-9]{64}$ ]]; then
    printf '%s\n' "$CHARIOX_SLICE_BUILD_CONTEXT_DIGEST"
    return
  fi
  (
    cd "$REPO_ROOT"
    local roots=() root
    while IFS= read -r root || [[ -n "$root" ]]; do
      if [[ -n "$root" ]]; then
        roots+=("$root")
      fi
    done < "$SCRIPT_DIR/runtime-source-roots.txt"
    if [[ "${#roots[@]}" -eq 0 ]]; then
      echo "runtime-source-roots.txt lists no runtime source roots" >&2
      exit 1
    fi
    local git_status=0
    # A repository above this directory, such as a home folder kept in Git, says nothing about these files.
    export GIT_CEILING_DIRECTORIES="${REPO_ROOT%/*}"
    if run_with_timeout 20 git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
      run_with_timeout 20 git ls-files --cached --others --exclude-standard "${roots[@]}" \
        | awk '$0 == "apps/kernel/slice-linux-docker/prebuilt/.gitkeep" || $0 !~ /^apps\/kernel\/slice-linux-docker\/prebuilt\//'
    else
      git_status=$?
      [[ "$git_status" != 124 ]] || fail "Git source identity probe timed out"
      run_with_timeout 20 find \
        "${roots[@]}" \
        -type f \
        ! -path '*/target/*' \
        ! -path '*/node_modules/*' \
        ! \( -path 'apps/kernel/slice-linux-docker/prebuilt/*' ! -path 'apps/kernel/slice-linux-docker/prebuilt/.gitkeep' \) \
        | LC_ALL=C sort
    fi
  ) | PYTHONDONTWRITEBYTECODE=1 python3 "$SCRIPT_DIR/slice-command-guard.py" digest-paths "$REPO_ROOT"
}

DRILL_LABELS=()
if [[ -n "${CHARIOX_SLICE_DRILL_RUN:-}" ]]; then
  if [[ ! "$CHARIOX_SLICE_DRILL_RUN" =~ ^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,179}$ \
    || ! "${CHARIOX_SLICE_DRILL_HARNESS:-}" =~ ^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,179}$ \
    || ! "${CHARIOX_SLICE_DRILL_STARTED:-}" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{1,3})?Z$ \
    || ! "${CHARIOX_SLICE_DRILL_PROCESS:-}" =~ ^([a-f0-9-]{36}/[0-9]+/[1-9][0-9]*/[0-9]+)?$ ]]; then
    printf '[slice-linux] invalid drill ownership labels\n' >&2
    exit 1
  fi
  DRILL_LABELS=(
    --label "io.chariox.drill.run=$CHARIOX_SLICE_DRILL_RUN"
    --label "io.chariox.drill.started=$CHARIOX_SLICE_DRILL_STARTED"
    --label "io.chariox.drill.harness=$CHARIOX_SLICE_DRILL_HARNESS"
  )
  if [[ -n "${CHARIOX_SLICE_DRILL_PROCESS:-}" ]]; then
    DRILL_LABELS+=(--label "io.chariox.drill.process=$CHARIOX_SLICE_DRILL_PROCESS")
  fi
fi

SLICE_NAME="${CHARIOX_SLICE_NAME:-chariox-slice-linux}"
SLICE_HOSTNAME="${CHARIOX_SLICE_HOSTNAME:-$SLICE_NAME}"
SLICE_ID="${CHARIOX_SLICE_ID:-slice-linux}"
SLICE_OWNER_KERNEL_ID="${CHARIOX_SLICE_OWNER_KERNEL_ID:-}"
SLICE_OWNER_MACHINE_ID="${CHARIOX_SLICE_OWNER_MACHINE_ID:-}"
SLICE_OWNER_PUBLIC_KEY="${CHARIOX_SLICE_OWNER_PUBLIC_KEY:-}"
SLICE_IMAGE="${CHARIOX_SLICE_DOCKER_IMAGE:-chariox-slice-linux:0.1.0}"
SLICE_BASE_IMAGE="${CHARIOX_SLICE_BASE_IMAGE:-chariox-slice-linux:0.1.0}"
SLICE_BUILD_IMAGE="${CHARIOX_SLICE_BUILD_IMAGE:-auto}"
SLICE_EXPLICIT_SOURCE_BUILD=0
SLICE_RUNTIME_BUILD_PROFILE="${CHARIOX_SLICE_RUNTIME_BUILD_PROFILE:-release}"
SLICE_CARGO_PROFILE_RELEASE_OPT_LEVEL="${CHARIOX_SLICE_CARGO_PROFILE_RELEASE_OPT_LEVEL:-3}"
SLICE_EXTENSION_DOCKERFILE="${CHARIOX_SLICE_EXTENSION_DOCKERFILE:-}"
SLICE_EXTENSION_BUILD_CONTEXT="${CHARIOX_SLICE_EXTENSION_BUILD_CONTEXT:-}"
SLICE_DOCKER_MEMORY="${CHARIOX_SLICE_DOCKER_MEMORY:-}"
SLICE_DOCKER_CPUS="${CHARIOX_SLICE_DOCKER_CPUS:-}"
SLICE_DISK_LAYER_MB="${CHARIOX_SLICE_DISK_LAYER_MB:-}"
SLICE_DISK_HOME_MB="${CHARIOX_SLICE_DISK_HOME_MB:-}"
SLICE_DOCKER_PIDS_LIMIT="${CHARIOX_SLICE_DOCKER_PIDS_LIMIT:-1024}"
SLICE_DOCKER_NOFILE_LIMIT="${CHARIOX_SLICE_DOCKER_NOFILE_LIMIT:-8192}"
SLICE_HOME_VOLUME="${CHARIOX_SLICE_HOME_VOLUME:-${SLICE_NAME}-home}"
SLICE_SAVED_HOME_ARCHIVE="${CHARIOX_SLICE_SAVED_HOME_ARCHIVE:-}"
SLICE_SAVED_HOME_ARCHIVE_DIR="${CHARIOX_SLICE_BROKER_SAVED_HOME_ARCHIVE_DIR:-}"
SLICE_WORKSPACE="${CHARIOX_SLICE_WORKSPACE:-$REPO_ROOT}"
SLICE_WORKSPACE_SOURCE="${CHARIOX_SLICE_WORKSPACE_SOURCE:-$SLICE_WORKSPACE}"
if [[ "${CHARIOX_SLICE_OWNED_WORKSPACE:-0}" == "1" ]]; then
  # The broker sets this when a slice has no host/development workspace (always
  # for the trusted local broker): it gets an owned Docker volume, never the
  # source context.
  [[ -z "${CHARIOX_SLICE_WORKSPACE:-}" && -z "${CHARIOX_SLICE_WORKSPACE_SOURCE:-}" ]] || fail "owned workspace authority mismatch"
  SLICE_WORKSPACE="/workspace"
  SLICE_WORKSPACE_SOURCE="${SLICE_NAME}-workspace"
fi
SLICE_WORKSPACE_OWNER="${CHARIOX_SLICE_LOCAL_DEV_OWNER_UID:-managed}"
SLICE_DEVELOPMENT_MOUNT_COUNT="${CHARIOX_SLICE_DEVELOPMENT_MOUNT_COUNT:-0}"
SLICE_WORKSPACE_MOUNT_MODE="${CHARIOX_SLICE_WORKSPACE_MOUNT_MODE:-rw}"
SLICE_ALLOW_UNCONFINED_SECCOMP="${CHARIOX_SLICE_ALLOW_UNCONFINED_SECCOMP:-0}"
SLICE_ALLOW_PROVIDER_SANDBOX_COMPATIBILITY="${CHARIOX_SLICE_ALLOW_PROVIDER_SANDBOX_COMPATIBILITY:-0}"
SLICE_APPARMOR_PROFILE="${CHARIOX_SLICE_APPARMOR_PROFILE:-unconfined}"
SLICE_RECREATE="${CHARIOX_SLICE_RECREATE:-0}"
SLICE_START_DESKTOP="${CHARIOX_SLICE_START_DESKTOP:-1}"
SLICE_START_PROVIDER_SERVERS="${CHARIOX_SLICE_START_PROVIDER_SERVERS:-1}"
SLICE_START_RUNTIME="${CHARIOX_SLICE_START_RUNTIME:-0}"
MANAGED_PROVIDER_ISOLATION_PROBE="${CHARIOX_MANAGED_PROVIDER_ISOLATION_PROBE:-0}"
SLICE_IMPORT_PROVIDER_AUTH="${CHARIOX_SLICE_IMPORT_PROVIDER_AUTH:-0}"
SLICE_MIN_FREE_MB="${CHARIOX_SLICE_MIN_FREE_MB:-256}"
SLICE_CODEX_PORT="${CHARIOX_SLICE_CODEX_PORT:-43252}"
SLICE_OPENCODE_PORT="${CHARIOX_SLICE_OPENCODE_PORT:-43140}"
SLICE_CODEX_PORT_RANGE="${CHARIOX_SLICE_CODEX_PORT_RANGE:-43260-43279}"
SLICE_OPENCODE_PORT_RANGE="${CHARIOX_SLICE_OPENCODE_PORT_RANGE:-43150-43169}"
SLICE_PROVIDER_BIND_HOST="${CHARIOX_SLICE_PROVIDER_BIND_HOST:-127.0.0.1}"
SLICE_KERNEL_PORT="${CHARIOX_SLICE_KERNEL_PORT:-43119}"
SLICE_MCP_PORT="${CHARIOX_SLICE_MCP_PORT:-43120}"
SLICE_RELAY_PORT="${CHARIOX_SLICE_RELAY_PORT:-43130}"
SLICE_NOVNC_PORT="${CHARIOX_SLICE_NOVNC_PORT:-6080}"
SLICE_VIEWER_BACKEND="${CHARIOX_SLICE_VIEWER_BACKEND:-selkies}"
SLICE_RELAY_URL="${CHARIOX_SLICE_RELAY_URL:-}"
SLICE_RELAY_TOKEN="${CHARIOX_SLICE_RELAY_TOKEN:-slice-local}"
SLICE_CLOUD_RELAY_CONFIG_JSON="${CHARIOX_SLICE_CLOUD_RELAY_CONFIG_JSON:-}"
SLICE_CLOUD_RELAY_CONFIG_HOST_PATH="${CHARIOX_SLICE_CLOUD_RELAY_CONFIG_HOST_PATH:-}"
SLICE_DAEMON_ALIAS="${CHARIOX_SLICE_DAEMON_ALIAS:-slice:linux}"
SLICE_DAEMON_ID="${CHARIOX_SLICE_DAEMON_ID:-$SLICE_DAEMON_ALIAS}"
SLICE_MACHINE_ID="${CHARIOX_SLICE_MACHINE_ID:-slice:linux}"
SLICE_MACHINE_ALIAS="${CHARIOX_SLICE_MACHINE_ALIAS:-linux}"
SLICE_CODEX_AUTH="${CHARIOX_SLICE_CODEX_AUTH:-$HOME/.codex/auth.json}"
SLICE_OPENCODE_AUTH="${CHARIOX_SLICE_OPENCODE_AUTH:-$HOME/.local/share/opencode/credentials.json}"
SLICE_CLAUDE_JSON="${CHARIOX_SLICE_CLAUDE_JSON:-$HOME/.claude.json}"
SLICE_CLAUDE_SETTINGS="${CHARIOX_SLICE_CLAUDE_SETTINGS:-$HOME/.claude/settings.json}"
SLICE_CLAUDE_STATS="${CHARIOX_SLICE_CLAUDE_STATS:-$HOME/.claude/stats-cache.json}"
SLICE_ANTIGRAVITY_OAUTH_TOKEN="${CHARIOX_SLICE_ANTIGRAVITY_OAUTH_TOKEN:-$HOME/.gemini/antigravity-acp/antigravity-oauth-token}"
SLICE_ANTIGRAVITY_JETSKI_STATE="${CHARIOX_SLICE_ANTIGRAVITY_JETSKI_STATE:-$HOME/.gemini/antigravity-acp/jetski_state.pbtxt}"
SLICE_GITHUB_HOST="${CHARIOX_SLICE_GITHUB_HOST:-github.com}"
SLICE_GITHUB_TOKEN_FILE="${CHARIOX_SLICE_GITHUB_TOKEN_FILE:-}"
SLICE_OPENCODE_PROVIDER="${CHARIOX_SLICE_OPENCODE_PROVIDER:-openai}"
SLICE_OPENCODE_LOGIN_METHOD="${CHARIOX_SLICE_OPENCODE_LOGIN_METHOD:-ChatGPT Pro/Plus (headless)}"
SLICE_LOGIN_PROVIDER="${CHARIOX_SLICE_LOGIN_PROVIDER:-codex}"
SLICE_AUTH_PROVIDER="${CHARIOX_SLICE_AUTH_PROVIDER:-all}"
SLICE_ACCOUNT_OWNER="${CHARIOX_SLICE_ACCOUNT_OWNER:-local-user}"
SLICE_ACCOUNT_PROFILE="${CHARIOX_SLICE_ACCOUNT_PROFILE:-default}"
SLICE_PRIVATE_HOST_ROOT="${CHARIOX_SLICE_PRIVATE_HOST_ROOT:-}"
SLICE_PRIVATE_ROOT="/var/lib/chariox/slice-private"
SLICE_KERNEL_HOME="/home/slice/.chariox"
SLICE_ACCOUNT_ROOT="/home/slice/.chariox/daemon/provider-accounts/$SLICE_ACCOUNT_OWNER"
SLICE_PROVIDER_HOME="/home/slice/.chariox/provider-home"
if [[ -n "$SLICE_PRIVATE_HOST_ROOT" ]]; then
  SLICE_KERNEL_HOME="$SLICE_PRIVATE_ROOT/kernel"
  SLICE_ACCOUNT_ROOT="$SLICE_PRIVATE_ROOT/provider-accounts/$SLICE_ACCOUNT_OWNER"
  SLICE_PROVIDER_HOME="$SLICE_PRIVATE_ROOT/provider-home"
fi
SLICE_RELAY_PEER_PROTOCOL_VERSION="$(sed -nE 's/^pub const RELAY_PEER_PROTOCOL_VERSION: u32 = ([0-9]+);$/\1/p' "$REPO_ROOT/apps/kernel/base/src/transport/relay_peer.rs" | head -n 1)"

log() {
  printf '[slice-linux] %s\n' "$*" >&2
}

fail() {
  printf '[slice-linux] error: %s\n' "$*" >&2
  exit 1
}

disk_quota_enabled() {
  [[ -n "$SLICE_DISK_LAYER_MB" && -n "$SLICE_DISK_HOME_MB" ]]
}

apply_home_disk_quota() {
  disk_quota_enabled || return 0
  run_guarded_command unbounded -- /usr/bin/node "$SCRIPT_DIR/slice-disk-quota-client.mjs" apply_home \
    || fail "failed to apply and verify the persistent-home hard quota before restore or start"
}

apply_layer_disk_quota() {
  disk_quota_enabled || return 0
  run_guarded_command unbounded -- /usr/bin/node "$SCRIPT_DIR/slice-disk-quota-client.mjs" apply_layer \
    || fail "failed to apply and verify the writable-layer hard quota before start"
}

apply_both_disk_quotas() {
  apply_home_disk_quota
  apply_layer_disk_quota
}

if [[ ! "$SLICE_ACCOUNT_OWNER" =~ ^[A-Za-z0-9-]+$ || ! "$SLICE_ACCOUNT_PROFILE" =~ ^[A-Za-z0-9-]+$ ]]; then
  fail "slice account owner/profile contains an unsafe path component"
fi
if [[ ! "$SLICE_DEVELOPMENT_MOUNT_COUNT" =~ ^[0-9]+$ || "$SLICE_DEVELOPMENT_MOUNT_COUNT" -gt 128 ]]; then
  fail "slice development mount count is invalid"
fi
case "$SLICE_RUNTIME_BUILD_PROFILE" in
  dev|release) ;;
  *) fail "CHARIOX_SLICE_RUNTIME_BUILD_PROFILE must be dev or release" ;;
esac
case "$SLICE_CARGO_PROFILE_RELEASE_OPT_LEVEL" in
  0|1|2|3|s|z) ;;
  *) fail "CHARIOX_SLICE_CARGO_PROFILE_RELEASE_OPT_LEVEL is invalid" ;;
esac
if [[ ! "$SLICE_APPARMOR_PROFILE" =~ ^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$ ]]; then
  fail "CHARIOX_SLICE_APPARMOR_PROFILE is invalid"
fi

# Set only while this script runs again as one guarded step (copy-support-files).
SLICE_INSIDE_GUARDED_STEP=""

run_guarded_command() {
  local mode="$1"
  shift
  local seconds=""
  if [[ "$mode" == run ]]; then
    seconds="$1"
    shift
  fi
  [[ "$1" == -- ]] || return 64
  shift
  local command="$1"
  shift
  if [[ "$command" == docker ]]; then
    if [[ -n "${CHARIOX_SLICE_MANAGED_DOCKER_HOST:-}" ]]; then
      command=/usr/bin/docker
      set -- --host "$CHARIOX_SLICE_MANAGED_DOCKER_HOST" "$@"
    else
      command="$(type -P docker)" || return 127
    fi
  fi
  if [[ -n "${SLICE_INSIDE_GUARDED_STEP:-}" ]]; then
    # The guard of the whole step owns this command and counts its limit from this line.
    printf '%s\n' "${!#}"
    "$command" "$@"
  elif [[ "$mode" == run ]]; then
    python3 "$SCRIPT_DIR/slice-command-guard.py" run "$seconds" -- "$command" "$@"
  else
    python3 "$SCRIPT_DIR/slice-command-guard.py" unbounded -- "$command" "$@"
  fi
}

run_with_timeout() {
  local seconds="$1"
  shift
  run_guarded_command run "$seconds" -- "$@"
}

run_with_file_stdin_timeout() {
  local seconds="$1" input_file="$2"
  shift 2
  run_with_timeout "$seconds" "$@" < "$input_file"
}

usage() {
  cat <<EOF
Usage: $(basename "$0") [build-source-image|build-image|provision|recover|status|stop|destroy|import-provider-auth|remove-provider-auth|start-provider-login|start-desktop|validate-screen|start-runtime|start-providers|shell]
       $(basename "$0") [login-codex|logout-codex|login-opencode|logout-opencode]

build-source-image constructs runtime layers on the release builder. Managed
build-image/provision verifies and loads the signed image; it never builds
missing image layers from the network. An installation from a release bundle
downloads the image of its release, a source checkout builds it.

CHARIOX_SLICE_DOCKER_PIDS_LIMIT caps container processes and threads (default:
1024). Set a positive integer to tune it for the workload. Reused containers
receive the current limit before startup. Stop and destroy remain available
even if the configured value is invalid.

CHARIOX_SLICE_DOCKER_NOFILE_LIMIT sets the inherited soft and hard open-file
limit (default: 8192; allowed: 1024-1048576). Docker cannot update this limit
on an existing container, so a mismatched container fails closed with recreate
guidance before any service starts.
EOF
}

require_docker() {
  command -v docker >/dev/null || fail "docker is required"
  run_with_timeout 20 docker info >/dev/null || fail "docker is not running"
}

container_exists() {
  run_with_timeout 20 docker container inspect "$SLICE_NAME" >/dev/null 2>&1
}

container_running() {
  local state
  state="$(run_with_timeout 20 docker inspect -f '{{.State.Running}}' "$SLICE_NAME" 2>/dev/null)" || return 1
  [[ "$state" == "true" ]]
}

volume_inspect_reports_not_found() {
  local diagnostic="$1" status="$2"
  [[ "$status" == 1 ]] || return 1
  # The supervisor forwards stdout and stderr independently; Docker's empty
  # inspect array may arrive before or after the one supported error line.
  local array_prefix="[]"$'\n' array_suffix=$'\n'"[]"
  if [[ "$diagnostic" == "$array_prefix"* ]]; then
    diagnostic="${diagnostic#"$array_prefix"}"
  elif [[ "$diagnostic" == *"$array_suffix" ]]; then
    diagnostic="${diagnostic%"$array_suffix"}"
  fi
  [[ "$diagnostic" != *$'\n'* ]] || return 1
  case "$diagnostic" in
    "Error: No such volume: $SLICE_HOME_VOLUME"|"Error: no such volume: $SLICE_HOME_VOLUME"|"No such volume: $SLICE_HOME_VOLUME"|"Error response from daemon: get $SLICE_HOME_VOLUME: no such volume") return 0 ;;
    *) return 1 ;;
  esac
}

saved_home_archive_identity() {
  local identity
  identity="$(python3 "$SCRIPT_DIR/slice-command-guard.py" digest "$SLICE_SAVED_HOME_ARCHIVE")" || return 1
  [[ "$identity" =~ ^[a-f0-9]{64}$ ]] || return 1
  printf '%s\n' "$identity"
}

saved_home_volume_label() {
  local label="$1" output
  if output="$(run_with_timeout 20 docker volume inspect -f "{{ index .Labels \"$label\" }}" "$SLICE_HOME_VOLUME" 2>/dev/null)"; then
    [[ "$output" == "<no value>" ]] && output=""
    printf '%s\n' "$output"
    return 0
  fi
  return $?
}

restore_saved_home_volume() {
  [[ -n "$SLICE_SAVED_HOME_ARCHIVE" ]] || return 0
  [[ -f "$SLICE_SAVED_HOME_ARCHIVE" ]] || fail "saved slice home archive not found: $SLICE_SAVED_HOME_ARCHIVE"
  local helper status=0 cleanup_status=0 archive_in_container=-
  local -a archive_mount=()
  # A protected restore streams the pinned archive itself and admits a helper
  # whose only mount is the destination home.
  if [[ -n "$SLICE_SAVED_HOME_ARCHIVE_DIR" && -z "${CHARIOX_SLICE_PRIVATE_HOST_ROOT:-}" ]]; then
    archive_mount=(-v "$SLICE_SAVED_HOME_ARCHIVE_DIR:/restore:ro")
    archive_in_container=/restore/home.tar.zst
  fi
  helper="${SLICE_NAME}-home-restore-$$"
  log "restoring saved home archive $SLICE_SAVED_HOME_ARCHIVE into volume $SLICE_HOME_VOLUME"
  run_with_timeout 30 docker rm -f "$helper" >/dev/null 2>&1 || true
  if run_with_timeout 60 docker create "${DRILL_LABELS[@]}" --name "$helper" --user root \
    --memory 512m --cpus 1 --pids-limit 64 --network none \
    --label "io.chariox.home-restore-helper=$helper" \
    -v "$SLICE_HOME_VOLUME:/home-dst" \
    "${archive_mount[@]}" \
    "$SLICE_IMAGE" \
    sleep infinity >/dev/null; then :; else status=$?; fi
  if (( status == 0 )); then
    if run_with_timeout 60 docker start "$helper" >/dev/null; then :; else status=$?; fi
  fi
  if [[ -n "${CHARIOX_SLICE_PRIVATE_HOST_ROOT:-}" ]]; then
    if (( status == 0 )); then
      if run_with_timeout 1300 node "$REPO_ROOT/apps/kernel/slice-linux-docker/protected-home-restore.mjs" \
        "$helper" "$SLICE_HOME_VOLUME" "$SLICE_SAVED_HOME_ARCHIVE"; then :; else status=$?; fi
    fi
  else
    if (( status == 0 )); then
      local -a restore_command=(docker exec)
      if [[ -z "$SLICE_SAVED_HOME_ARCHIVE_DIR" ]]; then restore_command+=(-i); fi
      restore_command+=(-u root "$helper" /bin/sh -c
        'set -eu; find /home-dst -mindepth 1 -maxdepth 1 -exec rm -rf {} +; tar --zstd -C /home-dst -xf "$1"; chown -R slice:slice /home-dst'
        chariox-home-restore "$archive_in_container")
      if [[ -n "$SLICE_SAVED_HOME_ARCHIVE_DIR" ]]; then
        if run_with_timeout 120 "${restore_command[@]}"; then :; else status=$?; fi
      else
        # The private archive flows through Docker stdin into the home volume;
        # no credential-bearing copy is materialized in the helper's layer.
        if run_with_file_stdin_timeout 120 "$SLICE_SAVED_HOME_ARCHIVE" "${restore_command[@]}"; then :; else status=$?; fi
      fi
    fi
  fi
  if run_with_timeout 30 docker rm -f "$helper" >/dev/null 2>&1; then :; else cleanup_status=$?; fi
  if (( status != 0 )); then return "$status"; fi
  if (( cleanup_status != 0 )); then return "$cleanup_status"; fi
  return 0
}

prepare_home_volume() {
  local inspect_output inspect_status=0
  local -a quota_labels=(
    "${DRILL_LABELS[@]}"
    --label "io.chariox.slice.id=$SLICE_ID"
    --label "io.chariox.slice.owner-kernel-id=$SLICE_OWNER_KERNEL_ID"
    --label "io.chariox.slice.owner-machine-id=$SLICE_OWNER_MACHINE_ID"
    --label "io.chariox.slice.runtime-name=$SLICE_NAME"
  )
  if disk_quota_enabled; then
    quota_labels+=(--label "io.chariox.slice.disk-quota=xfs-project-v1")
  fi
  if inspect_output="$(run_with_timeout 20 docker volume inspect "$SLICE_HOME_VOLUME" 2>&1)"; then
    if [[ -n "${CHARIOX_SLICE_RESTORE_GENERATION:-}" ]]; then
      node "$REPO_ROOT/apps/kernel/slice-linux-docker/protected-home-generation.mjs" --require-ready \
        || fail "restored home generation is incomplete; previous home is preserved"
    fi
    log "preserving existing home volume $SLICE_HOME_VOLUME; saved home archive is only used for an initial restore"
    apply_home_disk_quota
    return 0
  else
    inspect_status=$?
  fi
  if ! volume_inspect_reports_not_found "$inspect_output" "$inspect_status"; then
    fail "could not inspect home volume $SLICE_HOME_VOLUME; refusing to assume it is absent: ${inspect_output:-unknown Docker error}"
  fi

  if [[ -z "$SLICE_SAVED_HOME_ARCHIVE" ]]; then
    run_with_timeout 30 docker volume create "${quota_labels[@]}" "$SLICE_HOME_VOLUME" >/dev/null \
      || fail "failed to create home volume $SLICE_HOME_VOLUME"
    apply_home_disk_quota
    return 0
  fi
  [[ -f "$SLICE_SAVED_HOME_ARCHIVE" ]] \
    || fail "saved slice home archive not found: $SLICE_SAVED_HOME_ARCHIVE"
  local archive_identity initialization_token created_archive_label created_token_label
  archive_identity="$(saved_home_archive_identity)" \
    || fail "could not calculate the saved slice home archive identity"
  initialization_token="$(printf '%s\0%s\0%s\0%s' "$SLICE_NAME" "$SLICE_HOME_VOLUME" "$archive_identity" "$$" | hash_stdin)"
  run_with_timeout 30 docker volume create "${quota_labels[@]}" \
    --label "io.chariox.saved-home.archive-sha256=$archive_identity" \
    --label "io.chariox.saved-home.initialization-token=$initialization_token" \
    "$SLICE_HOME_VOLUME" >/dev/null \
    || fail "failed to create home volume $SLICE_HOME_VOLUME"
  created_archive_label="$(saved_home_volume_label io.chariox.saved-home.archive-sha256)" \
    || fail "could not verify home volume $SLICE_HOME_VOLUME labels; refusing to restore saved state"
  created_token_label="$(saved_home_volume_label io.chariox.saved-home.initialization-token)" \
    || fail "could not verify home volume $SLICE_HOME_VOLUME creation token; refusing to restore saved state"
  if [[ "$created_archive_label" != "$archive_identity" || "$created_token_label" != "$initialization_token" ]]; then
    fail "home volume $SLICE_HOME_VOLUME was not proven newly-created for this saved archive; refusing to overwrite it"
  fi
  apply_home_disk_quota
  if restore_saved_home_volume; then
    return 0
  fi
  run_with_timeout 30 docker volume rm "$SLICE_HOME_VOLUME" >/dev/null \
    || log "initial saved home restore failed and newly-created home volume $SLICE_HOME_VOLUME could not be removed"
  fail "failed to materialize saved home archive into newly-created volume $SLICE_HOME_VOLUME"
}

machine_id_hex() {
  printf '%s' "$SLICE_MACHINE_ID" | hash_stdin | cut -c 1-32
}

configure_stable_machine_identity() {
  local machine_id
  machine_id="$(machine_id_hex)"
  run_with_timeout 30 docker exec -u root "$SLICE_NAME" bash -lc "
    set -euo pipefail
    printf '%s\n' '$machine_id' > /etc/machine-id
    mkdir -p /var/lib/dbus
    printf '%s\n' '$machine_id' > /var/lib/dbus/machine-id
    chmod 0444 /etc/machine-id /var/lib/dbus/machine-id
  " || log "stable machine-id refresh unavailable; continuing"
}

configure_chromium_browser_policy() {
  run_with_timeout 30 docker exec -u root "$SLICE_NAME" bash -lc "
    set -euo pipefail
    for dir in /etc/chromium/policies/managed /etc/chromium-browser/policies/managed; do
      mkdir -p \"\$dir\"
      cat > \"\$dir/chariox-slice.json\" <<'JSON'
{\"BrowserSignin\":0,\"PasswordManagerEnabled\":false,\"AutofillAddressEnabled\":false,\"AutofillCreditCardEnabled\":false}
JSON
      chmod 0644 \"\$dir/chariox-slice.json\"
    done
  " || log "Chromium browser policy refresh unavailable; continuing"
}

configure_slice_state_directory() {
  run_with_timeout 30 docker exec -u root "$SLICE_NAME" bash -lc "
    set -euo pipefail
    mkdir -p /tmp/chariox-slice-state
    chown slice:slice /tmp/chariox-slice-state
    chmod 700 /tmp/chariox-slice-state
  " || log "slice state directory ownership refresh unavailable; continuing"
}

copy_required_slice_overlay() {
  local source="$1" destination="$2" label="$3"
  run_with_timeout 30 docker cp "$source" "$destination" \
    || fail "failed to refresh required slice support overlay: $label"
}

refresh_slice_support_files() {
  run_with_timeout 30 python3 "$SCRIPT_DIR/check-browser-overlay-admission.py" \
    --container "$SLICE_NAME" --slice-id "$SLICE_ID" \
    --owner-kernel-id "$SLICE_OWNER_KERNEL_ID" --owner-machine-id "$SLICE_OWNER_MACHINE_ID" \
    || fail "browser overlay admission refused; stop then start this slice through the normal kernel lifecycle"
  # Saved images retain their original packages. Prepare the desktop services
  # before overlaying the current launcher.
  run_with_timeout 180 docker exec -u root "$SLICE_NAME" bash -lc '
    set -euo pipefail
    if ! command -v tint2 >/dev/null 2>&1 || ! command -v dbus-run-session >/dev/null 2>&1 \
      || ! command -v xfce4-terminal >/dev/null 2>&1 || ! command -v mousepad >/dev/null 2>&1 \
      || [[ ! -r /usr/share/dbus-1/services/org.a11y.Bus.service ]] \
      || ! /usr/bin/python3 -c '"'"'import Xlib, gi, pyatspi; from PIL import Image'"'"' >/dev/null 2>&1; then
      export DEBIAN_FRONTEND=noninteractive
      apt-get -qq update
      apt-get -y -qq --no-install-recommends install dbus tint2 at-spi2-core python3-xlib python3-gi python3-pyatspi python3-pil xfce4-terminal mousepad
      apt-get clean
      find /var/lib/apt/lists -mindepth 1 -delete
    fi
    # MP-08/MP-10/MP-11: refresh the alternative even if packages were present.
    update-alternatives --set x-terminal-emulator /usr/bin/xfce4-terminal.wrapper
    /usr/bin/python3 -c '"'"'import Xlib, gi, pyatspi; from PIL import Image'"'"'
    # The existing helper interpreter must see the same distro AT-SPI bindings.
    if [[ -x /opt/chariox-selkies/bin/python ]]; then
      sed -i "s/^include-system-site-packages = .*/include-system-site-packages = true/" /opt/chariox-selkies/pyvenv.cfg
      /opt/chariox-selkies/bin/python -c '"'"'import Xlib, gi, pyatspi; from PIL import Image'"'"'
    fi
  ' || fail "could not prepare desktop services in the existing slice image"
  # About 200 copies under one guard: a guard for each reads every process of the machine each time.
  # Its lines go to a file, not a pipe: the guard ends with its parent, which has to be this script.
  local status=0 progress_file last_file
  progress_file="$(mktemp "${TMPDIR:-/tmp}/chariox-slice-copies.XXXXXX")" || fail "could not create a temporary file"
  CHARIOX_SLICE_NAME="$SLICE_NAME" CHARIOX_SLICE_VIEWER_BACKEND="$SLICE_VIEWER_BACKEND" \
    python3 "$SCRIPT_DIR/slice-command-guard.py" progress 30 -- "$BASH" -p "${BASH_SOURCE[0]}" copy-support-files \
    > "$progress_file" || status=$?
  last_file="$(tail -n 1 "$progress_file")"
  rm -f "$progress_file"
  case "$status" in
    0) ;;
    1) exit 1 ;; # The step named what failed.
    *) fail "failed to refresh required slice support overlays (status $status) at ${last_file#*:}" ;;
  esac
}

copy_slice_support_files() {
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/owned_process_signals.py" "$SLICE_NAME:/opt/chariox-slice/owned_process_signals.py" "shared process ownership guard"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/runtime-process-owner.py" "$SLICE_NAME:/opt/chariox-slice/runtime-process-owner.py" "runtime process ownership guard"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/start-runtime.sh" "$SLICE_NAME:/opt/chariox-slice/start-runtime.sh" "runtime launcher"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/install-display-codec.py" "$SLICE_NAME:/opt/chariox-slice/install-display-codec.py" "pinned display codec installer"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/display-codec-pin.json" "$SLICE_NAME:/opt/chariox-slice/display-codec-pin.json" "public display codec hashes"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/start-providers.sh" "$SLICE_NAME:/opt/chariox-slice/start-providers.sh" "provider launcher"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/slice-screen.sh" "$SLICE_NAME:/opt/chariox-slice/slice-screen.sh" "screen launcher"
  # MP-08 / MP-10 / MP-11: preserved images need the Python closure too.
  local native_python
  for native_python in native-x11.py native-computer.py native-accessibility.py native-fill-targets.py native-clipboard.py room-native-protection.py browser-desktop-protection.py x11-text-keyboard.py x11-keymap-fence.py slice-observation-mask.py linux-desktop-session.py; do
    copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/$native_python" "$SLICE_NAME:/opt/chariox-slice/$native_python" "native Python dependency $native_python"
  done
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/slice-keyboard.py" "$SLICE_NAME:/opt/chariox-slice/slice-keyboard.py" "physical keyboard and secret target guard"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/tint2rc" "$SLICE_NAME:/opt/chariox-slice/tint2rc" \
    || log "applications taskbar configuration refresh unavailable; continuing"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/slice-text-finder.py" "$SLICE_NAME:/opt/chariox-slice/slice-text-finder.py" "screen text finder"
  if [[ "$SLICE_VIEWER_BACKEND" == "selkies" ]]; then
    copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/slice-selkies.py" "$SLICE_NAME:/opt/chariox-slice/slice-selkies.py" "Selkies lifecycle"
    copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/slice-selkies-stream.py" "$SLICE_NAME:/opt/chariox-slice/slice-selkies-stream.py" "Selkies streaming"
    copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/selkies_viewers.py" "$SLICE_NAME:/opt/chariox-slice/selkies_viewers.py" "Selkies viewer module"
  else
    run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/slice-selkies.py" "$SLICE_NAME:/opt/chariox-slice/slice-selkies.py" \
      || log "Selkies lifecycle overlay refresh unavailable; continuing"
    run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/slice-selkies-stream.py" "$SLICE_NAME:/opt/chariox-slice/slice-selkies-stream.py" \
      || log "Selkies stream overlay refresh unavailable; continuing"
    run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/selkies_viewers.py" "$SLICE_NAME:/opt/chariox-slice/selkies_viewers.py" \
      || log "Selkies private viewer module overlay refresh unavailable; continuing"
  fi
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-cdp.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-cdp.mjs" "browser CDP helper"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-actions.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-actions.mjs" "Browser Controller actions module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-input.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-input.mjs" "Browser Controller actions module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-cdp.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-cdp.mjs" "Browser Controller CDP module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-response-bodies.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-response-bodies.mjs" "Browser Controller runtime dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-memory.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-memory.mjs" "Browser memory policy"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-renderer-recovery.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-renderer-recovery.mjs" "Browser renderer recovery"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-observation-regions.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-observation-regions.mjs" "Browser Controller runtime dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-capture-presentation.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-capture-presentation.mjs" "Browser Controller runtime dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-focus-world.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-focus-world.mjs" "Browser Controller focus world dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-cursor.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-cursor.mjs" "Browser Controller cursor dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-submit-outcome.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-submit-outcome.mjs" "Browser Controller submit outcome dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-display.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-display.mjs" "Canonical display support"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-page-display.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-page-display.mjs" "Browser Controller page display module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-room-card-region.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-room-card-region.mjs" "Browser Controller room card region module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-page-fonts.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-page-fonts.mjs" "Browser page fonts module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-page-font-recorder.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-page-font-recorder.mjs" "Browser page font recorder module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-password-capture.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-password-capture.mjs" "Browser password capture module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-password-capture-shim.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-password-capture-shim.mjs" "Browser password capture shim module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-page-permissions.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-page-permissions.mjs" "Browser page permissions module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-page-permission-shim.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-page-permission-shim.mjs" "Browser page permission shim module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-web-bot-auth.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-web-bot-auth.mjs" "Browser Controller web bot auth module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/canonical-display.py" "$SLICE_NAME:/opt/chariox-slice/canonical-display.py" "Canonical display support"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/canonical_vnc.py" "$SLICE_NAME:/opt/chariox-slice/canonical_vnc.py" "Canonical display support"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/xorg-dummy.conf" "$SLICE_NAME:/opt/chariox-slice/xorg-dummy.conf" "Canonical display support"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/selkies-capture.py" "$SLICE_NAME:/opt/chariox-slice/selkies-capture.py" "Canonical display support"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-resources.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-resources.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller resources"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-cookie-fence.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-cookie-fence.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller cookie fence"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-dialogs.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-dialogs.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller dialogs"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-compatibility.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-compatibility.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller compatibility"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-capture.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-capture.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller Vault capture"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-bar.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-bar.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller browser bar"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-events.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-events.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller events"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-files.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-files.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller files"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-artifacts.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-artifacts.mjs" "MP-08/MP-10/MP-11 Browser artifact module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-image.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-image.mjs" "MP-08/MP-10/MP-11 Browser artifact module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-observation-regions.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-observation-regions.mjs" "Browser Controller dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-response-bodies.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-response-bodies.mjs" "Browser Controller dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/kernel-browser-refusal.mjs" "$SLICE_NAME:/opt/chariox-slice/kernel-browser-refusal.mjs" "MP-08/MP-10/MP-11 controller dependency"
  for shared_display_asset in "$REPO_ROOT"/apps/kernel/slice-linux-docker/docker/kernel-*.mjs "$REPO_ROOT"/apps/kernel/slice-linux-docker/docker/kernel-*.py "$REPO_ROOT"/apps/kernel/slice-linux-docker/docker/room-shared-display.mjs; do
    case "$shared_display_asset" in *.test.mjs) continue ;; esac
    copy_required_slice_overlay "$shared_display_asset" "$SLICE_NAME:/opt/chariox-slice/$(basename "$shared_display_asset")" "MP-08/MP-10/MP-11 shared display dependency"
  done
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/room-native-accessibility.mjs" "$SLICE_NAME:/opt/chariox-slice/room-native-accessibility.mjs" "MP-08/MP-10/MP-11 controller dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/native-accessibility.mjs" "$SLICE_NAME:/opt/chariox-slice/native-accessibility.mjs" "MP-08/MP-10/MP-11 controller dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/native-computer.mjs" "$SLICE_NAME:/opt/chariox-slice/native-computer.mjs" "MP-08/MP-10/MP-11 controller dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-protection-regions.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-protection-regions.mjs" "MP-08/MP-10/MP-11 controller dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/linux-owned-process.mjs" "$SLICE_NAME:/opt/chariox-slice/linux-owned-process.mjs" "MP-08/MP-10/MP-11 controller dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/native-keyboard-channel.mjs" "$SLICE_NAME:/opt/chariox-slice/native-keyboard-channel.mjs" "MP-08/MP-10/MP-11 controller dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-notes.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-notes.mjs" "MP-08/MP-10/MP-11 controller dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/kernel-browser-timing.mjs" "$SLICE_NAME:/opt/chariox-slice/kernel-browser-timing.mjs" "MP-08/MP-10/MP-11 native timing dependency"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-upload-staging.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-upload-staging.mjs" "Browser Controller upload staging module"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-upload-store.py" "$SLICE_NAME:/opt/chariox-slice/browser-upload-store.py" "Browser upload quota store"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-lifecycle.py" "$SLICE_NAME:/opt/chariox-slice/browser-lifecycle.py" "Browser lifecycle owner"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-frames.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-frames.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller frames"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-history.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-history.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller history"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-permissions.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-permissions.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller permissions"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller-snapshot.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller-snapshot.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller snapshot"
  run_with_timeout 30 docker cp "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/browser-controller.mjs" "$SLICE_NAME:/opt/chariox-slice/browser-controller.mjs" \
    || fail "failed to refresh required slice support overlay: Browser Controller entrypoint"
  run_with_timeout 30 docker exec -u root "$SLICE_NAME" mkdir -p /opt/chariox-slice/browser-session-import \
    || fail "failed to create required browser import runtime directory"
  local browser_import_module
  for browser_import_module in chrome-cookie-batch.mjs controller-cookie-import.mjs cookie-import-completion.mjs cookie-import-journal.mjs cookie-import-transaction.mjs production-destination.mjs; do
    run_with_timeout 30 docker cp "$REPO_ROOT/apps/browser-session-import/$browser_import_module" "$SLICE_NAME:/opt/chariox-slice/browser-session-import/$browser_import_module" \
      || fail "failed to refresh required slice support overlay: browser import module $browser_import_module"
  done
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/managed-provider-isolation-probe.mjs" "$SLICE_NAME:/opt/chariox-slice/managed-provider-isolation-probe.mjs" "provider isolation probe"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/managed-provider-isolation-probe-wrapper.sh" "$SLICE_NAME:/opt/chariox-slice/managed-provider-isolation-probe-wrapper.sh" "provider isolation wrapper"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/provider-port-bridge.mjs" "$SLICE_NAME:/opt/chariox-slice/provider-port-bridge.mjs" "provider bridge"
  copy_required_slice_overlay "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/validate-screen.sh" "$SLICE_NAME:/opt/chariox-slice/validate-screen.sh" "screen validator"
  run_with_timeout 30 docker exec -u root "$SLICE_NAME" chmod +x \
    /opt/chariox-slice/start-runtime.sh \
    /opt/chariox-slice/start-providers.sh \
    /opt/chariox-slice/slice-screen.sh \
    /opt/chariox-slice/browser-cdp.mjs \
    /opt/chariox-slice/browser-controller-actions.mjs \
    /opt/chariox-slice/browser-controller-input.mjs \
    /opt/chariox-slice/browser-controller-cdp.mjs \
    /opt/chariox-slice/browser-controller-resources.mjs \
    /opt/chariox-slice/browser-controller-cookie-fence.mjs \
    /opt/chariox-slice/browser-controller-dialogs.mjs \
    /opt/chariox-slice/browser-controller-compatibility.mjs \
    /opt/chariox-slice/browser-controller-capture.mjs \
    /opt/chariox-slice/browser-controller-bar.mjs \
    /opt/chariox-slice/browser-controller-events.mjs \
    /opt/chariox-slice/browser-controller-files.mjs \
    /opt/chariox-slice/browser-controller-upload-staging.mjs \
    /opt/chariox-slice/browser-controller-frames.mjs \
    /opt/chariox-slice/browser-controller-history.mjs \
    /opt/chariox-slice/browser-controller-permissions.mjs \
    /opt/chariox-slice/browser-controller-snapshot.mjs \
    /opt/chariox-slice/browser-controller.mjs \
    /opt/chariox-slice/managed-provider-isolation-probe.mjs \
    /opt/chariox-slice/managed-provider-isolation-probe-wrapper.sh \
    /opt/chariox-slice/provider-port-bridge.mjs \
    /opt/chariox-slice/validate-screen.sh \
    || fail "failed to set permissions on required slice support overlays"
}

wait_for_container_running() {
  local attempts="${1:-6}"
  local delay_seconds="${2:-5}"
  local attempt
  for ((attempt = 1; attempt <= attempts; attempt += 1)); do
    if container_running; then
      return 0
    fi
    sleep "$delay_seconds"
  done
  return 1
}

available_mb_for_path() {
  local path="$1"
  local output
  output="$(run_with_timeout 20 docker exec -u slice "$SLICE_NAME" df -Pm "$path" 2>/dev/null)" || return 1
  awk 'NR == 2 { print $4 }' <<<"$output"
}

require_slice_free_space() {
  local phase="$1"
  shift
  [[ "$SLICE_MIN_FREE_MB" =~ ^[0-9]{1,10}$ ]] && (( 10#$SLICE_MIN_FREE_MB <= 4294967295 )) \
    || fail "CHARIOX_SLICE_MIN_FREE_MB must be a non-negative u32 MiB value"
  SLICE_MIN_FREE_MB="$((10#$SLICE_MIN_FREE_MB))"
  local paths=("$@")
  local path
  for path in "${paths[@]}"; do
    local available_mb=""
    available_mb="$(available_mb_for_path "$path" || true)"
    if [[ ! "$available_mb" =~ ^[0-9]+$ ]]; then
      log "slice storage preflight unavailable for $path during $phase; continuing"
      continue
    fi
    if (( available_mb < SLICE_MIN_FREE_MB )); then
      log "slice storage preflight failed for $phase: $path has ${available_mb}MiB free, needs ${SLICE_MIN_FREE_MB}MiB"
      run_with_timeout 10 docker exec -u slice "$SLICE_NAME" df -h "${paths[@]}" >&2 || true
      fail "slice $phase needs more free space in the Docker/Colima slice filesystem. Free Docker disk or delete unused slice containers/volumes, then retry."
    fi
    log "slice storage preflight ok for $phase: $path has ${available_mb}MiB free"
  done
}

image_runtime_compatible() {
  local image="$1"
  local image_protocol_version
  local image_runtime_revision
  image_protocol_version="$(docker image inspect -f '{{ index .Config.Labels "io.chariox.relay-peer-protocol-version" }}' "$image" 2>/dev/null || true)"
  image_runtime_revision="$(docker image inspect -f '{{ index .Config.Labels "io.chariox.runtime-source-revision" }}' "$image" 2>/dev/null || true)"
  [[ "$image_protocol_version" == "$SLICE_RELAY_PEER_PROTOCOL_VERSION" \
    && "$image_runtime_revision" == "$SLICE_RUNTIME_SOURCE_REVISION" ]]
}

image_selkies_capable() {
  local image="$1"
  local selkies_version
  local selkies_revision
  local selkies_source
  local selkies_license
  selkies_version="$(docker image inspect -f '{{ index .Config.Labels "io.chariox.selkies-version" }}' "$image" 2>/dev/null || true)"
  selkies_revision="$(docker image inspect -f '{{ index .Config.Labels "io.chariox.selkies-source-revision" }}' "$image" 2>/dev/null || true)"
  selkies_source="$(docker image inspect -f '{{ index .Config.Labels "io.chariox.selkies-source" }}' "$image" 2>/dev/null || true)"
  selkies_license="$(docker image inspect -f '{{ index .Config.Labels "io.chariox.selkies-license" }}' "$image" 2>/dev/null || true)"
  [[ -n "$selkies_version" && "$selkies_version" != "<no value>" \
    && "$selkies_revision" =~ ^[a-f0-9]{40}$ \
    && "$selkies_source" == "https://github.com/selkies-project/selkies/commit/$selkies_revision" \
    && "$selkies_license" == "MPL-2.0" ]]
}

saved_state_image_compatible() {
  local image="$1"
  docker image inspect "$image" >/dev/null 2>&1 \
    && image_runtime_compatible "$image" \
    && image_selkies_capable "$image"
}

ensure_saved_state_capable_base() {
  case "$SLICE_BUILD_IMAGE" in
    auto)
      if image_runtime_compatible "$SLICE_BASE_IMAGE" \
        && image_selkies_capable "$SLICE_BASE_IMAGE"; then
        log "saved state base policy auto: cached runtime is Selkies-capable"
      else
        log "saved state base policy auto: building a capable runtime base"
        build_standard_runtime_image "$SLICE_BASE_IMAGE"
      fi
      ;;
    always)
      log "saved state base policy always: refreshing a capable runtime base"
      build_standard_runtime_image "$SLICE_BASE_IMAGE"
      ;;
    never)
      log "saved state base policy never: build is disabled"
      ;;
    *)
      fail "CHARIOX_SLICE_BUILD_IMAGE must be auto, always, or never"
      ;;
  esac

  if image_runtime_compatible "$SLICE_BASE_IMAGE" \
    && image_selkies_capable "$SLICE_BASE_IMAGE"; then
    log "saved state base labels accepted for $SLICE_BASE_IMAGE"
    return 0
  fi
  fail "saved state migration required: runtime base $SLICE_BASE_IMAGE did not expose authoritative compatible Selkies labels after CHARIOX_SLICE_BUILD_IMAGE=$SLICE_BUILD_IMAGE; no container or home-volume mutation was attempted."
}

require_saved_state_compatibility() {
  [[ -n "$SLICE_SAVED_HOME_ARCHIVE" && "$SLICE_VIEWER_BACKEND" == selkies ]] || return 0
  [[ -f "$SLICE_SAVED_HOME_ARCHIVE" ]] \
    || fail "saved state migration required before selecting Selkies: saved home archive is missing at $SLICE_SAVED_HOME_ARCHIVE; no container or home-volume mutation was attempted."
  log "saved state compatibility gate: validating image labels before mutation"

  if saved_state_image_compatible "$SLICE_IMAGE"; then
    log "saved state image $SLICE_IMAGE is runtime-compatible and Selkies-capable"
    return 0
  fi
  if [[ -n "$SLICE_PRIVATE_HOST_ROOT" ]]; then
    fail "protected saved state requires its original compatible image; existing identity and saved state are preserved"
  fi
  if saved_state_image_compatible "$SLICE_BASE_IMAGE"; then
    log "saved state migration: restoring $SLICE_SAVED_HOME_ARCHIVE on Selkies-capable runtime image $SLICE_BASE_IMAGE; home volume state is preserved"
    SLICE_IMAGE="$SLICE_BASE_IMAGE"
    return 0
  fi
  fail "saved state migration required before selecting Selkies: no runtime-compatible image with authoritative Selkies capability labels is available; no container or home-volume mutation was attempted. Use a current Selkies-capable image or select CHARIOX_SLICE_VIEWER_BACKEND=novnc."
}

docker_target_arch() {
  local architecture
  architecture="$(docker info --format '{{.Architecture}}' 2>/dev/null || true)"
  case "$architecture" in
    amd64|x86_64) printf 'amd64\n' ;;
    arm64|aarch64) printf 'arm64\n' ;;
    *) fail "unsupported Docker server architecture: ${architecture:-unknown}" ;;
  esac
}

run_build_command() {
  # MP-08/MP-10/MP-11: common owned wait; silence is not a build failure.
  run_guarded_command unbounded -- "$@"
}

docker_build() {
  if docker buildx version >/dev/null 2>&1; then
    run_build_command docker buildx build --builder default --load "$@"
    return
  fi
  if [[ -z "${CHARIOX_SLICE_MANAGED_DOCKER_HOST:-}" ]] && command -v docker-buildx >/dev/null 2>&1; then
    run_build_command docker-buildx build --builder default --load "$@"
    return
  fi
  fail "Docker Buildx is required to build the slice runtime image"
}

released_image_directory() {
  [[ -d "$REPO_ROOT/../slice-image" ]] || return 1
  (cd "$REPO_ROOT/../slice-image" && pwd)
}

# The release pins layers and labels, not an image id: the builder's Docker and this host's may name the same image
# differently (containerd image store: OCI index digest, classic store: config digest).
released_image_loaded() {
  local ref="$1" layers="$2" loaded
  loaded="$(docker image inspect -f '{{range .RootFS.Layers}}{{.}},{{end}}' "$ref" 2>/dev/null)" || return 1
  [[ "$loaded" == "$layers," ]] && image_runtime_compatible "$ref" && image_selkies_capable "$ref"
}

# The kernel passes the sentence of a `[slice-image] error:` line on to the person as it is.
fail_image() {
  printf '[slice-image] error: %s\n' "$*" >&2
  exit 1
}

# Loads a verified release archive and prints the id Docker gave the image.
load_release_archive() {
  local archive="$1" size="$2" layers="$3" load_output loaded
  log "loading the signed release's runtime image ($size bytes); no build is needed"
  if ! load_output="$({ python3 "$SCRIPT_DIR/released-slice-image.py" stream "$archive" \
    | run_guarded_command unbounded -- docker load -q; })"; then
    fail_image "Docker could not load the runtime image. Free disk space for Docker (about $((size * 3 / 1000000000 + 1)) GB) and start the slice again."
  fi
  loaded="$(sed -n 's/^Loaded image ID: \(sha256:[a-f0-9]\{64\}\)$/\1/p' <<<"$load_output" | tail -n 1)"
  [[ -n "$loaded" ]] || fail_image "Docker did not report the loaded runtime image. Start the slice again."
  if ! released_image_loaded "$loaded" "$layers"; then
    docker rmi "$loaded" >/dev/null 2>&1 || true
    fail_image "The loaded runtime image does not match the signed release; it was removed. Reinstall the Chariox release bundle."
  fi
  printf '%s\n' "$loaded"
}

use_released_image() {
  local loaded="$1" tag="$2" image="$3"
  docker tag "$loaded" "$tag"
  docker tag "$loaded" "$image"
  if [[ "${CHARIOX_SLICE_BUILD_CONTEXT_DIGEST:-}" =~ ^sha256:[a-f0-9]{64}$ && -n "${CHARIOX_SLICE_PROTECTED_IMAGE_PROOF_ROOT:-}" ]]; then
    node "$REPO_ROOT/apps/kernel/slice-linux-docker/protected-image-proof.mjs" --record-standard-build "$image"
  fi
  log "release runtime image ready as $image (protocol $SLICE_RELAY_PEER_PROTOCOL_VERSION, runtime $SLICE_RUNTIME_SOURCE_REVISION)"
}

load_released_image() {
  local image="$1" directory description tag archive size sha256 layers loaded
  directory="$(released_image_directory)" || return 1
  description="$(python3 "$SCRIPT_DIR/released-slice-image.py" describe "$directory" \
    "$SLICE_RUNTIME_SOURCE_REVISION" "$SLICE_RELAY_PEER_PROTOCOL_VERSION" "$(docker_target_arch)")" || exit 1
  IFS=$'\t' read -r tag archive size sha256 layers _ <<<"$description"
  python3 "$SCRIPT_DIR/released-slice-image.py" verify "$archive" "$size" "$sha256" || exit 1
  if released_image_loaded "$tag" "$layers"; then
    log "release runtime image $tag is already loaded"
    loaded="$tag"
  else
    loaded="$(load_release_archive "$archive" "$size" "$layers")" || exit 1
  fi
  use_released_image "$loaded" "$tag" "$image"
}

# A release bundle names its image instead of carrying it: the archive is another file of the same release. Docker keeps
# the loaded image, so the archive goes away again; an unfinished one stays and the next start continues it.
download_released_image() {
  local image="$1" description tag url size sha256 layers downloads archive loaded
  description="$(python3 "$SCRIPT_DIR/released-slice-image.py" describe-download "$REPO_ROOT/slice-image.json" \
    "$SLICE_RUNTIME_SOURCE_REVISION" "$SLICE_RELAY_PEER_PROTOCOL_VERSION" "$(docker_target_arch)")" || exit 1
  IFS=$'\t' read -r tag url size sha256 layers <<<"$description"
  loaded="$tag"
  if ! released_image_loaded "$tag" "$layers"; then
    downloads="${XDG_CACHE_HOME:-${HOME:?}/.cache}/chariox/slice-image"
    mkdir -p "$downloads"
    chmod 700 "$downloads"
    # One start downloads and loads; the lock stays with descriptor 9 until it is closed.
    exec 9>"$downloads/lock"
    python3 "$SCRIPT_DIR/released-slice-image.py" lock 9
    if ! released_image_loaded "$tag" "$layers"; then
      archive="$downloads/$sha256.tar.gz"
      run_guarded_command unbounded -- python3 "$SCRIPT_DIR/released-slice-image.py" download "$url" "$archive" "$size" "$sha256" || exit 1
      loaded="$(load_release_archive "$archive" "$size" "$layers")" || exit 1
      rm -f "$archive"
    fi
    docker tag "$loaded" "$tag"
    exec 9>&-
  fi
  use_released_image "$loaded" "$tag" "$image"
}

build_standard_runtime_image() {
  if released_image_directory >/dev/null; then
    load_released_image "$1"
    return
  fi
  if [[ -f "$SCRIPT_DIR/prebuilt/.managed-release" && "${SLICE_EXPLICIT_SOURCE_BUILD:-0}" != 1 ]]; then
    fail "prebuilt runtime image is missing; install the complete signed release before starting a slice"
  fi
  if [[ -f "$REPO_ROOT/slice-image.json" && "$SLICE_EXPLICIT_SOURCE_BUILD" != 1 ]]; then
    download_released_image "$1"
    return
  fi

  local image="$1"
  local target_arch
  target_arch="$(docker_target_arch)"
  log "building $image"
  local prebuilt_marker="$REPO_ROOT/apps/kernel/slice-linux-docker/prebuilt/.managed-release"
  if [[ -f "$prebuilt_marker" ]]; then
    docker_build \
      --build-arg "TARGETARCH=$target_arch" \
      --build-arg "CHARIOX_PREBUILT_RUNTIME=1" \
      --build-arg "CHARIOX_RUNTIME_BUILD_PROFILE=$SLICE_RUNTIME_BUILD_PROFILE" \
      --build-arg "CARGO_PROFILE_RELEASE_OPT_LEVEL=$SLICE_CARGO_PROFILE_RELEASE_OPT_LEVEL" \
      --build-arg "CHARIOX_RELAY_PEER_PROTOCOL_VERSION=$SLICE_RELAY_PEER_PROTOCOL_VERSION" \
      --build-arg "CHARIOX_RUNTIME_SOURCE_REVISION=$SLICE_RUNTIME_SOURCE_REVISION" \
      --build-arg "CHARIOX_SOURCE_COMMIT=${CHARIOX_SOURCE_COMMIT:-}" \
      --build-arg "CHARIOX_RELEASE_VERSION=${CHARIOX_RELEASE_VERSION:-}" \
      -f "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/Dockerfile" \
      -t "$image" \
      "$REPO_ROOT"
    if [[ "${CHARIOX_SLICE_BUILD_CONTEXT_DIGEST:-}" =~ ^sha256:[a-f0-9]{64}$ && -n "${CHARIOX_SLICE_PROTECTED_IMAGE_PROOF_ROOT:-}" ]]; then
      node "$REPO_ROOT/apps/kernel/slice-linux-docker/protected-image-proof.mjs" --record-standard-build "$image"
    fi
    return
  fi
  # The release builder has nothing else to do; a person's machine has.
  local cargo_jobs=1
  [[ "$SLICE_EXPLICIT_SOURCE_BUILD" != 1 ]] || cargo_jobs=2
  docker_build \
    --build-arg "TARGETARCH=$target_arch" \
    --build-arg "CHARIOX_CARGO_BUILD_JOBS=$cargo_jobs" \
    --build-arg "CHARIOX_RUNTIME_BUILD_PROFILE=$SLICE_RUNTIME_BUILD_PROFILE" \
    --build-arg "CARGO_PROFILE_RELEASE_OPT_LEVEL=$SLICE_CARGO_PROFILE_RELEASE_OPT_LEVEL" \
    --build-arg "CHARIOX_RELAY_PEER_PROTOCOL_VERSION=$SLICE_RELAY_PEER_PROTOCOL_VERSION" \
    --build-arg "CHARIOX_RUNTIME_SOURCE_REVISION=$SLICE_RUNTIME_SOURCE_REVISION" \
    --build-arg "CHARIOX_SOURCE_COMMIT=${CHARIOX_SOURCE_COMMIT:-}" \
    --build-arg "CHARIOX_RELEASE_VERSION=${CHARIOX_RELEASE_VERSION:-}" \
    -f "$REPO_ROOT/apps/kernel/slice-linux-docker/docker/Dockerfile" \
    -t "$image" \
    "$REPO_ROOT"
  if [[ "${CHARIOX_SLICE_BUILD_CONTEXT_DIGEST:-}" =~ ^sha256:[a-f0-9]{64}$ && -n "${CHARIOX_SLICE_PROTECTED_IMAGE_PROOF_ROOT:-}" ]]; then
    node "$REPO_ROOT/apps/kernel/slice-linux-docker/protected-image-proof.mjs" --record-standard-build "$image"
  fi
}

ensure_runtime_base_image() {
  if [[ "$SLICE_BUILD_IMAGE" != "always" ]] && image_runtime_compatible "$SLICE_BASE_IMAGE"; then
    return 0
  fi
  if [[ "$SLICE_BUILD_IMAGE" == "never" ]]; then
    fail "runtime image $SLICE_BASE_IMAGE is stale and build policy is never"
  fi
  build_standard_runtime_image "$SLICE_BASE_IMAGE"
}

build_image() {
  [[ -n "$SLICE_RELAY_PEER_PROTOCOL_VERSION" ]] \
    || fail "could not read relay peer protocol version from the kernel source"
  [[ -n "$SLICE_RUNTIME_SOURCE_REVISION" ]] \
    || fail "could not fingerprint the kernel and relay runtime source"
  if released_image_directory >/dev/null; then
    load_released_image "$SLICE_BASE_IMAGE"
  elif [[ -f "$SCRIPT_DIR/prebuilt/.managed-release" && "$SLICE_EXPLICIT_SOURCE_BUILD" != 1 ]]; then
    fail "prebuilt runtime image is missing; install the complete signed release before starting a slice"
  fi
  case "$SLICE_BUILD_IMAGE" in
    auto|always|never) ;;
    *) fail "CHARIOX_SLICE_BUILD_IMAGE must be auto, always, or never" ;;
  esac

  if [[ -n "$SLICE_SAVED_HOME_ARCHIVE" && "$SLICE_VIEWER_BACKEND" == selkies ]]; then
    [[ -f "$SLICE_SAVED_HOME_ARCHIVE" ]] \
      || fail "saved state migration required before selecting Selkies: saved home archive is missing at $SLICE_SAVED_HOME_ARCHIVE; no container or home-volume mutation was attempted."
    case "$SLICE_BUILD_IMAGE" in
      always)
        ensure_saved_state_capable_base
        ;;
      auto)
        if ! saved_state_image_compatible "$SLICE_IMAGE"; then
          ensure_saved_state_capable_base
        fi
        ;;
    esac
  fi
  require_saved_state_compatibility

  if [[ "$SLICE_BUILD_IMAGE" == "never" ]]; then
    if image_runtime_compatible "$SLICE_IMAGE"; then
      log "using compatible existing $SLICE_IMAGE"
      return 0
    fi
    if docker image inspect "$SLICE_IMAGE" >/dev/null 2>&1; then
      fail "runtime image $SLICE_IMAGE is stale and build policy is never"
    fi
    fail "Docker image $SLICE_IMAGE does not exist and build policy is never"
  fi

  if [[ "$SLICE_BUILD_IMAGE" == "auto" ]] && image_runtime_compatible "$SLICE_IMAGE"; then
    log "using compatible cached $SLICE_IMAGE (protocol $SLICE_RELAY_PEER_PROTOCOL_VERSION, runtime $SLICE_RUNTIME_SOURCE_REVISION)"
    return 0
  fi

  if [[ -n "$SLICE_SAVED_HOME_ARCHIVE" ]]; then
    if [[ "$SLICE_VIEWER_BACKEND" == selkies ]]; then
      log "preserving saved state image $SLICE_IMAGE after Selkies capability preflight"
      return 0
    fi
    ensure_runtime_base_image
    if ! docker image inspect "$SLICE_IMAGE" >/dev/null 2>&1; then
      if [[ -n "$SLICE_PRIVATE_HOST_ROOT" ]]; then
        fail "protected saved state image is missing; existing identity and saved state are preserved"
      fi
      log "saved state image $SLICE_IMAGE is missing; restoring the saved home archive on $SLICE_BASE_IMAGE"
      SLICE_IMAGE="$SLICE_BASE_IMAGE"
    fi
    log "preserving saved state image $SLICE_IMAGE; its worker runtime will be refreshed after startup"
    return 0
  fi

  # Cache preflight deliberately precedes opening the caller's Dockerfile.
  # Auto/never retain their existing cache behavior even if its path vanished.
  if [[ "${CHARIOX_SLICE_IMAGE_BUILD_CHECK_ONLY:-0}" == 1 ]]; then
    return 42
  fi

  if [[ -n "$SLICE_EXTENSION_DOCKERFILE" ]]; then
    ensure_runtime_base_image
    local target_arch
    target_arch="$(docker_target_arch)"
    log "building $SLICE_IMAGE"
    [[ -f "$SLICE_EXTENSION_DOCKERFILE" ]] || fail "extension Dockerfile not found: $SLICE_EXTENSION_DOCKERFILE"
    docker_build \
      --build-arg "TARGETARCH=$target_arch" \
      --build-arg "CHARIOX_SLICE_BASE_IMAGE=$SLICE_BASE_IMAGE" \
      --build-arg "CHARIOX_RELAY_PEER_PROTOCOL_VERSION=$SLICE_RELAY_PEER_PROTOCOL_VERSION" \
      --build-arg "CHARIOX_RUNTIME_SOURCE_REVISION=$SLICE_RUNTIME_SOURCE_REVISION" \
      -f "$SLICE_EXTENSION_DOCKERFILE" \
      -t "$SLICE_IMAGE" \
      "${SLICE_EXTENSION_BUILD_CONTEXT:-$(dirname "$SLICE_EXTENSION_DOCKERFILE")}"
    return 0
  fi
  build_standard_runtime_image "$SLICE_IMAGE"
}

# What Chariox itself owns in a slice, the worker's folder last: its revision file says that all of them are new.
SLICE_CHARIOX_FOLDERS=(opt/chariox-selkies opt/chariox-toolchain usr/local/libexec/chariox opt/chariox-slice)

# The sentence is for the person; the kernel passes a `[slice-image] error:` line on as it is.
fail_slice_update() {
  printf '[slice-image] error: %s\n' "$*" >&2
  exit 1
}

# Gives the space of a copy back that will not be used. The next start clears what is left all the same.
drop_slice_copy() {
  run_with_timeout 60 docker exec -u root "$SLICE_NAME" rm -rf /opt/.chariox-next >/dev/null 2>&1 || true
}

# Runs in the new image: names the Debian packages it has and the slice (its list comes on stdin) has not, then
# prints the size of all that has to be copied (`size`) or the files themselves as a tar stream (`copy`).
SLICE_UPDATE_SOURCE='
set -euo pipefail
mode=$1; shift
cd /; list=tmp/chariox-new-packages; mkdir "$list"
sort -u > /tmp/slice-packages
dpkg-query -W -f "\${binary:Package}\n" | sort -u | comm -13 /tmp/slice-packages - > /tmp/new-packages
: > "$list/status"; mkdir "$list/info"
while read -r package; do
  dpkg-query -s "$package" >> "$list/status"; echo >> "$list/status"
  dpkg-query --control-path "$package" | while read -r file; do cp "$file" "$list/info/"; done
  # The package list file is no control file, dpkg needs it all the same.
  for file in "/var/lib/dpkg/info/$package.list" "/var/lib/dpkg/info/${package%%:*}.list"; do [ ! -e "$file" ] || cp "$file" "$list/info/"; done
  dpkg-query -L "$package" | while read -r file; do [ -L "$file" ] || [ -f "$file" ] || continue; printf "%s\0" "${file#/}"; done
done < /tmp/new-packages > /tmp/new-files
if [ "$mode" = size ]; then
  { printf "%s\0" "$@" "$list"; cat /tmp/new-files; } | du -cm --files0-from=- | tail -n 1 | cut -f1
else
  { printf "%s\0" "$@" "$list"; cat /tmp/new-files; } | tar --numeric-owner --null -T - -cf -
fi
'

# Runs in the slice before a copy. A start that was killed can leave its copy running, and that one works in this folder.
SLICE_UPDATE_CLEAR='# clear
for attempt in {1..50}; do
  for process in $(find /proc/[0-9]*/cwd -maxdepth 0 -lname "/opt/.chariox-next*" -printf "%h\n"); do kill -9 "${process#/proc/}"; done
  ! rm -rf /opt/.chariox-next || exit 0
  sleep 0.2
done 2>/dev/null
exit 1
'

# Runs in the slice after everything is copied. A break here is repaired by the next start, which copies again.
SLICE_UPDATE_EXCHANGE='
set -euo pipefail
next=/opt/.chariox-next; list=$next/tmp/chariox-new-packages; worker=${!#}
for folder in "${@:1:$#-1}"; do rm -rf "/$folder"; mkdir -p "/${folder%/*}"; mv "$next/$folder" "/$folder"; done
if [ -s "$list/status" ]; then
  # A file the person put there stays.
  (cd "$next" && find . \( -path ./tmp -o -path "./$worker" \) -prune -o ! -type d -print0 | tar --null -T - -cf -) \
    | tar -C / --skip-old-files -xpf -
  cp -n "$list"/info/* /var/lib/dpkg/info/
  { echo; cat "$list/status"; } >> /var/lib/dpkg/status
  ldconfig
fi
rm -rf "/$worker"; mv "$next/$worker" "/$worker"
rm -rf "$next"
'

# An update never removes a slice's container: programs installed in it and files outside the home would go with it.
# The slice goes on, and only Chariox's own folders are exchanged for those of the new image. They are copied beside
# the old ones first, so a copy that does not finish leaves the slice as it was.
renew_chariox_folders() {
  local installed_revision=""
  installed_revision="$(run_with_timeout 20 docker exec -u slice "$SLICE_NAME" cat /opt/chariox-slice/runtime-source-revision 2>/dev/null || true)"
  [[ "$installed_revision" != "$SLICE_RUNTIME_SOURCE_REVISION" ]] || return 0
  local source_image="$SLICE_IMAGE"
  if ! image_runtime_compatible "$source_image"; then
    # Actions other than a start come here without a current image; they use the slice as it is.
    [[ -n "$SLICE_SAVED_HOME_ARCHIVE" ]] || return 0
    ensure_runtime_base_image
    source_image="$SLICE_BASE_IMAGE"
  fi

  log "updating Chariox in $SLICE_NAME; its programs and files stay"
  local packages needed_mb available_mb
  # Without a log: Docker would keep the whole stream in it, also when nothing reads it any more.
  local source=(run --rm -i "${DRILL_LABELS[@]}" --log-driver none --network none --user root --entrypoint bash "$source_image" -c "$SLICE_UPDATE_SOURCE" bash)
  packages="$(run_with_timeout 30 docker exec -u root "$SLICE_NAME" dpkg-query -W -f '${binary:Package}\n')" \
    || fail_slice_update "This virtual computer was not updated: the list of its programs could not be read. Nothing in it was changed. Start it again."
  run_with_timeout 60 docker exec -u root "$SLICE_NAME" bash -c "$SLICE_UPDATE_CLEAR" \
    || fail_slice_update "This virtual computer was not updated: an unfinished earlier update could not be cleared. Nothing in it was changed. Start it again."
  needed_mb="$(run_with_timeout 120 docker "${source[@]}" size "${SLICE_CHARIOX_FOLDERS[@]}" <<< "$packages")" || needed_mb=""
  [[ "$needed_mb" =~ ^[0-9]+$ ]] \
    || fail_slice_update "This virtual computer was not updated: the new version of Chariox could not be read. Nothing in it was changed. Start it again."
  # What every start needs stays free after the copy.
  needed_mb=$((needed_mb + 10#$SLICE_MIN_FREE_MB))
  available_mb="$(available_mb_for_path /opt || true)"
  if [[ "$available_mb" =~ ^[0-9]+$ ]] && (( available_mb < needed_mb )); then
    fail_slice_update "This virtual computer was not updated: that needs ${needed_mb} MB of free disk space and ${available_mb} MB are free. Nothing in it was changed. Make room, then start it again; the update goes on by itself."
  fi

  local docker_command=("$(type -P docker)")
  [[ -z "${CHARIOX_SLICE_MANAGED_DOCKER_HOST:-}" ]] || docker_command=(/usr/bin/docker --host "$CHARIOX_SLICE_MANAGED_DOCKER_HOST")
  # Both ends under one guard: the stream of about 2 GB goes from one to the other and not through this script.
  if ! run_with_timeout 1800 bash -c '
      set -o pipefail
      count=$1; shift; docker=("${@:1:$count}"); shift "$count"; slice=$1; shift
      "${docker[@]}" "$@" | "${docker[@]}" exec -i -u root "$slice" \
        sh -c "mkdir -m 700 /opt/.chariox-next && cd /opt/.chariox-next && exec tar -xpf -"' \
      bash "${#docker_command[@]}" "${docker_command[@]}" "$SLICE_NAME" "${source[@]}" copy "${SLICE_CHARIOX_FOLDERS[@]}" <<< "$packages"; then
    drop_slice_copy
    fail_slice_update "This virtual computer was not updated: copying the new version of Chariox into it did not finish. Nothing in it was changed. Start it again; the update goes on by itself."
  fi

  # A managed host trusts a container by its image. The kept one runs the new worker from here on; the start checks
  # that worker itself against this proof.
  if [[ -n "${CHARIOX_SLICE_PRIVATE_HOST_ROOT:-}" ]]; then
    node "$REPO_ROOT/apps/kernel/slice-linux-docker/protected-image-proof.mjs" --carry-to-updated-slice \
      "$(docker container inspect -f '{{.Image}}' "$SLICE_NAME")" "$(docker image inspect -f '{{.Id}}' "$source_image")" \
      || { drop_slice_copy; fail_slice_update "This virtual computer was not updated: the new version of Chariox could not be verified for it. Nothing in it was changed."; }
  fi

  # Only Chariox's own processes end; a service the person runs in the slice goes on.
  stop_chariox_processes
  run_with_timeout 300 docker exec -u root "$SLICE_NAME" bash -c "$SLICE_UPDATE_EXCHANGE" bash "${SLICE_CHARIOX_FOLDERS[@]}" \
    || fail_slice_update "The update of this virtual computer did not finish. Your programs and files are still in it. Start it again; the update goes on by itself."
  log "updated Chariox in $SLICE_NAME; its programs and files stayed"
}

probe_provider_sandbox_compatibility() {
  [[ "$SLICE_ALLOW_PROVIDER_SANDBOX_COMPATIBILITY" == "1" ]] || return 0
  log "probing nested provider sandbox compatibility"
  local probe_status=0
  # No --die-with-parent: docker exec's own starter is the first parent. When it exits just after
  # bwrap armed that option, the kernel kills bwrap without a word and a good slice fails to start.
  run_with_timeout 30 docker exec -u slice "$SLICE_NAME" \
    setpriv --no-new-privs \
    bwrap \
      --new-session \
      --unshare-user \
      --disable-userns \
      --unshare-pid \
      --cap-drop ALL \
      --ro-bind / / \
      --proc /proc \
      --dev /dev \
      -- /bin/true || probe_status=$?
  if [[ "$probe_status" -eq 124 ]]; then
    fail "provider sandbox compatibility probe failed: it did not finish within 30 seconds; Docker or this machine is too busy, start the slice again"
  elif [[ "$probe_status" -gt 128 ]]; then
    fail "provider sandbox compatibility probe failed: it was stopped by signal $((probe_status - 128)) before it finished; start the slice again"
  elif [[ "$probe_status" -ne 0 ]]; then
    fail "provider sandbox compatibility probe failed with status $probe_status; the selected Docker security boundary cannot create the Bubblewrap namespace required by provider sandboxes. On restricted Ubuntu hosts, load chariox-slice-provider.apparmor and select it with CHARIOX_SLICE_APPARMOR_PROFILE"
  fi
  log "provider sandbox compatibility probe passed"
}

apply_container_process_limit() {
  run_with_timeout 30 docker update --pids-limit "$SLICE_DOCKER_PIDS_LIMIT" "$SLICE_NAME" >/dev/null \
    || fail "failed to apply slice process limit; refusing to start services"
}

verify_container_nofile_limit() {
  local actual
  actual="$(run_with_timeout 20 docker inspect --format '{{range .HostConfig.Ulimits}}{{if eq .Name "nofile"}}{{.Soft}}:{{.Hard}}{{end}}{{end}}' "$SLICE_NAME" 2>/dev/null)" \
    || fail "failed to inspect the slice file-descriptor limit; refusing to start services"
  if [[ "$actual" != "$SLICE_DOCKER_NOFILE_LIMIT:$SLICE_DOCKER_NOFILE_LIMIT" ]]; then
    fail "slice file-descriptor limit is ${actual:-unset}, expected $SLICE_DOCKER_NOFILE_LIMIT:$SLICE_DOCKER_NOFILE_LIMIT; recreate the container before startup"
  fi
}

ensure_container() {
  require_saved_state_compatibility
  local created_container=0
  if [[ "$SLICE_RECREATE" == "1" ]] && container_exists; then
    log "recreating container $SLICE_NAME"
    run_with_timeout 60 docker rm -f "$SLICE_NAME" >/dev/null
  fi
  case "$SLICE_WORKSPACE_MOUNT_MODE" in
    rw|ro) ;;
    *) fail "CHARIOX_SLICE_WORKSPACE_MOUNT_MODE must be rw or ro" ;;
  esac
  case "$SLICE_ALLOW_UNCONFINED_SECCOMP" in
    0|1) ;;
    *) fail "CHARIOX_SLICE_ALLOW_UNCONFINED_SECCOMP must be 0 or 1" ;;
  esac
  case "$SLICE_ALLOW_PROVIDER_SANDBOX_COMPATIBILITY" in
    0|1) ;;
    *) fail "CHARIOX_SLICE_ALLOW_PROVIDER_SANDBOX_COMPATIBILITY must be 0 or 1" ;;
  esac

  if container_exists; then
    log "container $SLICE_NAME already exists"
    apply_container_process_limit
    verify_container_nofile_limit
  else
    log "creating container $SLICE_NAME"
    prepare_home_volume
    if [[ "${CHARIOX_SLICE_OWNED_WORKSPACE:-0}" == "1" ]]; then
      if docker volume inspect "$SLICE_WORKSPACE_SOURCE" >/dev/null 2>&1; then
        require_owned_workspace_volume
      else
        docker volume create "${DRILL_LABELS[@]}" --label "org.chariox.local.owner-slice=$SLICE_ID" \
          --label "org.chariox.local.owner-uid=$SLICE_WORKSPACE_OWNER" "$SLICE_WORKSPACE_SOURCE" >/dev/null \
          || fail "owned workspace creation failed"
      fi
    fi
    local docker_create_args=(
      "${DRILL_LABELS[@]}"
      --init
      --name "$SLICE_NAME"
      --hostname "$SLICE_HOSTNAME"
      --label "io.chariox.slice.id=$SLICE_ID"
      --label "io.chariox.slice.owner-kernel-id=$SLICE_OWNER_KERNEL_ID"
      --label "io.chariox.slice.owner-machine-id=$SLICE_OWNER_MACHINE_ID"
      --label "io.chariox.slice.runtime-name=$SLICE_NAME"
      --ulimit core=0:0
      --ulimit "nofile=$SLICE_DOCKER_NOFILE_LIMIT:$SLICE_DOCKER_NOFILE_LIMIT"
      --pids-limit "$SLICE_DOCKER_PIDS_LIMIT"
      --sysctl "net.ipv4.ip_local_reserved_ports=$SLICE_CODEX_PORT_RANGE,$SLICE_OPENCODE_PORT_RANGE"
      -e "CHARIOX_SLICE_VIEWER_BACKEND=$SLICE_VIEWER_BACKEND"
      -e "CHARIOX_SLICE_DISPLAY_MODE=${CHARIOX_SLICE_DISPLAY_MODE:-unknown}"
      -e "CHARIOX_SLICE_NOVNC_PORT=$SLICE_NOVNC_PORT"
      -e "CHARIOX_SLICE_SCREEN_GEOMETRY=${CHARIOX_SLICE_SCREEN_GEOMETRY:-1280x800x24}"
      -e "CHARIOX_SLICE_MIN_FREE_MB=$SLICE_MIN_FREE_MB"
      -p "127.0.0.1:$SLICE_CODEX_PORT:$SLICE_CODEX_PORT"
      -p "127.0.0.1:$SLICE_OPENCODE_PORT:$SLICE_OPENCODE_PORT"
      -p "127.0.0.1:$SLICE_CODEX_PORT_RANGE:$SLICE_CODEX_PORT_RANGE"
      -p "127.0.0.1:$SLICE_OPENCODE_PORT_RANGE:$SLICE_OPENCODE_PORT_RANGE"
      -p "127.0.0.1:$SLICE_KERNEL_PORT:$SLICE_KERNEL_PORT"
      -p "127.0.0.1:$SLICE_RELAY_PORT:$SLICE_RELAY_PORT"
      -p "127.0.0.1:$SLICE_NOVNC_PORT:$SLICE_NOVNC_PORT"
      -v "$SLICE_HOME_VOLUME:/home/slice"
      -v "$SLICE_WORKSPACE_SOURCE:/workspace:$SLICE_WORKSPACE_MOUNT_MODE"
      --add-host "host.docker.internal:host-gateway"
    )
    if [[ -n "$SLICE_PRIVATE_HOST_ROOT" ]]; then
      # The trusted host provisioner prepares and verifies this retained root.
      # Existing legacy containers are not retrofitted or migrated here.
      docker_create_args+=(
        -e "HOME=/home/slice"
        -e "CHARIOX_HOME=$SLICE_KERNEL_HOME"
        -e "CHARIOX_MANAGED_PROVIDER_HOME=$SLICE_PROVIDER_HOME"
        -e "GH_CONFIG_DIR=$SLICE_PROVIDER_HOME/.config/gh"
        -e "CHARIOX_SLICE_PRIVATE_ROOT=$SLICE_PRIVATE_ROOT"
        -v "$SLICE_PRIVATE_HOST_ROOT:$SLICE_PRIVATE_ROOT"
        -v "$SLICE_PRIVATE_HOST_ROOT/nssdb:/home/slice/.local/share/pki/nssdb"
        --tmpfs /tmp/chariox-slice-state:rw,nosuid,nodev,noexec,mode=0700,uid=1001,gid=1001
      )
    fi
    if disk_quota_enabled; then
      docker_create_args+=(--label "io.chariox.slice.disk-quota=xfs-project-v1")
    fi
    if [[ "$SLICE_ALLOW_PROVIDER_SANDBOX_COMPATIBILITY" == "1" ]]; then
      # The worker kernel launches providers through an inner bubblewrap user,
      # PID, and mount namespace. Docker's default seccomp, AppArmor, and
      # system-path masks block that setup before bubblewrap can install the
      # narrower provider boundary. Managed hosts use a dedicated rootless
      # daemon; explicit DEV enrollment uses a rootful unmapped engine.
      # The kernel enables this for local placements unless the user opts
      # out. These are Bubblewrap's documented setup capabilities; the provider receives
      # none of them because the inner sandbox uses --cap-drop ALL.
      docker_create_args+=(
        --cap-add SYS_ADMIN
        --cap-add NET_ADMIN
        --cap-add SYS_PTRACE
        --security-opt seccomp=unconfined
        --security-opt apparmor="$SLICE_APPARMOR_PROFILE"
        --security-opt systempaths=unconfined
      )
    elif [[ "$SLICE_ALLOW_UNCONFINED_SECCOMP" == "1" ]]; then
      docker_create_args+=(--security-opt seccomp=unconfined)
    else
      # Chromium still installs its own renderer namespace and seccomp sandbox.
      # Preserve Docker's default restrictions except the namespace syscalls
      # needed by that sandbox. No extra container capabilities are required.
      docker_create_args+=(--security-opt "seccomp=$SCRIPT_DIR/chromium-seccomp.json")
    fi
    if [[ "$SLICE_DEVELOPMENT_MOUNT_COUNT" -gt 0 ]]; then
      docker_create_args+=(-e "CHARIOX_MANAGED_WORKSPACE_ROOT_COUNT=$SLICE_DEVELOPMENT_MOUNT_COUNT")
      for ((mount_index = 0; mount_index < SLICE_DEVELOPMENT_MOUNT_COUNT; mount_index++)); do
        mount_variable="CHARIOX_SLICE_DEVELOPMENT_MOUNT_${mount_index}"
        mount_source_variable="${mount_variable}_SOURCE"
        development_mount="${!mount_variable:-}"
        development_mount_source="${!mount_source_variable:-$development_mount}"
        [[ -n "$development_mount" ]] || fail "slice development mount $mount_index is missing"
        docker_create_args+=(-e "CHARIOX_MANAGED_WORKSPACE_ROOT_${mount_index}=$development_mount")
        docker_create_args+=(-v "$development_mount_source:$development_mount:$SLICE_WORKSPACE_MOUNT_MODE")
      done
    elif [[ "$SLICE_WORKSPACE" != "/workspace" ]]; then
      docker_create_args+=(-v "$SLICE_WORKSPACE_SOURCE:$SLICE_WORKSPACE:$SLICE_WORKSPACE_MOUNT_MODE")
    fi
    if [[ -n "$SLICE_DOCKER_MEMORY" ]]; then
      docker_create_args+=(
        --memory "$SLICE_DOCKER_MEMORY"
        --memory-swap "$SLICE_DOCKER_MEMORY"
      )
    fi
    if [[ -n "$SLICE_DOCKER_CPUS" ]]; then
      docker_create_args+=(--cpus "$SLICE_DOCKER_CPUS")
    fi
    local create_status=0
    if run_with_timeout 60 docker create "${docker_create_args[@]}" "$SLICE_IMAGE" >/dev/null; then
      create_status=0
    else
      create_status=$?
    fi
    if [[ "$create_status" -ne 0 ]]; then
      if container_exists; then
        log "docker create returned $create_status but container exists; continuing"
      else
        return "$create_status"
      fi
    fi
    created_container=1
  fi

  apply_layer_disk_quota
  if ! container_running; then
    apply_both_disk_quotas
    log "starting container $SLICE_NAME"
    reconcile_stopped_browser_lifetimes
    local start_status=0
    if run_with_timeout 60 docker start "$SLICE_NAME" >/dev/null; then
      start_status=0
    else
      start_status=$?
    fi
    if [[ "$start_status" -ne 0 ]]; then
      if [[ "$start_status" -eq 124 ]]; then
        if wait_for_container_running 24 5; then
          log "docker start timed out ($start_status) but container is running; continuing"
        else
          log "docker start returned $start_status and container did not report running yet; continuing to verify with setup commands"
        fi
      else
        fail "failed to start container $SLICE_NAME (exit status $start_status)"
      fi
    fi
  fi

  run_with_timeout 30 docker exec -u root "$SLICE_NAME" rm -f \
    /home/slice/.chariox/daemon/config.json \
    /tmp/chariox-slice-state/cloud-relay-config.json \
    || fail "failed to scrub legacy Cloud relay credentials from the slice"

  if [[ "$created_container" == "1" ]]; then
    run_with_timeout 30 docker exec -u root "$SLICE_NAME" bash -lc "mkdir -p /home/slice/.local/share /home/slice/.config /home/slice/.cache && chown -R slice:slice /home/slice" \
      || log "home directory ownership refresh unavailable; continuing"
    prepare_development_workspace_access
  fi
  renew_chariox_folders
  configure_stable_machine_identity
  configure_chromium_browser_policy
  configure_slice_state_directory
  refresh_slice_support_files
  probe_provider_sandbox_compatibility
}

prepare_development_workspace_access() {
  # Managed publication ACLs are prepared by the broker's host: the rootless
  # container cannot chown files owned by an unmapped host uid. Ordinary Docker
  # publications need access for the image's non-root worker as well.
  if [[ -n "${CHARIOX_SLICE_MANAGED_DOCKER_HOST:-}" || -n "${CHARIOX_SLICE_BROKER_PREPARED_PUBLICATION_ACCESS:-}" || "$SLICE_DEVELOPMENT_MOUNT_COUNT" -eq 0 ]]; then
    return
  fi
  local mounts=() index variable
  for ((index = 0; index < SLICE_DEVELOPMENT_MOUNT_COUNT; index++)); do
    variable="CHARIOX_SLICE_DEVELOPMENT_MOUNT_${index}"
    mounts+=("${!variable:?missing development workspace mount}")
  done
  run_with_timeout 120 docker exec -i -u root "$SLICE_NAME" python3 - "${mounts[@]}" \
    < "$SCRIPT_DIR/prepare-development-workspace-access.py" \
    || fail "failed to prepare development workspace access"
}

reconcile_stopped_browser_lifetimes() {
  run_with_timeout 40 python3 "$SCRIPT_DIR/reconcile-stopped-browser-lifetimes.py" "$SLICE_NAME" \
    "$SLICE_ID" "$SLICE_OWNER_KERNEL_ID" "$SLICE_OWNER_MACHINE_ID" >/dev/null \
    || fail "stopped browser lifetime reconciliation failed for $SLICE_NAME"
}

recover_existing_container() {
  container_exists || fail "slice container $SLICE_NAME does not exist; cannot recover failed state save"
  apply_both_disk_quotas
  apply_container_process_limit
  verify_container_nofile_limit
  local paused
  paused="$(run_with_timeout 20 docker inspect -f '{{.State.Paused}}' "$SLICE_NAME")" \
    || fail "failed to inspect slice pause state before recovery"
  case "$paused" in
    true)
      log "unpausing existing container $SLICE_NAME before recovery"
      run_with_timeout 30 docker unpause "$SLICE_NAME" >/dev/null \
        || fail "failed to unpause slice container $SLICE_NAME before recovery"
      ;;
    false) ;;
    *) fail "invalid slice pause state before recovery" ;;
  esac
  if ! container_running; then
    log "restarting existing container $SLICE_NAME after failed state save"
    reconcile_stopped_browser_lifetimes
    local restart_status=0
    if run_with_timeout 60 docker start "$SLICE_NAME" >/dev/null; then
      restart_status=0
    else
      restart_status=$?
    fi
    if [[ "$restart_status" -ne 0 ]] \
      && { [[ "$restart_status" -ne 124 ]] || ! wait_for_container_running 24 5; }; then
      fail "failed to restart existing container $SLICE_NAME after failed state save"
    fi
  fi
  run_with_timeout 30 docker exec -u root "$SLICE_NAME" rm -f \
    /home/slice/.chariox/daemon/config.json \
    /tmp/chariox-slice-state/cloud-relay-config.json \
    || fail "failed to scrub legacy Cloud relay credentials from the slice"
  configure_stable_machine_identity
  configure_chromium_browser_policy
  configure_slice_state_directory
  refresh_slice_support_files
}

ensure_protected_runtime_barrier() {
  if [[ -n "${CHARIOX_SLICE_PRIVATE_HOST_ROOT:-}" ]]; then
    # This reserved runtime tree is installed by the signed provisioner. Keep
    # ordinary slice applications from replacing code after its hash is pinned.
    # Legacy layouts are deliberately untouched.
    run_with_timeout 30 docker exec -u root "$SLICE_NAME" sh -ec '
      for path in / /opt /opt/chariox-slice /opt/chariox-slice/bin /opt/chariox-slice/bin/chariox-kernel; do
        test ! -L "$path" || exit 1
      done
      chown -hR root:root /opt/chariox-slice
      find /opt/chariox-slice -type d -exec chmod 0755 {} +
      find /opt/chariox-slice -type f -exec chmod go-w {} +
    ' || fail "protected runtime ownership could not be established"
    node "$REPO_ROOT/apps/kernel/slice-linux-docker/protected-first-boot.mjs"
  fi
}

# The slice kernel starts provider processes only inside a cgroup of its own
# (runtime::containment), which needs the container's cgroup namespace writable
# by `slice`. Docker mounts it read-only, and every container start mounts it
# again. A one-shot sidecar in the slice's PID namespace is the only process
# ever given CAP_SYS_ADMIN (with SYS_CHROOT and CHOWN for nsenter and chown,
# and SYS_PTRACE to open the namespaces of the slice's first process, which
# runs as `slice`): it enters the slice's mount and cgroup namespaces, mounts
# the slice's own cgroup there read-write, hands its root to `slice`, and exits.
# Rootless Docker binds the host's cgroup mount in read-only for good, so it
# cannot be remounted; the fresh mount goes on a small tmpfs over it, as the
# same mount cannot sit twice on one mount point. The slice container, its
# kernel and providers never hold a capability, and no host cgroup is mounted
# into the slice.
delegate_slice_cgroup() {
  local slice_uid
  slice_uid="$(run_with_timeout 20 docker exec -u slice "$SLICE_NAME" id -u)" \
    || fail "could not read the slice user's id; stop then start this slice"
  [[ "$slice_uid" =~ ^[1-9][0-9]*$ ]] || fail "unexpected slice user id: $slice_uid"
  run_with_timeout 60 docker run --rm "${DRILL_LABELS[@]}" \
    --pid "container:$SLICE_NAME" --network none --user root \
    --cap-drop ALL --cap-add SYS_ADMIN --cap-add SYS_CHROOT --cap-add CHOWN --cap-add SYS_PTRACE \
    --security-opt apparmor=unconfined --security-opt no-new-privileges \
    --entrypoint nsenter "$SLICE_IMAGE" \
    --target 1 --mount --cgroup -- \
    sh -ec 'mount -t tmpfs -o size=4k,mode=0755 none /sys/fs/cgroup && mount -t cgroup2 -o nosuid,nodev,noexec cgroup2 /sys/fs/cgroup && cd /sys/fs/cgroup && chown "$0" . cgroup.procs cgroup.threads cgroup.subtree_control' "$slice_uid" \
    || fail "could not give the slice kernel a cgroup of its own; stop then start this slice"
}

start_slice_services() {
  if [[ "${CHARIOX_SLICE_OWNED_WORKSPACE:-0}" == "1" ]]; then
    run_with_timeout 30 docker exec -u root "$SLICE_NAME" chown 1001:1001 /workspace \
      || fail "owned workspace ownership failed"
  fi
  ensure_protected_runtime_barrier
  if [[ "$SLICE_IMPORT_PROVIDER_AUTH" == "1" ]]; then
    import_provider_auth
  fi
  if [[ "$SLICE_START_DESKTOP" == "1" ]]; then
    require_slice_free_space "desktop" /home/slice /tmp
    run_required_phase desktop exec_slice_with_timeout 120 bash -lc "/opt/chariox-slice/slice-screen.sh start"
  fi
  if [[ "$SLICE_START_RUNTIME" == "1" ]]; then
    require_slice_free_space "runtime" /home/slice /tmp
    delegate_slice_cgroup
    run_required_phase runtime exec_slice /opt/chariox-slice/start-runtime.sh
  fi
  if [[ "$SLICE_START_PROVIDER_SERVERS" == "1" ]]; then
    run_required_phase provider-servers exec_slice /opt/chariox-slice/start-providers.sh
  fi
}

ensure_auth_target_container() {
  require_docker
  if ! container_exists; then
    fail "slice container $SLICE_NAME does not exist; start the slice before importing or removing provider auth"
  fi
  apply_container_process_limit
  verify_container_nofile_limit
  if ! container_running; then
    log "starting container $SLICE_NAME"
    reconcile_stopped_browser_lifetimes
    run_with_timeout 60 docker start "$SLICE_NAME" >/dev/null || fail "failed to start container $SLICE_NAME"
  fi
  run_with_timeout 30 docker exec -u root "$SLICE_NAME" rm -f \
    /home/slice/.chariox/daemon/config.json \
    /tmp/chariox-slice-state/cloud-relay-config.json \
    || fail "failed to scrub legacy Cloud relay credentials from the slice"
}

exec_slice_with_timeout() {
  local seconds="$1"
  shift
  local relay_env_args=()
  if [[ -n "$SLICE_PRIVATE_HOST_ROOT" ]]; then
    relay_env_args+=(
      -e "CHARIOX_HOME=$SLICE_KERNEL_HOME"
      -e "CHARIOX_MANAGED_PROVIDER_HOME=$SLICE_PROVIDER_HOME"
      -e "CHARIOX_SLICE_PRIVATE_ROOT=$SLICE_PRIVATE_ROOT"
    )
  fi
  # Forward a provisioner-supplied binding, including partial values so kernel
  # boot validation rejects incomplete identities rather than running unbound.
  local binding_name
  for binding_name in \
    CHARIOX_ROOM_ENVIRONMENT_HOME_KERNEL_ID \
    CHARIOX_ROOM_ENVIRONMENT_HOME_PUBLIC_KEY \
    CHARIOX_ROOM_ENVIRONMENT_SESSION_ID \
    CHARIOX_ROOM_ENVIRONMENT_SLICE_ID; do
    if [[ -n "${!binding_name+x}" ]]; then
      relay_env_args+=(-e "$binding_name=${!binding_name}")
    fi
  done
  if [[ "$SLICE_DEVELOPMENT_MOUNT_COUNT" -gt 0 ]]; then
    relay_env_args+=(-e "CHARIOX_MANAGED_WORKSPACE_ROOT_COUNT=$SLICE_DEVELOPMENT_MOUNT_COUNT")
    local mount_index mount_variable development_mount
    for ((mount_index = 0; mount_index < SLICE_DEVELOPMENT_MOUNT_COUNT; mount_index++)); do
      mount_variable="CHARIOX_SLICE_DEVELOPMENT_MOUNT_${mount_index}"
      development_mount="${!mount_variable:-}"
      [[ -n "$development_mount" ]] || fail "slice development mount $mount_index is missing"
      relay_env_args+=(-e "CHARIOX_MANAGED_WORKSPACE_ROOT_${mount_index}=$development_mount")
    done
  fi
  local relay_token_path="/tmp/chariox-slice-state/relay-token"
  local relay_token_input
  relay_token_input="$(mktemp "${TMPDIR:-/tmp}/chariox-slice-relay-token.XXXXXX")"
  trap 'rm -f "$relay_token_input"' RETURN
  chmod 600 "$relay_token_input"
  printf '%s' "$SLICE_RELAY_TOKEN" >"$relay_token_input"
  run_with_timeout 30 docker exec -u slice "$SLICE_NAME" mkdir -p /tmp/chariox-slice-state
  if ! run_with_file_stdin_timeout 30 "$relay_token_input" docker exec -i -u slice "$SLICE_NAME" \
    sh -c 'umask 077; cat > /tmp/chariox-slice-state/relay-token'; then
    rm -f "$relay_token_input"
    fail "failed to transfer the slice relay token"
  fi
  rm -f "$relay_token_input"
  trap - RETURN
  if [[ -n "$SLICE_CLOUD_RELAY_CONFIG_HOST_PATH" || -n "$SLICE_CLOUD_RELAY_CONFIG_JSON" ]]; then
    local cloud_relay_config_path="/tmp/chariox-slice-state/cloud-relay-config.json"
    if [[ -n "$SLICE_CLOUD_RELAY_CONFIG_HOST_PATH" && -f "$SLICE_CLOUD_RELAY_CONFIG_HOST_PATH" ]]; then
      run_with_timeout 30 docker exec -u root "$SLICE_NAME" mkdir -p /tmp/chariox-slice-state
      run_with_timeout 30 docker cp -L "$SLICE_CLOUD_RELAY_CONFIG_HOST_PATH" "$SLICE_NAME:$cloud_relay_config_path"
      run_with_timeout 30 docker exec -u root "$SLICE_NAME" chown slice:slice "$cloud_relay_config_path"
      run_with_timeout 30 docker exec -u root "$SLICE_NAME" chmod 600 "$cloud_relay_config_path"
    else
      run_with_timeout 30 docker exec -i -u slice "$SLICE_NAME" bash -lc "set -euo pipefail; umask 077; mkdir -p /tmp/chariox-slice-state; cat > '$cloud_relay_config_path'" <<<"$SLICE_CLOUD_RELAY_CONFIG_JSON"
    fi
    relay_env_args+=(-e CHARIOX_SLICE_CLOUD_RELAY_CONFIG_PATH="$cloud_relay_config_path")
  fi
  relay_env_args+=(-e CHARIOX_SLICE_RELAY_TOKEN_FILE="$relay_token_path")
  if [[ -n "$SLICE_RELAY_URL" ]]; then
    relay_env_args+=(-e CHARIOX_SLICE_RELAY_URL="$SLICE_RELAY_URL")
  fi
  run_with_timeout "$seconds" docker exec \
    -e CHARIOX_SLICE_MIN_FREE_MB="$SLICE_MIN_FREE_MB" \
    -e CHARIOX_SLICE_CODEX_PORT="$SLICE_CODEX_PORT" \
    -e CHARIOX_SLICE_OPENCODE_PORT="$SLICE_OPENCODE_PORT" \
    -e CHARIOX_SLICE_CODEX_PORT_RANGE="$SLICE_CODEX_PORT_RANGE" \
    -e CHARIOX_SLICE_OPENCODE_PORT_RANGE="$SLICE_OPENCODE_PORT_RANGE" \
    -e CHARIOX_SLICE_PROVIDER_BIND_HOST="$SLICE_PROVIDER_BIND_HOST" \
    -e CHARIOX_SLICE_KERNEL_PORT="$SLICE_KERNEL_PORT" \
    -e CHARIOX_SLICE_MCP_PORT="$SLICE_MCP_PORT" \
    -e CHARIOX_SLICE_RELAY_PORT="$SLICE_RELAY_PORT" \
    -e CHARIOX_SLICE_NOVNC_PORT="$SLICE_NOVNC_PORT" \
    -e CHARIOX_SLICE_VIEWER_BACKEND="$SLICE_VIEWER_BACKEND" \
    "${relay_env_args[@]}" \
    -e CHARIOX_SLICE_DAEMON_ID="$SLICE_DAEMON_ID" \
    -e CHARIOX_SLICE_DAEMON_ALIAS="$SLICE_DAEMON_ALIAS" \
    -e CHARIOX_SLICE_MACHINE_ID="$SLICE_MACHINE_ID" \
    -e CHARIOX_SLICE_MACHINE_ALIAS="$SLICE_MACHINE_ALIAS" \
    -e CHARIOX_SLICE_ID="$SLICE_ID" \
    -e CHARIOX_SLICE_OWNER_KERNEL_ID="$SLICE_OWNER_KERNEL_ID" \
    -e CHARIOX_SLICE_OWNER_MACHINE_ID="$SLICE_OWNER_MACHINE_ID" \
    -e CHARIOX_SLICE_OWNER_PUBLIC_KEY="$SLICE_OWNER_PUBLIC_KEY" \
    -e CHARIOX_SLICE_SCREEN_GEOMETRY="${CHARIOX_SLICE_SCREEN_GEOMETRY:-1280x800x24}" \
    -e CHARIOX_MANAGED_PROVIDER_ISOLATION_PROBE="$MANAGED_PROVIDER_ISOLATION_PROBE" \
    -u slice \
    "$SLICE_NAME" \
    "$@"
}

exec_slice() {
  exec_slice_with_timeout 90 "$@"
}

slice_screen_diagnostics() {
  log "slice screen diagnostics"
  run_with_timeout 30 docker exec -u slice "$SLICE_NAME" bash -lc "
    set +e
    /opt/chariox-slice/slice-screen.sh status
    echo '--- processes'
    pgrep -af 'Xvfb|openbox|x11vnc|websockify|chromium' || true
    echo '--- logs'
    for log_file in /opt/chariox-slice/logs/xvfb.log /opt/chariox-slice/logs/openbox.log /opt/chariox-slice/logs/x11vnc.log /opt/chariox-slice/logs/novnc.log /opt/chariox-slice/logs/chromium-gui.log; do
      echo \"==== \${log_file}\"
      tail -n 40 \"\${log_file}\" 2>/dev/null || true
    done
  " 2>&1 \
    | sed -E \
        -e 's/(([Aa][Uu][Tt][Hh][Oo][Rr][Ii][Zz][Aa][Tt][Ii][Oo][Nn])"?[[:space:]]*[:=][[:space:]]*).*/\1[REDACTED]/g' \
        -e 's/(([Tt][Oo][Kk][Ee][Nn]|[Pp][Aa][Ss][Ss][Ww][Oo][Rr][Dd]|[Ss][Ee][Cc][Rr][Ee][Tt]|[Cc][Rr][Ee][Dd][Ee][Nn][Tt][Ii][Aa][Ll])"?[[:space:]]*[:=][[:space:]]*).*/\1[REDACTED]/g' \
        -e 's/([Bb][Ee][Aa][Rr][Ee][Rr][[:space:]]+)[^[:space:]]+/\1[REDACTED]/g' \
    >&2 || log "slice screen diagnostics unavailable"
}

run_required_phase() {
  local label="$1"
  shift
  log "starting phase: $label"
  local status=0
  "$@" || status=$?
  if [[ "$status" -eq 0 ]]; then
    log "completed phase: $label"
    return 0
  fi
  log "phase failed: $label (status $status)"
  case "$label" in
    desktop)
      slice_screen_diagnostics
      ;;
  esac
  return "$status"
}

copy_provider_auth_file() {
  local source_path="$1"
  local target_path="$2"
  local label="$3"

  if [[ ! -f "$source_path" ]]; then
    log "$label auth not found at $source_path; skipping"
    return 0
  fi

  local auth_writer auth_program_q target_q
  auth_writer="$(cat "$SCRIPT_DIR/provider-auth-file.cjs")"
  printf -v auth_program_q '%q' "$auth_writer"
  printf -v target_q '%q' "$target_path"
  run_with_file_stdin_timeout 90 "$source_path" docker exec -i -u slice "$SLICE_NAME" \
    bash -lc "node -e $auth_program_q import $target_q"
  log "imported $label auth into $target_path"
}

remove_provider_auth_file() {
  local target_path="$1"
  local auth_writer auth_program_q target_q
  auth_writer="$(cat "$SCRIPT_DIR/provider-auth-file.cjs")"
  printf -v auth_program_q '%q' "$auth_writer"
  printf -v target_q '%q' "$target_path"
  exec_slice bash -lc "node -e $auth_program_q remove $target_q"
}

import_provider_auth() {
  ensure_auth_target_container
  require_slice_free_space "provider-auth" /home/slice /tmp
  case "$SLICE_AUTH_PROVIDER" in
    all)
      import_codex_auth
      import_opencode_auth
      import_claude_auth
      import_antigravity_auth
      import_github_auth
      ;;
    codex)
      import_codex_auth
      ;;
    opencode|opencode:*)
      import_opencode_auth
      ;;
    claude)
      import_claude_auth
      ;;
    antigravity)
      import_antigravity_auth
      ;;
    github)
      import_github_auth
      ;;
    *)
      fail "unsupported provider auth import: $SLICE_AUTH_PROVIDER"
      ;;
  esac
}

remove_provider_auth() {
  ensure_auth_target_container
  case "$SLICE_AUTH_PROVIDER" in
    all)
      remove_codex_auth
      remove_opencode_auth
      remove_claude_auth
      remove_antigravity_auth
      remove_github_auth
      ;;
    codex)
      remove_codex_auth
      ;;
    opencode|opencode:*)
      remove_opencode_auth
      ;;
    claude)
      remove_claude_auth
      ;;
    antigravity)
      remove_antigravity_auth
      ;;
    github)
      remove_github_auth
      ;;
    *)
      fail "unsupported provider auth removal: $SLICE_AUTH_PROVIDER"
      ;;
  esac
}

import_codex_auth() {
  copy_provider_auth_file "$SLICE_CODEX_AUTH" "$SLICE_ACCOUNT_ROOT/codex/$SLICE_ACCOUNT_PROFILE/codex/auth.json" "Codex"
}

remove_codex_auth() {
  remove_provider_auth_file "$SLICE_ACCOUNT_ROOT/codex/$SLICE_ACCOUNT_PROFILE/codex/auth.json"
  log "removed Codex auth from slice"
}

import_opencode_auth() {
  copy_provider_auth_file "$SLICE_OPENCODE_AUTH" "$SLICE_ACCOUNT_ROOT/opencode/$SLICE_ACCOUNT_PROFILE/data/opencode/credentials.json" "OpenCode"
}

remove_opencode_auth() {
  exec_slice bash -lc "rm -rf '$SLICE_ACCOUNT_ROOT/opencode/$SLICE_ACCOUNT_PROFILE/data/opencode' '$SLICE_ACCOUNT_ROOT/opencode/$SLICE_ACCOUNT_PROFILE/config/opencode' '$SLICE_ACCOUNT_ROOT/opencode/$SLICE_ACCOUNT_PROFILE/state/opencode'"
  log "removed OpenCode auth from slice"
}

import_claude_auth() {
  local claude_root="$SLICE_ACCOUNT_ROOT/claude/$SLICE_ACCOUNT_PROFILE/claude"
  copy_provider_auth_file "$SLICE_CLAUDE_SETTINGS" "$claude_root/settings.json" "Claude settings"
  copy_provider_auth_file "$SLICE_CLAUDE_STATS" "$claude_root/stats-cache.json" "Claude stats"
}

remove_claude_auth() {
  exec_slice bash -lc "rm -rf '$SLICE_ACCOUNT_ROOT/claude/$SLICE_ACCOUNT_PROFILE/claude'"
  log "removed Claude auth from slice"
}

import_antigravity_auth() {
  local antigravity_dir="$SLICE_ACCOUNT_ROOT/antigravity/$SLICE_ACCOUNT_PROFILE/antigravity/antigravity-acp"
  copy_provider_auth_file "$SLICE_ANTIGRAVITY_OAUTH_TOKEN" "$antigravity_dir/antigravity-oauth-token" "Antigravity OAuth token"
  if [[ -f "$SLICE_ANTIGRAVITY_JETSKI_STATE" ]]; then
    copy_provider_auth_file "$SLICE_ANTIGRAVITY_JETSKI_STATE" "$antigravity_dir/jetski_state.pbtxt" "Antigravity state"
  else
    # Clear stale optional companion state so replacing an account never mixes previous state.
    remove_provider_auth_file "$antigravity_dir/jetski_state.pbtxt"
  fi
}

remove_antigravity_auth() {
  local antigravity_dir="$SLICE_ACCOUNT_ROOT/antigravity/$SLICE_ACCOUNT_PROFILE/antigravity/antigravity-acp"
  remove_provider_auth_file "$antigravity_dir/antigravity-oauth-token"
  remove_provider_auth_file "$antigravity_dir/jetski_state.pbtxt"
  log "removed Antigravity auth from slice"
}

import_github_auth() {
  if ! command -v gh >/dev/null 2>&1; then
    log "GitHub CLI is not installed on the kernel host; skipping GitHub auth import"
    return 0
  fi

  local token_tmp
  token_tmp="$(mktemp "${TMPDIR:-/tmp}/chariox-github-token.XXXXXX")"
  trap 'rm -f "$token_tmp"' RETURN
  chmod 600 "$token_tmp"
  if [[ -n "$SLICE_GITHUB_TOKEN_FILE" ]]; then
    if [[ -s "$SLICE_GITHUB_TOKEN_FILE" ]]; then
      cp "$SLICE_GITHUB_TOKEN_FILE" "$token_tmp"
    elif [[ "$SLICE_AUTH_PROVIDER" == "github" ]]; then
      rm -f "$token_tmp"
      fail "GitHub auth import requires an explicit managed credential input"
    else
      rm -f "$token_tmp"
      log "GitHub auth has no explicit managed credential input; skipping"
      return 0
    fi
  elif ! run_with_timeout 30 gh auth token --hostname "$SLICE_GITHUB_HOST" >"$token_tmp" 2>/dev/null || [[ ! -s "$token_tmp" ]]; then
      rm -f "$token_tmp"
      log "GitHub auth is not configured on the kernel host; skipping"
      return 0
  fi

  if ! run_with_timeout 30 docker exec -u slice "$SLICE_NAME" bash -lc "command -v gh >/dev/null 2>&1"; then
    rm -f "$token_tmp"
    log "GitHub CLI is not installed in the slice image; skipping GitHub auth import"
    return 0
  fi

  local import_status=0
  run_with_file_stdin_timeout 90 "$token_tmp" docker exec -i -u slice "$SLICE_NAME" bash -lc "
    set -euo pipefail
    export HOME='$SLICE_PROVIDER_HOME'
    install -d -m 0700 \"\$HOME/.config/gh\" '/home/slice/.config'
    gh auth login --hostname '$SLICE_GITHUB_HOST' --git-protocol https --with-token >/dev/null
    gh auth setup-git --hostname '$SLICE_GITHUB_HOST' >/dev/null
    if [[ -z '$SLICE_PRIVATE_HOST_ROOT' && ! -e '/home/slice/.config/gh' ]]; then
      ln -s \"$SLICE_PROVIDER_HOME/.config/gh\" '/home/slice/.config/gh'
    fi
    if ! HOME='/home/slice' git config --global --get-all include.path 2>/dev/null \
      | grep -Fxq \"$SLICE_PROVIDER_HOME/.gitconfig\"; then
      HOME='/home/slice' git config --global --add include.path \"$SLICE_PROVIDER_HOME/.gitconfig\"
    fi
  " || import_status=$?
  rm -f "$token_tmp"
  trap - RETURN
  if [[ "$import_status" != "0" ]]; then
    fail "failed to import GitHub auth into slice"
  fi
  log "imported GitHub auth from the kernel host"
}

remove_github_auth() {
  exec_slice bash -lc "
    set +e
    export HOME='$SLICE_PROVIDER_HOME'
    gh auth logout --hostname '$SLICE_GITHUB_HOST' >/dev/null 2>&1
    git config --global --remove-section credential.https://'$SLICE_GITHUB_HOST' >/dev/null 2>&1
    git config --global --remove-section credential.https://gist.'$SLICE_GITHUB_HOST' >/dev/null 2>&1
    HOME='/home/slice' git config --global --unset-all include.path '$SLICE_PROVIDER_HOME/.gitconfig' >/dev/null 2>&1
    if [[ -L '/home/slice/.config/gh' \
      && \"\$(readlink '/home/slice/.config/gh')\" == '$SLICE_PROVIDER_HOME/.config/gh' ]]; then
      rm -f '/home/slice/.config/gh'
    fi
    exit 0
  "
  log "removed GitHub auth from slice"
}

print_provider_auth_status() {
  if ! exec_slice_with_timeout 30 bash -lc "
    set +e
    probe() {
      local label=\"\$1\"
      shift
      local status
      # Auth/status harness output may contain credentials. Retain only the
      # command label and exit classification, never either probe stream.
      if command -v timeout >/dev/null 2>&1; then
        timeout 8s \"\$@\" >/dev/null 2>&1
        status=\$?
      else
        \"\$@\" >/dev/null 2>&1
        status=\$?
      fi
      case \$status in
        0) printf '%s auth status probe completed\\n' \"\$label\" ;;
        124) printf '%s auth probe timed out\\n' \"\$label\" ;;
        *) printf '%s auth unavailable (exit %s)\\n' \"\$label\" \"\$status\" ;;
      esac
      return \$status
    }
    echo '--- provider auth'
    probe codex codex login status || true
    probe opencode opencode auth list --standalone || true
    probe claude claude auth status --text || probe claude claude auth status || true
  "; then
    log "provider auth status diagnostics unavailable"
  fi
}

provider_login_command() {
  case "$SLICE_LOGIN_PROVIDER" in
    codex)
      printf '%s\n' "CODEX_HOME='$SLICE_ACCOUNT_ROOT/codex/$SLICE_ACCOUNT_PROFILE/codex' codex login --device-auth"
      ;;
    opencode|opencode:openai)
      printf '%s\n' "XDG_DATA_HOME='$SLICE_ACCOUNT_ROOT/opencode/$SLICE_ACCOUNT_PROFILE/data' XDG_CONFIG_HOME='$SLICE_ACCOUNT_ROOT/opencode/$SLICE_ACCOUNT_PROFILE/config' XDG_STATE_HOME='$SLICE_ACCOUNT_ROOT/opencode/$SLICE_ACCOUNT_PROFILE/state' XDG_CACHE_HOME='$SLICE_ACCOUNT_ROOT/opencode/$SLICE_ACCOUNT_PROFILE/cache' OPENCODE_CONFIG_DIR='$SLICE_ACCOUNT_ROOT/opencode/$SLICE_ACCOUNT_PROFILE/config/opencode' opencode auth login --standalone"
      ;;
    claude|claude:claudeai)
      printf '%s\n' "CLAUDE_CONFIG_DIR='$SLICE_ACCOUNT_ROOT/claude/$SLICE_ACCOUNT_PROFILE/claude' claude auth login"
      ;;
    antigravity)
      printf '%s\n' "CHARIOX_ANTIGRAVITY_GEMINI_DIR='$SLICE_ACCOUNT_ROOT/antigravity/$SLICE_ACCOUNT_PROFILE/antigravity' GEMINI_HOME='$SLICE_ACCOUNT_ROOT/antigravity/$SLICE_ACCOUNT_PROFILE/antigravity' AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 AGY_CLI_DISABLE_AUTO_UPDATE=1 agy acp --gemini-dir '$SLICE_ACCOUNT_ROOT/antigravity/$SLICE_ACCOUNT_PROFILE/antigravity' --app-data-dir antigravity-acp --login"
      ;;
    github)
      printf '%s\n' "export HOME='$SLICE_PROVIDER_HOME' && install -d -m 0700 \"\$HOME/.config/gh\" '/home/slice/.config' && gh auth login --hostname '$SLICE_GITHUB_HOST' --git-protocol https --web && gh auth setup-git --hostname '$SLICE_GITHUB_HOST' && { [[ -n '$SLICE_PRIVATE_HOST_ROOT' || -e '/home/slice/.config/gh' ]] || ln -s '$SLICE_PROVIDER_HOME/.config/gh' '/home/slice/.config/gh'; } && { HOME='/home/slice' git config --global --get-all include.path 2>/dev/null | grep -Fxq '$SLICE_PROVIDER_HOME/.gitconfig' || HOME='/home/slice' git config --global --add include.path '$SLICE_PROVIDER_HOME/.gitconfig'; }"
      ;;
    *)
      fail "unsupported slice provider login: $SLICE_LOGIN_PROVIDER"
      ;;
  esac
}

start_provider_login() {
  ensure_container
  require_slice_free_space "provider-login" /home/slice /tmp
  local safe_provider
  safe_provider="$(printf '%s' "$SLICE_LOGIN_PROVIDER" | tr -c 'A-Za-z0-9_.-' '-')"
  local session_name="chariox-slice-login-${safe_provider}"
  local login_logs="/opt/chariox-slice/logs"
  if [[ -n "$SLICE_PRIVATE_HOST_ROOT" ]]; then login_logs="$SLICE_PRIVATE_ROOT/runtime/logs"; fi
  local log_file="$login_logs/provider-login-${safe_provider}.log"
  local command_text
  command_text="$(provider_login_command)"
  log "starting $SLICE_LOGIN_PROVIDER login in $session_name"
  run_with_timeout 30 docker exec -u slice "$SLICE_NAME" bash -lc "
    set -euo pipefail
    mkdir -p '$login_logs'
    rm -f '$log_file'
    screen -S '$session_name' -X quit >/dev/null 2>&1 || true
    screen -dmS '$session_name' bash -lc \"set +e; $command_text 2>&1 | tee -a '$log_file'; printf '\\n[chariox] provider login exited with status %s\\n' \\\${PIPESTATUS[0]} | tee -a '$log_file'; exec bash\"
  " || log "provider login start command did not confirm; continuing with screen fallback"
  sleep 3
  local login_output=""
  login_output="$(run_with_timeout 30 docker exec -u slice "$SLICE_NAME" bash -lc "cat '$log_file' 2>/dev/null || true")" || true
  if [[ -n "$login_output" ]]; then
    printf '%s\n' "$login_output"
  else
    printf '[chariox] provider login started in screen session %s; open the slice screen or slice logs to continue\n' "$session_name"
  fi
}

print_status() {
  log "container: $SLICE_NAME"
  if ! exec_slice_with_timeout 30 bash -lc "
    set +e
    probe() {
      local label=\"\$1\"
      shift
      if command -v timeout >/dev/null 2>&1; then
        timeout 8s \"\$@\"
        local status=\$?
        if [[ \$status -eq 124 ]]; then
          printf '%s probe timed out\\n' \"\$label\" >&2
        fi
        return \$status
      fi
      \"\$@\"
      return \$?
    }
    echo '--- versions'
    probe node node --version || true
    probe npm npm --version || true
    probe codex codex --version || true
    probe opencode opencode --version || true
    probe claude claude --version || true
    probe agy agy --version || true
    probe chromium chromium --version || true
    probe tesseract tesseract --version | head -n 1 || true
    echo '--- browser smoke'
    if probe chromium-headless chromium --headless=new --disable-gpu --dump-dom 'data:text/html,slice-browser-ok' >/tmp/chromium-smoke.out 2>/tmp/chromium-smoke.err; then
      grep -q 'slice-browser-ok' /tmp/chromium-smoke.out && echo chromium=headless-ok
    else
      cat /tmp/chromium-smoke.err 2>/dev/null || true
      echo chromium=headless-unavailable
    fi
    echo '--- desktop'
    probe slice-screen /opt/chariox-slice/slice-screen.sh status || true
    echo '--- binaries'
    probe binaries ls -l /opt/chariox-slice/bin || true
    echo '--- processes'
    probe processes pgrep -af 'chariox-kernel|chariox-relay|codex app-server|opencode serve' || true
    echo '--- logs'
    probe logs ls -1 /opt/chariox-slice/logs || true
  "; then
    log "status diagnostics unavailable"
  fi
  print_provider_auth_status
}

stop_chariox_processes() {
  docker exec -u slice "$SLICE_NAME" bash -lc "
    screen -S chariox-slice-relay -X quit >/dev/null 2>&1 || true
    screen -S chariox-slice-kernel -X quit >/dev/null 2>&1 || true
    /opt/chariox-slice/slice-screen.sh stop >/dev/null 2>&1 || true
  " || true
}

stop_container() {
  local all_names running_names
  all_names="$(docker ps -a --format '{{.Names}}')" || fail "failed to inspect containers before stop"
  if ! grep -Fxq "$SLICE_NAME" <<< "$all_names"; then
    log "container $SLICE_NAME does not exist"
    return 0
  fi
  running_names="$(docker ps --format '{{.Names}}')" || fail "failed to inspect running containers before stop"
  if grep -Fxq "$SLICE_NAME" <<< "$running_names"; then
    log "stopping slice processes in $SLICE_NAME"
    stop_chariox_processes
    docker stop "$SLICE_NAME" >/dev/null
  else
    log "container $SLICE_NAME is already stopped"
  fi
}

require_owned_workspace_volume() {
  [[ "$(docker volume inspect --format '{{index .Labels "org.chariox.local.owner-slice"}}' "$SLICE_WORKSPACE_SOURCE")" == "$SLICE_ID" ]] || fail "foreign owned workspace volume"
  [[ "$(docker volume inspect --format '{{index .Labels "org.chariox.local.owner-uid"}}' "$SLICE_WORKSPACE_SOURCE")" == "$SLICE_WORKSPACE_OWNER" ]] || fail "foreign owned workspace owner"
}

# Only explicit deletion removes the owned workspace; restore and recreation keep it.
remove_owned_workspace_volume() {
  [[ "${CHARIOX_SLICE_OWNED_WORKSPACE:-0}" == "1" ]] || return 0
  docker volume inspect "$SLICE_WORKSPACE_SOURCE" >/dev/null 2>&1 || return 0
  require_owned_workspace_volume
  log "removing volume $SLICE_WORKSPACE_SOURCE"
  docker volume rm "$SLICE_WORKSPACE_SOURCE" >/dev/null
}

destroy_container() {
  stop_container
  local all_names volume_inspection volume_status=0
  all_names="$(docker ps -a --format '{{.Names}}')" || fail "failed to inspect containers before removal"
  if grep -Fxq "$SLICE_NAME" <<< "$all_names"; then
    log "removing container $SLICE_NAME"
    docker rm "$SLICE_NAME" >/dev/null
  fi
  if volume_inspection="$(docker volume inspect "$SLICE_HOME_VOLUME" 2>&1)"; then
    log "removing volume $SLICE_HOME_VOLUME"
    docker volume rm "$SLICE_HOME_VOLUME" >/dev/null
  else
    volume_status=$?
    if ! volume_inspect_reports_not_found "$volume_inspection" "$volume_status"; then
      fail "failed to inspect home volume before removal"
    fi
  fi
}

restore_slice_state() {
  require_docker
  [[ -n "$SLICE_SAVED_HOME_ARCHIVE" ]] || fail "restore-state requires a saved home archive"
  build_image
  if [[ -n "${CHARIOX_SLICE_RESTORE_GENERATION:-}" ]]; then
    # Materialize and durably verify the fresh generation while the old
    # container/home still exist. Never remove retained previous data here.
    prepare_home_volume
    node "$REPO_ROOT/apps/kernel/slice-linux-docker/protected-home-generation.mjs" --require-ready \
      || fail "restored home generation is incomplete; previous home is preserved"
    stop_container
    if container_exists; then run_with_timeout 30 docker rm "$SLICE_NAME" >/dev/null; fi
  else
    destroy_container
  fi
  ensure_container
  ensure_protected_runtime_barrier
  stop_container
  log "saved slice state restored; container remains stopped"
}

main() {
  local action="${1:-provision}"
  if [[ -n "$SLICE_DISK_LAYER_MB" || -n "$SLICE_DISK_HOME_MB" ]]; then
    [[ "$SLICE_DISK_LAYER_MB" =~ ^[1-9][0-9]{0,9}$ && "$SLICE_DISK_HOME_MB" =~ ^[1-9][0-9]{0,9}$ ]] \
      || fail "CHARIOX_SLICE_DISK_LAYER_MB and CHARIOX_SLICE_DISK_HOME_MB must both be positive integers"
    (( SLICE_DISK_LAYER_MB <= 4294967295 && SLICE_DISK_HOME_MB <= 4294967295 )) \
      || fail "disk quota limits must fit u32 MiB values"
  fi
  case "$action" in
    -h|--help|help|status|stop|destroy) ;;
    *)
      if [[ ! "$SLICE_DOCKER_PIDS_LIMIT" =~ ^[1-9][0-9]{0,9}$ ]] || (( SLICE_DOCKER_PIDS_LIMIT > 2147483647 )); then
        fail "CHARIOX_SLICE_DOCKER_PIDS_LIMIT must be an integer from 1 to 2147483647"
      fi
      if [[ ! "$SLICE_DOCKER_NOFILE_LIMIT" =~ ^[1-9][0-9]{0,6}$ ]] \
        || (( SLICE_DOCKER_NOFILE_LIMIT < 1024 || SLICE_DOCKER_NOFILE_LIMIT > 1048576 )); then
        fail "CHARIOX_SLICE_DOCKER_NOFILE_LIMIT must be an integer from 1024 to 1048576"
      fi
      ;;
  esac
  case "$action" in
    -h|--help|help)
      usage
      ;;
    build-source-image)
      require_docker
      SLICE_EXPLICIT_SOURCE_BUILD=1
      build_image
      ;;
    build-image)
      require_docker
      build_image
      ;;
    provision)
      require_docker
      build_image
      ensure_container
      start_slice_services
      log "provision completed; use status or logs actions for diagnostics"
      ;;
    restore-state)
      restore_slice_state
      ;;
    recover)
      require_docker
      recover_existing_container
      start_slice_services
      log "failed-save recovery completed; existing container and home state preserved"
      ;;
    status)
      require_docker
      print_status
      ;;
    stop)
      require_docker
      stop_container
      ;;
    destroy)
      require_docker
      destroy_container
      remove_owned_workspace_volume
      ;;
    import-provider-auth)
      require_docker
      import_provider_auth
      log "provider auth import completed; account summaries are extracted by the home kernel"
      ;;
    remove-provider-auth)
      require_docker
      remove_provider_auth
      log "provider auth removal completed; account summaries are reconciled by the home kernel"
      ;;
    start-provider-login)
      require_docker
      start_provider_login
      ;;
    login-codex)
      require_docker
      ensure_container
      docker exec -it -u slice "$SLICE_NAME" codex login --device-auth
      ;;
    logout-codex)
      require_docker
      ensure_container
      exec_slice codex logout
      ;;
    login-opencode)
      require_docker
      ensure_container
      docker exec -it -u slice "$SLICE_NAME" opencode auth login --standalone
      ;;
    logout-opencode)
      require_docker
      ensure_container
      docker exec -it -u slice "$SLICE_NAME" opencode auth logout --standalone
      ;;
    start-desktop)
      require_docker
      ensure_container
      require_slice_free_space "desktop" /home/slice /tmp
      run_required_phase desktop exec_slice_with_timeout 120 bash -lc "/opt/chariox-slice/slice-screen.sh start"
      ;;
    validate-screen)
      require_docker
      ensure_container
      exec_slice /opt/chariox-slice/validate-screen.sh prepare
      exec_slice /opt/chariox-slice/validate-screen.sh interact
      ;;
    start-runtime)
      require_docker
      ensure_container
      require_slice_free_space "runtime" /home/slice /tmp
      if [[ -n "${CHARIOX_SLICE_PRIVATE_HOST_ROOT:-}" ]]; then
        node "$REPO_ROOT/apps/kernel/slice-linux-docker/protected-first-boot.mjs"
      fi
      delegate_slice_cgroup
      exec_slice /opt/chariox-slice/start-runtime.sh
      ;;
    start-providers)
      require_docker
      ensure_container
      require_slice_free_space "provider-servers" /home/slice /tmp
      exec_slice /opt/chariox-slice/start-providers.sh
      ;;
    shell)
      require_docker
      ensure_container
      docker exec -it -u slice "$SLICE_NAME" bash
      ;;
    *)
      usage
      fail "unknown action: $action"
      ;;
  esac
}

if [[ "${1:-}" == copy-support-files ]]; then
  SLICE_INSIDE_GUARDED_STEP=1
  copy_slice_support_files
  exit 0
fi
SLICE_RUNTIME_SOURCE_REVISION="$(runtime_source_revision)"
main "$@"
