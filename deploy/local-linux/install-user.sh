#!/usr/bin/env bash
# The ordinary-user half of a local Linux Chariox install; it never needs root.
# Once an administrator has run install-root.sh for this user, this installs the
# kernel as the systemd --user unit chariox-kernel.service and starts it. The
# kernel then installs, updates and runs Apps itself.
#
#   install-user.sh install --kernel PATH   the chariox-kernel binary to run; the
#                                           bundled chariox CLI and App worker
#                                           are installed beside the kernel
#   install-user.sh uninstall               stop and remove the unit; ~/.chariox is kept
#
# Every change is printed; a repeated install with the same binary changes nothing
# and leaves the kernel running.
set -euo pipefail
umask 077

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
KERNEL=$HOME/.local/bin/chariox-kernel
CLI=$HOME/.local/bin/chariox
# The kernel opens its App workers only beside itself and trusts them only when they are not writable by their owner.
WORKER=$HOME/.local/bin/chariox-app-wasm-worker
NODE_WORKER=$HOME/.local/bin/chariox-app-node-worker
START=$HOME/.local/lib/chariox/start-kernel.sh
UNIT=$HOME/.config/systemd/user/chariox-kernel.service
NODE_ENV_FILE=$HOME/.config/chariox/node-runtime.env
SERVICE=chariox-kernel.service

say() { printf '[chariox-install] %s\n' "$*"; }
die() { printf '[chariox-install] error: %s\n' "$*" >&2; exit 1; }
usage() { echo "usage: install-user.sh install --kernel PATH [--node PATH] | install-user.sh uninstall"; }
# put SOURCE DEST MODE: copy unless DEST already has the same bytes and mode.
# Returns 1 when unchanged.
put() {
  if [[ -f "$2" && ! -L "$2" ]] && [[ "$(stat -c %a -- "$2")" == "${3#0}" ]] && cmp -s -- "$1" "$2"; then
    say "unchanged $2"
    return 1
  fi
  say "install $2"
  install -D -m "$3" -- "$1" "$2.chariox-new" && mv -f -- "$2.chariox-new" "$2" || die "failed to install $2"
}

