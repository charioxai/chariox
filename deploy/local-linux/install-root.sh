#!/usr/bin/env bash
# Privileged browser/dependency setup. App workers ship beside the kernel and
# contain themselves before loading a WASM component; no runtime enrollment is needed.
set -euo pipefail
umask 022
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# Tests only: a fake root under which every host path below is resolved.
R=${CHARIOX_LOCAL_INSTALL_ROOT:-}
PROFILE=$R/etc/apparmor.d/chariox-app-bwrap
BROWSER_LAUNCHER=$R/usr/lib/chariox/browser/chariox-browser-unshare
BROWSERS=$R/usr/lib/chariox/browser/chromium
# Tests only: a lock naming a local fixture archive instead of the real download.
BROWSER_LOCK=${CHARIOX_LOCAL_INSTALL_BROWSER_LOCK:-$here/kernel-browser-chromium.lock.json}
APPARMOR_PROFILES=$R/sys/kernel/security/apparmor/profiles
LINGER=$R/var/lib/systemd/linger
# Lingering this script enabled, one file per uid, so uninstall reverts only that.
STATE=$R/var/lib/chariox-local-install
# The Browser's files came from Chariox Setup, so Setup may take them out again.
SETUP_BROWSER=$STATE/setup-browser

say() { printf '[chariox-install] %s\n' "$*"; }
die() { printf '[chariox-install] error: %s\n' "$*" >&2; exit 1; }
usage() { echo "usage: install-root.sh install --user NAME [--browser-archive FILE] [--dry-run] | uninstall --user NAME | uninstall --all | install-browser [--check] | uninstall-browser | install-slices [--check]"; }

dry_run=0
# act DESCRIPTION COMMAND...: print a change, then make it unless --dry-run. A
# failure always stops the install (set -e does not apply inside conditionals).
act() {
  local what=$1; shift
  if (( dry_run )); then say "would $what"; return 0; fi
  say "$what"
  "$@" || die "failed to $what"
}

[[ $# -ge 1 ]] || { usage >&2; exit 2; }
command=$1; shift
case "$command" in
  # Chariox Setup uses these: only what the Browser or Slices need, for any user of this machine.
  install|uninstall|install-browser|uninstall-browser|install-slices) ;;
  -h|--help|help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac
users=() browser_archive= all=0 check=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --user) users+=("${2:?--user needs a name}"); shift 2 ;;
    --browser-archive) browser_archive=${2:?--browser-archive needs a file}; shift 2 ;;
    --all) all=1; shift ;;
    --check) [[ "$command" == install-browser || "$command" == install-slices ]] || { usage >&2; exit 2; }; check=1 dry_run=1; shift ;;
    --dry-run) dry_run=1; shift ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done
(( check )) || [[ "$(id -u)" == 0 ]] || die "run this as root (sudo): it is the only step that needs root"
[[ "$(uname -s)" == Linux ]] || die "this installer is for Linux"
command -v python3 >/dev/null || die "python3 is required"

# Each --user as uid, and for install its owner spec uid:gid:cgroup_root:database.
uids=() owner_specs=()
for user in "${users[@]}"; do
  if [[ "$command" == uninstall && "$user" =~ ^[0-9]+$ ]]; then uids+=("$user"); continue; fi
  # The POSIX portable set; id and getent below establish that the account exists.
  [[ "$user" =~ ^[A-Za-z0-9._][A-Za-z0-9._-]*\$?$ ]] || die "not a user name: $user"
  uid=$(id -u "$user" 2>/dev/null) || die "no such user: $user"
  [[ "$uid" != 0 ]] || die "the kernel must run as an ordinary user, not root"
  uids+=("$uid")
  [[ "$command" == install ]] || continue
  gid=$(id -g "$user" 2>/dev/null) || die "cannot determine primary group: $user"
  [[ "$gid" != 0 ]] || die "$user must have a non-root primary group"
  home=$(getent passwd "$user" | cut -d: -f6)
  [[ "$home" == /?* ]] || die "$user has no home directory"
  owner_specs+=("$uid:$gid:/sys/fs/cgroup/user.slice/user-$uid.slice/user@$uid.service/app.slice/chariox-kernel.service/apps:$home/.chariox/state/kernel.db")
done

