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

say() { printf '[chariox-install] %s\n' "$*"; }
warn() { printf '[chariox-install] rollback warning: %s\n' "$*" >&2; }
die() { printf '[chariox-install] error: %s\n' "$*" >&2; exit 1; }
usage() { echo "usage: install-user.sh install --kernel PATH [--node PATH] | install-user.sh uninstall"; }

validate_home() {
  local h=${HOME:-}
  [[ -n "$h" && "$h" == /* && "$h" != *$'\n'* && -d "$h" ]] \
    || die "HOME must be set to an existing non-root directory of this user"
  local real_home
  real_home=$(realpath -e -- "$h" 2>/dev/null || true)
  [[ -n "$real_home" && "$real_home" == /* && "$real_home" != "/" && -d "$real_home" ]] \
    || die "HOME must be set to an existing non-root directory of this user"
  local euid home_uid home_mode
  euid=$(id -u)
  home_uid=$(stat -L -c %u -- "$h" 2>/dev/null || true)
  home_mode=$(stat -L -c %a -- "$h" 2>/dev/null || true)
  [[ -n "$home_uid" && -n "$home_mode" ]] \
    || die "HOME must be set to an existing non-root directory of this user"
  if (( home_uid != euid )); then
    if (( home_uid != 0 || (8#$home_mode & 022) != 0 )) || [[ ! -w "$h" ]]; then
      die "HOME ($h) must be an existing directory owned by this user"
    fi
  fi
  [[ -w "$h" ]] || die "HOME ($h) must be writable by this user"
}

case "${1:-}" in
  -h|--help|help) usage; exit 0 ;;
esac

validate_home

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
BIN_DIR=$HOME/.local/bin
LIB_DIR=$HOME/.local/lib/chariox
RELEASES_DIR=$LIB_DIR/releases
RELEASE_MARKER=.chariox-release
# In a release that no longer runs: when it stopped, as "<boot id> <clock ticks since that boot>".
RELEASE_ENDED=.chariox-ended
CURRENT=$LIB_DIR/current
# The release that ran before the current one. It always stays: the way back needs no download.
PREVIOUS=$LIB_DIR/previous
KERNEL=$BIN_DIR/chariox-kernel
CLI=$BIN_DIR/chariox
# The kernel opens its App workers only beside itself and trusts them only when they are not writable by their owner.
WORKER=$BIN_DIR/chariox-app-wasm-worker
CODEC_DIR=$LIB_DIR/display-codecs
CODEC_FILES=(libavcodec.so.61 libavutil.so.59 libva.so.2 libva-drm.so.2 libdrm.so.2 COPYING.LGPLv2.1 COPYING.VAAPI-MIT FFMPEG-NOTICE.txt)
NODE_WORKER=$BIN_DIR/chariox-app-node-worker
START=$LIB_DIR/start-kernel.sh
UNIT=$HOME/.config/systemd/user/chariox-kernel.service
NODE_ENV_FILE=$HOME/.config/chariox/node-runtime.env
LOCK_DIR=$HOME/.local/share/chariox
INSTALL_LOCK=$LOCK_DIR/.install.lock
RUNNING_STATE_FILE=$LOCK_DIR/running-release.env
SERVICE=chariox-kernel.service

TX_ACTIVE=0
TX_COUNT=0
TX_TARGETS=()
TX_KIND=()
TX_MODES=()
TX_LINK_TARGETS=()
BACKUP_DIR=
STAGED_TEMP_FILE=
STAGED_LINK_DIR=
STAGED_RELEASE_TMP=
CREATED_RELEASE_DIR=
STAGED_NODE_ENV=
STAGED_NODE_ENV_LINE=
RELOAD_REQUEST_FILES=()

RUNNING_STATE_PID=
RUNNING_STATE_START_TIME=
RUNNING_STATE_PIDFILE_ID=
RUNNING_STATE_RELEASE_ID=
IN_USE_UNCERTAIN=0
IN_USE_RELEASES=()
# Set while a living process keeps its environment to itself: the clock tick its line of processes began at (0: unknown,
# so since the boot). It may name any release that ran since then.
HELD_SINCE=
HELD_BY=

is_valid_release_id() {
  [[ "${1:-}" =~ ^[0-9a-f]{32}$ ]]
}

is_installer_owned_release_dir() {
  local entry=$1
  [[ -d "$entry" && ! -L "$entry" ]] || return 1
  local name
  name=$(basename -- "$entry")
  is_valid_release_id "$name" || return 1
  [[ -f "$entry/$RELEASE_MARKER" && ! -L "$entry/$RELEASE_MARKER" ]] || return 1
  [[ "$(cat -- "$entry/$RELEASE_MARKER" 2>/dev/null || true)" == "release_id=$name" ]]
}

safe_remove_release_dir() {
  local entry=$1
  [[ -n "${RELEASES_DIR:-}" && -d "$RELEASES_DIR" && ! -L "$RELEASES_DIR" ]] || return 1
  is_installer_owned_release_dir "$entry" || return 1
  local real_releases real_entry
  real_releases=$(realpath -e -- "$RELEASES_DIR" 2>/dev/null || true)
  real_entry=$(realpath -e -- "$entry" 2>/dev/null || true)
  [[ -n "$real_releases" && "$real_releases" == /* && "$real_releases" != "/" ]] || return 1
  [[ -n "$real_entry" && "$real_entry" == "$real_releases/"* && "$(dirname -- "$real_entry")" == "$real_releases" ]] || return 1
  rm -rf -- "$real_entry"
}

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
  # Free any half-staged temporary release first to reclaim space on a nearly full disk.
  if [[ -n "$STAGED_RELEASE_TMP" && -d "$STAGED_RELEASE_TMP" && ! -L "$STAGED_RELEASE_TMP" ]]; then
    local real_releases real_tmp
    real_releases=$(realpath -e -- "$RELEASES_DIR" 2>/dev/null || true)
    real_tmp=$(realpath -e -- "$STAGED_RELEASE_TMP" 2>/dev/null || true)
    if [[ -n "$real_releases" && "$real_releases" != "/" && -n "$real_tmp" && "$real_tmp" == "$real_releases/"* && "$(dirname -- "$real_tmp")" == "$real_releases" ]]; then
      rm -rf -- "$real_tmp" 2>/dev/null || true
    fi
    STAGED_RELEASE_TMP=
  fi
  # Pass 1: flip symlinks and remove newly created paths first (needs no extra disk space).
  local i=$TX_COUNT
  while (( i > 0 )); do
    i=$((i - 1))
    local dest=${TX_TARGETS[$i]}
    case "${TX_KIND[$i]}" in
      symlink)
        local link_target=${TX_LINK_TARGETS[$i]}
        local dest_dir restore_dir restore_link
        dest_dir=$(dirname -- "$dest")
        restore_dir=$(mktemp -d "$dest_dir/.chariox-restore-dir.XXXXXX") || {
          warn "failed to restore symlink $dest -> $link_target"
          continue
        }
        restore_link="$restore_dir/.$(basename -- "$dest").chariox-restore.link"
        if ! ln -s -- "$link_target" "$restore_link" || ! mv -fT -- "$restore_link" "$dest"; then
          rm -rf -- "$restore_dir" 2>/dev/null || true
          warn "failed to restore $dest"
        else
          rmdir -- "$restore_dir" 2>/dev/null || true
        fi
        ;;
      absent)
        if ! rm -f -- "$dest"; then
          warn "failed to remove $dest during rollback"
        fi
        ;;
    esac
  done
  # Pass 2: now that $CURRENT no longer points to the new release, free it BEFORE restoring files.
  if [[ -n "$CREATED_RELEASE_DIR" ]]; then
    safe_remove_release_dir "$CREATED_RELEASE_DIR" 2>/dev/null \
      || warn "failed to remove staged release $CREATED_RELEASE_DIR"
    CREATED_RELEASE_DIR=
  fi
  # Pass 3: restore regular file backups by moving (zero extra copies on the same filesystem).
  i=$TX_COUNT
  while (( i > 0 )); do
    i=$((i - 1))
    local dest=${TX_TARGETS[$i]}
    if [[ "${TX_KIND[$i]}" != "file" ]]; then
      continue
    fi
    local orig_mode=${TX_MODES[$i]}
    if chmod "$orig_mode" -- "$BACKUP_DIR/$i.bin" 2>/dev/null && mv -f -- "$BACKUP_DIR/$i.bin" "$dest" 2>/dev/null; then
      continue
    fi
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
  done
}

cleanup_on_exit() {
  if (( TX_ACTIVE == 1 )); then
    rollback_install
  fi
  if [[ -n "$STAGED_TEMP_FILE" ]]; then
    rm -f -- "$STAGED_TEMP_FILE" 2>/dev/null || true
  fi
  if [[ -n "$STAGED_LINK_DIR" ]]; then
    rm -rf -- "$STAGED_LINK_DIR" 2>/dev/null || true
  fi
  if [[ -n "$STAGED_RELEASE_TMP" ]]; then
    rm -rf -- "$STAGED_RELEASE_TMP" 2>/dev/null || true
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

ensure_real_dir() {
  local dir=$1
  local mode=${2:-0755}
  [[ ! -L "$dir" ]] || die "$dir must not be a symlink"
  if [[ -e "$dir" ]]; then
    [[ -d "$dir" ]] || die "$dir must be a directory"
  else
    install -d -m "$mode" "$dir" || die "failed to create directory $dir"
  fi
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

# put_symlink TARGET DEST: atomically set symlink DEST -> TARGET unless already identical.
# Returns 1 when unchanged.
put_symlink() {
  local target=$1
  local dest=$2
  if [[ -L "$dest" ]]; then
    local existing
    existing=$(readlink -- "$dest" 2>/dev/null || true)
    if [[ "$existing" == "$target" ]]; then
      return 1
    fi
  elif [[ -d "$dest" ]]; then
    die "$dest is a directory; expected a file or symlink"
  fi
  backup_target "$dest"
  local dest_dir tmp_dir tmp_link
  dest_dir=$(dirname -- "$dest")
  mkdir -p -- "$dest_dir" || die "failed to create directory $dest_dir"
  tmp_dir=$(mktemp -d "$dest_dir/.chariox-link.XXXXXX") || die "failed to stage symlink for $dest"
  STAGED_LINK_DIR=$tmp_dir
  tmp_link="$tmp_dir/link"
  ln -s -- "$target" "$tmp_link" && mv -fT -- "$tmp_link" "$dest" || die "failed to update symlink $dest"
  rmdir -- "$tmp_dir" 2>/dev/null || true
  STAGED_LINK_DIR=
  return 0
}

compute_release_id() {
  local cli_src=$1 kernel_src=$2 worker_src=$3 node_worker_src=$4 codec_src_dir=$5
  local file
  {
    sha256sum -- "$cli_src" "$kernel_src" "$worker_src" "$node_worker_src" | awk '{print $1}'
    for file in "${CODEC_FILES[@]}"; do
      sha256sum -- "$codec_src_dir/$file" | awk '{print $1}'
    done
  } | sha256sum | awk '{print substr($1, 1, 32)}'
}

release_file_matches() {
  local src=$1 dest=$2 mode=$3
  [[ -f "$dest" && ! -L "$dest" ]] && [[ "$(stat -c %a -- "$dest" 2>/dev/null || true)" == "${mode#0}" ]] && cmp -s -- "$src" "$dest"
}

release_dir_matches() {
  local dir=$1 cli_src=$2 kernel_src=$3 worker_src=$4 node_worker_src=$5 codec_src_dir=$6
  is_installer_owned_release_dir "$dir" || return 1
  release_file_matches "$cli_src" "$dir/bin/chariox" 0755 || return 1
  release_file_matches "$kernel_src" "$dir/bin/chariox-kernel" 0755 || return 1
  release_file_matches "$worker_src" "$dir/bin/chariox-app-wasm-worker" 0555 || return 1
  release_file_matches "$node_worker_src" "$dir/bin/chariox-app-node-worker" 0555 || return 1
  local file
  for file in "${CODEC_FILES[@]}"; do
    release_file_matches "$codec_src_dir/$file" "$dir/lib/chariox/display-codecs/$file" 0644 || return 1
  done
  return 0
}

# Stages the complete release (kernel, CLI, App workers, display codecs) into an immutable
# versioned directory under $RELEASES_DIR/<release_id> so any running kernel keeps the exact
# files it started with until hot reload completes.
stage_release() {
  local release_id=$1 cli_src=$2 kernel_src=$3 worker_src=$4 node_worker_src=$5 codec_src_dir=$6
  is_valid_release_id "$release_id" || die "invalid release identifier: $release_id"
  local release_dir="$RELEASES_DIR/$release_id"
  ensure_real_dir "$HOME/.local" 0755
  ensure_real_dir "$HOME/.local/lib" 0755
  ensure_real_dir "$LIB_DIR" 0755
  ensure_real_dir "$RELEASES_DIR" 0755
  if release_dir_matches "$release_dir" "$cli_src" "$kernel_src" "$worker_src" "$node_worker_src" "$codec_src_dir"; then
    return 0
  fi
  if [[ -e "$release_dir" || -L "$release_dir" ]]; then
    local active_rel
    active_rel=$(active_release_id || true)
    if [[ "$active_rel" == "$release_id" ]]; then
      die "refusing to overwrite active release directory $release_dir"
    fi
    if release_dir_in_use "$release_id"; then
      die "refusing to overwrite running release directory $release_dir"
    fi
    if ! is_installer_owned_release_dir "$release_dir"; then
      die "refusing to overwrite non-installer directory $release_dir"
    fi
  fi
  local staging file
  staging=$(mktemp -d "$RELEASES_DIR/.release.chariox-new.XXXXXX") || die "failed to create release staging directory"
  STAGED_RELEASE_TMP=$staging
  install -d -m 0755 "$staging/bin" "$staging/lib" "$staging/lib/chariox" "$staging/lib/chariox/display-codecs" \
    || die "failed to create release subdirectories"
  install -m 0755 -- "$cli_src" "$staging/bin/chariox" || die "failed to stage chariox CLI"
  install -m 0755 -- "$kernel_src" "$staging/bin/chariox-kernel" || die "failed to stage chariox-kernel"
  install -m 0555 -- "$worker_src" "$staging/bin/chariox-app-wasm-worker" || die "failed to stage chariox-app-wasm-worker"
  install -m 0555 -- "$node_worker_src" "$staging/bin/chariox-app-node-worker" || die "failed to stage chariox-app-node-worker"
  for file in "${CODEC_FILES[@]}"; do
    install -m 0644 -- "$codec_src_dir/$file" "$staging/lib/chariox/display-codecs/$file" || die "failed to stage $file"
  done
  printf 'release_id=%s\n' "$release_id" > "$staging/$RELEASE_MARKER" || die "failed to write release marker"
  chmod 0444 "$staging/$RELEASE_MARKER" || die "failed to set mode on release marker"
  chmod 0755 "$staging" || die "failed to set mode on $staging"
  if [[ -e "$release_dir" || -L "$release_dir" ]]; then
    safe_remove_release_dir "$release_dir" || die "failed to replace incomplete release $release_dir"
  fi
  mv -T -- "$staging" "$release_dir" || die "failed to publish release $release_dir"
  STAGED_RELEASE_TMP=
  CREATED_RELEASE_DIR=$release_dir
}

active_release_id() {
  [[ -L "$CURRENT" ]] || return 1
  local target
  target=$(readlink -- "$CURRENT" 2>/dev/null || true)
  [[ "$target" == releases/* ]] || return 1
  local rel=${target#releases/}
  is_valid_release_id "$rel" || return 1
  printf '%s\n' "$rel"
}

installed_facade_matches() {
  local src=$1 dest=$2 expected_link=$3 expected_mode=$4
  [[ -L "$dest" ]] || return 1
  [[ "$(readlink -- "$dest" 2>/dev/null || true)" == "$expected_link" ]] || return 1
  [[ -f "$dest" ]] || return 1
  [[ "$(stat -L -c %a -- "$dest" 2>/dev/null || true)" == "${expected_mode#0}" ]] || return 1
  cmp -s -- "$src" "$dest"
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

service_active_state() {
  systemctl --user show --property ActiveState --value "$SERVICE" 2>/dev/null || true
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

# Field 22 (starttime) of /proc/$pid/stat is readable even under PR_SET_DUMPABLE(0) and distinguishes
# a live process from a later process that reused the same PID.
proc_start_time() {
  local pid=$1 stat_line after_comm start
  [[ -r "/proc/$pid/stat" ]] || return 1
  IFS= read -r stat_line < "/proc/$pid/stat" || return 1
  [[ "$stat_line" == *") "* ]] || return 1
  after_comm=${stat_line##*) }
  start=$(awk '{print $20}' <<<"$after_comm" 2>/dev/null || true)
  [[ "$start" =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "$start"
}

read_running_state() {
  RUNNING_STATE_PID=
  RUNNING_STATE_START_TIME=
  RUNNING_STATE_PIDFILE_ID=
  RUNNING_STATE_RELEASE_ID=
  [[ -f "$RUNNING_STATE_FILE" && ! -L "$RUNNING_STATE_FILE" ]] || return 1
  local key val
  while IFS='=' read -r key val; do
    case "$key" in
      pid) RUNNING_STATE_PID=$val ;;
      start_time) RUNNING_STATE_START_TIME=$val ;;
      pidfile_id) RUNNING_STATE_PIDFILE_ID=$val ;;
      release_id) RUNNING_STATE_RELEASE_ID=$val ;;
    esac
  done < "$RUNNING_STATE_FILE"
  [[ -n "$RUNNING_STATE_PID" ]]
}

write_running_state() {
  local pid=$1 start_time=$2 pidfile_id=$3 release_id=$4
  [[ ! -L "$RUNNING_STATE_FILE" ]] || die "$RUNNING_STATE_FILE must not be a symlink"
  local tmp
  tmp=$(mktemp "$LOCK_DIR/.running-release.chariox-new.XXXXXX") || return 0
  STAGED_TEMP_FILE=$tmp
  if printf 'pid=%s\nstart_time=%s\npidfile_id=%s\nrelease_id=%s\n' "$pid" "$start_time" "$pidfile_id" "$release_id" > "$tmp" \
    && chmod 0600 "$tmp" \
    && mv -f -- "$tmp" "$RUNNING_STATE_FILE"; then
    STAGED_TEMP_FILE=
  else
    rm -f -- "$tmp" 2>/dev/null || true
    STAGED_TEMP_FILE=
  fi
}

# Lists every Chariox home configured for this user: the default $HOME/.chariox plus any CHARIOX_HOME
# configured in ~/.config/chariox/kernel.env.
chariox_pid_dirs() {
  local dirs=()
  local default_dir="$HOME/.chariox/state/kernel-pid"
  if [[ -d "$default_dir" && ! -L "$default_dir" ]]; then
    dirs+=("$default_dir")
  fi
  local kernel_env="$HOME/.config/chariox/kernel.env"
  if [[ -f "$kernel_env" && -r "$kernel_env" ]]; then
    local line val custom_dir
    while IFS= read -r line; do
      line=${line#"${line%%[![:space:]]*}"}
      [[ "$line" == CHARIOX_HOME=* ]] || continue
      val=${line#CHARIOX_HOME=}
      val=${val%"${val##*[![:space:]]}"}
      if [[ "$val" == \"*\" && "$val" == *\" ]]; then
        val=${val#\"}; val=${val%\"}
      elif [[ "$val" == \'*\' && "$val" == *\' ]]; then
        val=${val#\'}; val=${val%\'}
      fi
      val=${val/#\~\//$HOME/}
      val=${val/#\$HOME\//$HOME/}
      [[ "$val" == /* && "$val" != "/" ]] || continue
      custom_dir="$val/state/kernel-pid"
      if [[ "$custom_dir" != "$default_dir" && -d "$custom_dir" && ! -L "$custom_dir" ]]; then
        dirs+=("$custom_dir")
      fi
    done < "$kernel_env"
  fi
  if (( ${#dirs[@]} > 0 )); then
    printf '%s\n' "${dirs[@]}"
  fi
}

# Builds a deterministic signature of ALL kernel pid files naming PID across all ports and homes
# ("<path>=<dev:ino>;..."). Because every port is included, a stale pidfile on an old port can never
# shadow a live port's pidfile inode change on SIGUSR2 hot reload.
kernel_pidfile_sig() {
  local pid=$1
  local pid_dir file content dev_ino
  local entries=()
  while IFS= read -r pid_dir; do
    [[ -n "$pid_dir" ]] || continue
    for file in "$pid_dir"/*.pid; do
      [[ -f "$file" && ! -L "$file" ]] || continue
      content=$(tr -d '[:space:]' < "$file" 2>/dev/null || true)
      if [[ "$content" == "$pid" ]]; then
        dev_ino=$(stat -c '%d:%i' -- "$file" 2>/dev/null || true)
        [[ -n "$dev_ino" ]] && entries+=("$file=$dev_ino")
      fi
    done
  done < <(chariox_pid_dirs)
  (( ${#entries[@]} > 0 )) || return 1
  printf '%s\n' "${entries[@]}" | LC_ALL=C sort | paste -sd ';' -
}

# Returns 0 iff the running service PID is provably executing the exact currently installed $KERNEL.
# In doubt, returns 1 so callers never prune an active release.
kernel_pid_runs_installed() {
  local pid=$1
  local exe_target exe_id installed_id
  exe_target=$(readlink -- "/proc/$pid/exe" 2>/dev/null || true)
  if [[ -n "$exe_target" ]]; then
    [[ "$exe_target" != *" (deleted)" ]] || return 1
    exe_id=$(stat -L -c '%d:%i' -- "/proc/$pid/exe" 2>/dev/null || true)
    installed_id=$(stat -L -c '%d:%i' -- "$KERNEL" 2>/dev/null || true)
    [[ -n "$exe_id" && "$exe_id" == "$installed_id" ]]
    return $?
  fi
  # Real production kernels call prctl(PR_SET_DUMPABLE, 0), so /proc/$pid/exe returns EACCES.
  # Require exact match on active service, MainPID, process start time, pidfile signature, and release.
  [[ "$(service_active_state)" == "active" ]] || return 1
  [[ "$(service_main_pid || true)" == "$pid" ]] || return 1
  local installed_rel cur_start cur_pf
  installed_rel=$(active_release_id || true)
  [[ -n "$installed_rel" ]] || return 1
  cur_start=$(proc_start_time "$pid" || true)
  [[ -n "$cur_start" ]] || return 1
  cur_pf=$(kernel_pidfile_sig "$pid" 2>/dev/null || true)
  [[ -n "$cur_pf" ]] || return 1
  read_running_state || return 1
  [[ "$RUNNING_STATE_PID" == "$pid" \
    && -n "$RUNNING_STATE_START_TIME" && "$RUNNING_STATE_START_TIME" == "$cur_start" \
    && -n "$RUNNING_STATE_PIDFILE_ID" && "$RUNNING_STATE_PIDFILE_ID" == "$cur_pf" \
    && "$RUNNING_STATE_RELEASE_ID" == "$installed_rel" ]]
}

running_release_id_for_pid() {
  local pid=$1
  local exe_target
  exe_target=$(readlink -- "/proc/$pid/exe" 2>/dev/null || true)
  if [[ -n "$exe_target" ]]; then
    local clean=${exe_target% (deleted)}
    if [[ "$clean" == "$RELEASES_DIR/"* ]]; then
      local tail=${clean#"$RELEASES_DIR/"}
      local rel=${tail%%/*}
      if is_valid_release_id "$rel"; then
        printf '%s\n' "$rel"
        return 0
      fi
    fi
    return 1
  fi
  local cur_start
  cur_start=$(proc_start_time "$pid" || true)
  if [[ -n "$cur_start" ]] && read_running_state \
    && [[ "$RUNNING_STATE_PID" == "$pid" && "$RUNNING_STATE_START_TIME" == "$cur_start" ]] \
    && is_valid_release_id "$RUNNING_STATE_RELEASE_ID"; then
    printf '%s\n' "$RUNNING_STATE_RELEASE_ID"
    return 0
  fi
  return 1
}

process_name() {
  local name=
  IFS= read -r name 2>/dev/null < "/proc/$1/comm" || true
  printf '%s\n' "$name"
}

process_parent() {
  local stat_line rest
  IFS= read -r stat_line 2>/dev/null < "/proc/$1/stat" || return 1
  rest=${stat_line##*) }
  rest=${rest#* }
  printf '%s\n' "${rest%% *}"
}

process_group() {
  awk -F: '$1 == "0" || $2 == "name=systemd" {print $3; exit}' "/proc/$1/cgroup" 2>/dev/null || true
}

environment_readable() {
  { : < "/proc/$1/environ"; } 2>/dev/null
}

# Returns 0 if process $1 is the program that systemd itself started for a service, so its environment is systemd's.
is_main_process_of_a_service() {
  local pid=$1 group unit scope=()
  group=$(process_group "$pid")
  unit=${group##*/}
  [[ "$unit" == *.service ]] || return 1
  [[ "$group" == */user@*.service/* ]] && scope=(--user)
  [[ "$(systemctl "${scope[@]}" show --property MainPID --value "$unit" 2>/dev/null || true)" == "$pid" ]]
}

# Prints the clock tick from which releases may be named by process $1, whose environment cannot be read; 0 when nothing
# bounds it. Prints nothing when it names none. An environment comes from the process that started this one, so it can
# only name releases that ran since the oldest process of its line began.
unreadable_since() {
  local pid=$1 first=$1 parent name group
  name=$(process_name "$pid")
  parent=$(process_parent "$pid") || return 0
  # The login itself: started by the system's sshd and by systemd, and never by an agent.
  if [[ "$name" == sshd* && ! -O "/proc/$parent" ]]; then return 0; fi
  group=$(process_group "$pid")
  # The user's own systemd and its helper: the system starts them. On Ubuntu 24.04 they always keep their environment
  # to themselves, for as long as the user is logged in.
  if [[ "$group" == */init.scope && ( "$name" == "(sd-pam)" || ( "$name" == systemd && "$parent" == 1 ) ) ]]; then return 0; fi
  while :; do
    parent=$(process_parent "$first") || { printf '0\n'; return 0; }
    name=$(process_name "$parent")
    if [[ "$name" == chariox-kernel ]]; then
      # The kernel gave this line its environment when it started it. Where that can be read, it was read above.
      environment_readable "$first" || proc_start_time "$first" || printf '0\n'
      return 0
    fi
    # What has lost its parent is given to one of these: its line may have begun with a process that has ended.
    [[ "$parent" =~ ^[0-9]+$ ]] && (( parent > 1 )) && [[ "$name" != systemd && -n "$name" ]] || break
    first=$parent
  done
  if is_main_process_of_a_service "$first"; then
    [[ "$first" == "$pid" ]] || proc_start_time "$first" || printf '0\n'
  elif [[ "$first" != "$pid" ]] && environment_readable "$first"; then
    proc_start_time "$first" || printf '0\n'
  else
    printf '0\n'
  fi
}

# Sets HELD_SINCE to the earliest tick from which a process of this user with an unreadable environment may name releases.
scan_unreadable_environments() {
  local skip_pid=$1 proc_dir pid since
  for proc_dir in /proc/[0-9]*; do
    pid=${proc_dir#/proc/}
    [[ -O "$proc_dir" && "$pid" != "$skip_pid" && "$pid" != "$$" ]] || continue
    environment_readable "$pid" && continue
    since=$(unreadable_since "$pid")
    [[ "$since" =~ ^[0-9]+$ && -d "$proc_dir" ]] || continue
    if [[ -z "$HELD_SINCE" ]] || (( since < HELD_SINCE )); then
      HELD_SINCE=$since
      HELD_BY="$(process_name "$pid"), process $pid"
    fi
    (( HELD_SINCE > 0 )) || return 0
  done
}

this_boot() {
  cat /proc/sys/kernel/random/boot_id 2>/dev/null || true
}

# Notes that release $1 does not run any more. The clock is the one of process starts: that of a process started now.
note_release_ended() {
  local note="$RELEASES_DIR/$1/$RELEASE_ENDED" now
  [[ ! -e "$note" && ! -L "$note" ]] || return 0
  now=$(proc_start_time "$BASHPID") || return 0
  printf '%s %s\n' "$(this_boot)" "$now" 2>/dev/null > "$note" || true
}

# Returns 0 if a process whose environment cannot be read may name release $1.
release_may_be_held() {
  local note="$RELEASES_DIR/$1/$RELEASE_ENDED" boot ended now
  [[ -n "$HELD_SINCE" ]] || return 1
  [[ -f "$note" && ! -L "$note" ]] && read -r boot ended < "$note" || return 0
  [[ -n "$boot" && "$ended" =~ ^[0-9]+$ ]] || return 0
  now=$(this_boot)
  [[ -n "$now" ]] || return 0
  [[ "$boot" == "$now" ]] || return 1
  (( ended >= HELD_SINCE ))
}

# Inspects all living processes of this user and all Chariox pid files (excluding $1 if given,
# which the caller verifies separately). Sets IN_USE_RELEASES and sets IN_USE_UNCERTAIN=1 whenever
# another living Chariox process exists whose release cannot be read ("in doubt keep").
scan_other_in_use_releases() {
  HELD_SINCE=
  HELD_BY=
  local skip_pid=${1:-}
  IN_USE_UNCERTAIN=0
  IN_USE_RELEASES=()
  [[ -d "$RELEASES_DIR" && ! -L "$RELEASES_DIR" ]] || return 0
  local real_releases
  real_releases=$(realpath -e -- "$RELEASES_DIR" 2>/dev/null || true)
  if [[ -z "$real_releases" || "$real_releases" == "/" ]]; then
    IN_USE_UNCERTAIN=1
    return 0
  fi

  # 1. Check every Chariox pid file across all ports and configured CHARIOX_HOME directories.
  local pid_dir file other_pid exe clean rel
  while IFS= read -r pid_dir; do
    [[ -n "$pid_dir" ]] || continue
    for file in "$pid_dir"/*.pid; do
      [[ -f "$file" && ! -L "$file" ]] || continue
      other_pid=$(tr -d '[:space:]' < "$file" 2>/dev/null || true)
      [[ "$other_pid" =~ ^[1-9][0-9]*$ ]] || continue
      [[ "$other_pid" != "$skip_pid" && "$other_pid" != "$$" ]] || continue
      [[ -d "/proc/$other_pid" ]] || continue
      exe=$(readlink -- "/proc/$other_pid/exe" 2>/dev/null || true)
      if [[ -z "$exe" ]]; then
        IN_USE_UNCERTAIN=1
        return 0
      fi
      clean=${exe% (deleted)}
      if [[ "$clean" == "$real_releases/"* ]]; then
        rel=${clean#"$real_releases/"}
        rel=${rel%%/*}
        is_valid_release_id "$rel" && IN_USE_RELEASES+=("$rel")
      fi
    done
  done < <(chariox_pid_dirs)

  # 2. Check all living processes of this user for mapped release binaries/codecs or non-dumpable
  #    Chariox processes (e.g. a second Chariox started with another CHARIOX_HOME).
  local map_file
  while IFS= read -r map_file; do
    [[ -n "$map_file" ]] || continue
    other_pid=${map_file#/proc/}
    other_pid=${other_pid%/maps}
    [[ "$other_pid" != "$skip_pid" && "$other_pid" != "$$" ]] || continue
    while IFS= read -r rel; do
      is_valid_release_id "$rel" && IN_USE_RELEASES+=("$rel")
    done < <(awk -v prefix="$real_releases/" '{i=index($0, prefix); if (i>0) {s=substr($0, i+length(prefix)); sub(/\/.*/, "", s); print s}}' "$map_file" 2>/dev/null | sort -u)
  done < <(grep -Fl -- "$real_releases/" /proc/[0-9]*/maps 2>/dev/null || true)

  local fd_link fd_target
  while IFS= read -r fd_link; do
    [[ -n "$fd_link" ]] || continue
    other_pid=${fd_link#/proc/}
    other_pid=${other_pid%%/*}
    [[ "$other_pid" != "$skip_pid" && "$other_pid" != "$$" ]] || continue
    fd_target=$(readlink -- "$fd_link" 2>/dev/null || true)
    clean=${fd_target% (deleted)}
    if [[ "$clean" == "$real_releases/"* ]]; then
      rel=${clean#"$real_releases/"}
      rel=${rel%%/*}
      is_valid_release_id "$rel" && IN_USE_RELEASES+=("$rel")
    fi
  done < <(find /proc/[0-9]*/fd -maxdepth 1 -type l -lname "$real_releases/*" 2>/dev/null || true)

  # 3. A living process may name a release without holding a file of it: an agent finds the chariox command by its
  #    PATH and CHARIOX_CLI, and a program can be told a path by its arguments. Such a release stays until it ends.
  local named_file
  while IFS= read -r named_file; do
    [[ -n "$named_file" ]] || continue
    other_pid=${named_file#/proc/}
    other_pid=${other_pid%%/*}
    [[ "$other_pid" != "$skip_pid" && "$other_pid" != "$$" ]] || continue
    while IFS= read -r rel; do
      is_valid_release_id "$rel" && IN_USE_RELEASES+=("$rel")
    done < <(tr '\0' '\n' 2>/dev/null < "$named_file" \
      | awk -v real="$real_releases/" -v given="$RELEASES_DIR/" '
          { for (n = 1; n <= 2; n++) { p = n == 1 ? real : given; s = $0
              while ((i = index(s, p)) > 0) { s = substr(s, i + length(p)); if (match(s, /^[0-9a-f]+/)) print substr(s, 1, RLENGTH) } } }' | sort -u)
  done < <(grep -Fsl -e "$real_releases/" -e "$RELEASES_DIR/" /proc/[0-9]*/environ /proc/[0-9]*/cmdline 2>/dev/null || true)

  # 4. A process of this user that keeps its environment to itself may name a release too.
  scan_unreadable_environments "$skip_pid"

  local proc_dir comm argv0 real_bin real_lib real_argv0
  real_bin=$(realpath -m -- "$BIN_DIR" 2>/dev/null || printf '%s' "$BIN_DIR")
  real_lib=$(realpath -m -- "$LIB_DIR" 2>/dev/null || printf '%s' "$LIB_DIR")
  for proc_dir in /proc/[0-9]*; do
    [[ -r "$proc_dir/comm" ]] || continue
    other_pid=${proc_dir#/proc/}
    [[ "$other_pid" != "$skip_pid" && "$other_pid" != "$$" ]] || continue
    IFS= read -r comm < "$proc_dir/comm" 2>/dev/null || continue
    case "$comm" in
      chariox|chariox-kernel|chariox-app-*)
        # Only processes owned by our user matter.
        if [[ -O "$proc_dir" ]]; then
          exe=$(readlink -- "$proc_dir/exe" 2>/dev/null || true)
          if [[ -z "$exe" ]]; then
            IFS= read -r -d '' argv0 < "$proc_dir/cmdline" 2>/dev/null || argv0=
            if [[ "$argv0" == /* ]]; then
              real_argv0=$(realpath -m -- "$argv0" 2>/dev/null || printf '%s' "$argv0")
              if [[ "$argv0" != "$BIN_DIR/"* && "$argv0" != "$LIB_DIR/"* && "$argv0" != "$RELEASES_DIR/"* \
                && "$real_argv0" != "$real_bin/"* && "$real_argv0" != "$real_lib/"* && "$real_argv0" != "$real_releases/"* ]]; then
                continue
              fi
            fi
            IN_USE_UNCERTAIN=1
            return 0
          fi
          clean=${exe% (deleted)}
          if [[ "$clean" == "$real_releases/"* ]]; then
            rel=${clean#"$real_releases/"}
            rel=${rel%%/*}
            is_valid_release_id "$rel" && IN_USE_RELEASES+=("$rel")
          fi
        fi
        ;;
    esac
  done
}

# Returns 0 if release_id is (or may be) in use by the service or any living process of this user.
release_dir_in_use() {
  local target_rel=$1
  local state service_pid="" running_rel=""
  state=$(service_active_state)
  case "$state" in
    inactive|failed) ;;
    active)
      service_pid=$(service_main_pid || true)
      [[ -n "$service_pid" ]] || return 0
      running_rel=$(running_release_id_for_pid "$service_pid" || true)
      if [[ -z "$running_rel" || "$running_rel" == "$target_rel" ]]; then
        return 0
      fi
      ;;
    *) return 0 ;;
  esac
  scan_other_in_use_releases "$service_pid"
  (( IN_USE_UNCERTAIN == 0 )) || return 0
  local rel
  for rel in "${IN_USE_RELEASES[@]}"; do
    [[ "$rel" == "$target_rel" ]] && return 0
  done
  release_may_be_held "$target_rel"
}

# The release that ran before $1: what runs now, or the installed one while nothing runs.
remember_previous_release() {
  local next=$1 before= service_pid
  service_pid=$(service_main_pid || true)
  [[ -z "$service_pid" ]] || before=$(running_release_id_for_pid "$service_pid" || true)
  [[ -n "$before" ]] || before=$(active_release_id || true)
  [[ -n "$before" && "$before" != "$next" && -d "$RELEASES_DIR/$before" ]] || return 0
  put_symlink "releases/$before" "$PREVIOUS" || true
}

# Removes superseded installer-owned release directories ONLY when every check is certain:
# service state is unambiguous, the new release answers as running, and no other living process
# of this user holds any release files open, names one in its environment or arguments, or runs
# from an unknown release. In doubt, keeps all. The release before the current one always stays.
prune_old_releases() {
  [[ -d "$RELEASES_DIR" && ! -L "$RELEASES_DIR" ]] || return 0
  local keep_active keep_running= state service_pid=
  keep_active=$(active_release_id || true)
  [[ -n "$keep_active" ]] || return 0
  state=$(service_active_state)
  case "$state" in
    inactive|failed) ;;
    active)
      service_pid=$(service_main_pid || true)
      [[ -n "$service_pid" ]] || return 0
      kernel_pid_runs_installed "$service_pid" || return 0
      keep_running=$(running_release_id_for_pid "$service_pid" || true)
      [[ -n "$keep_running" && "$keep_running" == "$keep_active" ]] || return 0
      ;;
    *) return 0 ;;
  esac
  scan_other_in_use_releases "$service_pid"
  (( IN_USE_UNCERTAIN == 0 )) || return 0
  local entry name in_use_rel keep previous
  previous=$(readlink -- "$PREVIOUS" 2>/dev/null || true)
  for entry in "$RELEASES_DIR"/*; do
    is_installer_owned_release_dir "$entry" || continue
    name=$(basename -- "$entry")
    keep=0
    [[ "$name" != "$keep_active" && ( -z "$keep_running" || "$name" != "$keep_running" ) ]] || keep=1
    for in_use_rel in "${IN_USE_RELEASES[@]}"; do
      [[ "$name" != "$in_use_rel" ]] || keep=1
    done
    if (( keep == 1 )); then
      # A second kernel may still run it and start agents that name it, so it has not ended yet.
      rm -f -- "$entry/$RELEASE_ENDED" 2>/dev/null || true
      continue
    fi
    note_release_ended "$name"
    [[ "$previous" != "releases/$name" ]] || continue
    if release_may_be_held "$name"; then
      say "keep $entry: $HELD_BY may still use it"
      continue
    fi
    say "remove old release $entry"
    safe_remove_release_dir "$entry" || true
  done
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

# Triggers SIGUSR2 via ExecReload and waits until the running kernel takes over the installed
# release. If preparation is refused asynchronously, exits non-zero without cold-restarting
# (preserving Vault unlock, live turns, and the running kernel's previous release directory) so
# re-running install-user.sh detects the stale release and retries.
record_started_running_state() {
  local pid=$1 release_id=$2
  local start_time pf="" exe tries=0
  start_time=$(proc_start_time "$pid" || true)
  exe=$(readlink -- "/proc/$pid/exe" 2>/dev/null || true)
  pf=$(kernel_pidfile_sig "$pid" 2>/dev/null || true)
  # Type=simple may return before a non-dumpable kernel finishes binding its socket and writing <port>.pid.
  while [[ -z "$exe" && -z "$pf" ]] && (( tries < 10 )) && [[ "$(service_active_state)" == "active" ]]; do
    sleep 0.1
    pf=$(kernel_pidfile_sig "$pid" 2>/dev/null || true)
    tries=$((tries + 1))
  done
  write_running_state "$pid" "$start_time" "$pf" "$release_id"
}

perform_hot_reload() {
  local prev_release_id=${1:-}
  local installed_release_id=${2:-}
  local timeout_secs=${CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS:-30}
  [[ "$timeout_secs" =~ ^[1-9][0-9]*$ ]] || die "CHARIOX_INSTALL_RELOAD_TIMEOUT_SECS must be a positive integer"

  local pre_pid pre_start pre_exe pre_pf
  pre_pid=$(service_main_pid) || die "cannot observe $SERVICE MainPID to verify hot reload; check systemctl --user status $SERVICE"
  pre_start=$(proc_start_time "$pre_pid" || true)
  pre_exe=$(readlink -- "/proc/$pre_pid/exe" 2>/dev/null || true)
  pre_pf=$(kernel_pidfile_sig "$pre_pid" 2>/dev/null || true)
  if [[ -z "$pre_exe" && -n "$pre_start" ]]; then
    # Remember which release the still-running non-dumpable PID started from if not yet recorded.
    if ! read_running_state || [[ "$RUNNING_STATE_PID" != "$pre_pid" || "$RUNNING_STATE_START_TIME" != "$pre_start" ]]; then
      if is_valid_release_id "$prev_release_id"; then
        write_running_state "$pre_pid" "$pre_start" "$pre_pf" "$prev_release_id"
      fi
    elif [[ -z "$RUNNING_STATE_PIDFILE_ID" && -n "$pre_pf" ]]; then
      write_running_state "$pre_pid" "$pre_start" "$pre_pf" "$RUNNING_STATE_RELEASE_ID"
    fi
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
    local new_pid
    new_pid=$(service_main_pid || true)
    if [[ -n "$new_pid" ]]; then
      record_started_running_state "$new_pid" "$installed_release_id"
    fi
    return 0
  fi

  local cur_pid cur_start cur_exe cur_pf active_state taken_over
  while true; do
    active_state=$(service_active_state)
    cur_pid=$(service_main_pid || true)
    if [[ "$active_state" == "active" && -n "$cur_pid" ]]; then
      taken_over=0
      cur_exe=$(readlink -- "/proc/$cur_pid/exe" 2>/dev/null || true)
      if [[ -n "$cur_exe" ]]; then
        if kernel_pid_runs_installed "$cur_pid"; then
          taken_over=1
        fi
      else
        cur_start=$(proc_start_time "$cur_pid" || true)
        cur_pf=$(kernel_pidfile_sig "$cur_pid" 2>/dev/null || true)
        if [[ "$cur_pid" != "$pre_pid" && -n "$cur_start" && -n "$cur_pf" ]]; then
          taken_over=1
        elif [[ -n "$pre_start" && -n "$cur_start" && "$cur_start" != "$pre_start" && -n "$cur_pf" ]]; then
          taken_over=1
        elif [[ "$cur_pid" == "$pre_pid" && -n "$pre_start" && "$cur_start" == "$pre_start" \
          && -n "$pre_pf" && -n "$cur_pf" && "$cur_pf" != "$pre_pf" ]]; then
          # Require a non-empty pre_pf so a Type=simple kernel writing its initial pidfile late
          # cannot falsely look like a hot-reload takeover.
          taken_over=1
        fi
      fi
      if (( taken_over )); then
        cleanup_reload_deadline_files
        cur_start=$(proc_start_time "$cur_pid" || true)
        cur_pf=$(kernel_pidfile_sig "$cur_pid" 2>/dev/null || true)
        write_running_state "$cur_pid" "$cur_start" "$cur_pf" "$installed_release_id"
        say "reloaded $SERVICE (pid $cur_pid)"
        return 0
      fi
    fi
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
    cold_restart=0
    install -d -m 0700 "$HOME/.chariox" "$HOME/.chariox/logs" "$HOME/.config/chariox"
    stage_node_env "$node_bin"
    [[ ! -L "$BIN_DIR" ]] || die "$BIN_DIR must not be a symlink"
    [[ ! -L "$LIB_DIR" ]] || die "$LIB_DIR must not be a symlink"
    [[ ! -L "$RELEASES_DIR" ]] || die "$RELEASES_DIR must not be a symlink"
    [[ ! -L "$CODEC_DIR" ]] || die "$CODEC_DIR must not be a symlink"
    [[ ! -e "$CURRENT" || -L "$CURRENT" ]] || die "$CURRENT must be a symlink"
    [[ ! -e "$PREVIOUS" || -L "$PREVIOUS" ]] || die "$PREVIOUS must be a symlink"
    prev_release_id=$(active_release_id || true)
    release_id=$(compute_release_id "$cli" "$kernel" "$worker" "$node_worker" "$bundle_codecs")

    # Determine per-file change status before switching $CURRENT so stdout stays accurate.
    cli_unchanged=0
    worker_unchanged=0
    node_worker_unchanged=0
    kernel_unchanged=0
    codec_unchanged=()
    installed_facade_matches "$cli" "$CLI" "../lib/chariox/current/bin/chariox" 0755 && cli_unchanged=1
    installed_facade_matches "$worker" "$WORKER" "../lib/chariox/current/bin/chariox-app-wasm-worker" 0555 && worker_unchanged=1
    for file in "${CODEC_FILES[@]}"; do
      if installed_facade_matches "$bundle_codecs/$file" "$CODEC_DIR/$file" "../current/lib/chariox/display-codecs/$file" 0644; then
        codec_unchanged+=(1)
      else
        codec_unchanged+=(0)
      fi
    done
    installed_facade_matches "$node_worker" "$NODE_WORKER" "../lib/chariox/current/bin/chariox-app-node-worker" 0555 && node_worker_unchanged=1
    installed_facade_matches "$kernel" "$KERNEL" "../lib/chariox/current/bin/chariox-kernel" 0755 && kernel_unchanged=1

    BACKUP_DIR=$(mktemp -d "$LOCK_DIR/.install-backup.XXXXXX") || die "failed to create backup directory"
    TX_ACTIVE=1
    stage_release "$release_id" "$cli" "$kernel" "$worker" "$node_worker" "$bundle_codecs"
    ensure_real_dir "$BIN_DIR" 0755
    ensure_real_dir "$CODEC_DIR" 0755
    remember_previous_release "$release_id"
    rm -f -- "$RELEASES_DIR/$release_id/$RELEASE_ENDED"
    if put_symlink "releases/$release_id" "$CURRENT"; then
      reload_only=1
    fi
    if put_symlink "../lib/chariox/current/bin/chariox" "$CLI" || (( ! cli_unchanged )); then
      say "install $CLI"
    else
      say "unchanged $CLI"
    fi
    if put_symlink "../lib/chariox/current/bin/chariox-app-wasm-worker" "$WORKER" || (( ! worker_unchanged )); then
      say "install $WORKER"
      reload_only=1
    else
      say "unchanged $WORKER"
    fi
    for idx in "${!CODEC_FILES[@]}"; do
      file=${CODEC_FILES[$idx]}
      if put_symlink "../current/lib/chariox/display-codecs/$file" "$CODEC_DIR/$file" || (( ! codec_unchanged[idx] )); then
        say "install $CODEC_DIR/$file"
        reload_only=1
      else
        say "unchanged $CODEC_DIR/$file"
      fi
    done
    if put_symlink "../lib/chariox/current/bin/chariox-app-node-worker" "$NODE_WORKER" || (( ! node_worker_unchanged )); then
      say "install $NODE_WORKER"
      reload_only=1
    else
      say "unchanged $NODE_WORKER"
    fi
    if put_symlink "../lib/chariox/current/bin/chariox-kernel" "$KERNEL" || (( ! kernel_unchanged )); then
      say "install $KERNEL"
      reload_only=1
    else
      say "unchanged $KERNEL"
    fi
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
    CREATED_RELEASE_DIR=
    if (( unit_changed )); then
      say "reload systemd --user units"
      systemctl --user daemon-reload
    fi
    systemctl --user is-enabled --quiet "$SERVICE" 2>/dev/null || { say "enable $SERVICE"; systemctl --user enable --quiet "$SERVICE"; }
    if ! systemctl --user is-active --quiet "$SERVICE"; then
      say "start $SERVICE"
      systemctl --user start "$SERVICE"
      started_pid=$(service_main_pid || true)
      if [[ -n "$started_pid" ]]; then
        record_started_running_state "$started_pid" "$release_id"
      fi
    elif (( cold_restart )); then
      say "restart $SERVICE"
      systemctl --user restart "$SERVICE"
      restarted_pid=$(service_main_pid || true)
      if [[ -n "$restarted_pid" ]]; then
        record_started_running_state "$restarted_pid" "$release_id"
      fi
    elif (( reload_only )); then
      # Binary/worker/codec-only upgrades hot-reload via SIGUSR2 (ExecReload) so the
      # kernel carries unlocked Vault keys across the swap in memory instead of relocking.
      perform_hot_reload "$prev_release_id" "$release_id"
    elif running_pid=$(service_main_pid) && ! kernel_pid_runs_installed "$running_pid"; then
      # A previous hot reload was refused or interrupted while the new release remained on disk.
      say "$SERVICE (pid $running_pid) is still running a previous binary; retrying reload"
      perform_hot_reload "$prev_release_id" "$release_id"
    else
      say "unchanged $SERVICE (running)"
    fi
    systemctl --user is-active --quiet "$SERVICE" || die "$SERVICE did not start; see journalctl --user -u $SERVICE"
    prune_old_releases
    say "done: the kernel runs as $(id -un) (systemctl --user status $SERVICE)"
    ;;
  uninstall)
    [[ $# -eq 0 ]] || { usage >&2; exit 2; }
    acquire_install_lock
    if systemctl --user is-active --quiet "$SERVICE" || systemctl --user is-enabled --quiet "$SERVICE" 2>/dev/null; then
      say "stop and disable $SERVICE"
      systemctl --user disable --now --quiet "$SERVICE"
    fi
    for path in "$UNIT" "$START" "$KERNEL" "$CLI" "$WORKER" "$NODE_WORKER" "$NODE_ENV_FILE" "$CURRENT" "$PREVIOUS" "$RUNNING_STATE_FILE" "${CODEC_FILES[@]/#/$CODEC_DIR/}"; do
      if [[ -e "$path" || -L "$path" ]]; then say "remove $path"; rm -f -- "$path"; fi
    done
    if [[ -d "$RELEASES_DIR" && ! -L "$RELEASES_DIR" ]]; then
      # Chariox goes: what may merely remember a release by name has no kernel left to ask, so only what runs from one or
      # names it stays.
      scan_other_in_use_releases ""
      if (( IN_USE_UNCERTAIN == 0 )); then
        for entry in "$RELEASES_DIR"/*; do
          is_installer_owned_release_dir "$entry" || continue
          name=$(basename -- "$entry")
          keep=0
          for in_use_rel in "${IN_USE_RELEASES[@]}"; do
            if [[ "$name" == "$in_use_rel" ]]; then
              keep=1
              break
            fi
          done
          (( keep == 0 )) || continue
          say "remove $entry"
          safe_remove_release_dir "$entry" || true
        done
      fi
      rmdir -- "$RELEASES_DIR" 2>/dev/null || true
    fi
    rmdir -- "$CODEC_DIR" 2>/dev/null || true
    systemctl --user daemon-reload
    say "done: kept $HOME/.chariox. Apps keep their storage until they are uninstalled with their data"
    ;;
  -h|--help|help) usage ;;
  *) usage >&2; exit 2 ;;
esac
