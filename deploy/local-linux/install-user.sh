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
CODEC_DIR=$HOME/.local/lib/chariox/display-codecs
CODEC_FILES=(libavcodec.so.61 libavutil.so.59 COPYING.LGPLv2.1 FFMPEG-NOTICE.txt)
NODE_WORKER=$HOME/.local/bin/chariox-app-node-worker
START=$HOME/.local/lib/chariox/start-kernel.sh
UNIT=$HOME/.config/systemd/user/chariox-kernel.service
NODE_ENV_FILE=$HOME/.config/chariox/node-runtime.env
LOCK_DIR=$HOME/.local/share/chariox
INSTALL_LOCK=$LOCK_DIR/.install.lock
SERVICE=chariox-kernel.service

say() { printf '[chariox-install] %s\n' "$*"; }
warn() { printf '[chariox-install] rollback warning: %s\n' "$*" >&2; }
die() { printf '[chariox-install] error: %s\n' "$*" >&2; exit 1; }
usage() { echo "usage: install-user.sh install --kernel PATH [--node PATH] | install-user.sh uninstall"; }

TX_ACTIVE=0
TX_COUNT=0
TX_TARGETS=()
TX_KIND=()
TX_MODES=()
TX_LINK_TARGETS=()
BACKUP_DIR=
STAGED_TEMP_FILE=
STAGED_NODE_ENV=
STAGED_NODE_ENV_LINE=
RELOAD_REQUEST_FILES=()

backup_target() {
  local dest=$1
  if (( TX_ACTIVE == 0 )); then
    return 0
  fi
  local idx=$TX_COUNT
  TX_TARGETS+=("$dest")
  if [[ -L "$dest" ]]; then
    local link_target
    link_target=$(readlink -- "$dest") || die "failed to read symlink target for $dest"
    TX_KIND+=(symlink)
    TX_MODES+=("")
    TX_LINK_TARGETS+=("$link_target")
  elif [[ -f "$dest" ]]; then
    local orig_mode
    orig_mode=$(stat -c %a -- "$dest" 2>/dev/null || true)
    [[ -n "$orig_mode" ]] || die "failed to stat $dest for backup"
    cp -p -- "$dest" "$BACKUP_DIR/$idx.bin" || die "failed to back up $dest"
    TX_KIND+=(file)
    TX_MODES+=("$orig_mode")
    TX_LINK_TARGETS+=("")
  else
    TX_KIND+=(absent)
    TX_MODES+=("")
    TX_LINK_TARGETS+=("")
  fi
  TX_COUNT=$((TX_COUNT + 1))
}

rollback_install() {
  local i=$TX_COUNT
  while (( i > 0 )); do
    i=$((i - 1))
    local dest=${TX_TARGETS[$i]}
    case "${TX_KIND[$i]}" in
      file)
        local orig_mode=${TX_MODES[$i]}
        local dest_dir restore_tmp
        dest_dir=$(dirname -- "$dest")
        restore_tmp=$(mktemp "$dest_dir/.$(basename -- "$dest").chariox-restore.XXXXXX") || {
          warn "failed to create restore temp file for $dest"
          continue
        }
        if ! install -m "$orig_mode" -- "$BACKUP_DIR/$i.bin" "$restore_tmp" || ! mv -f -- "$restore_tmp" "$dest"; then
          rm -f -- "$restore_tmp" || warn "failed to remove temporary restore file $restore_tmp"
          warn "failed to restore $dest"
        fi
        ;;
      symlink)
        local link_target=${TX_LINK_TARGETS[$i]}
        if ! ln -sfn -- "$link_target" "$dest"; then
          warn "failed to restore symlink $dest -> $link_target"
        fi
        ;;
      absent)
        if ! rm -f -- "$dest"; then
          warn "failed to remove $dest during rollback"
        fi
        ;;
    esac
  done
}