# put SOURCE DEST MODE: install SOURCE as DEST, owned by this (root) installer,
# unless DEST already holds the same bytes and mode. Returns 1 when unchanged.
put() {
  local source=$1 dest=$2 mode=$3
  if [[ -f "$dest" && ! -L "$dest" && -O "$dest" && -G "$dest" ]] \
    && [[ "$(stat -c %a -- "$dest")" == "${mode#0}" ]] && cmp -s -- "$source" "$dest"; then
    say "unchanged $dest"
    return 1
  fi
  act "install $dest" install -D -o root -g root -m "$mode" -- "$source" "$dest.chariox-new"
  (( dry_run )) || mv -f -- "$dest.chariox-new" "$dest" || die "failed to install $dest"
}

remove() { # PATH...: remove each that exists
  local path
  for path in "$@"; do
    if [[ -e "$path" || -L "$path" ]]; then act "remove $path" rm -f -- "$path"; fi
  done
}

# browser_prepare STAGE: verify the pinned kernel Chromium (download or --browser-archive)
# and unpack it into STAGE/tree. Exit 10 when the pinned version is already installed,
# or exit 11 when the host architecture (aarch64) has no pinned Chromium entry in the
# lockfile so install-browser-dependencies.sh provisions and verifies a system Chromium.
browser_prepare() {
  python3 - "$BROWSER_LOCK" "$BROWSERS" "$1" "$dry_run" "${R:+test}" "$browser_archive" <<'PY'
import hashlib, json, os, shutil, stat, sys, urllib.request, zipfile
lock_path, root, stage, dry_run, test_mode, archive = sys.argv[1:7]
say = lambda text: print(f"[chariox-install] {text}", file=sys.stderr, flush=True)
with open(lock_path) as source:
    lock = json.load(source)
if lock.get("schema") != "chariox.kernel-browser-chromium.v1":
    sys.exit(f"{lock_path} has an unknown schema")
arch = (os.environ.get("CHARIOX_LOCAL_INSTALL_ARCH") if test_mode == "test" else None) or os.uname().machine
pin_key = {"x86_64": "linux64", "aarch64": "linux-arm64"}.get(arch)
if not pin_key:
    sys.exit(f"unsupported host architecture {arch} for pinned Chromium")
version, pin = lock["version"], lock.get(pin_key)
if not pin:
    if archive:
        sys.exit(f"{lock_path} has no pinned Chromium entry for {arch} ({pin_key}); cannot verify --browser-archive")
    if arch == "aarch64":
        say(f"skipping pinned Chromium on {arch}: {lock_path} has no {pin_key} pin; provisioning system Chromium")
        sys.exit(11)
    sys.exit(f"{lock_path} is missing the {pin_key} entry for {arch}")
if not version or not all(c.isdigit() or c == "." for c in version):
    sys.exit(f"{lock_path} names an invalid version")
destination = os.path.join(root, version)
marker = os.path.join(destination, ".chariox-pin")
if os.path.isfile(marker) and open(marker).read().strip() == pin["sha256"]:
    say(f"unchanged {destination}")
    sys.exit(10)
if dry_run == "1":
    say(f"would install the pinned kernel Chromium {version} into {destination}")
    sys.exit(0)
url = pin["url"]
if not archive:
    if not (url.startswith("https://") or test_mode == "test" and url.startswith("file://")):
        sys.exit(f"{lock_path}: the pinned Chromium URL must be https")
    archive = os.path.join(stage, "chromium.zip")
    say(f"download the pinned kernel Chromium {version} from {url}")
    # Setup keeps this script's own lines to itself and opens descriptor 3 for what a person should see.
    show = os.fdopen(3, "w") if os.environ.get("CHARIOX_INSTALL_PROGRESS") == "3" else None
    done, total, shown = 0, pin["size"], -1
    try:
        with urllib.request.urlopen(url, timeout=60) as response, open(archive, "wb") as out:
            while chunk := response.read(1 << 20):
                out.write(chunk); done += len(chunk)
                if done > total:
                    break
                if show and done * 10 // total > shown:
                    shown = done * 10 // total
                    show.write(f"Chrome for the Browser: {done // 1000000} of {total // 1000000} MB\n"); show.flush()
    except OSError as error:
        reason = getattr(error, "reason", None) or error
        sys.exit(f"Chrome could not be loaded from {url.split('/')[2] or url}: {getattr(reason, 'strerror', None) or reason}")
digest, size = hashlib.sha256(), 0
with open(archive, "rb") as source:
    for chunk in iter(lambda: source.read(1 << 20), b""):
        digest.update(chunk); size += len(chunk)
if digest.hexdigest() != pin["sha256"] or size != pin["size"]:
    sys.exit(f"{archive} has SHA-256 {digest.hexdigest()} ({size} bytes), not the pinned {pin['sha256']} ({pin['size']} bytes)")
tree = os.path.join(stage, "tree")
with zipfile.ZipFile(archive) as bundle:
    for entry in bundle.infolist():
        mode = entry.external_attr >> 16
        parts = entry.filename.split("/")
        if entry.filename.startswith("/") or ".." in parts or stat.S_ISLNK(mode):
            sys.exit(f"{archive} holds an unsafe entry {entry.filename!r}")
        target = os.path.join(tree, entry.filename)
        if entry.is_dir():
            os.makedirs(target, 0o755, exist_ok=True); continue
        os.makedirs(os.path.dirname(target), 0o755, exist_ok=True)
        with bundle.open(entry) as source, open(target, "wb") as out:
            shutil.copyfileobj(source, out, 1 << 20)
        os.chmod(target, 0o755 if mode & 0o111 else 0o644)
executable = os.path.join(tree, pin["executable"])
if not (os.path.isfile(executable) and os.access(executable, os.X_OK)):
    sys.exit(f"{archive} has no executable {pin['executable']}")
with open(os.path.join(tree, ".chariox-pin"), "w") as out:
    out.write(pin["sha256"] + "\n")
for directory, _, _ in os.walk(tree):
    os.chmod(directory, 0o755)
print(version)
PY
}

