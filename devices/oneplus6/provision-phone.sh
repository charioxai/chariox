#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# provision-phone.sh — turn a Mobian (Debian trixie arm64) phone into a Chariox machine that keeps its phone shell.
# Run as root on the phone, from the unpacked phone image (pack-bundle.sh):
#
#   sudo ./provision-phone.sh --app-url URL [--user mobian] [--autologin USER | --lockdown product|dev|off [--headless] [--scale 2]]
#                             [--enroll URL] [--dry-run]
#
# Image layout (next to this script): bin/{chariox-kernel,chariox-app-wasm-worker,chariox-app-node-worker,chariox},
# lib/chariox/display-codecs/ (product build-ffmpeg.sh), lib/chariox/call-audio/ (build-modules.sh output: the
# call-audio sound modules, MANIFEST, SHA256SUMS), SHA256SUMS,
# local-linux/ (the product's install-user.sh, start-kernel.sh, chariox-kernel.service, chariox-app-bwrap.apparmor),
# app/ (chariox.desktop, chariox-app.service), polkit/ (50-chariox-device.rules), network/ (NetworkManager connectivity check and mobile time zone),
# lockdown.sh + lockdown/ (the full-screen profile), call-audio/call-audio-modules.sh.
#
# It installs packages, the pinned arm64 provider CLIs, the kernel as the product's systemd --user unit
# (delegated cgroup subtree, start-kernel.sh checks it), the polkit rule for the kernel's device and call services,
# turns suspend off (a suspended phone is an offline kernel; the screen may still blank and lock), and on a
# OnePlus 6 the call-audio sound modules (they load at the next start of the phone; this script never restarts
# it). Modules built for another kernel build are refused and nothing of them is installed: the phone keeps its
# stock sound and calls without an agent.
# Without --lockdown (the default: phosh keeps Wi-Fi, Bluetooth, data, sound, battery, lock screen) the phone keeps
# its shell and the Chariox web app at --app-url is an ordinary app in it: the owner's systemd --user unit
# chariox-app.service (Chromium --app window; starts with the graphical session, starts again after a crash) and
# an app grid entry; --autologin USER (autologin.sh) signs USER in to the phone shell at boot, with a login keyring
# that has no password (a keyring an autologin cannot unlock would put a password dialog over the shell). Every
# Chromium the image starts keeps its secrets itself (--password-store=basic), never in the keyring.
# --lockdown product|dev (lockdown.sh) makes the phone boot from the Chariox boot screen straight
# into full-screen Chariox (phoc + on-screen keyboard + Chromium kiosk) with no phone shell, consoles or password
# login; product turns SSH off, dev keeps it with keys only. --lockdown off takes a dev phone back to the phone shell
# exactly as it was before (lockdown.sh); a product phone goes back by fastboot. --dry-run makes no change and prints
# every change it would make.
# --enroll URL links the kernel to the owner's Chariox account the way Setup does: the kernel's own
# device enrollment (chariox-kernel --owner-managed-device-enroll-stdin) prints an approval link and code
# for the owner, waits for the approval and stores the relay profile; the unit then restarts linked.
# Without it, a re-run with --enroll later does only that (every other step is already done and skipped).
set -euo pipefail
umask 022

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# Updating an existing phone never runs the image provisioning or enrollment steps.
if [[ ${1:-} == --update ]]; then
  shift
  exec /usr/bin/python3 -I -B "$here/phone_update.py" "$@"
fi
# Full-screen scale: Chromium's window is never narrower than about 500 logical pixels, so the OnePlus 6 panel
# (1080 px) needs a scale of at most 2.16 for the page to fit its width; 2.5 cut the page off on the right.
U=mobian; DRY=0; HEADLESS=0; SCALE=2; ENROLL=; LOCKDOWN=; APP_URL=; AUTOLOGIN=
while [[ $# -gt 0 ]]; do
  case "$1" in
    --user) U=${2:?--user needs a name}; shift 2 ;;
    --lockdown) LOCKDOWN=${2:?--lockdown needs product or dev}; shift 2 ;;
    --autologin) AUTOLOGIN=${2:?--autologin needs the user to sign in}; shift 2 ;;
    --headless) HEADLESS=1; SCALE=1; shift ;;
    --scale) SCALE=${2:?--scale needs a number}; shift 2 ;;
    --app-url) APP_URL=${2:?--app-url needs the address of the Chariox web app}; shift 2 ;;
    --enroll) ENROLL=${2:?--enroll needs the address of the Chariox web app}; shift 2 ;;
    --dry-run) DRY=1; shift ;;
    *) echo "usage: provision-phone.sh --app-url URL [--user NAME] [--autologin USER | --lockdown product|dev|off [--headless] [--scale N]] [--enroll URL] [--dry-run]" >&2; exit 2 ;;
  esac