cleanup_on_exit() {
  if (( TX_ACTIVE == 1 )); then
    rollback_install
  fi
  if [[ -n "$STAGED_TEMP_FILE" ]]; then
    rm -f -- "$STAGED_TEMP_FILE" 2>/dev/null || true
  fi
  if [[ -n "$STAGED_NODE_ENV" ]]; then
    rm -f -- "$STAGED_NODE_ENV" 2>/dev/null || true
  fi
  cleanup_reload_deadline_files
  if [[ -n "$BACKUP_DIR" ]]; then
    rm -rf -- "$BACKUP_DIR" 2>/dev/null || true
  fi
}
trap cleanup_on_exit EXIT

acquire_install_lock() {
  [[ ! -L "$LOCK_DIR" ]] || die "$LOCK_DIR must not be a symlink"
  install -d -m 0700 "$LOCK_DIR" || die "failed to create $LOCK_DIR"
  [[ ! -L "$INSTALL_LOCK" ]] || die "$INSTALL_LOCK must not be a symlink"
  [[ ! -e "$INSTALL_LOCK" || -f "$INSTALL_LOCK" ]] || die "$INSTALL_LOCK must be a regular file"
  exec 9>>"$INSTALL_LOCK" || die "failed to open install lock $INSTALL_LOCK"
  flock -x 9 || die "failed to acquire install lock $INSTALL_LOCK"
  [[ ! -L "$INSTALL_LOCK" ]] || die "$INSTALL_LOCK must not be a symlink"
}

