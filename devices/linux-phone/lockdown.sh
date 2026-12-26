#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# lockdown.sh — the phone boots from the Chariox boot screen straight into full-screen Chariox with the on-screen
# keyboard: no phone shell, no consoles, no password login, and on a product phone no SSH. Recovery stays physical
# (fastboot). provision-phone.sh --lockdown runs it; it is idempotent, and a second run changes nothing.
#
#   lockdown.sh --profile product|dev --user NAME --app-url URL [--scale N] [--page-scale N] [--local-bootstrap URL] [--allow-origin HOST]... [--headless] [--dry-run]
#   lockdown.sh --profile off --user NAME [--dry-run]
#
# product: passwords locked, sshd off and masked. dev: passwords locked, sshd with keys only (refused when no
# authorized key exists, so a dev phone never locks out its own operator). off undoes a dev lockdown: before its
# first change, lockdown records what it will change in /var/lib/chariox/lockdown-before, and off puts exactly that
# back (the boot image from its backup); SSH stays as it is. A product phone is reflashed instead (fastboot).
# --headless is for a test VM without a display (wlroots headless output). Files come from bundle/lockdown/ next to
# this script. Every change prints "change: ...", every state already right "ok: ...", and --dry-run prints
# "would: ..." for each change instead.
set -euo pipefail
umask 022

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
files=$here/bundle/lockdown
[[ -d $files ]] || files=$here/lockdown   # the unpacked phone image carries bundle/ at its top level
network_files=$here/bundle/network
[[ -d $network_files ]] || network_files=$here/network
# Chromium's window is never narrower than about 500 logical pixels: on the 1080 px OnePlus 6 panel a scale above
# 2.16 lays the page out wider than the screen. 2 fits (540 logical pixels).
# --page-scale zooms the page inside that window (Chromium --force-device-scale-factor): 1.25 on the OnePlus 6 lays the
# app out 432 CSS pixels wide, like a phone, while the window stays the 540 logical pixels that fit.
PROFILE=; U=; APP_URL=; SCALE=2; PAGE_SCALE=; LOCAL_BOOTSTRAP=; HEADLESS=0; DRY=0; ALLOW=()
usage() { echo "usage: lockdown.sh --profile product|dev --user NAME --app-url URL [--scale N] [--page-scale N] [--local-bootstrap URL] [--allow-origin HOST]... [--headless] [--dry-run] | --profile off --user NAME [--dry-run]" >&2; exit 2; }
while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile) PROFILE=${2:?}; shift 2 ;;
    --user) U=${2:?}; shift 2 ;;
    --app-url) APP_URL=${2:?}; shift 2 ;;
    --scale) SCALE=${2:?}; shift 2 ;;
    --page-scale) PAGE_SCALE=${2:?}; shift 2 ;;
    --local-bootstrap) LOCAL_BOOTSTRAP=${2:?}; shift 2 ;;
    --allow-origin) ALLOW+=("${2:?}"); shift 2 ;;
    --headless) HEADLESS=1; SCALE=1; shift ;;
    --dry-run) DRY=1; shift ;;
    *) usage ;;
  esac
