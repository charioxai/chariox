#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# End-to-end RED-then-GREEN stand-in sound card proof for patched callaudiod 0.1.10.
#
# Uses a real ALSA stand-in card (snd-dummy + UCM2 HiFi/Voice Call with Speaker,
# Earpiece, Mic), real pipewire, pipewire-pulse, wireplumber, and dbus-daemon.
#
# Usage:
#   test-callaudiod-standin.sh [--tarball FILE]
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
callaudiod_dir=$(cd -- "$script_dir/.." && pwd)

tarball_args=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --tarball) tarball_args=(--tarball "${2:?}"); shift 2 ;;
    *) echo "usage: test-callaudiod-standin.sh [--tarball FILE]" >&2; exit 2 ;;
  esac
done

work=$(mktemp -d "${TMPDIR:-/tmp}/callaudiod-standin-XXXXXX")
active_suite_pids=()
extra_pids=()
stop_active_suite() {
  local p
  for p in "${active_suite_pids[@]:-}"; do
    [[ -n "$p" ]] && kill "$p" 2>/dev/null || true
  done
  if (( ${#active_suite_pids[@]} > 0 )); then
    sleep 0.2
    for p in "${active_suite_pids[@]:-}"; do
      [[ -n "$p" ]] && kill -9 "$p" 2>/dev/null || true
    done
  fi
  active_suite_pids=()
}
cleanup_top() {
  stop_active_suite
  local p
  for p in "${extra_pids[@]:-}"; do
    [[ -n "$p" ]] && kill "$p" 2>/dev/null || true
  done
  rm -rf "$work" 2>/dev/null || true
}
trap cleanup_top EXIT

echo "=== 1. Building UNPATCHED and PATCHED callaudiod 0.1.10 via build-callaudiod.sh ==="
CALLAUDIOD_SKIP_GLIBC_CHECK=1 "$callaudiod_dir/build-callaudiod.sh" --output "$work/kit-orig" --unpatched "${tarball_args[@]}"
CALLAUDIOD_SKIP_GLIBC_CHECK=1 "$callaudiod_dir/build-callaudiod.sh" --output "$work/kit-patched" "${tarball_args[@]}"

echo "=== 2. Configuring stand-in ALSA UCM2 profile for snd-dummy ==="
sudo mkdir -p /usr/share/alsa/ucm2/Dummy /usr/share/alsa/ucm2/conf.d/Dummy
sudo tee /usr/share/alsa/ucm2/Dummy/Dummy.conf >/dev/null <<'EOF'
Syntax 4

SectionUseCase."HiFi" {
	File "HiFi.conf"
	Comment "Play HiFi quality Music"
}

SectionUseCase."Voice Call" {
	File "VoiceCall.conf"
	Comment "Make a phone call"
}
EOF
sudo tee /usr/share/alsa/ucm2/Dummy/HiFi.conf >/dev/null <<'EOF'
SectionVerb {
	Value {
		TQ "HiFi"
	}
}

SectionDevice."Speaker" {
	Comment "Speaker"
	Value {
		PlaybackPriority 200
		PlaybackPCM "hw:${CardId},0"
	}
}

SectionDevice."Mic" {
	Comment "Internal Microphone"
	Value {
		CapturePriority 200
		CapturePCM "hw:${CardId},0"
	}
}
EOF
sudo tee /usr/share/alsa/ucm2/Dummy/VoiceCall.conf >/dev/null <<'EOF'
SectionVerb {
	Value {
		TQ "Voice"
	}
}

SectionDevice."Earpiece" {
	Comment "Earpiece"
	Value {
		PlaybackPriority 300
		PlaybackPCM "hw:${CardId},0"
	}
}

SectionDevice."Speaker" {
	Comment "Speaker"
	Value {
		PlaybackPriority 200
		PlaybackPCM "hw:${CardId},0"
	}
}

SectionDevice."Mic" {
	Comment "Internal Microphone"
	Value {
		CapturePriority 200
		CapturePCM "hw:${CardId},0"
	}
}
EOF
sudo ln -sf ../../Dummy/Dummy.conf /usr/share/alsa/ucm2/conf.d/Dummy/Dummy.conf

sudo modprobe snd-dummy 2>/dev/null || true
if [[ ! -e /sys/bus/platform/drivers/snd_dummy/snd_dummy.0 ]]; then
  echo snd_dummy.0 | sudo tee /sys/bus/platform/drivers/snd_dummy/bind >/dev/null
fi
sudo chmod a+rw /dev/snd/* /dev/snd/by-path/* 2>/dev/null || true

run_suite() {
  local label="$1"
  local bin="$2"
  local expect_mode="$3"
  local rdir="$work/run-${label}"
  mkdir -p "$rdir/run" "$rdir/home"
  chmod 700 "$rdir/run"

  export XDG_RUNTIME_DIR="$rdir/run"
  export HOME="$rdir/home"
  export DBUS_SESSION_BUS_ADDRESS="unix:path=$rdir/run/bus"

  active_suite_pids=()

  dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --nofork --nopidfile >"$rdir/dbus.log" 2>&1 &
  active_suite_pids+=($!)
  sleep 0.3

  pipewire >"$rdir/pw.log" 2>&1 &
  active_suite_pids+=($!)
  sleep 0.4

  pipewire-pulse >"$rdir/pw-pulse.log" 2>&1 &
  local pw_pulse_pid=$!
  active_suite_pids+=($pw_pulse_pid)
  sleep 0.4

  wireplumber >"$rdir/wp.log" 2>&1 &
  local wp_pid=$!
  active_suite_pids+=($wp_pid)

  local id1=""
  for _ in $(seq 1 40); do
    id1=$(pactl list cards short 2>/dev/null | awk '/Dummy|dummy/ {print $1; exit}' || true)
    if [[ -n "$id1" ]] && pactl list cards 2>/dev/null | grep -q "Voice Call"; then
      break
    fi
    sleep 0.25
  done
  [[ -n "$id1" ]] || { echo "[$label] FAIL: stand-in Dummy card did not appear in PipeWire"; return 1; }
  echo "[$label] initial card_id=$id1 pw_pulse_pid=$pw_pulse_pid"

  G_MESSAGES_DEBUG=all "$bin" >"$rdir/callaudiod.log" 2>&1 &
  local callaudiod_pid=$!
  active_suite_pids+=($callaudiod_pid)
  sleep 0.8

  call_dbus() {
    local method="$1"; shift
    timeout 2 gdbus call --session \
      --dest org.mobian_project.CallAudio \
      --object-path /org/mobian_project/CallAudio \
      --method "org.mobian_project.CallAudio.${method}" "$@" 2>&1
  }
  get_prop() {
    timeout 2 gdbus call --session \
      --dest org.mobian_project.CallAudio \
      --object-path /org/mobian_project/CallAudio \
      --method org.freedesktop.DBus.Properties.Get \
      org.mobian_project.CallAudio "$1" 2>&1
  }

  local base_out
  base_out=$(call_dbus SelectMode 0)
  echo "[$label] baseline SelectMode(0)=$base_out AudioMode=$(get_prop AudioMode)"
  echo "$base_out" | grep -q "(true,)"

  # Unbind ALSA card while pipewire-pulse stays up
  echo snd_dummy.0 | sudo tee /sys/bus/platform/drivers/snd_dummy/unbind >/dev/null
  for _ in $(seq 1 30); do
    [[ -z "$(pactl list cards short 2>/dev/null | awk '/Dummy|dummy/ {print $1}' || true)" ]] && break
    sleep 0.2
  done
  sleep 0.4

  local rc_gone=0 out_gone=""
  out_gone=$(call_dbus SelectMode 0) || rc_gone=$?
  echo "[$label] card-gone SelectMode(0) rc=$rc_gone out=$out_gone"

  if [[ "$expect_mode" == "green" ]]; then
    local rc_g1=0 out_g1="" rc_gs=0 out_gs="" rc_gm=0 out_gm=""
    out_g1=$(call_dbus SelectMode 1) || rc_g1=$?
    out_gs=$(call_dbus EnableSpeaker true) || rc_gs=$?
    out_gm=$(call_dbus MuteMic true) || rc_gm=$?
    echo "[$label] card-gone SelectMode(1)=$out_g1 EnableSpeaker=$out_gs MuteMic=$out_gm"
    [[ "$rc_gone" -eq 0 ]] && echo "$out_gone" | grep -q "(false,)"
    [[ "$rc_g1" -eq 0 ]] && echo "$out_g1" | grep -q "(false,)"
    [[ "$rc_gs" -eq 0 ]] && echo "$out_gs" | grep -q "(false,)"
    [[ "$rc_gm" -eq 0 ]] && echo "$out_gm" | grep -q "(false,)"
  fi

  # Re-bind ALSA card -> gets a NEW PipeWire card_id while pipewire-pulse stays up
  echo snd_dummy.0 | sudo tee /sys/bus/platform/drivers/snd_dummy/bind >/dev/null
  sleep 0.3
  sudo chmod a+rw /dev/snd/* /dev/snd/by-path/* 2>/dev/null || true
  local id2=""
  for _ in $(seq 1 40); do
    id2=$(pactl list cards short 2>/dev/null | awk '/Dummy|dummy/ {print $1; exit}' || true)
    if [[ -n "$id2" ]] && pactl list sinks short 2>/dev/null | grep -qi dummy; then
      break
    fi
    sleep 0.25
  done
  sleep 0.6
  [[ -n "$id2" && "$id2" != "$id1" ]] || { echo "[$label] FAIL: card_id did not change ($id1 -> $id2)"; return 1; }
  kill -0 "$pw_pulse_pid" 2>/dev/null || { echo "[$label] FAIL: pipewire-pulse died"; return 1; }
  echo "[$label] re-added card_id=$id2 (old=$id1) pw_pulse_alive=yes"

  local rc_back=0 out_back=""
  out_back=$(call_dbus SelectMode 0) || rc_back=$?
  echo "[$label] card-back SelectMode(0) rc=$rc_back out=$out_back"

  if [[ "$expect_mode" == "red" ]]; then
    grep -E "card has no usable|no available output" "$rdir/callaudiod.log" | tail -n 10
    [[ "$rc_back" -eq 124 ]] || { echo "[$label] UNEXPECTED: expected hang (124), got rc=$rc_back out=$out_back"; return 1; }
    echo "[$label] CONFIRMED RED: unpatched callaudiod hung after card_id $id1 -> $id2"
    stop_active_suite
    return 0
  fi

  [[ "$rc_back" -eq 0 ]] && echo "$out_back" | grep -q "(true,)"

  # Restart wireplumber while pipewire-pulse stays up (mirrors logind seat-switch teardown)
  kill "$wp_pid" 2>/dev/null || true
  wait "$wp_pid" 2>/dev/null || true
  sleep 0.5
  wireplumber >"$rdir/wp2.log" 2>&1 &
  wp_pid=$!
  active_suite_pids+=($wp_pid)
  local id3=""
  for _ in $(seq 1 40); do
    id3=$(pactl list cards short 2>/dev/null | awk '/Dummy|dummy/ {print $1; exit}' || true)
    if [[ -n "$id3" && "$id3" != "$id2" ]] && pactl list sinks short 2>/dev/null | grep -qi dummy; then
      break
    fi
    sleep 0.25
  done
  sleep 0.6
  [[ -n "$id3" && "$id3" != "$id2" ]] || { echo "[$label] FAIL: card_id did not change on WP restart"; return 1; }
  local out_wp
  out_wp=$(call_dbus SelectMode 0)
  echo "[$label] after-wp-restart card_id=$id3 (prev=$id2) SelectMode(0)=$out_wp"
  echo "$out_wp" | grep -q "(true,)"

  # Full call lifecycle on the re-adopted card: mode 1, speaker on/off, mute on/off, hang-up (mode 0)
  local r_call prof_call r_spk_on port_on r_spk_off port_off r_mute mute_on r_unmute mute_off r_end prof_end
  r_call=$(call_dbus SelectMode 1)
  sleep 0.5
  prof_call=$(pactl list cards | awk '/Active Profile:/ {print substr($0, index($0,$3)); exit}')
  echo "[$label] call-start: $r_call AudioMode=$(get_prop AudioMode) ActiveProfile=$prof_call"
  echo "$r_call" | grep -q "(true,)" && echo "$prof_call" | grep -q "Voice Call"

  r_spk_on=$(call_dbus EnableSpeaker true)
  sleep 0.3
  port_on=$(pactl list sinks | awk '/Active Port:/ {print substr($0, index($0,$3)); exit}')
  echo "[$label] speaker-on: $r_spk_on SpeakerState=$(get_prop SpeakerState) ActivePort=$port_on"
  echo "$r_spk_on" | grep -q "(true,)" && echo "$port_on" | grep -qi "Speaker"

  r_spk_off=$(call_dbus EnableSpeaker false)
  sleep 0.3
  port_off=$(pactl list sinks | awk '/Active Port:/ {print substr($0, index($0,$3)); exit}')
  echo "[$label] speaker-off: $r_spk_off SpeakerState=$(get_prop SpeakerState) ActivePort=$port_off"
  echo "$r_spk_off" | grep -q "(true,)" && echo "$port_off" | grep -qi "Earpiece"

  r_mute=$(call_dbus MuteMic true)
  sleep 0.3
  mute_on=$(pactl get-source-mute @DEFAULT_SOURCE@)
  echo "[$label] mute-on: $r_mute MicState=$(get_prop MicState) $mute_on"
  echo "$r_mute" | grep -q "(true,)" && echo "$mute_on" | grep -qi "yes"

  r_unmute=$(call_dbus MuteMic false)
  sleep 0.3
  mute_off=$(pactl get-source-mute @DEFAULT_SOURCE@)
  echo "[$label] mute-off: $r_unmute MicState=$(get_prop MicState) $mute_off"
  echo "$r_unmute" | grep -q "(true,)" && echo "$mute_off" | grep -qi "no"

  r_end=$(call_dbus SelectMode 0)
  sleep 0.5
  prof_end=$(pactl list cards | awk '/Active Profile:/ {print substr($0, index($0,$3)); exit}')
  echo "[$label] hang-up: $r_end AudioMode=$(get_prop AudioMode) ActiveProfile=$prof_end"
  echo "$r_end" | grep -q "(true,)" && echo "$prof_end" | grep -q "HiFi"

  # Clean SIGTERM shutdown must not abort (PA_CONTEXT_TERMINATED re-entrancy regression check)
  kill -TERM "$callaudiod_pid"
  local term_rc=0
  wait "$callaudiod_pid" || term_rc=$?
  echo "[$label] clean SIGTERM exit_code=$term_rc"
  [[ "$term_rc" -eq 0 ]] || { echo "[$label] FAIL: callaudiod exited $term_rc on SIGTERM (expected 0, not SIGABRT)"; return 1; }

  stop_active_suite
}

echo "=== 3. RED proof on unpatched callaudiod 0.1.10 ==="
run_suite "red" "$work/kit-orig/callaudiod" "red"

echo "=== 4. GREEN proof on patched callaudiod 0.1.10 ==="
run_suite "green" "$work/kit-patched/callaudiod" "green"

echo "=== 5. install-callaudiod.sh install / check / undo + D-Bus override precedence ==="
fakeroot="$work/fakeroot"
"$work/kit-patched/install-callaudiod.sh" install --root "$fakeroot" --no-restart
"$work/kit-patched/install-callaudiod.sh" check --root "$fakeroot"
test -x "$fakeroot/usr/local/libexec/chariox/callaudiod"
test -f "$fakeroot/usr/local/share/dbus-1/services/org.mobian_project.CallAudio.service"
test -x "$fakeroot/var/lib/chariox-callaudiod/kit/install-callaudiod.sh"

# Prove D-Bus session activation uses the local override and reverts on undo
mkdir -p "$work/dbus-run" "$fakeroot/usr/share/dbus-1/services"
chmod 700 "$work/dbus-run"
cat > "$fakeroot/usr/share/dbus-1/services/org.mobian_project.CallAudio.service" <<EOF
[D-BUS Service]
Name=org.mobian_project.CallAudio
Exec=$work/kit-orig/callaudiod
EOF
sed -i "s|Exec=/usr/local/libexec/chariox/callaudiod|Exec=$fakeroot/usr/local/libexec/chariox/callaudiod|" \
  "$fakeroot/usr/local/share/dbus-1/services/org.mobian_project.CallAudio.service"

dbus_addr="unix:path=$work/dbus-run/bus"
XDG_DATA_DIRS="$fakeroot/usr/local/share:$fakeroot/usr/share" \
  dbus-daemon --session --address="$dbus_addr" --nofork --nopidfile >"$work/dbus-override.log" 2>&1 &
dpid=$!
extra_pids+=($dpid)
sleep 0.3

DBUS_SESSION_BUS_ADDRESS="$dbus_addr" gdbus call --session \
  --dest org.mobian_project.CallAudio --object-path /org/mobian_project/CallAudio \
  --method org.freedesktop.DBus.Properties.Get org.mobian_project.CallAudio AudioMode >/dev/null
act_pid=$(DBUS_SESSION_BUS_ADDRESS="$dbus_addr" gdbus call --session \
  --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
  --method org.freedesktop.DBus.GetConnectionUnixProcessID org.mobian_project.CallAudio | awk '{print $2}' | tr -d ',)')
act_exe=$(readlink -f "/proc/$act_pid/exe")
echo "[dbus-override] installed -> pid=$act_pid exe=$act_exe"
test "$act_exe" = "$(readlink -f "$fakeroot/usr/local/libexec/chariox/callaudiod")"

# Verify install-callaudiod.sh check ignores an inherited DBUS_SESSION_BUS_ADDRESS when targeting another user
other_user=$( [[ "$(id -u)" -eq 0 ]] && echo "nobody" || echo "root" )
cross_check=$(DBUS_SESSION_BUS_ADDRESS="$dbus_addr" "$work/kit-patched/install-callaudiod.sh" check --user "$other_user" || true)
echo "[dbus-override] cross-user check (--user $other_user): $cross_check"
echo "$cross_check" | grep -q "running_pid=none"
same_check=$(DBUS_SESSION_BUS_ADDRESS="$dbus_addr" "$work/kit-patched/install-callaudiod.sh" check --user "$(id -un)" || true)
echo "[dbus-override] same-user check (--user $(id -un)): $same_check"
echo "$same_check" | grep -q "running_pid=${act_pid}"

kill "$act_pid" 2>/dev/null || true
sleep 0.3

"$fakeroot/var/lib/chariox-callaudiod/kit/install-callaudiod.sh" undo --root "$fakeroot" --no-restart
test ! -e "$fakeroot/usr/local/share/dbus-1/services/org.mobian_project.CallAudio.service"
test ! -e "$fakeroot/usr/local/libexec/chariox/callaudiod"
DBUS_SESSION_BUS_ADDRESS="$dbus_addr" gdbus call --session \
  --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
  --method org.freedesktop.DBus.ReloadConfig >/dev/null
DBUS_SESSION_BUS_ADDRESS="$dbus_addr" gdbus call --session \
  --dest org.mobian_project.CallAudio --object-path /org/mobian_project/CallAudio \
  --method org.freedesktop.DBus.Properties.Get org.mobian_project.CallAudio AudioMode >/dev/null
undo_pid=$(DBUS_SESSION_BUS_ADDRESS="$dbus_addr" gdbus call --session \
  --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
  --method org.freedesktop.DBus.GetConnectionUnixProcessID org.mobian_project.CallAudio | awk '{print $2}' | tr -d ',)')
undo_exe=$(readlink -f "/proc/$undo_pid/exe")
echo "[dbus-override] undo -> pid=$undo_pid exe=$undo_exe"
kill "$undo_pid" 2>/dev/null || true
test "$undo_exe" = "$(readlink -f "$work/kit-orig/callaudiod")"

echo "CALLAUDIOD_STANDIN_PROOF_PASS"