verify_trusted_dir_chain() {
  local dir=$1
  local euid=$2
  local depth=0
  while true; do
    [[ -d "$dir" ]] || return 1
    local uid mode
    uid=$(stat -c %u -- "$dir" 2>/dev/null || true)
    mode=$(stat -c %a -- "$dir" 2>/dev/null || true)
    [[ -n "$uid" && -n "$mode" ]] || return 1
    if (( uid != 0 && uid != euid )); then
      return 1
    fi
    if (( (8#$mode & 022) != 0 )); then
      # Allow root-owned sticky ancestors (e.g. /tmp) above the immediate parent.
      if (( depth == 0 || uid != 0 || (8#$mode & 01000) == 0 )); then
        return 1
      fi
    fi
    [[ "$dir" == "/" ]] && break
    dir=$(dirname -- "$dir")
    depth=$((depth + 1))
  done
  return 0
}

resolve_node_bin() {
  local requested=${1:-}
  local kernel_dir=$2
  local candidate=
  if [[ -n "$requested" ]]; then
    candidate=$requested
  elif [[ -n "${CHARIOX_NODE_BIN:-}" ]]; then
    candidate=$CHARIOX_NODE_BIN
  elif [[ -x "$kernel_dir/node" ]]; then
    candidate="$kernel_dir/node"
  else
    candidate=$(command -v node 2>/dev/null || true)
  fi
  [[ -n "$candidate" ]] || die "Node.js >= 22 is required for Node Apps; install Node.js 22+ LTS or pass --node PATH"
  [[ "$candidate" == /* ]] || die "Node.js binary path must be absolute: $candidate"
  [[ "$candidate" != *$'\n'* ]] || die "Node.js binary path must not contain newlines"
  local euid
  euid=$(id -u)
  verify_trusted_dir_chain "$(dirname -- "$candidate")" "$euid" \
    || die "$candidate is in an untrusted or group/world-writable directory; install Node.js in a trusted non-shared location"
  candidate=$(realpath -e -- "$candidate" 2>/dev/null) || die "Node.js binary not found: $candidate"
  [[ -f "$candidate" && -x "$candidate" ]] || die "$candidate is not an executable file"
  verify_trusted_dir_chain "$(dirname -- "$candidate")" "$euid" \
    || die "$candidate is in an untrusted or group/world-writable directory; install Node.js in a trusted non-shared location"
  local file_uid file_mode
  file_uid=$(stat -c %u -- "$candidate" 2>/dev/null || true)
  file_mode=$(stat -c %a -- "$candidate" 2>/dev/null || true)
  if (( file_uid != 0 && file_uid != euid )) || (( (8#${file_mode:-777} & 022) != 0 )); then
    die "$candidate is untrusted or writable by group/other; install Node.js in a trusted non-shared location"
  fi
  local version major
  version=$("$candidate" --version 2>/dev/null || true)
  if [[ ! "$version" =~ ^v([0-9]+)\. ]]; then
    die "could not determine Node.js version from $candidate (got: $version)"
  fi
  major=${BASH_REMATCH[1]}
  (( major >= 22 )) || die "Node.js >= 22 is required for Node Apps; $candidate is $version"
  printf '%s\n' "$candidate"
}

# Validate and stage $NODE_ENV_FILE BEFORE any installed binary is modified so
# a refused install never leaves partially upgraded binaries on disk.
STAGED_NODE_ENV=
STAGED_NODE_ENV_LINE=
cleanup_staged_node_env() {
  if [[ -n "$STAGED_NODE_ENV" ]]; then
    rm -f -- "$STAGED_NODE_ENV"
  fi
}
trap cleanup_staged_node_env EXIT

# Sets STAGED_NODE_ENV (non-empty when an update must be committed) or exits via die.
stage_node_env() {
  local node_bin=$1
  local line="CHARIOX_NODE_BIN=$node_bin"
  local env_dir
  env_dir=$(dirname -- "$NODE_ENV_FILE")
  local tmp="$NODE_ENV_FILE.chariox-new"
  [[ ! -L "$env_dir" ]] || die "$env_dir must not be a symlink"
  [[ -d "$env_dir" && -w "$env_dir" ]] || die "$env_dir is not a writable directory"
  [[ ! -L "$NODE_ENV_FILE" ]] || die "$NODE_ENV_FILE must not be a symlink"
  [[ ! -e "$NODE_ENV_FILE" || -f "$NODE_ENV_FILE" ]] || die "$NODE_ENV_FILE must be a regular file"
  [[ ! -L "$tmp" ]] || die "$tmp must not be a symlink"
  rm -f -- "$tmp" || die "failed to clear staging file $tmp"
  STAGED_NODE_ENV="$tmp"
  STAGED_NODE_ENV_LINE="$line"
  printf '%s\n' "$line" > "$tmp" || die "failed to write $tmp"
  chmod 0600 "$tmp" || die "failed to set mode on $tmp"
  if [[ -f "$NODE_ENV_FILE" && ! -L "$NODE_ENV_FILE" ]]; then
    local existing_mode
    existing_mode=$(stat -c %a -- "$NODE_ENV_FILE" 2>/dev/null || true)
    [[ -n "$existing_mode" ]] || die "failed to stat $NODE_ENV_FILE"
    if [[ "$existing_mode" == "600" ]] && cmp -s -- "$tmp" "$NODE_ENV_FILE"; then
      rm -f -- "$tmp" || die "failed to remove staging file $tmp"
      STAGED_NODE_ENV=
      return 0
    fi
  fi
  return 0
}

# Commits the pre-staged $NODE_ENV_FILE. Returns 0 if updated, 10 if unchanged.
commit_node_env() {
  if [[ -z "$STAGED_NODE_ENV" ]]; then
    say "unchanged $NODE_ENV_FILE"
    return 10
  fi
  [[ ! -L "$NODE_ENV_FILE" ]] || die "$NODE_ENV_FILE must not be a symlink"
  mv -f -- "$STAGED_NODE_ENV" "$NODE_ENV_FILE" || die "failed to publish $NODE_ENV_FILE"
  STAGED_NODE_ENV=
  say "configure $NODE_ENV_FILE ($STAGED_NODE_ENV_LINE)"
  return 0
}

[[ "$(id -u)" != 0 ]] || die "run this as the kernel's ordinary user, not root"
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
command=${1:-}; shift || true
case "$command" in
  install)
    kernel=
    node_arg=
    while [[ $# -gt 0 ]]; do
      case "$1" in
        --kernel) kernel=${2:?--kernel needs a path}; shift 2 ;;
        --node) node_arg=${2:?--node needs a path}; shift 2 ;;
        *) usage >&2; die "unknown argument: $1" ;;
      esac
    done
    [[ -n "$kernel" ]] || { usage >&2; exit 2; }
    kernel=$(realpath -e -- "$kernel") || die "no file $kernel"
    [[ -f "$kernel" && -x "$kernel" ]] || die "$kernel is not an executable file"
    worker=$(dirname -- "$kernel")/chariox-app-wasm-worker
    [[ -f "$worker" && -x "$worker" ]] || die "$worker is missing; an installed kernel cannot run any App without the worker built with it"
    node_worker=$(dirname -- "$kernel")/chariox-app-node-worker
    [[ -f "$node_worker" && -x "$node_worker" ]] || die "$node_worker is missing; an installed kernel cannot run Node Apps without the worker built with it"
    cli=$(dirname -- "$kernel")/chariox
    [[ -f "$cli" && -x "$cli" ]] || die "$cli is missing; use the chariox CLI bundled with this kernel"
    node_bin=$(resolve_node_bin "$node_arg" "$(dirname -- "$kernel")")
    restart=0
    install -d -m 0700 "$HOME/.chariox" "$HOME/.chariox/logs" "$HOME/.config/chariox"
    stage_node_env "$node_bin"
    put "$cli" "$CLI" 0755 || :
    put "$worker" "$WORKER" 0555 && restart=1
    put "$node_worker" "$NODE_WORKER" 0555 && restart=1
    put "$kernel" "$KERNEL" 0755 && restart=1
    put "$here/start-kernel.sh" "$START" 0755 && restart=1
    node_env_rc=0
    commit_node_env || node_env_rc=$?
    if (( node_env_rc == 0 )); then
      restart=1
    elif (( node_env_rc != 10 )); then
      die "failed to configure $NODE_ENV_FILE (exit $node_env_rc)"
    fi
    if put "$here/chariox-kernel.service" "$UNIT" 0644; then
      restart=1
      say "reload systemd --user units"
      systemctl --user daemon-reload
    fi
    systemctl --user is-enabled --quiet "$SERVICE" 2>/dev/null || { say "enable $SERVICE"; systemctl --user enable --quiet "$SERVICE"; }
    if ! systemctl --user is-active --quiet "$SERVICE"; then
      say "start $SERVICE"
      systemctl --user start "$SERVICE"
    elif (( restart )); then
      say "restart $SERVICE"
      systemctl --user restart "$SERVICE"
    else
      say "unchanged $SERVICE (running)"
    fi
    systemctl --user is-active --quiet "$SERVICE" || die "$SERVICE did not start; see journalctl --user -u $SERVICE"
    say "done: the kernel runs as $(id -un) (systemctl --user status $SERVICE)"
    ;;
  uninstall)
    [[ $# -eq 0 ]] || { usage >&2; exit 2; }
    if systemctl --user is-active --quiet "$SERVICE" || systemctl --user is-enabled --quiet "$SERVICE" 2>/dev/null; then
      say "stop and disable $SERVICE"
      systemctl --user disable --now --quiet "$SERVICE"
    fi
    for path in "$UNIT" "$START" "$KERNEL" "$CLI" "$WORKER" "$NODE_WORKER" "$NODE_ENV_FILE"; do
      if [[ -e "$path" || -L "$path" ]]; then say "remove $path"; rm -f -- "$path"; fi
    done
    systemctl --user daemon-reload
    say "done: kept $HOME/.chariox. Apps keep their storage until they are uninstalled with their data"
    ;;
  -h|--help|help) usage ;;
  *) usage >&2; exit 2 ;;
esac