done
[[ $APP_URL == https://?* ]] || { echo "provision-phone.sh: --app-url https://... (the Chariox web app the phone opens) is required" >&2; exit 2; }
[[ -z $LOCKDOWN || $LOCKDOWN == product || $LOCKDOWN == dev || $LOCKDOWN == off ]] || { echo "provision-phone.sh: --lockdown product, dev or off" >&2; exit 2; }
[[ -z $AUTOLOGIN || -z $LOCKDOWN || $LOCKDOWN == off ]] || { echo "provision-phone.sh: --autologin is for the phone shell; the full screen (--lockdown) has no sign-in" >&2; exit 2; }
# off: undo the lockdown, then provision the phone shell as without --lockdown.
UNDO=0; if [[ $LOCKDOWN == off ]]; then UNDO=1; LOCKDOWN=; fi

say() { printf '[provision-phone] %s\n' "$*"; }
err() { printf '[provision-phone] error: %s\n' "$*" >&2; }
die() { err "$*"; exit 1; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "$what"; "$@"; fi; }
ok() { say "ok: $*"; }

# Every exit, failed or not, removes this run's temporary directories (root's, and the ones in the owner's home,
# which are removed as the owner) and starts the kernel again when the enrollment step had stopped it.
TMP_ROOT=(); TMP_USER=(); KERNEL_STOPPED=0
start_kernel() { (( KERNEL_STOPPED )) || return 0; KERNEL_STOPPED=0; as_user systemctl --user start chariox-kernel.service; }
cleanup() {
  local rc=$? d
  trap - EXIT HUP INT TERM; set +e
  start_kernel || err "chariox-kernel.service did not start again: systemctl --user start chariox-kernel.service as $U"
  for d in "${TMP_USER[@]}"; do [[ -n $d && $d == "$HOME_"/?* ]] && as_user rm -rf -- "$d"; done
  for d in "${TMP_ROOT[@]}"; do [[ -n $d && $d == /?* ]] && rm -rf -- "${d:?}"; done
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 129' HUP; trap 'exit 130' INT; trap 'exit 143' TERM

# Pinned official provider packages (the versions the kernel is tested with; same pins as the slice toolchain lock).
PROVIDERS=(
  "claude|2.1.296|https://registry.npmjs.org/@anthropic-ai/claude-code-linux-arm64/-/claude-code-linux-arm64-2.1.296.tgz|sha512-Q6Qh6qFmwuBG9rQFiDR6bY3XkFnwTN9AAPrnnDgBvr9sbg1Ql5wrf0lfoCDiV369EUHOzxI4i5OdHW9Vf2/oeA==|package/claude"
  "codex|0.159.3|https://registry.npmjs.org/@openai/codex/-/codex-0.159.3-linux-arm64.tgz|sha512-84C1yhAI+i0hqh77Akp/Ma09Z4d5oLKcZKqW1WZpEDh8bKbNvvbNEd6pE+GMUe2Kwg7jCbuvkRNH1zgK+SCM3Q==|package/vendor/aarch64-unknown-linux-musl/bin/codex"
  "opencode|1.19.0|https://registry.npmjs.org/opencode-linux-arm64/-/opencode-linux-arm64-1.19.0.tgz|sha512-XD1qcVN4jEiaYHqtx40p8cEPJxBc1mcB99ksgQ81akZsGGwcNFyG6GH857jVEplbGgdzWiWxDCrSii56sHjmRQ==|package/bin/opencode"
)
# Node Apps need Node.js >= 22 (Debian trixie ships 20): the official arm64 build, pinned by its nodejs.org SHASUMS256 entry.
NODE_VERSION=v22.22.1; NODE_SHA256=0f3550d58d45e5d3cf7103d9e3f69937f09fe82fb5dd474c66a5d816fa58c9ee
# Browser runs its own desktop alongside the kiosk. Install its input and accessibility
# dependencies explicitly because provisioning skips recommended packages.
PACKAGES=(chromium xvfb openbox bubblewrap dbus-daemon x11-xkb-utils
          python3 python3-xlib python3-pil python3-gi python3-pyatspi at-spi2-core
          grim ca-certificates curl git openssh-server libglib2.0-bin
          modemmanager libqmi-utils mobile-broadband-provider-info tzdata gir1.2-glib-2.0)
SLEEP_TARGETS=(sleep.target suspend.target hibernate.target hybrid-sleep.target)

# --- 1. Preflight (read-only) ---------------------------------------------------------------
[[ $(id -u) == 0 ]] || die "run as root (sudo)"
[[ $(uname -m) == aarch64 ]] || die "this is $(uname -m), not an arm64 phone"
. /etc/os-release
[[ ${ID:-} == debian || ${ID_LIKE:-} == *debian* ]] || die "not Debian-based (${PRETTY_NAME:-unknown})"
ok "$PRETTY_NAME on $(uname -r)"
[[ $(stat -fc %T /sys/fs/cgroup) == cgroup2fs ]] || die "cgroup v2 is not mounted at /sys/fs/cgroup (unified hierarchy required)"
for c in cpu memory pids; do grep -qw "$c" /sys/fs/cgroup/cgroup.controllers || die "cgroup v2 controller $c is not available"; done
ok "cgroup v2 with cpu memory pids"
[[ -d /run/systemd/system ]] || die "systemd is not PID 1"
id "$U" >/dev/null 2>&1 || die "no user $U (pass --user NAME)"
UID_=$(id -u "$U"); HOME_=$(getent passwd "$U" | cut -d: -f6)
[[ $HOME_ == /?* && -d $HOME_ ]] || die "user $U has no home directory"
ok "kernel owner $U uid $UID_ home $HOME_"
( cd "$here" && sha256sum --quiet -c SHA256SUMS ) || die "bundle checksum mismatch (SHA256SUMS)"
for f in bin/chariox-kernel bin/chariox-app-wasm-worker bin/chariox-app-node-worker bin/chariox \
         lib/chariox/display-codecs/libavcodec.so.61 local-linux/install-user.sh local-linux/start-kernel.sh \
         local-linux/chariox-kernel.service lockdown.sh lockdown/chariox-kiosk.service lockdown/kiosk-session lockdown/kiosk-start lockdown/kiosk-osk-gate lockdown/kiosk_wifi.py lockdown/cx-monogram.png autologin.sh \
         app/chariox.desktop app/chariox-app.service polkit/50-chariox-device.rules devices/oneplus6.json \
         ucm2/OnePlus/enchilada/VoiceCall.conf audio/51-oneplus6-mic-quantum.conf audio/chariox-ringd audio/chariox-volume-osd audio/chariox-ringd.service \
         lockdown/kiosk_proximity.py lockdown/kiosk_screen.py lockdown/kiosk_toplevel.py lockdown/squeekboard/us.yaml lockdown/squeekboard/email/us.yaml udev/70-chariox-volume-keys.rules \
         call-audio/call-audio-modules.sh lib/chariox/call-audio/MANIFEST lib/chariox/call-audio/SHA256SUMS \
         network/install-timezone.sh network/chariox-timezone network/chariox-timezone.service \
         network/install-sim-provision.sh network/chariox-sim-provision network/chariox-sim-provision.service \
         audio/chariox-voice-stream audio/chariox-voice-stream.conf \
         network/nm-wifi-powersave.sh network/nm-wifi-powersave.conf \
         network/nm-connectivity.sh network/nm-connectivity.conf \
         network/install-mobile-data.sh network/install-link-watch.sh network/chariox-link-watch network/chariox-link-watch.service \
         network/install-resolver-fallback.sh network/chariox-resolver-fallback.conf \
         network/nm-wifi-5ghz.sh network/nm-wifi-5ghz.conf network/install-usb-fallback.sh camera/camera-access.sh \
         power/install-touch-boost.sh power/chariox-touch-boost power/chariox-touch-boost.service \
         power/install-charger-mode.sh power/chariox-charger power/chariox-charger-generator \
         power/chariox-charger.service power/chariox-charger.target \
         sensors/install-ssc-proximity.sh sensors/chariox-ssc-proximity sensors/chariox-ssc-proximity.service sensors/50-chariox-ssc-proximity.conf; do
  [[ -f $here/$f ]] || die "bundle is missing $f"
done
# A locked-down phone has no phone shell to come back to: the way back is a reflash (fastboot).
if [[ -z $LOCKDOWN && $UNDO == 0 && -f /etc/chariox/lockdown ]]; then
  die "this phone is locked down ($(cat /etc/chariox/lockdown)); run with --lockdown (off takes a dev phone back to the phone shell), or reflash it (fastboot)"
fi
ok "bundle verified ($(cd "$here" && sha256sum bin/chariox-kernel | cut -c1-16)… chariox-kernel)"

as_user() { runuser -u "$U" -- env HOME="$HOME_" XDG_RUNTIME_DIR="/run/user/$UID_" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$UID_/bus" "$@"; }
# put_user CONTENT FILE MODE DIRMODE: write CONTENT to FILE in the owner's home as the owner, through a temporary file
# and a rename. Root never writes there itself, so a symlink in the home cannot redirect a root write.
put_user() {
  printf '%s\n' "$1" | as_user bash -c 'set -e; d=$(dirname -- "$1"); [ -d "$d" ] || install -d -m "$3" -- "$d"
    t=$(mktemp "$d/.chariox-new.XXXXXX"); trap "rm -f -- \"\$t\"" EXIT; cat > "$t"; chmod "$2" "$t"; mv -f -- "$t" "$1"' _ "$2" "$3" "$4"
}

# --- 2. Packages ------------------------------------------------------------------------------
if [[ $(tr -d '\0' < /proc/device-tree/model 2>/dev/null || true) == "OnePlus 6" || -e /dev/fastrpc-sdsp ]]; then
  PACKAGES+=(hexagonrpcd)
fi
missing=()
for p in "${PACKAGES[@]}"; do dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q 'install ok installed' || missing+=("$p"); done
if (( ${#missing[@]} )); then
  act "apt-get install ${missing[*]}" bash -c "apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends ${missing[*]}"
else ok "packages present: ${PACKAGES[*]}"; fi

# --- 2b. Camera: the kernel's owner is in the groups that open the cameras and the torch (row 1157). Before step 3 starts
# the owner's user manager (lingering), so a first provision's kernel starts holding them.
if (( DRY )); then bash "$here/camera/camera-access.sh" --user "$U" --dry-run; else bash "$here/camera/camera-access.sh" --user "$U"; fi

# --- 3. Owner's user manager: lingering, memory protection, bwrap ------------------------------
if [[ -e /var/lib/systemd/linger/$U ]]; then ok "lingering on for $U"; else act "enable lingering for $U" loginctl enable-linger "$U"; fi
(( DRY )) || for _ in $(seq 1 30); do [[ -S /run/user/$UID_/bus ]] && break; sleep 1; done
for unit in user.slice "user-$UID_.slice" "user@$UID_.service"; do
  act "protect the kernel's memory in $unit (MemoryMin=2G)" systemctl set-property "$unit" MemoryMin=2G
done
if [[ -e /proc/sys/kernel/apparmor_restrict_unprivileged_userns && "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns)" == 1 ]]; then
  act "load AppArmor profile chariox-app-bwrap" bash -c "install -m 0644 '$here/local-linux/chariox-app-bwrap.apparmor' /etc/apparmor.d/chariox-app-bwrap && apparmor_parser -r /etc/apparmor.d/chariox-app-bwrap"
else ok "no AppArmor user namespace restriction"; fi
if command -v bwrap >/dev/null; then
  as_user bwrap --ro-bind / / --proc /proc --dev /dev --unshare-all true || die "bwrap cannot create namespaces for $U"
  ok "bwrap makes namespaces as $U"
fi
dc=$(cat "/sys/fs/cgroup/user.slice/user-$UID_.slice/user@$UID_.service/cgroup.controllers" 2>/dev/null || true)
if [[ -n $dc ]]; then
  for c in cpu memory pids; do [[ " $dc " == *" $c "* ]] || die "user@$UID_.service is not delegated controller $c (has: $dc)"; done
  ok "user@$UID_.service delegates: $dc"
else
  (( DRY )) && say "would check user@$UID_.service delegation once lingering starts it" || die "user@$UID_.service is not running"
fi

# --- 3b. Device services: the kernel controls Wi-Fi, data and the SIM PIN from outside the shell's session ----
rules=/etc/polkit-1/rules.d/50-chariox-device.rules
want_rules=$(sed -e "s#@KERNEL_USER@#$U#g" "$here/polkit/50-chariox-device.rules")
if [[ -f $rules && "$(cat "$rules")" == "$want_rules" ]]; then ok "polkit rule for the kernel's device services present"
else act "install $rules (device services for $U)" bash -c 'printf "%s\n" "$1" > "$2" && chmod 0644 "$2"' _ "$want_rules" "$rules"; fi

# The device pack manifest: the kernel reads which parts of this phone its own code serves (device service v1,
# docs/DEVICE_SERVICE_V1.md) and the phone's values (call audio names, camera quirks, panel) from it.
pack_manifest=/usr/lib/chariox/devices/oneplus6.json
if [[ -f $pack_manifest ]] && cmp -s "$here/devices/oneplus6.json" "$pack_manifest"; then ok "device pack manifest $pack_manifest up to date"
else act "install $pack_manifest" install -D -m 0644 "$here/devices/oneplus6.json" "$pack_manifest"; fi

# --- 3c. No suspend: a suspended phone is an offline kernel. The screen may still blank and lock. -------------
masked=1
for t in "${SLEEP_TARGETS[@]}"; do [[ $(systemctl is-enabled "$t" 2>/dev/null) == masked ]] || masked=0; done
if (( masked )); then ok "suspend off: ${SLEEP_TARGETS[*]} masked"; else act "mask ${SLEEP_TARGETS[*]}" systemctl mask "${SLEEP_TARGETS[@]}"; fi
nosuspend=/etc/systemd/logind.conf.d/chariox-no-suspend.conf
want_nosuspend=$'[Login]\nHandleSuspendKey=ignore\nHandleLidSwitch=ignore\nIdleAction=ignore'
if [[ -f $nosuspend && "$(cat "$nosuspend")" == "$want_nosuspend" ]]; then ok "$nosuspend present"
else
  act "write $nosuspend (suspend key, lid and idle do nothing)" bash -c 'install -d -m 0755 "$(dirname "$2")" && printf "%s\n" "$1" > "$2" && chmod 0644 "$2"' _ "$want_nosuspend" "$nosuspend"
  # SIGHUP makes logind read its configuration again; sessions go on.
  act "reload systemd-logind" systemctl kill -s HUP systemd-logind.service
fi
# The phone shell's own idle suspend (gnome-settings-daemon, Settings > Power) is the owner's setting.
power=org.gnome.settings-daemon.plugins.power
set_power_key() { as_user gsettings set "$power" "$1" nothing && [[ $(as_user gsettings get "$power" "$1") == "'nothing'" ]] || die "could not set $U's $power $1"; }
if as_user gsettings list-keys "$power" >/dev/null 2>&1; then
  for key in sleep-inactive-ac-type sleep-inactive-battery-type; do
    if [[ $(as_user gsettings get "$power" "$key") == "'nothing'" ]]; then ok "$U's $key is nothing"
    else act "set $U's $power $key to nothing" set_power_key "$key"; fi
  done
elif [[ -n $LOCKDOWN ]]; then ok "no $power settings for $U (no phone shell): nothing suspends on idle"
elif (( DRY )); then say "would: set $U's $power sleep-inactive-ac-type and sleep-inactive-battery-type to nothing once gsettings is installed"
else die "cannot read $U's $power settings (gsettings from libglib2.0-bin, schema from gnome-settings-daemon): the phone shell would still suspend when idle"; fi

# --- 3d. Call audio: the sound modules that let the kernel hear and speak in a cellular call (OnePlus 6) ---------
# They load at the next start of the phone. call-audio-modules.sh refuses modules of another kernel build and then
# changes nothing: the phone keeps its stock sound, and calls work without an agent.
CALL_AUDIO=
model=$(tr -d '\0' < /proc/device-tree/model 2>/dev/null || true)
if [[ $model != "OnePlus 6" ]]; then ok "no call-audio modules for ${model:-this machine} (they are for the OnePlus 6)"
elif (( DRY )); then say "would: install the call-audio sound modules from lib/chariox/call-audio (call-audio-modules.sh install; they load at the next start)"
elif out=$(sh "$here/call-audio/call-audio-modules.sh" install "$here/lib/chariox/call-audio" 2>&1); then
  printf '%s\n' "$out" | sed 's/^/[provision-phone] /'
  [[ $out == *"already installed"* ]] || CALL_AUDIO="restart the phone once to load the call-audio sound modules"
else
  printf '%s\n' "$out" | sed 's/^/[provision-phone] /' >&2
  CALL_AUDIO="call-audio sound modules NOT installed (see above): the phone keeps its stock sound and agents cannot hear or speak in calls"
fi

# OnePlus 6 UCM VoiceCall fix: enables RX INT0_1 INTERP (RX INT0_1 MIX1) so WCD934x RX0 reaches EAR PA,
# and defines Speaker (QUAT_MI2S_RX / MAX98927 amp) in Voice Call mode.
if [[ $model == "OnePlus 6" ]]; then
  # One owner for VoiceMMode1. Keep the distribution unit so removing
  # this override and restarting q6voiced restores its original executable.
  voice_bin=/usr/local/libexec/chariox/chariox-voice-stream
  voice_override=/etc/systemd/system/q6voiced.service.d/chariox.conf
  voice_socket=/run/chariox-voice-stream/reopen
  voice_tmp=$(mktemp -d)
  TMP_ROOT+=("$voice_tmp")
  install -m 0755 "$here/audio/chariox-voice-stream" "$voice_tmp/bin"
  sed "s/@KIOSK_USER@/$U/g" "$here/audio/chariox-voice-stream.conf" > "$voice_tmp/override"
  # Ready means the unit runs and its owner listens; anything less is a failed install.
  voice_ready() {
    local _
    for _ in $(seq 1 20); do
      systemctl is-active --quiet q6voiced.service && [[ -S $voice_socket ]] && return 0
      sleep 0.5
    done
    return 1
  }
  # Both files move together: a failure anywhere puts back the previous pair (or none, which
  # returns q6voiced to the distribution unit) and restarts that.
  install_voice_stream() {
    local file saved=() target
    for target in "$voice_bin" "$voice_override"; do
      if [[ -e $target ]]; then cp -p -- "$target" "$voice_tmp/prev-${target##*/}"; saved+=("$target"); fi
    done
    restore_voice_stream() {
      for target in "$voice_bin" "$voice_override"; do
        if [[ -e $voice_tmp/prev-${target##*/} ]]; then mv -f -- "$voice_tmp/prev-${target##*/}" "$target"
        else rm -f -- "$target"; fi
      done
      systemctl daemon-reload && systemctl restart q6voiced.service
    }
    mkdir -p "${voice_bin%/*}" "${voice_override%/*}"
    for file in bin:"$voice_bin" override:"$voice_override"; do
      target=${file#*:}
      install -m "$([[ ${file%%:*} == bin ]] && echo 0755 || echo 0644)" "$voice_tmp/${file%%:*}" "$target.new" &&
        mv -f -- "$target.new" "$target" || { rm -f -- "$target.new"; restore_voice_stream; die "could not install $target; the previous voice stream owner is back"; }
    done
    if ! { systemctl daemon-reload && systemctl restart q6voiced.service && voice_ready; }; then
      restore_voice_stream || die "the voice stream owner failed and the previous one did not start again: check q6voiced.service"
      die "the new voice stream owner did not start; the previous one is back"
    fi
  }
  if ! cmp -s "$voice_tmp/bin" "$voice_bin" || [[ ! -x $voice_bin ]] || ! cmp -s "$voice_tmp/override" "$voice_override"; then
    # The owner holds the call's voice paths: never replace it during a call.
    if (( ! DRY )) && systemctl is-active --quiet q6voiced.service && ! python3 -I "$voice_tmp/bin" --idle; then
      die "a call may be in progress (or the modem cannot be read); end any call, then run provisioning again"
    fi
    act "install voice stream owner and q6voiced override" install_voice_stream
  fi
  act "enable voice stream owner" systemctl enable --now q6voiced.service
  if (( ! DRY )) && ! voice_ready; then
    act "restart voice stream owner" systemctl restart q6voiced.service
    voice_ready || die "q6voiced.service is not ready: its voice stream owner does not listen on $voice_socket"
  fi
  ucm_dst=/usr/share/alsa/ucm2/OnePlus/enchilada/VoiceCall.conf
  if [[ -f $ucm_dst ]] && cmp -s "$here/ucm2/OnePlus/enchilada/VoiceCall.conf" "$ucm_dst"; then
    ok "OnePlus 6 VoiceCall.conf up to date"
  else
    act "install OnePlus 6 VoiceCall.conf ($ucm_dst)" bash -c '
      set -e
      [ -f "$2.orig" ] || [ ! -f "$2" ] || cp -a "$2" "$2.orig"
      install -D -m 0644 "$1" "$2"
    ' _ "$here/ucm2/OnePlus/enchilada/VoiceCall.conf" "$ucm_dst"
  fi
fi

# OnePlus 6 (snd_soc_sdm845): keep HiFi__Mic1__source at 2048-frame quantum so browser WebRTC
# capture cannot pull the mic down to 256 frames below the DSP wakeup interval (~61-65 ms),
# without changing the global PipeWire quantum for idle audio or VoiceCall streams (row 1430).
audio_restarted=0
wp_mic_dst=/etc/wireplumber/wireplumber.conf.d/51-oneplus6-mic-quantum.conf
if [[ -f $wp_mic_dst ]] && cmp -s "$here/audio/51-oneplus6-mic-quantum.conf" "$wp_mic_dst"; then
  ok "OnePlus 6 WirePlumber mic quantum rule up to date"
else
  act "install $wp_mic_dst" install -D -m 0644 "$here/audio/51-oneplus6-mic-quantum.conf" "$wp_mic_dst"
  if (( ! DRY )) && as_user systemctl --user is-active --quiet pipewire.service; then
    act "restart $U's PipeWire + WirePlumber stack" \
      as_user systemctl --user restart pipewire.service pipewire-pulse.service wireplumber.service
    audio_restarted=1
  fi
fi

# Incoming-call ringtone: ensure feedbackd is not left on 'silent' by default, and run chariox-ringd so
# locked-down / phosh-less phones still trigger feedbackd phone-incoming-call and pre-warm callaudiod.
if as_user gsettings list-keys org.sigxcpu.feedbackd >/dev/null 2>&1; then
  fb_prof=$(as_user gsettings get org.sigxcpu.feedbackd profile 2>/dev/null || true)
  if [[ $fb_prof == "'full'" ]]; then ok "$U's feedbackd profile is full"
  else act "set $U's feedbackd profile to full (was ${fb_prof:-unset})" as_user gsettings set org.sigxcpu.feedbackd profile full; fi
elif (( DRY )); then
  say "would: set $U's org.sigxcpu.feedbackd profile to full once feedbackd is installed"
fi
ringd_bin=/usr/local/libexec/chariox/chariox-ringd
osd_bin=/usr/local/libexec/chariox/chariox-volume-osd
ringd_unit=/etc/systemd/user/chariox-ringd.service
vol_udev=/etc/udev/rules.d/70-chariox-volume-keys.rules
ringd_changed=0
if [[ -f $vol_udev ]] && cmp -s "$here/udev/70-chariox-volume-keys.rules" "$vol_udev"; then ok "volume keys udev rule installed"
else
  act "install $vol_udev (seat uaccess for Volume keys)" bash -c '
    set -e
    install -D -m 0644 "$1" "$2"
    udevadm control --reload-rules
    udevadm trigger --subsystem-match=input
  ' _ "$here/udev/70-chariox-volume-keys.rules" "$vol_udev"
  ringd_changed=1
fi
if [[ -x $ringd_bin ]] && cmp -s "$here/audio/chariox-ringd" "$ringd_bin"; then ok "chariox-ringd installed"
else act "install $ringd_bin" install -D -m 0755 "$here/audio/chariox-ringd" "$ringd_bin"; ringd_changed=1; fi
if [[ -x $osd_bin ]] && cmp -s "$here/audio/chariox-volume-osd" "$osd_bin"; then ok "chariox-volume-osd installed"
else act "install $osd_bin" install -D -m 0755 "$here/audio/chariox-volume-osd" "$osd_bin"; ringd_changed=1; fi
if [[ -f $ringd_unit ]] && cmp -s "$here/audio/chariox-ringd.service" "$ringd_unit"; then ok "chariox-ringd.service installed"
else act "install $ringd_unit" install -D -m 0644 "$here/audio/chariox-ringd.service" "$ringd_unit"; ringd_changed=1; fi
(( audio_restarted )) && ringd_changed=1
if (( DRY )); then
  say "would: enable and start $U's chariox-ringd.service"
else
  as_user systemctl --user daemon-reload
  if (( ringd_changed )); then
    as_user systemctl --user enable --now chariox-ringd.service
    as_user systemctl --user restart chariox-ringd.service
  else
    as_user systemctl --user enable --now chariox-ringd.service
  fi
  ok "chariox-ringd.service active"
fi

# --- 3e. Network: NetworkManager checks the internet on each network, so a Wi-Fi without upstream gives the default
# route to mobile data and the kernel's connection follows (row 1086). Its own script: the container test runs it.
if (( DRY )); then bash "$here/network/nm-connectivity.sh" --dry-run; else bash "$here/network/nm-connectivity.sh"; fi
if (( DRY )); then bash "$here/network/nm-wifi-powersave.sh" --dry-run; else bash "$here/network/nm-wifi-powersave.sh"; fi

# --- 3f. The kiosk has no desktop service to set local time (row 1087).
if (( DRY )); then bash "$here/network/install-timezone.sh" --dry-run; else bash "$here/network/install-timezone.sh"; fi

# --- 3g. Re-provision Qualcomm Primary GW UIM session after a SIM hot-swap (row 1104).
if (( DRY )); then bash "$here/network/install-sim-provision.sh" --dry-run; else bash "$here/network/install-sim-provision.sh"; fi

# --- 3h. A mobile data connection exists (Wi-Fi first, mobile data when Wi-Fi cannot carry traffic): row 1309.
# CHARIOX_PHONE_MOBILE_DATA=off creates it switched off; an existing connection keeps its switch.
if (( DRY )); then bash "$here/network/install-mobile-data.sh" --dry-run; else bash "$here/network/install-mobile-data.sh"; fi

# --- 3i. Repair a Wi-Fi that stays associated but passes no traffic, and start mobile data when the link is bad (row 1309).
if (( DRY )); then bash "$here/network/install-link-watch.sh" --dry-run; else bash "$here/network/install-link-watch.sh"; fi

# --- 3j. A resolver that survives restarts on every link: a DNS server set at run time (on the USB link) is lost when
# a service restarts, and the restarted kernel then cannot resolve the relay (row 1309).
if (( DRY )); then bash "$here/network/install-resolver-fallback.sh" --dry-run; else bash "$here/network/install-resolver-fallback.sh"; fi

# --- 3k. Keep Wi-Fi power save off for WCN3990 stability without locking out 2.4 GHz (row 1309).
if (( DRY )); then bash "$here/network/nm-wifi-5ghz.sh" --dry-run; else bash "$here/network/nm-wifi-5ghz.sh"; fi

# --- 3l. Event-driven touchscreen CPU DVFS boost (zero idle wakeups, restores floor after tap).
if (( DRY )); then bash "$here/power/install-touch-boost.sh" --dry-run; else bash "$here/power/install-touch-boost.sh"; fi

# --- 3m. Offline charging mode when powered off while plugged in (androidboot.mode=charger, row 1119).
if (( DRY )); then bash "$here/power/install-charger-mode.sh" --dry-run; else bash "$here/power/install-charger-mode.sh"; fi

# --- 3n. Qualcomm SSC proximity bridge (net.hadess.SensorProxy) for in-call blanking (row 1269).
if (( DRY )); then bash "$here/sensors/install-ssc-proximity.sh" --dry-run; else bash "$here/sensors/install-ssc-proximity.sh"; fi

# --- 4. Provider CLIs (official arm64 packages, pinned) -----------------------------------------
envfile="$HOME_/.config/chariox/kernel.env"; envlines=(); env_changed=0
# Install the locally served static web UI bundle when packaged in this phone image.
if [[ -f $here/web-ui/index.html ]]; then
  web_ui_dst=/usr/local/share/chariox/web-ui
  envlines+=("CHARIOX_KERNEL_UI_DIR=$web_ui_dst")
  if (( DRY )); then
    say "would: install local web UI into $web_ui_dst"
  else
    install -d -m 0755 /usr/local/share/chariox
    tmp_ui=$(mktemp -d /usr/local/share/chariox/.web-ui.XXXXXX)
    TMP_ROOT+=("$tmp_ui")
    tar -C "$here/web-ui" -cf - . | tar -xf - -C "$tmp_ui"
    chmod -R a+rX "$tmp_ui"
    rm -rf -- "${web_ui_dst:?}.old"
    if [[ -d $web_ui_dst ]]; then mv -- "$web_ui_dst" "${web_ui_dst}.old"; fi
    mv -- "$tmp_ui" "$web_ui_dst"
    rm -rf -- "${web_ui_dst:?}.old"
    ok "local web UI installed in $web_ui_dst"
  fi
fi
for spec in "${PROVIDERS[@]}"; do
  IFS='|' read -r name version url integrity binary <<<"$spec"
  dest="$HOME_/.local/share/chariox/providers/$name/$version"
  envlines+=("CHARIOX_${name^^}_BIN=$dest/$binary")
  if [[ -x $dest/$binary ]]; then ok "$name $version present"; continue; fi
  if (( DRY )); then say "would: install $name $version from $url into $dest"; continue; fi
  tmp=$(mktemp -d); TMP_ROOT+=("$tmp"); chmod 0755 "$tmp"; curl -fsSL --retry 3 -o "$tmp/p.tgz" "$url"
  got=$(python3 -c 'import base64,hashlib,sys; print("sha512-"+base64.b64encode(hashlib.sha512(open(sys.argv[1],"rb").read()).digest()).decode())' "$tmp/p.tgz")
  [[ $got == "$integrity" ]] || die "$name package integrity mismatch"
  # Unpacked beside its place and renamed into it: a version directory is there only when it is whole.
  as_user mkdir -p "$(dirname "$dest")"; chown "$U:" "$tmp/p.tgz"
  new=$(as_user mktemp -d "$(dirname "$dest")/.staging.XXXXXX"); TMP_USER+=("$new")
  as_user tar -xzf "$tmp/p.tgz" -C "$new"
  [[ -x $new/$binary ]] || die "$name package has no $binary"
  as_user rm -rf -- "${dest:?}"; as_user chmod 0755 "$new"; as_user mv -- "$new" "$dest"; rm -rf "${tmp:?}"
  say "installed $name $version: $(as_user "$dest/$binary" --version 2>&1 | head -1)"
done
# The worker uses the system Python in isolated mode. Keep its three ARM64 wheels together
# and separate from distro packages. The model itself downloads only after the person agrees.
speech="$HOME_/.local/share/chariox/speech/sherpa-onnx-2.0.4-cp313"
envlines+=("CHARIOX_PHONE_STT_RUNTIME=$speech")
if (( DRY )); then
  say "would: install the phone speech runtime under $speech"
else
  python3 -I -c 'import sys; sys.exit(sys.version_info[:2] != (3, 13))' || die "the phone speech runtime requires Python 3.13"
  if [[ ! -d $speech ]]; then
    as_user mkdir -p "$(dirname "$speech")"
    new=$(as_user mktemp -d "$(dirname "$speech")/.staging.XXXXXX"); TMP_USER+=("$new")
    tmp=$(mktemp -d); TMP_ROOT+=("$tmp"); chmod 0755 "$tmp"
    while read -r name url sha; do
      curl -fsSL --retry 3 -o "$tmp/$name.whl" "$url"
      echo "$sha  $tmp/$name.whl" | sha256sum --check --status || die "$name package integrity mismatch"
      chmod 0644 "$tmp/$name.whl"
      as_user python3 -IB -m zipfile -e "$tmp/$name.whl" "$new"
    done <<'WHEELS'
sherpa-onnx https://files.pythonhosted.org/packages/1d/98/85fec18177d519e7a78f5dfea45455334785c65a99017c4231559c0aaac4/sherpa_onnx-2.0.4-cp313-cp313-manylinux2014_aarch64.manylinux_2_17_aarch64.whl e6d37cbc0c68f944e22dd920b26dcabf7a83c395ed05d99165c06ab8c1fc83e8
sherpa-onnx-core https://files.pythonhosted.org/packages/5a/70/2f2e7e829a55e445dd63ab1833e4fdb7853f22eb35d165dff7175356ffec/sherpa_onnx_core-2.0.4-py3-none-manylinux2014_aarch64.whl a3660eb06de68740740877fc9362ef871f2ea37f9bc4b9daf1b6309f5ede54a0
numpy https://files.pythonhosted.org/packages/57/06/de83b859944409bb9058bc6110581a3d7fc1f54d6df1222744911d7f6b19/numpy-2.5.5-cp313-cp313-manylinux_2_27_aarch64.manylinux_2_28_aarch64.whl ae2b8285d0b4eed24739c3ca9ec0fa424a0247489c01e1d5fe2815a599e11d33
WHEELS
    as_user env LD_LIBRARY_PATH="$new/sherpa_onnx/lib" python3 -ISB -c 'import sys; sys.path.insert(0,sys.argv[1]); import numpy,sherpa_onnx' "$new"
    as_user mv -T -- "$new" "$speech"
  fi
  ok "phone speech runtime present"
fi
# Only this script's own provider and speech runtime paths are replaced.
# Every other line of kernel.env is the owner's and stays as it is.
old=$(as_user cat "$envfile" 2>/dev/null || true)
want=$(printf '%s' "$old" | ENVLINES=$(printf '%s\n' "${envlines[@]}") awk '
  BEGIN { n = split(ENVIRON["ENVLINES"], l, "\n"); for (i = 1; i <= n; i++) { k = l[i]; sub(/=.*/, "", k); key[i] = k; new[k] = l[i] } }
  { k = $0; sub(/=.*/, "", k); if (k in new) { if (!(k in seen)) print new[k]; seen[k] = 1; next } print }
  END { for (i = 1; i <= n; i++) if (!(key[i] in seen)) print new[key[i]] }')
if [[ $want == "$old" ]]; then ok "kernel.env names the provider CLIs and speech runtime"
else act "write the provider CLI and speech runtime paths in $envfile" put_user "$want" "$envfile" 0600 0700; env_changed=1; fi

# --- 5. Kernel: the product's systemd --user unit (Delegate + DelegateSubgroup=kernel) -------------
stage="$HOME_/.cache/chariox-phone-bundle"
nodedir="$HOME_/.local/share/chariox/node/$NODE_VERSION"
if (( DRY )); then say "would: run the product install-user.sh as $U (installs ~/.local/bin/chariox-kernel, chariox, worker, unit; enables + starts it; restarts it when kernel.env changed)"
else
  if [[ -x $nodedir/bin/node ]]; then ok "node $NODE_VERSION present"
  else
    tmp=$(mktemp -d); TMP_ROOT+=("$tmp"); curl -fsSL --retry 3 -o "$tmp/node.tar.xz" "https://nodejs.org/dist/$NODE_VERSION/node-$NODE_VERSION-linux-arm64.tar.xz"
    echo "$NODE_SHA256  $tmp/node.tar.xz" | sha256sum --quiet -c - || die "node $NODE_VERSION download checksum mismatch"
    as_user mkdir -p "$(dirname "$nodedir")"; chown "$U:" "$tmp/node.tar.xz"; chmod 0755 "$tmp"
    new=$(as_user mktemp -d "$(dirname "$nodedir")/.staging.XXXXXX"); TMP_USER+=("$new")
    as_user tar -xJf "$tmp/node.tar.xz" -C "$new" --strip-components=1 --no-same-owner
    [[ -x $new/bin/node ]] || die "node $NODE_VERSION package has no bin/node"
    as_user rm -rf -- "${nodedir:?}"; as_user chmod 0755 "$new"; as_user mv -- "$new" "$nodedir"; rm -rf "${tmp:?}"
    say "installed node $(as_user "$nodedir/bin/node" --version)"
  fi
  # The staged copy is the owner's (root only reads the bundle) and is removed on every exit.
  as_user rm -rf -- "${stage:?}"; TMP_USER+=("$stage"); as_user install -d -m 0700 "$stage"
  tar -C "${here:?}" -cf - bin lib local-linux | as_user tar -xpf - -C "$stage"
  started=$(as_user systemctl --user show -p ActiveEnterTimestampMonotonic --value chariox-kernel.service 2>/dev/null || true)
  as_user bash "$stage/local-linux/install-user.sh" install --kernel "$stage/bin/chariox-kernel" --node "$nodedir/bin/node"
  as_user rm -rf -- "${stage:?}"
  # install-user.sh restarts the kernel only for the files it installs: a changed kernel.env is read at the next start.
  if (( env_changed )) && [[ $(as_user systemctl --user show -p ActiveEnterTimestampMonotonic --value chariox-kernel.service) == "$started" ]]; then
    say "restart chariox-kernel.service (kernel.env changed)"; as_user systemctl --user restart chariox-kernel.service
  fi
fi
# Versions this script installed earlier and no longer pins. prune_versions DIR KEEP removes every other version
# directory (and a staging directory a killed run left) in DIR, one of this script's own install directories,
# and only once the pinned one is there.
prune_versions() {
  local dir=$1 keep=$2 d
  [[ -n $keep && $dir == "$HOME_/.local/share/chariox/"?* && -d $dir/$keep ]] || return 0
  for d in "$dir"/* "$dir"/.staging.*; do
    [[ -d $d && ! -L $d && ${d##*/} != "$keep" ]] || continue
    act "remove ${d#"$HOME_/"} (not the pinned $keep)" as_user rm -rf -- "${d:?}"
  done
}
for spec in "${PROVIDERS[@]}"; do
  IFS='|' read -r name version _ <<<"$spec"; prune_versions "$HOME_/.local/share/chariox/providers/$name" "$version"
done
prune_versions "$HOME_/.local/share/chariox/node" "$NODE_VERSION"

# --- 5b. Link the kernel to the owner's account (the kernel's device enrollment, as Setup runs it) ------
if [[ -n $ENROLL ]]; then
  if (( DRY )); then say "would: stop chariox-kernel.service, run its device enrollment against $ENROLL (prints an approval link for the owner), start it again"
  else
    # The unit's own Environment= (CHARIOX_HOME, log dir, host) so the profile lands in the state the service runs from.
    unit_env=$(as_user systemctl --user show -p Environment --value chariox-kernel.service)
    [[ $unit_env == *CHARIOX_HOME=* ]] || die "chariox-kernel.service has no CHARIOX_HOME in its environment"
    link_file="$HOME_/chariox-enroll-link.txt"
    # What the enrollment writes to stderr (error text only, no secret) is kept in a new file of the owner.
    enroll_log="$HOME_/.chariox/logs/provision-enroll-$(date -u +%Y%m%dT%H%M%SZ).log"
    as_user install -d -m 0700 "$HOME_/.chariox/logs"
    # From here every exit starts the unit again (cleanup).
    KERNEL_STOPPED=1
    as_user systemctl --user stop chariox-kernel.service
    set +e
    # Setup kills its enrollment after 660 s. timeout signals its whole process group: this python and the kernel
    # child; python then kills the child and removes the link file; whatever is left is killed 5 s later.
    # shellcheck disable=SC2086
    as_user env -i HOME="$HOME_" PATH=/usr/local/bin:/usr/bin:/bin $unit_env timeout -k 5 660 python3 - "$HOME_/.local/bin/chariox-kernel" "$ENROLL" "$link_file" "$enroll_log" <<'PY'
import json, os, signal, subprocess, sys
kernel, api, link_file, err_file = sys.argv[1:5]
def stop(signum, frame): raise SystemExit(128 + signum)
for s in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM): signal.signal(s, stop)
def fail(text):
    print(f"[provision-phone] error: {text}", file=sys.stderr); sys.exit(1)
err = os.open(err_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
child = subprocess.Popen([kernel, "--owner-managed-device-enroll-stdin"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err, text=True)
os.close(err)
identity = None
try:
    try:
        child.stdin.write(json.dumps({"apiUrl": api})); child.stdin.close()
    except BrokenPipeError: pass
    for line in child.stdout:
        try:
            value = json.loads(line)
            if "verificationUrl" in value:
                text = f"Approve this machine: {value['verificationUrl']}\nCode: {value['userCode']}\n"
                fd = os.open(link_file, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
                os.write(fd, text.encode()); os.close(fd)
                print(f"[provision-phone] {text.strip()}\n[provision-phone] (also in {link_file}); waiting up to 10 minutes for the owner's approval", flush=True)
            elif {"kernelId", "machineId", "userId"} <= value.keys():
                identity = value
        except (ValueError, KeyError, TypeError, AttributeError):
            # The line is not printed: it may carry the code.
            fail("the kernel's enrollment output was not understood; the enrollment was stopped")
    rc = child.wait()
finally:
    if child.poll() is None:
        child.kill(); child.wait()
    if os.path.exists(link_file): os.unlink(link_file)
if rc != 0 or identity is None:
    fail("enrollment was not approved or was refused; run again with --enroll to get a new link")
print(f"[provision-phone] enrolled: kernel {identity['kernelId']} machine {identity['machineId']}", flush=True)
PY
    rc=$?; set -e
    as_user rm -f -- "$link_file"
    start_kernel || die "chariox-kernel.service did not start again after the enrollment: journalctl --user -u chariox-kernel as $U"
    if (( rc != 0 )); then
      if (( rc == 124 || rc == 137 )); then err "no approval within 11 minutes: the enrollment was stopped"; fi
      err "what the enrollment reported is in $enroll_log; its last 20 lines:"
      as_user tail -n 20 -- "$enroll_log" 2>/dev/null | sed 's/^/[provision-phone]   /' >&2 || true
      die "enrollment did not complete (the kernel is running again, unlinked)"
    fi
    as_user bash -c '[ -s "$1" ] || rm -f -- "$1"' _ "$enroll_log"
  fi
fi

# --- 6. Screen: the Chariox web app as an app of the phone shell (default), or full screen (--lockdown) ----------
app_started=0
if (( UNDO )); then
  undo=(bash "$here/lockdown.sh" --profile off --user "$U")
  (( DRY )) && undo+=(--dry-run)
  "${undo[@]}"
fi
if [[ -z $LOCKDOWN ]]; then
  desktop=$(sed -e "s#@APP_HOME@#$HOME_#g" -e "s#@APP_URL@#$APP_URL#g" "$here/app/chariox.desktop")
  # The app grid entry (root's) only lists the app; the owner's unit below starts it and keeps it running.
  grid=/usr/share/applications/chariox.desktop
  if [[ -f $grid && "$(cat "$grid")" == "$desktop" ]]; then ok "$grid current"
  else act "install $grid (app grid)" bash -c 'printf "%s\n" "$1" > "$2" && chmod 0644 "$2"' _ "$desktop" "$grid"; fi
  # Earlier runs started the app once per login from an autostart entry; the unit replaces it.
  autostart="$HOME_/.config/autostart/chariox.desktop"
  if [[ -e $autostart || -L $autostart ]]; then act "remove the old autostart entry $autostart" as_user rm -f -- "$autostart"; fi
  # chariox-app.service runs the command line of the app grid entry (one source: its Exec line).
  app_exec=$(sed -n 's/^Exec=//p' <<<"$desktop")
  [[ -n $app_exec && $app_exec != *[%\$]* ]] || die "app/chariox.desktop has no Exec line a systemd unit can run as it is"
  appunit=$(<"$here/app/chariox-app.service"); appunit=${appunit//@APP_EXEC@/"$app_exec"}
  appunit_file="$HOME_/.config/systemd/user/chariox-app.service"; app_changed=0
  if [[ "$(as_user cat "$appunit_file" 2>/dev/null || true)" == "$appunit" ]]; then ok "$appunit_file current"
  else
    act "install $appunit_file" put_user "$appunit" "$appunit_file" 0644 0755
    act "reload $U's systemd units" as_user systemctl --user daemon-reload; app_changed=1
  fi
  if as_user systemctl --user is-enabled --quiet chariox-app.service 2>/dev/null; then ok "chariox-app.service enabled for $U"
  else act "enable chariox-app.service for $U" as_user systemctl --user enable --quiet chariox-app.service; fi
  if as_user systemctl --user is-active --quiet graphical-session.target 2>/dev/null; then
    if ! as_user systemctl --user is-active --quiet chariox-app.service; then
      # A window opened outside the unit (the old autostart entry, the app grid) holds the profile: the unit's
      # Chromium would hand over to it and exit. Close it so the unit owns the app.
      profile="--user-data-dir=$HOME_/.local/share/chariox-app/chromium"
      # By the exact PIDs of the windows that hold the profile now.
      close_stray_app() {
        local pid; for pid in $(pgrep -u "$U" -f -- "$profile"); do kill -- "$pid" 2>/dev/null || true; done
        for _ in $(seq 1 10); do pgrep -u "$U" -f -- "$profile" >/dev/null || break; sleep 1; done
      }
      if pgrep -u "$U" -f -- "$profile" >/dev/null; then act "close the Chariox app window started outside chariox-app.service" close_stray_app; fi
      act "start chariox-app.service" as_user systemctl --user start chariox-app.service; app_started=1
    elif (( app_changed || audio_restarted )); then act "restart chariox-app.service" as_user systemctl --user restart chariox-app.service; app_started=1
    else ok "chariox-app.service running"; fi
  else say "chariox-app.service starts with $U's next graphical session"; fi
  if [[ -n $AUTOLOGIN ]]; then
    autologin=(bash "$here/autologin.sh" --user "$AUTOLOGIN")
    (( DRY )) && autologin+=(--dry-run)
    "${autologin[@]}"
  fi
else
  lockdown=(bash "$here/lockdown.sh" --profile "$LOCKDOWN" --user "$U" --app-url "$APP_URL" --scale "$SCALE")
  (( HEADLESS )) && lockdown+=(--headless)
  (( DRY )) && lockdown+=(--dry-run)
  "${lockdown[@]}"
  if (( audio_restarted && ! DRY )) && systemctl is-active --quiet chariox-kiosk.service; then
    act "restart chariox-kiosk.service (reconnect audio)" systemctl restart chariox-kiosk.service
  fi
fi

# --- 7. Checks ------------------------------------------------------------------------------
if (( DRY )); then say "dry run: no change made"; exit 0; fi
as_user systemctl --user is-active --quiet chariox-kernel.service || die "chariox-kernel.service is not active: journalctl --user -u chariox-kernel as $U"
cg=$(as_user systemctl --user show -p ControlGroup --value chariox-kernel.service)
sub=$(cat "/sys/fs/cgroup$cg/cgroup.subtree_control")
[[ $(stat -c %U "/sys/fs/cgroup$cg/cgroup.subtree_control") == "$U" ]] || die "kernel cgroup $cg is not delegated to $U"
[[ -d /sys/fs/cgroup$cg/apps ]] || die "kernel cgroup has no apps subtree"
ok "kernel active, cgroup $cg delegated to $U (subtree: $sub; apps: $(cat "/sys/fs/cgroup$cg/apps/cgroup.subtree_control"))"
# The Camera needs the groups in the running kernel too. A kernel started before this run keeps the groups it had: that is
# said, not failed, because this script never restarts the phone's session; a missing group is a failure.
kernel_pid=$(as_user systemctl --user show -p MainPID --value chariox-kernel.service)
cam_rc=0; bash "$here/camera/camera-access.sh" --user "$U" --check --pid "$kernel_pid" || cam_rc=$?
(( cam_rc == 0 || cam_rc == 3 )) || die "camera access check failed (see above)"
CAMERA=; (( cam_rc == 3 )) && CAMERA="restart $U's user manager once (reboot, or systemctl restart user@$UID_.service) so the running kernel holds the camera groups"
for t in "${SLEEP_TARGETS[@]}"; do [[ $(systemctl is-enabled "$t" 2>/dev/null) == masked ]] || die "$t is not masked: the phone can still suspend"; done
ok "suspend off"
if [[ -n $LOCKDOWN ]]; then
  systemctl is-enabled --quiet chariox-kiosk.service || die "chariox-kiosk.service is not enabled: the phone would not start full screen"
  ok "full screen ($LOCKDOWN) from the next boot: chariox-kiosk.service"
else
  as_user systemctl --user is-enabled --quiet chariox-app.service || die "chariox-app.service is not enabled for $U"
  if as_user systemctl --user is-active --quiet graphical-session.target 2>/dev/null; then
    # A Chromium that failed, or handed over to another window, has exited by now.
    if (( app_started )); then sleep 3; fi
    as_user systemctl --user is-active --quiet chariox-app.service || die "chariox-app.service is not active: journalctl --user -u chariox-app as $U"
    ok "Chariox app runs in the phone shell as chariox-app.service ($APP_URL)"
  else
    # The unit hangs on graphical-session.target: a phone shell that runs without it would never start the app.
    if pgrep -u "$U" -x phosh >/dev/null; then die "the phone shell runs but $U's graphical-session.target is not active: chariox-app.service cannot start with it"; fi
    ok "Chariox app starts with $U's graphical session as chariox-app.service ($APP_URL)"
  fi
fi
[[ -n $CALL_AUDIO ]] && say "$CALL_AUDIO"
[[ -n $CAMERA ]] && say "$CAMERA"
[[ -n $ENROLL ]] && say "provisioned and enrolled." || say "provisioned. A kernel not linked to an owner account yet links with --enroll <Chariox web app address>; a linked one stays linked."