profile_loaded() {
  grep -q '^chariox-browser-unshare ' "$APPARMOR_PROFILES" 2>/dev/null &&
  grep -q '^chariox-browser-chromium ' "$APPARMOR_PROFILES" 2>/dev/null
}
profile_any_loaded() { grep -Eq '^chariox-(browser-unshare|browser-chromium) ' "$APPARMOR_PROFILES" 2>/dev/null; }

# The Browser's share of the installation, in two halves: first everything is fetched and verified, then
# it is put in place. The caller declares needs_apparmor, browser_version and browser_status.
apparmor_restricts() {
  [[ -r $R/sys/module/apparmor/parameters/enabled && "$(cat "$R/sys/module/apparmor/parameters/enabled")" == Y &&
     -e $R/proc/sys/kernel/apparmor_restrict_unprivileged_userns ]]
}
browser_fetch() {
  # Probe the parser, not just kernel support: a newer kernel can be paired
  # with older AppArmor userspace. Compile without loading or touching caches.
  if apparmor_restricts; then
    needs_apparmor=1
    apparmor_parser -Q -K "$here/chariox-app-bwrap.apparmor" \
      || die "this kernel exposes AppArmor user namespace restrictions, but its parser cannot compile the required exception; install a compatible AppArmor 4 parser and ABI 4 policy, then re-run this installer"
  fi

  # Both binaries are used from a private root-owned copy from here on, so the
  # source directory cannot swap what is verified, compared or installed.
  stage=$(mktemp -d "${TMPDIR:-/var/tmp}/chariox-install.XXXXXX")
  trap 'rm -rf -- "$stage"' EXIT
  # The pinned kernel Chromium is verified before the first change.
  browser_version=$(browser_prepare "$stage") || browser_status=$?
  case "$browser_status" in 0|10|11) ;; *) die "the pinned kernel Chromium could not be verified" ;; esac
  if (( browser_status == 11 )); then
    act "verify native display and system browser dependencies (including system Chromium)" \
      env CHARIOX_LOCAL_INSTALL_REQUIRE_SYSTEM_BROWSER=1 bash "$here/install-browser-dependencies.sh"
  else
    act "verify native display and system browser dependencies" \
      bash "$here/install-browser-dependencies.sh"
  fi
}
install_all() {
  [[ ${#users[@]} -gt 0 ]] || die "name at least one --user"
  local needs_apparmor=0 browser_version= browser_status=0
  browser_fetch

  # The kernel's memory protection (`MemoryMin=2G` in its unit) holds only as far
  # as every cgroup above it carries it, and the owner's user manager is the
  # root's to set: user.slice, the owner's slice and `user@UID.service`.
  # `systemctl set-property` takes one unit per call. Only memory the kernel
  # actually uses is protected (nothing is reserved). A staged root leaves the
  # host's systemd alone (CHARIOX_LOCAL_INSTALL_PROTECT_SYSTEMD=1 is the test hook).
  if [[ -z "$R" || -n "${CHARIOX_LOCAL_INSTALL_PROTECT_SYSTEMD:-}" ]]; then
    for uid in "${uids[@]}"; do
      for unit in user.slice "user-$uid.slice" "user@$uid.service"; do
        act "protect the kernel's memory in $unit" systemctl set-property "$unit" MemoryMin=2G
      done
    done
  else
    say "staged root; the user manager's memory protection (MemoryMin=2G on user.slice, the owner's slice and user@UID.service) is left to the host install"
  fi

  docker_admission_locks_place

  browser_place
  # This installation owns the Browser's files from now on; a Setup uninstall leaves them.
  remove "$SETUP_BROWSER"

  # 5. Lingering.
  local index
  for index in "${!users[@]}"; do
    if [[ -e "$LINGER/${users[$index]}" ]]; then
      say "unchanged lingering for ${users[$index]}"
    else
      act "enable lingering for ${users[$index]}" loginctl enable-linger "${users[$index]}"
      (( dry_run )) || { install -d -m 0755 "$STATE" && : > "$STATE/linger-${uids[$index]}"; }
    fi
  done

  say "done: ${users[*]} can run install-user.sh without root"
}

docker_admission_locks_place() {
  # Preserve the host-wide admission inode shared with older root kernels.
  # These contain no data; ordinary kernels flock the read-only descriptor.
  act "provision host-wide Docker admission locks" \
    python3 "$here/provision-docker-admission-locks.py" --root "${R:-/}"

  put "$here/provision-docker-admission-locks.py" "$R/usr/libexec/chariox-docker-admission-locks" 0755 || true
  if put "$here/chariox-docker-admission-locks.service" "$R/etc/systemd/system/chariox-docker-admission-locks.service" 0644 && [[ -z "$R" ]]; then
    act "reload systemd units" systemctl daemon-reload
  fi
  if [[ -z "$R" ]]; then
    systemctl is-enabled --quiet chariox-docker-admission-locks.service 2>/dev/null \
      || act "enable Docker admission boot provisioning" systemctl enable --quiet chariox-docker-admission-locks.service
  else
    say "staged Docker admission boot unit; host systemd unchanged"
  fi
}

# Are the host-wide Docker admission locks and boot unit in place? Changes nothing and needs no root.
docker_admission_locks_check() {
  python3 - "$R" <<'PY'
import os, stat, sys
from pathlib import Path
root = Path(sys.argv[1] or "/")
real_host = root == Path("/")
try:
    parent = (root / "tmp").resolve(strict=True)
    dir_fd = os.open(parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
except OSError:
    sys.exit(1)
try:
    p_st = os.fstat(dir_fd)
    if not stat.S_ISDIR(p_st.st_mode):
        sys.exit(1)
    if real_host and p_st.st_uid != 0:
        sys.exit(1)
    if (p_st.st_mode & 0o022) and not (p_st.st_mode & stat.S_ISVTX):
        sys.exit(1)
    for name in ("chariox-docker-memory-admission.lock", "chariox-docker-disk-admission.lock"):
        try:
            st = os.lstat(name, dir_fd=dir_fd)
        except OSError:
            sys.exit(1)
        if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_size != 0 or stat.S_IMODE(st.st_mode) != 0o444:
            sys.exit(1)
        if real_host and st.st_uid != 0:
            sys.exit(1)
finally:
    os.close(dir_fd)

for rel, require_exec in (
    ("usr/libexec/chariox-docker-admission-locks", True),
    ("etc/systemd/system/chariox-docker-admission-locks.service", False),
):
    try:
        st = os.lstat(root / rel)
    except OSError:
        sys.exit(1)
    if not stat.S_ISREG(st.st_mode) or (st.st_mode & 0o022):
        sys.exit(1)
    if require_exec and not (st.st_mode & 0o111):
        sys.exit(1)
    if real_host and (st.st_uid != 0 or st.st_gid != 0):
        sys.exit(1)
PY
  cmp -s -- "$here/provision-docker-admission-locks.py" "$R/usr/libexec/chariox-docker-admission-locks" || return 1
  cmp -s -- "$here/chariox-docker-admission-locks.service" "$R/etc/systemd/system/chariox-docker-admission-locks.service" || return 1
  if [[ -z "$R" ]]; then
    systemctl is-enabled --quiet chariox-docker-admission-locks.service 2>/dev/null || return 1
  fi
}

browser_place() {
  # 4. The kernel browser's policy namespace launcher (MP-11 lockdown). Only
  # kernels exposing the AppArmor userns restriction need the ABI 4
  # exception. Bookworm has neither that restriction nor an ABI 4 parser.
  if (( browser_status == 0 && ! dry_run )); then
    act "install the pinned kernel Chromium $browser_version" install -d -m 0755 -- "$BROWSERS"
    rm -rf -- "${BROWSERS:?}/$browser_version" && mv -- "$stage/tree" "$BROWSERS/$browser_version" || die "failed to install $BROWSERS/$browser_version"
    for old in "$BROWSERS"/*; do
      [[ "$old" == "$BROWSERS/$browser_version" ]] || act "remove the previous kernel Chromium $old" rm -rf -- "$old"
    done
  fi
  put /usr/bin/unshare "$BROWSER_LAUNCHER" 0755 || true
  if (( needs_apparmor )); then
    if put "$here/chariox-app-bwrap.apparmor" "$PROFILE" 0644 || ! profile_loaded; then
      act "load AppArmor profile chariox-app-bwrap" apparmor_parser -r "$PROFILE"
    fi
  else
    say "AppArmor user namespace restriction is unavailable; no profile needed"
    # The old installer may have written this ABI 4 file before a parse failure.
    # Remove it so AppArmor does not retry the broken profile on every boot.
    if [[ -e "$PROFILE" ]]; then
      ! profile_loaded || act "unload AppArmor profile chariox-app-bwrap" apparmor_parser -R "$PROFILE"
      remove "$PROFILE"
    fi
  fi
}

# Is everything the Browser needs in place? Changes nothing and needs no root.
browser_check() {
  local status=0
  browser_prepare "" >/dev/null 2>&1 || status=$?
  [[ "$status" == 10 && -x "$BROWSER_LAUNCHER" ]] || return 1
  ! apparmor_restricts || cmp -s -- "$here/chariox-app-bwrap.apparmor" "$PROFILE" || return 1
  bash "$here/install-browser-dependencies.sh" --check >/dev/null 2>&1
}
install_browser() {
  local needs_apparmor=0 browser_version= browser_status=0 mine=0
  [[ -e "$BROWSER_LAUNCHER" ]] || mine=1
  browser_fetch
  # Before the first file, so that an interrupted run can still be taken back.
  if (( mine && ! dry_run )); then install -d -m 0755 "$STATE" && : > "$SETUP_BROWSER"; fi
  browser_place
  say "done: the Browser has what it needs"
}

uninstall_users() {
  local index
  for index in "${!users[@]}"; do
    if [[ -e "$STATE/linger-${uids[$index]}" ]]; then
      act "disable lingering for ${users[$index]}" loginctl disable-linger "${users[$index]}"
      remove "$STATE/linger-${uids[$index]}"
    fi
  done
}

uninstall_all() {
  if [[ -e "$PROFILE" ]]; then
    ! profile_any_loaded || act "unload browser AppArmor policy" apparmor_parser -R "$PROFILE"
    remove "$PROFILE"
  fi
  remove "$BROWSER_LAUNCHER"
  if [[ -d "$BROWSERS" ]]; then act "remove pinned Chromium" rm -rf -- "$BROWSERS"; fi
  remove "$SETUP_BROWSER"
  # Only when empty.
  (( dry_run )) || rmdir -- "$R/usr/lib/chariox/browser" "$R/usr/lib/chariox" 2>/dev/null || true
}

case "$command" in
  install) install_all ;;
  install-browser) if (( check )); then browser_check; else install_browser; fi ;;
  install-slices) if (( check )); then docker_admission_locks_check; else docker_admission_locks_place; fi ;;
  uninstall-browser) [[ ! -e "$SETUP_BROWSER" ]] || uninstall_all ;;
  uninstall)
    if (( all )); then uninstall_all
    elif [[ ${#users[@]} -gt 0 ]]; then uninstall_users
    else die "name --user NAME or --all"
    fi ;;
esac