done
[[ $PROFILE == product || $PROFILE == dev || $PROFILE == off ]] || usage
if [[ $PROFILE != off ]]; then
  [[ $APP_URL == https://?* ]] || { echo "lockdown.sh: --app-url https://... is required" >&2; exit 2; }
  [[ $SCALE =~ ^[0-9]+([.][0-9]+)?$ ]] || { echo "lockdown.sh: --scale must be a number" >&2; exit 2; }
  [[ -z $PAGE_SCALE || $PAGE_SCALE =~ ^[0-9]+([.][0-9]+)?$ ]] || { echo "lockdown.sh: --page-scale must be a number" >&2; exit 2; }
  if [[ -n $LOCAL_BOOTSTRAP ]]; then
    if command -v python3 >/dev/null && [[ -f $files/kiosk_bootstrap.py ]]; then
      LOCAL_BOOTSTRAP=$(python3 "$files/kiosk_bootstrap.py" validate "$LOCAL_BOOTSTRAP" 2>/dev/null) || { echo "lockdown.sh: --local-bootstrap must be a loopback http(s):// URL without credentials" >&2; exit 2; }
    elif [[ ! $LOCAL_BOOTSTRAP =~ ^https?://(127\.0\.0\.1|localhost|\[::1\])(:[0-9]+)?(/.*)?$ ]]; then
      echo "lockdown.sh: --local-bootstrap must be a loopback http(s):// URL without credentials" >&2; exit 2
    fi
  fi
  if [[ $APP_URL == *local_bootstrap=* ]] && command -v python3 >/dev/null && [[ -f $files/kiosk_bootstrap.py ]]; then
    python3 "$files/kiosk_bootstrap.py" validate-app-url "$APP_URL" >/dev/null 2>&1 || { echo "lockdown.sh: local_bootstrap in --app-url must be a loopback http(s):// URL without credentials" >&2; exit 2; }
  fi
  for a in "${ALLOW[@]}"; do [[ $a =~ ^[a-z0-9.-]+$ ]] || { echo "lockdown.sh: --allow-origin takes a host name (example.com)" >&2; exit 2; }; done
fi
# The kiosk opens the app with kiosk=1 (query, before any #fragment): the app then keeps links to other sites inside
# itself, since this browser would only show a "blocked" page for them.
KIOSK_URL=${APP_URL%%#*}; fragment=; [[ $APP_URL == *'#'* ]] && fragment=#${APP_URL#*#}
if [[ ! $KIOSK_URL =~ [?\&]kiosk=1(\&|$) ]]; then
  if [[ $KIOSK_URL == *'?'* ]]; then KIOSK_URL+='&kiosk=1'; else KIOSK_URL+='?kiosk=1'; fi
fi
# The phone's notch: the app draws its status bar that tall and starts its own header below it (top_inset, CSS pixels).
# The height comes from the device's own display data (gmobile, keyed by the device-tree model), divided by the
# window and page scale; a panel without a cutout, or a machine without that data, gets no top_inset and no bar.
TOP_INSET=$(python3 - "$SCALE" "${PAGE_SCALE:-1}" <<'PYTHON' 2>/dev/null || true
import glob, json, math, re, subprocess, sys
compat = open("/sys/firmware/devicetree/base/compatible", "rb").read().split(b"\0")[0].decode()
lib = (glob.glob("/usr/lib/*/libgmobile.so.0") + glob.glob("/usr/lib/libgmobile.so.0"))[0]
panel = json.loads(subprocess.run(["gresource", "extract", lib, f"/org/gnome/gmobile/devices/display-panels/{compat}.json"],
                                  capture_output=True, check=True).stdout)
def lowest_point(path):
    # SVG path in absolute commands (gmobile writes M, L, A and Z): the largest y any segment reaches.
    tokens, args, ys, cmd = re.findall(r"[A-Za-z]|-?[\d.]+", path), {"M": 2, "L": 2, "A": 7, "Z": 0}, [0.0], None
    while tokens:
        cmd = tokens.pop(0) if tokens[0].isalpha() else cmd
        n = args[cmd.upper()]
        values, tokens = [float(t) for t in tokens[:n]], tokens[n:]
        if n:
            ys.append(values[-1])
    return max(ys)
bottom = max((lowest_point(c["path"]) for c in panel.get("cutouts", [])), default=0)
if bottom > 0:
    print(math.ceil(bottom / (float(sys.argv[1]) * float(sys.argv[2]))))
PYTHON
)
[[ -n $TOP_INSET ]] && KIOSK_URL+="&top_inset=$TOP_INSET"
KIOSK_URL+=$fragment

say() { printf '[lockdown] %s\n' "$*"; }
die() { printf '[lockdown] error: %s\n' "$*" >&2; exit 1; }
ok() { say "ok: $*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "change: $what"; "$@"; fi; }
# Starting, stopping and reloading need a running systemd; an image being prepared (or a container test) has none.
booted() { [[ -d /run/systemd/system ]]; }

[[ $(id -u) == 0 ]] || die "run as root"
id "$U" >/dev/null 2>&1 || die "no user $U"
HOME_=$(getent passwd "$U" | cut -d: -f6)
# What the display program draws itself while the page hangs, in the letters of the page.
OWN_PICTURE=(call-look.json call-{badge,hang-up}-icon-{light,dark}.png)
FONTS=(instrument-sans-latin.9a91efaa3599a6ef.ttf instrument-sans-latin-ext.a7bedd76b981e6cc.ttf OFL-InstrumentSans.txt)
for f in chariox-kiosk.service chariox-kiosk.pam chariox-kiosk-headless.conf kiosk-session kiosk-start kiosk-osk-gate kiosk_bootstrap.py kiosk_screen.py kiosk_toplevel.py kiosk_wifi.py cx-monogram.png chariox-vt-guard.service vt-guard \
         phoc.ini chromium-policy.json sign-in-hosts logind-lockdown.conf sshd-dev.conf dconf-keyboard dconf-keyboard.locks \
         kiosk_proximity.py kiosk_own_picture.py "${OWN_PICTURE[@]}" "${FONTS[@]/#/fonts/}" squeekboard/us.yaml squeekboard/email/us.yaml \
         plymouth/chariox.plymouth plymouth/chariox.script; do
  [[ -f $files/$f ]] || die "missing $files/$f"
done

MARK=/etc/chariox/lockdown
STATE=/var/lib/chariox/lockdown-before
BOOT_BACKUP=/var/lib/chariox/boot-backup
QUIET=(quiet splash loglevel=3)
MASKS=(getty@tty{1..6}.service serial-getty@ttyMSM0.service console-getty.service)
SHELL_UNITS=(phosh.service greetd.service gdm.service gdm3.service lightdm.service sddm.service)
APP_LINKS=("$HOME_/.config/systemd/user/default.target.wants/chariox-app.service"
           "$HOME_/.config/systemd/user/graphical-session.target.wants/chariox-app.service")
# Files only lockdown writes: off removes them.
OWNED=(/etc/systemd/system/chariox-kiosk.service /etc/systemd/system/chariox-kiosk.service.d/headless.conf
       /etc/systemd/system/chariox-vt-guard.service /etc/pam.d/chariox-kiosk
       /usr/local/libexec/chariox/kiosk-session /usr/local/libexec/chariox/kiosk-start /usr/local/libexec/chariox/kiosk-osk-gate /usr/local/libexec/chariox/kiosk_bootstrap.py /usr/local/libexec/chariox/kiosk_screen.py /usr/local/libexec/chariox/kiosk_toplevel.py /usr/local/libexec/chariox/kiosk_wifi.py /usr/local/libexec/chariox/vt-guard
       /usr/local/share/chariox/squeekboard/keyboards/us.yaml /usr/local/share/chariox/squeekboard/keyboards/email/us.yaml
       /etc/chariox/cx-monogram.png /etc/chariox/phoc.ini /etc/chariox/kiosk.env /etc/chromium/policies/managed/chariox.json
       /usr/local/libexec/chariox/kiosk_proximity.py /usr/local/libexec/chariox/kiosk_own_picture.py
       "${OWN_PICTURE[@]/#//usr/local/libexec/chariox/}" "${FONTS[@]/#//usr/local/share/fonts/chariox/}"
       /etc/dconf/db/local.d/50-chariox-keyboard /etc/dconf/db/local.d/locks/50-chariox-keyboard
       /etc/systemd/logind.conf.d/chariox-lockdown.conf
       /usr/share/plymouth/themes/chariox/chariox.plymouth /usr/share/plymouth/themes/chariox/chariox.script)
# Files lockdown changes that existed before it (or not): off puts back what was there.
SHARED=(/etc/dconf/profile/user /etc/dconf/db/local /etc/plymouth/plymouthd.conf /etc/default/grub
        /etc/systemd/system/default.target "${APP_LINKS[@]}")

# put FILE MODE CONTENT: write FILE when its content differs (a directory is created as needed).
put() {
  local file=$1 mode=$2 content=$3
  if [[ -f $file && "$(cat "$file")" == "$content" && $(stat -c %a "$file") == "$mode" ]]; then ok "$file current"; return; fi
  act "write $file" bash -c 'install -d -m 0755 "$(dirname "$1")" && printf "%s\n" "$3" > "$1.new" && chmod "$2" "$1.new" && mv -f "$1.new" "$1"' _ "$file" "$mode" "$content"
}
# copy FROM FILE: a file that is no text for `put`.
copy() {
  if cmp -s "$1" "$2" && [[ $(stat -c %a "$2") == 644 ]]; then ok "$2 current"; else act "write $2" install -D -m 644 "$1" "$2"; fi
}
mask() {
  local unit=$1
  if [[ $(systemctl is-enabled "$unit" 2>/dev/null) == masked ]]; then ok "$unit masked"; else act "mask $unit" systemctl mask --quiet "$unit"; fi
}
enabled() { systemctl is-enabled --quiet "$1" 2>/dev/null; }
password_state() { passwd -S "$1" | cut -d' ' -f2; }
on_oneplus6() { grep -qw 'mobile.model=enchilada' /proc/cmdline; }
# The boot partition of the active slot, as Mobian's zz-qcom-bootimg picks it (qbootctl -x prints _a or _b).
boot_partition() {
  local part=/dev/disk/by-partlabel/boot
  if [[ -e ${part}_b ]]; then part=$part$(qbootctl -x 2>/dev/null); fi
  printf '%s\n' "$part"
}
# A working directory for the boot image, removed on every exit.
WORK=
cleanup() { if [[ -n $WORK ]]; then rm -rf -- "${WORK:?}"; fi; }
trap cleanup EXIT
# with_quiet CMDLINE: the command line with quiet splash loglevel=3 (any other loglevel replaced).
with_quiet() {
  local t out=()
  for t in $1; do [[ $t == quiet || $t == splash || $t == loglevel=* ]] || out+=("$t"); done
  printf '%s\n' "${out[*]} ${QUIET[*]}" | sed 's/^ //'
}
has_quiet() { [[ " $1 " == *" quiet "* && " $1 " == *" splash "* && " $1 " == *" loglevel=3 "* && " $1 " != *" loglevel="[!3]* ]]; }

# --- Before the first change: what lockdown will change, as it is now --------------------------------------------
record_before() {
  if [[ -f $STATE/state.env ]]; then ok "state before lockdown recorded in $STATE"; return; fi
  act "record the state before lockdown in $STATE" bash -c '
    set -e; state=$1; shift; install -d -m 0700 "$state/files"; : > "$state/absent"
    for path in "$@"; do
      if [[ -e $path || -L $path ]]; then cp -a --parents -- "$path" "$state/files/"; else printf "%s\n" "$path" >> "$state/absent"; fi
    done' _ "$STATE" "${SHARED[@]}"
  (( DRY )) && return
  {
    printf 'PASSWORD_ROOT=%q\n' "$(password_state root)"
    printf 'PASSWORD_OWNER=%q\n' "$(password_state "$U")"
    printf 'SHELL_ENABLED=%q\n' "$(for u in "${SHELL_UNITS[@]}"; do enabled "$u" && printf '%s ' "$u"; done)"
    printf 'MASKED=%q\n' "$(for u in "${MASKS[@]}"; do [[ $(systemctl is-enabled "$u" 2>/dev/null) == masked ]] && printf '%s ' "$u"; done)"
  } > "$STATE/state.env.new"
  mv -f "${STATE:?}/state.env.new" "${STATE:?}/state.env"
}

apply() {
  # A dev phone keeps only key logins once passwords are locked: refuse before anything changes or is recorded.
  if [[ $PROFILE == dev ]]; then
    local keys=0 f
    for f in /root/.ssh/authorized_keys "$HOME_/.ssh/authorized_keys"; do [[ -s $f ]] && keys=1; done
    (( keys )) || die "dev lockdown: no authorized SSH key for root or $U; with passwords off nobody could log in. Add a key first."
  fi
  # --- 1. Packages (they stay after off) -------------------------------------------------------------------------
  local PACKAGES=(phoc squeekboard chromium plymouth plymouth-label dconf-cli curl ca-certificates python3 python3-gi gir1.2-gtk-3.0
                  gir1.2-gtklayershell-0.1 gir1.2-atspi-2.0 at-spi2-core) missing=() p
  # The OnePlus 6 boot image is rebuilt with the tools Mobian's zz-qcom-bootimg uses.
  # hexagonrpcd initializes the SDM845 SLPI sensor registry so proximity reaches net.hadess.SensorProxy.
  on_oneplus6 && PACKAGES+=(mkbootimg qbootctl iio-sensor-proxy hexagonrpcd)
  [[ $PROFILE == dev ]] && PACKAGES+=(openssh-server)
  for p in "${PACKAGES[@]}"; do dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q 'install ok installed' || missing+=("$p"); done
  if (( ${#missing[@]} )); then
    act "apt-get install ${missing[*]}" bash -c "apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends ${missing[*]}"
  else ok "packages present: ${PACKAGES[*]}"; fi
  [[ -f $MARK ]] || record_before

  # --- 2. Full screen: phoc + squeekboard + Chromium, started at boot, back within a second when it ends --------
  local output=DSI-1 unit_changed=0 want dropin=/etc/systemd/system/chariox-kiosk.service.d/headless.conf
  (( HEADLESS )) && output="HEADLESS-1"
  want=$(sed -e "s#@KIOSK_USER@#$U#g" "$files/chariox-kiosk.service")
  if [[ -f /etc/systemd/system/chariox-kiosk.service && "$(cat /etc/systemd/system/chariox-kiosk.service)" == "$want" ]]; then ok "chariox-kiosk.service current"
  else put /etc/systemd/system/chariox-kiosk.service 644 "$want"; unit_changed=1; fi
  if (( HEADLESS )); then
    if [[ -f $dropin ]] && cmp -s "$files/chariox-kiosk-headless.conf" "$dropin"; then ok "$dropin current"
    else put "$dropin" 644 "$(cat "$files/chariox-kiosk-headless.conf")"; unit_changed=1; fi
  elif [[ -e $dropin ]]; then act "remove $dropin (this machine has a display)" rm -f -- "$dropin"; unit_changed=1; fi
  if [[ -f /etc/systemd/system/chariox-vt-guard.service ]] && cmp -s "$files/chariox-vt-guard.service" /etc/systemd/system/chariox-vt-guard.service; then ok "chariox-vt-guard.service current"
  else put /etc/systemd/system/chariox-vt-guard.service 644 "$(cat "$files/chariox-vt-guard.service")"; unit_changed=1; fi
  put /etc/pam.d/chariox-kiosk 644 "$(cat "$files/chariox-kiosk.pam")"
  put /usr/local/libexec/chariox/kiosk_proximity.py 644 "$(cat "$files/kiosk_proximity.py")"
  put /usr/local/libexec/chariox/kiosk_screen.py 644 "$(cat "$files/kiosk_screen.py")"
  put /usr/local/libexec/chariox/kiosk-session 755 "$(cat "$files/kiosk-session")"
  put /usr/local/libexec/chariox/kiosk_own_picture.py 644 "$(cat "$files/kiosk_own_picture.py")"
  copy "$files/cx-monogram.png" /etc/chariox/cx-monogram.png
  for p in "${OWN_PICTURE[@]}"; do copy "$files/$p" "/usr/local/libexec/chariox/$p"; done
  for p in "${FONTS[@]}"; do copy "$files/fonts/$p" "/usr/local/share/fonts/chariox/$p"; done
  put /usr/local/libexec/chariox/kiosk_wifi.py 644 "$(cat "$files/kiosk_wifi.py")"
  put /usr/local/libexec/chariox/kiosk-start 755 "$(cat "$files/kiosk-start")"
  put /usr/local/libexec/chariox/kiosk-osk-gate 755 "$(cat "$files/kiosk-osk-gate")"
  put /usr/local/libexec/chariox/kiosk_bootstrap.py 644 "$(cat "$files/kiosk_bootstrap.py")"
  put /usr/local/libexec/chariox/kiosk_toplevel.py 644 "$(cat "$files/kiosk_toplevel.py")"
  put /usr/local/share/chariox/squeekboard/keyboards/us.yaml 644 "$(cat "$files/squeekboard/us.yaml")"
  put /usr/local/share/chariox/squeekboard/keyboards/email/us.yaml 644 "$(cat "$files/squeekboard/email/us.yaml")"
  put /usr/local/libexec/chariox/vt-guard 755 "$(cat "$files/vt-guard")"
  put /etc/chariox/phoc.ini 644 "$(sed -e "s#@OUTPUT@#$output#g" -e "s#@SCALE@#$SCALE#g" "$files/phoc.ini")"
  put /etc/chariox/kiosk.env 644 "CHARIOX_KIOSK_URL=$KIOSK_URL${PAGE_SCALE:+
CHARIOX_KIOSK_PAGE_SCALE=$PAGE_SCALE}${LOCAL_BOOTSTRAP:+
CHARIOX_KIOSK_LOCAL_BOOTSTRAP=$LOCAL_BOOTSTRAP}"
  # Ctrl+T, Home and a fresh window must all return to this installation's app. Keep sign-in and relay origins usable.
  local policy_path=/etc/chromium/policies/managed/chariox.json policy
  if (( DRY )) && ! command -v python3 >/dev/null; then
    say "would: write $policy_path after installing python3"
  else
    policy=$(python3 - "$files/chromium-policy.json" "$files/sign-in-hosts" "$KIOSK_URL" "${ALLOW[@]}" <<'PYTHON'
import json, sys
from urllib.parse import urlsplit

with open(sys.argv[1]) as source:
    policy = json.load(source)
with open(sys.argv[2]) as source:
    sign_in = [line.split("#")[0].strip() for line in source if line.split("#")[0].strip()]
url, extra = sys.argv[3], sys.argv[4:]
policy.update(NewTabPageLocation=url, HomepageLocation=url, RestoreOnStartupURLs=[url])
# Only the app's own site opens: a new window (Ctrl+N, Ctrl+T) has an address bar, and nothing typed there loads.
# The site is the registrable domain, or the <ip>.sslip.io base of a test stack, so the app's relay
# host is covered too. Sign-in leaves it for the pages listed in sign-in-hosts; --allow-origin adds more.
labels = urlsplit(url).hostname.split(".")
site = ".".join(labels[-3:] if labels[-2:] in (["sslip", "io"], ["nip", "io"]) else labels[-2:])
policy["URLBlocklist"] = policy["URLBlocklist"] + ["*"]
# Allow the phone's own local loopback UI origin (HTTP + WebSocket) alongside the configured Cloud site.
# Chromium's URLAllowlist filter syntax matches all ports when the port is omitted (':*' is invalid there).
policy["URLAllowlist"] = [site, "http://127.0.0.1", "ws://127.0.0.1", *sign_in, *extra]
# Chromium's permission prompts name the asking site; no address may ever show in the kiosk. The app's own origin
# gets what it uses (notifications, microphone for dictation and calls, camera, clipboard) without asking, and every
# other origin (sign-in pages, other apps on the same site), and every other permission that would prompt, is
# refused without asking.
app = urlsplit(url)
app_origin = [f"{app.scheme}://{app.netloc}", "http://127.0.0.1:*"]
for allowed in ("NotificationsAllowedForUrls", "AudioCaptureAllowedUrls", "VideoCaptureAllowedUrls", "ClipboardAllowedForUrls", "AutomaticFullscreenAllowedForUrls"):
    policy[allowed] = app_origin
policy.update(AudioCaptureAllowed=False, VideoCaptureAllowed=False)
for default in ("DefaultNotificationsSetting", "DefaultClipboardSetting", "DefaultGeolocationSetting", "DefaultSensorsSetting",
                "DefaultWebBluetoothGuardSetting", "DefaultWebUsbGuardSetting", "DefaultSerialGuardSetting",
                "DefaultWebHidGuardSetting", "DefaultWindowManagementSetting", "DefaultLocalFontsSetting"):
    policy[default] = 2
print(json.dumps(policy, indent=2))
PYTHON
    )
    put "$policy_path" 644 "$policy"
  fi
  put /etc/dconf/db/local.d/50-chariox-keyboard 644 "$(cat "$files/dconf-keyboard")"
  put /etc/dconf/db/local.d/locks/50-chariox-keyboard 644 "$(cat "$files/dconf-keyboard.locks")"
  local profile=/etc/dconf/profile/user db=/etc/dconf/db/local
  if [[ -f $profile ]] && grep -qx 'system-db:local' "$profile"; then ok "$profile reads the local system database"
  elif [[ -f $profile ]]; then act "add system-db:local to $profile" bash -c 'printf "system-db:local\n" >> "$1"' _ "$profile"
  else put "$profile" 644 $'user-db:user\nsystem-db:local'; fi
  # dconf's compiled database is current when it is newer than every keyfile.
  if [[ -f $db ]] && [[ -z $(find /etc/dconf/db/local.d -newer "$db" -type f 2>/dev/null) ]]; then ok "$db compiled"
  else act "compile the dconf system database" dconf update; fi
  if (( unit_changed )) && booted; then act "reload systemd units" systemctl daemon-reload; fi

  # The phone shell, its login screen and the in-shell app give way to the full screen.
  local unit link
  for unit in "${SHELL_UNITS[@]}"; do
    if enabled "$unit"; then act "disable the phone shell $unit" systemctl disable --quiet "$unit"; else ok "$unit not enabled"; fi
  done
  for link in "${APP_LINKS[@]}"; do
    if [[ -e $link || -L $link ]]; then act "disable chariox-app.service of $U ($link)" rm -f -- "$link"; fi
  done
  if [[ $(systemctl get-default 2>/dev/null) == graphical.target ]]; then ok "boots to graphical.target"
  else act "boot to graphical.target" systemctl set-default graphical.target; fi
  for unit in chariox-kiosk.service chariox-vt-guard.service; do
    if enabled "$unit"; then ok "$unit enabled"; else act "enable $unit" systemctl enable --quiet "$unit"; fi
  done

  # --- 3. No consoles: no getty on any VT or the serial port, logind keeps no VT; Ctrl+Alt+Fn is not in the keymap
  # (dconf above) and any other switch goes straight back to tty1 (chariox-vt-guard) ----------------------------
  for unit in "${MASKS[@]}"; do mask "$unit"; done
  local logind_conf=/etc/systemd/logind.conf.d/chariox-lockdown.conf logind_want
  logind_want=$(cat "$files/logind-lockdown.conf")
  if [[ -f $logind_conf && "$(cat "$logind_conf")" == "$logind_want" && $(stat -c %a "$logind_conf") == 644 ]]; then
    ok "$logind_conf current"
  else
    put "$logind_conf" 644 "$logind_want"
    if booted; then act "reload systemd-logind" systemctl kill -s HUP systemd-logind.service; fi
  fi

  # --- 4. Login and SSH ------------------------------------------------------------------------------------------
  local user
  for user in root "$U"; do
    if [[ $(password_state "$user") == L ]]; then ok "password login of $user locked"
    else act "lock the password of $user" passwd -q -l "$user"; fi
  done
  local sshd_dropin=/etc/ssh/sshd_config.d/50-chariox-lockdown.conf
  if [[ $PROFILE == product ]]; then
    for unit in ssh.service ssh.socket; do
      mask "$unit"
      if booted && systemctl is-active --quiet "$unit"; then act "stop $unit (nothing listens on port 22)" systemctl stop "$unit"; fi
    done
    if [[ -e $sshd_dropin ]]; then act "remove $sshd_dropin (sshd is off)" rm -f -- "$sshd_dropin"; else ok "no dev SSH drop-in"; fi
  else
    if [[ $(systemctl is-enabled ssh.service 2>/dev/null) == masked ]]; then act "unmask ssh.service (dev keeps SSH)" systemctl unmask --quiet ssh.service; fi
    if enabled ssh.service; then ok "ssh.service enabled"; else act "enable ssh.service" systemctl enable --quiet ssh.service; fi
    if [[ -f $sshd_dropin ]] && cmp -s "$files/sshd-dev.conf" "$sshd_dropin"; then ok "$sshd_dropin current"
    else
      put "$sshd_dropin" 644 "$(cat "$files/sshd-dev.conf")"
      (( DRY )) || sshd -t || die "sshd rejects its configuration with $sshd_dropin; nothing reloaded"
      if booted && systemctl is-active --quiet ssh.service; then act "reload sshd (keys only)" systemctl reload ssh.service; fi
    fi
    if booted && ! systemctl is-active --quiet ssh.service; then act "start ssh.service" systemctl start ssh.service; fi
    if [[ -f $network_files/install-usb-fallback.sh ]]; then
      if (( DRY )); then bash "$network_files/install-usb-fallback.sh" --dry-run; else bash "$network_files/install-usb-fallback.sh"; fi
    fi
  fi

  # --- 5. Boot screen: the Chariox Plymouth theme and a quiet kernel ---------------------------------------------
  local theme_dir=/usr/share/plymouth/themes/chariox initrd_changed=0 release
  release=$(uname -r)
  for f in chariox.plymouth chariox.script; do
    if [[ -f $theme_dir/$f ]] && cmp -s "$files/plymouth/$f" "$theme_dir/$f"; then ok "$theme_dir/$f current"
    else put "$theme_dir/$f" 644 "$(cat "$files/plymouth/$f")"; initrd_changed=1; fi
  done
  if [[ $(plymouth-set-default-theme 2>/dev/null) == chariox ]]; then ok "Plymouth theme chariox"
  else act "make chariox the Plymouth theme" plymouth-set-default-theme chariox; initrd_changed=1; fi
  if (( initrd_changed )); then
    if [[ -f /boot/initrd.img-$release ]]; then act "rebuild the initramfs of $release (boot screen)" update-initramfs -u -k "$release"
    else say "no /boot/initrd.img-$release here: the boot screen is in the next initramfs that is built"; fi
  fi
  if on_oneplus6; then
    # The OnePlus 6 boots an Android boot image: its kernel command line is part of the image, and Mobian's
    # zz-qcom-bootimg hook writes a new kernel and initramfs into it but keeps the command line. Edit the command
    # line in the active slot's image, then let the hook write the rebuilt initramfs.
    local part params current clean backup
    if ! command -v unpack_bootimg >/dev/null || ! command -v mkbootimg >/dev/null || ! command -v qbootctl >/dev/null; then
      # Only a dry run gets here (a real run installed mkbootimg and qbootctl above).
      say "would: add ${QUIET[*]} to the kernel command line of the active boot slot (read once mkbootimg and qbootctl are installed)"
      initrd_changed=1
    else
      part=$(boot_partition)
      [[ -e $part ]] || die "no boot partition $part"
      WORK=$(mktemp -d)
      dd if="$part" of="$WORK/boot.img" bs=1M status=none
      # As zz-qcom-bootimg: unpack_bootimg prints the mkbootimg arguments that rebuild this image; the command line
      # is taken out of them and given back changed.
      params=$(unpack_bootimg --format mkbootimg --out "$WORK/unpacked" --boot_img "$WORK/boot.img")
      current=$(sed "s/.*--cmdline '\(.*\)'/\1/" <<<"$params")
      clean=$(sed -e "s/ --cmdline '.*'//" -e "s/ --board '.*'//" <<<"$params")
      if has_quiet "$current"; then ok "kernel command line in $part has ${QUIET[*]}"
      else
        backup=$BOOT_BACKUP/$(basename "$part")-before-lockdown.img
        if [[ ! -e $backup ]]; then act "keep the boot image $part as $backup (off, or fastboot flash, restores it)" install -D -m 0600 "$WORK/boot.img" "$backup"; fi
        # shellcheck disable=SC2086  # $clean is the argument list unpack_bootimg printed
        act "kernel command line in $part: $(with_quiet "$current")" bash -c 'mkbootimg -o "$1/new.img" $3 --cmdline "$2" && dd if="$1/new.img" of="$4" bs=1M status=none conv=fsync' _ "$WORK" "$(with_quiet "$current")" "$clean" "$part"
        initrd_changed=1
      fi
    fi
    if (( initrd_changed )); then act "write the rebuilt initramfs into the active boot slot (zz-qcom-bootimg)" /etc/kernel/postinst.d/zz-qcom-bootimg "$release"; fi
  elif [[ -f /etc/default/grub ]]; then
    local grub_current
    grub_current=$(sed -n 's/^GRUB_CMDLINE_LINUX_DEFAULT=//p' /etc/default/grub | tail -1 | sed 's/^"\(.*\)"$/\1/')
    if has_quiet "$grub_current"; then ok "GRUB_CMDLINE_LINUX_DEFAULT has ${QUIET[*]}"
    else
      act "GRUB_CMDLINE_LINUX_DEFAULT in /etc/default/grub: add ${QUIET[*]}" bash -c '
        if grep -q "^GRUB_CMDLINE_LINUX_DEFAULT=" /etc/default/grub; then sed -i "s|^GRUB_CMDLINE_LINUX_DEFAULT=.*|GRUB_CMDLINE_LINUX_DEFAULT=\"$1\"|" /etc/default/grub
        else printf "GRUB_CMDLINE_LINUX_DEFAULT=\"%s\"\n" "$1" >> /etc/default/grub; fi' _ "$(with_quiet "$grub_current")"
      act "write the GRUB configuration (update-grub)" update-grub
    fi
  else
    ok "no OnePlus 6 boot image and no GRUB: the kernel command line is left as it is"
  fi

  put "$MARK" 644 "profile=$PROFILE"
  if booted && ! systemctl is-active --quiet chariox-kiosk.service; then
    say "the full screen starts at the next boot (reboot to leave the phone shell)"
  fi
}

# --- off: a dev phone back to the phone shell, exactly as it was before the lockdown --------------------------------
# same_as_before PATH: PATH is what the state record kept of it (the same link target, or the same file content).
same_as_before() {
  local saved=$STATE/files$1
  if [[ -L $saved ]]; then [[ -L $1 && "$(readlink "$saved")" == "$(readlink "$1")" ]]
  else [[ -f $1 && ! -L $1 ]] && cmp -s "$saved" "$1"; fi
}

undo() {
  if [[ ! -f $MARK && ! -d $STATE ]]; then ok "not locked down: nothing to undo"; return; fi
  [[ -f $MARK ]] || die "$STATE exists without $MARK: an interrupted off; remove $STATE by hand after checking it"
  grep -qx 'profile=dev' "$MARK" || die "only a dev lockdown is undone here ($(cat "$MARK")); a product phone is reflashed (fastboot)"
  [[ -f $STATE/state.env ]] || die "no record of the state before lockdown in $STATE: reflash (fastboot) instead"
  local PASSWORD_ROOT PASSWORD_OWNER SHELL_ENABLED MASKED
  # shellcheck source=/dev/null
  . "$STATE/state.env"
  local unit path release
  release=$(uname -r)
  for unit in chariox-kiosk.service chariox-vt-guard.service; do
    if enabled "$unit"; then act "disable $unit" systemctl disable --quiet "$unit"; else ok "$unit not enabled"; fi
  done
  for path in "${OWNED[@]}"; do
    if [[ -e $path ]]; then act "remove $path" rm -f -- "$path"; fi
  done
  # Files that existed before lockdown come back as they were; files it created go.
  local grub_changed=0 theme_changed=0
  for path in "${SHARED[@]}"; do
    if grep -qxF -- "$path" "$STATE/absent"; then
      if [[ -e $path || -L $path ]]; then
        act "remove $path (not there before lockdown)" rm -f -- "$path"
        [[ $path == /etc/default/grub ]] && grub_changed=1; [[ $path == /etc/plymouth/plymouthd.conf ]] && theme_changed=1
      fi
    elif same_as_before "$path"; then
      ok "$path as before lockdown"
    else
      act "restore $path from before lockdown" bash -c 'rm -f -- "$2" && install -d -m 0755 "$(dirname "$2")" && cp -a -- "$1" "$2"' _ "$STATE/files$path" "$path"
      [[ $path == /etc/default/grub ]] && grub_changed=1; [[ $path == /etc/plymouth/plymouthd.conf ]] && theme_changed=1
    fi
  done
  for unit in "${MASKS[@]}"; do
    if [[ " $MASKED " != *" $unit "* && $(systemctl is-enabled "$unit" 2>/dev/null) == masked ]]; then act "unmask $unit" systemctl unmask --quiet "$unit"; fi
  done
  for unit in $SHELL_ENABLED; do
    if enabled "$unit"; then ok "$unit enabled"; else act "enable the phone shell $unit" systemctl enable --quiet "$unit"; fi
  done
  local user before
  for user in root "$U"; do
    before=$PASSWORD_OWNER; [[ $user == root ]] && before=$PASSWORD_ROOT
    if [[ $before != L && $(password_state "$user") == L ]]; then act "unlock the password of $user (it was not locked before)" passwd -q -u "$user"; fi
  done
  if (( theme_changed )) && [[ -f /boot/initrd.img-$release ]]; then act "rebuild the initramfs of $release (boot screen as before)" update-initramfs -u -k "$release"; fi
  if on_oneplus6; then
    local part backup
    part=$(boot_partition); backup=$BOOT_BACKUP/$(basename "$part")-before-lockdown.img
    if [[ -f $backup ]] && ! cmp -s -n "$(stat -c %s "$backup")" "$backup" "$part"; then
      act "write the boot image from before lockdown ($backup) to $part" dd if="$backup" of="$part" bs=1M status=none conv=fsync
    fi
  fi
  if (( grub_changed )); then act "write the GRUB configuration (update-grub)" update-grub; fi
  act "remove $MARK and the state record $STATE" rm -rf -- "${MARK:?}" "${STATE:?}"
  for path in /etc/systemd/system/chariox-kiosk.service.d /usr/local/libexec/chariox /etc/chariox \
              /usr/local/share/chariox/squeekboard/keyboards/email /usr/local/share/chariox/squeekboard/keyboards \
              /usr/local/share/chariox/squeekboard /usr/local/share/chariox \
              /etc/chromium/policies/managed /etc/chromium/policies /etc/chromium /usr/share/plymouth/themes/chariox \
              /etc/dconf/db/local.d/locks /etc/dconf/db/local.d; do
    if [[ -d $path && -z $(ls -A "$path") ]]; then act "remove the empty directory $path" rmdir -- "$path"; fi
  done
  say "left as they are: the packages lockdown installed, SSH, $BOOT_BACKUP"
  if booted; then say "the phone shell starts at the next boot"; fi
}

if [[ $PROFILE == off ]]; then undo; else apply; fi
if (( DRY )); then say "dry run: no change made"; else say "lockdown $PROFILE done"; fi