# put SOURCE DEST MODE: copy unless DEST already has the same bytes and mode.
# Returns 1 when unchanged.
put() {
  if [[ -f "$2" && ! -L "$2" ]] && [[ "$(stat -c %a -- "$2")" == "${3#0}" ]] && cmp -s -- "$1" "$2"; then
    say "unchanged $2"
    return 1
  fi
  backup_target "$2"
  say "install $2"
  local dest_dir tmp
  dest_dir=$(dirname -- "$2")
  mkdir -p -- "$dest_dir" || die "failed to create directory $dest_dir"
  tmp=$(mktemp "$dest_dir/.$(basename -- "$2").chariox-new.XXXXXX") || die "failed to stage $2"
  STAGED_TEMP_FILE=$tmp
  install -m "$3" -- "$1" "$tmp" && mv -f -- "$tmp" "$2" || die "failed to install $2"
  STAGED_TEMP_FILE=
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

# Validate and stage $NODE_ENV_FILE using a per-run unique mktemp path BEFORE
# any installed binary is modified so a refused install never leaves partially
# upgraded binaries on disk.
# Sets STAGED_NODE_ENV (non-empty when an update must be committed) or exits via die.
stage_node_env() {
  local node_bin=$1
  local line="CHARIOX_NODE_BIN=$node_bin"
  local env_dir
  env_dir=$(dirname -- "$NODE_ENV_FILE")
  [[ ! -L "$env_dir" ]] || die "$env_dir must not be a symlink"
  [[ -d "$env_dir" && -w "$env_dir" ]] || die "$env_dir is not a writable directory"
  [[ ! -L "$NODE_ENV_FILE" ]] || die "$NODE_ENV_FILE must not be a symlink"
  [[ ! -e "$NODE_ENV_FILE" || -f "$NODE_ENV_FILE" ]] || die "$NODE_ENV_FILE must be a regular file"
  local tmp
  tmp=$(mktemp "$env_dir/.node-runtime.env.chariox-new.XXXXXX") || die "failed to create staging file in $env_dir"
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
  backup_target "$NODE_ENV_FILE"
  mv -f -- "$STAGED_NODE_ENV" "$NODE_ENV_FILE" || die "failed to publish $NODE_ENV_FILE"
  STAGED_NODE_ENV=
  say "configure $NODE_ENV_FILE ($STAGED_NODE_ENV_LINE)"
  return 0
}

service_main_pid() {
  local pid
  pid=$(systemctl --user show --property MainPID --value "$SERVICE" 2>/dev/null || true)
  if [[ "$pid" =~ ^[1-9][0-9]*$ ]]; then
    printf '%s\n' "$pid"
    return 0
  fi
  return 1
}

# Returns 0 iff the running service PID is executing the exact currently installed $KERNEL inode.
kernel_pid_runs_installed() {
  local pid=$1
  local exe_target exe_id installed_id
  exe_target=$(readlink -- "/proc/$pid/exe" 2>/dev/null || true)
  [[ -n "$exe_target" && "$exe_target" != *" (deleted)" ]] || return 1
  exe_id=$(stat -L -c '%d:%i' -- "/proc/$pid/exe" 2>/dev/null || true)
  installed_id=$(stat -L -c '%d:%i' -- "$KERNEL" 2>/dev/null || true)
  [[ -n "$exe_id" && "$exe_id" == "$installed_id" ]]
}

# Moves $KERNEL onto a fresh inode (identical bytes/mode) when only workers or codecs changed,
# so /proc/$MAINPID/exe transitions to "(deleted)" until the kernel completes in-place execv.
restage_kernel_for_reload() {
  [[ ! -L "$KERNEL" && -f "$KERNEL" ]] || die "$KERNEL is not a regular file"
  local dest_dir tmp
  dest_dir=$(dirname -- "$KERNEL")
  tmp=$(mktemp "$dest_dir/.$(basename -- "$KERNEL").chariox-new.XXXXXX") || die "failed to stage $KERNEL for reload"
  STAGED_TEMP_FILE=$tmp
  install -m 0755 -- "$KERNEL" "$tmp" && mv -f -- "$tmp" "$KERNEL" || die "failed to restage $KERNEL for reload"
  STAGED_TEMP_FILE=
}

cleanup_reload_deadline_files() {
  if (( ${#RELOAD_REQUEST_FILES[@]} == 0 )); then
    return 0
  fi
  local path
  for path in "${RELOAD_REQUEST_FILES[@]}"; do
    if [[ -n "$path" && ! -L "$path" ]]; then
      rm -f -- "$path" 2>/dev/null || true
    fi
  done
  RELOAD_REQUEST_FILES=()
}

# Writes hot-reload-request.json beside state.db (see docs/ARCHITECTURE.md) so the kernel bounds
# its own safe-point wait and refuses cleanly before the installer gives up.
write_reload_deadline_files() {
  local deadline_ms=$1
  local dir target tmp
  local dirs=()
  if [[ -d "$HOME/.chariox/state" && ! -L "$HOME/.chariox/state" ]]; then
    dirs+=("$HOME/.chariox/state")
  fi
  if [[ -d "$HOME/.chariox/kernels" && ! -L "$HOME/.chariox/kernels" ]]; then
    for dir in "$HOME/.chariox/kernels"/*; do
      if [[ -d "$dir" && ! -L "$dir" && -f "$dir/state.db" ]]; then
        dirs+=("$dir")
      fi
    done
  fi
  if (( ${#dirs[@]} == 0 )); then
    return 0
  fi
  for dir in "${dirs[@]}"; do
    target="$dir/hot-reload-request.json"
    [[ ! -L "$target" ]] || continue
    tmp=$(mktemp "$dir/.hot-reload-request.chariox-new.XXXXXX" 2>/dev/null) || continue
    STAGED_TEMP_FILE=$tmp
    if printf '{"deadline_unix_ms":%s}\n' "$deadline_ms" > "$tmp" && chmod 0600 "$tmp" && mv -f -- "$tmp" "$target"; then
      STAGED_TEMP_FILE=
      RELOAD_REQUEST_FILES+=("$target")
    else
      rm -f -- "$tmp" 2>/dev/null || true
      STAGED_TEMP_FILE=
    fi
  done
}

# Triggers SIGUSR2 via ExecReload and waits until /proc/$MAINPID/exe runs the installed $KERNEL.
# If preparation is refused asynchronously, exits non-zero without cold-restarting (preserving
# Vault unlock and live turns) so re-running install-user.sh detects the stale binary and retries.
perform_hot_reload() {
  local need_restage=${1:-0}
  local timeout_secs=${CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS:-30}
  [[ "$timeout_secs" =~ ^[1-9][0-9]*$ ]] || die "CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS must be a positive integer"

  local pre_pid
  pre_pid=$(service_main_pid) || die "cannot observe $SERVICE MainPID to verify hot reload; check systemctl --user status $SERVICE"
  if (( need_restage )) && kernel_pid_runs_installed "$pre_pid"; then
    restage_kernel_for_reload
  fi

  local start_ms wait_deadline_ms kernel_deadline_secs kernel_deadline_ms
  start_ms=$(date +%s%3N)
  wait_deadline_ms=$((start_ms + timeout_secs * 1000))
  kernel_deadline_secs=$timeout_secs
  if (( timeout_secs > 2 )); then
    kernel_deadline_secs=$((timeout_secs - 2))
  fi
  kernel_deadline_ms=$((start_ms + kernel_deadline_secs * 1000))
  write_reload_deadline_files "$kernel_deadline_ms"

  say "reload $SERVICE"
  if ! systemctl --user reload "$SERVICE"; then
    cleanup_reload_deadline_files
    say "reload $SERVICE failed; falling back to restart" >&2
    systemctl --user restart "$SERVICE"
    return 0
  fi

  local cur_pid active_state
  while true; do
    cur_pid=$(service_main_pid || true)
    if [[ -n "$cur_pid" ]] && systemctl --user is-active --quiet "$SERVICE" && kernel_pid_runs_installed "$cur_pid"; then
      cleanup_reload_deadline_files
      say "reloaded $SERVICE (pid $cur_pid)"
      return 0
    fi
    active_state=$(systemctl --user show --property ActiveState --value "$SERVICE" 2>/dev/null || true)
    if [[ "$active_state" == "failed" || "$active_state" == "inactive" ]]; then
      cleanup_reload_deadline_files
      die "$SERVICE stopped during hot reload ($active_state); see journalctl --user -u $SERVICE"
    fi
    if (( $(date +%s%3N) >= wait_deadline_ms )); then
      break
    fi
    sleep 0.1
  done

  cleanup_reload_deadline_files
  cur_pid=$(service_main_pid || true)
  die "hot reload of $SERVICE was refused or did not complete within ${timeout_secs}s; the previous kernel (pid ${cur_pid:-unknown}) is still running. Check journalctl --user -u $SERVICE, then re-run install-user.sh to retry, or run 'systemctl --user restart $SERVICE' for a cold restart"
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
    bundle_bin=$(dirname -- "$kernel")
    bundle_codecs=$(dirname -- "$bundle_bin")/lib/chariox/display-codecs
    if [[ ! -d "$bundle_codecs" ]]; then bundle_codecs=$bundle_bin; fi
    for file in "${CODEC_FILES[@]}"; do
      [[ -f "$bundle_codecs/$file" ]] || die "$bundle_codecs/$file is missing; reinstall the complete Chariox release with its bundled display codec libraries and LGPL notices"
    done
    # Row 497: Room Browser video runs through the kernel's native codec, which loads only the FFmpeg major the kernel
    # was built with. One whose codec library does not load here would show every video as stills: refuse it. (A kernel
    # without native display does not know the probe; a missing OpenH264 is installed on first use.)
    # The probe runs as a transient service of this user's systemd with the unit's own EnvironmentFile, so kernel.env
    # reads exactly as the service reads it and nothing from this shell reaches it; the kernel's probe then keeps only
    # what the browser worker gets. The probe ends by itself: one whose codec library is stuck loading answers 75.
    # Without a user manager systemd-run cannot start it; the install then stops at systemctl --user below.
    probe_status=0
    probe=$(systemd-run --user --wait --pipe --collect --quiet --property "EnvironmentFile=-$HOME/.config/chariox/kernel.env" \
      "$kernel" --display-native-codec-probe 2>&1 >/dev/null) || probe_status=$?
    if (( probe_status != 0 && probe_status != 75 )) && grep -qx 'MD-DISPLAY: native stage native_codec_incompatible' <<<"$probe"; then
      missing=$(grep -m1 '^MD-DISPLAY: native codec unavailable: ' <<<"$probe" || true)
      reason=${missing#MD-DISPLAY: native codec unavailable: }
      die "this kernel's native video codec does not load on this machine: ${reason:-native video codec library failed to load}. Without it the Room Browser shows video only as still pictures"
    elif (( probe_status == 75 )); then
      say "warning: the kernel's native video codec probe did not answer within its deadline; installing anyway (the kernel checks again when its browser starts)" >&2
    fi
    node_bin=$(resolve_node_bin "$node_arg" "$(dirname -- "$kernel")")
    acquire_install_lock
    reload_only=0
    kernel_changed=0
    cold_restart=0
    install -d -m 0700 "$HOME/.chariox" "$HOME/.chariox/logs" "$HOME/.config/chariox"
    stage_node_env "$node_bin"
    BACKUP_DIR=$(mktemp -d "$LOCK_DIR/.install-backup.XXXXXX") || die "failed to create backup directory"
    TX_ACTIVE=1
    put "$cli" "$CLI" 0755 || :
    put "$worker" "$WORKER" 0555 && reload_only=1
    for file in "${CODEC_FILES[@]}"; do
      put "$bundle_codecs/$file" "$CODEC_DIR/$file" 0644 && reload_only=1
    done
    put "$node_worker" "$NODE_WORKER" 0555 && reload_only=1
    put "$kernel" "$KERNEL" 0755 && { reload_only=1; kernel_changed=1; }
    put "$here/start-kernel.sh" "$START" 0755 && cold_restart=1
    node_env_rc=0
    commit_node_env || node_env_rc=$?
    if (( node_env_rc == 0 )); then
      cold_restart=1
    elif (( node_env_rc != 10 )); then
      die "failed to configure $NODE_ENV_FILE (exit $node_env_rc)"
    fi
    unit_changed=0
    if put "$here/chariox-kernel.service" "$UNIT" 0644; then
      unit_changed=1
      cold_restart=1
    fi
    TX_ACTIVE=0
    if (( unit_changed )); then
      say "reload systemd --user units"
      systemctl --user daemon-reload
    fi
    systemctl --user is-enabled --quiet "$SERVICE" 2>/dev/null || { say "enable $SERVICE"; systemctl --user enable --quiet "$SERVICE"; }
    if ! systemctl --user is-active --quiet "$SERVICE"; then
      say "start $SERVICE"
      systemctl --user start "$SERVICE"
    elif (( cold_restart )); then
      say "restart $SERVICE"
      systemctl --user restart "$SERVICE"
    elif (( reload_only )); then
      # Binary/worker/codec-only upgrades hot-reload via SIGUSR2 (ExecReload) so the
      # kernel carries unlocked Vault keys across the swap in memory instead of relocking.
      perform_hot_reload "$((1 - kernel_changed))"
    elif running_pid=$(service_main_pid) && ! kernel_pid_runs_installed "$running_pid"; then
      # A previous hot reload was refused or interrupted while the new binary remained on disk.
      say "$SERVICE (pid $running_pid) is still running a previous binary; retrying reload"
      perform_hot_reload 0
    else
      say "unchanged $SERVICE (running)"
    fi
    systemctl --user is-active --quiet "$SERVICE" || die "$SERVICE did not start; see journalctl --user -u $SERVICE"
    say "done: the kernel runs as $(id -un) (systemctl --user status $SERVICE)"
    ;;
  uninstall)
    [[ $# -eq 0 ]] || { usage >&2; exit 2; }
    acquire_install_lock
    if systemctl --user is-active --quiet "$SERVICE" || systemctl --user is-enabled --quiet "$SERVICE" 2>/dev/null; then
      say "stop and disable $SERVICE"
      systemctl --user disable --now --quiet "$SERVICE"
    fi
    for path in "$UNIT" "$START" "$KERNEL" "$CLI" "$WORKER" "$NODE_WORKER" "$NODE_ENV_FILE" "$CODEC_DIR/libavcodec.so.61" "$CODEC_DIR/libavutil.so.59" "$CODEC_DIR/COPYING.LGPLv2.1" "$CODEC_DIR/FFMPEG-NOTICE.txt"; do
      if [[ -e "$path" || -L "$path" ]]; then say "remove $path"; rm -f -- "$path"; fi
    done
    systemctl --user daemon-reload
    say "done: kept $HOME/.chariox. Apps keep their storage until they are uninstalled with their data"
    ;;
  -h|--help|help) usage ;;
  *) usage >&2; exit 2 ;;
esac
