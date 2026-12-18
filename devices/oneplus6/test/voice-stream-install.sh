#!/bin/bash
# Exercise provision-phone.sh's voice stream owner install against simulated systemd:
#   docker run --network none --rm -v "$PWD/devices/oneplus6:/d:ro" chariox-lockdown-test:trixie bash /d/test/voice-stream-install.sh
set -euo pipefail
src=${1:-/d}
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/bin" "$work/state"
# The block under test, cut from the real script between its first and last lines.
awk '/# One owner for VoiceMMode1/{on=1} on{print} on&&/voice_ready \|\| die/{getline; print; exit}' "$src/provision-phone.sh" > "$work/block.sh"
grep -q 'install_voice_stream' "$work/block.sh"
cat > "$work/bin/systemctl" <<'SH'
#!/bin/bash
state=${STATE:?}
case "$1" in
  is-active) [[ -f $state/active ]] ;;
  daemon-reload) [[ ! -f $state/fail-reload ]] ;;
  enable)
    # enable --now starts a stopped unit and leaves a running one alone.
    [[ -f $state/active ]] && { echo enable >> "$state/log"; exit 0; } ;&
  restart)
    [[ $1 == restart && -f $state/fail-restart ]] && { rm -f "$state/active"; exit 1; }
    touch "$state/active"; echo "$1" >> "$state/log"
    rm -f /run/chariox-voice-stream/reopen
    if [[ ! -f $state/no-socket ]]; then
      mkdir -p /run/chariox-voice-stream
      python3 -c 'import socket,sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])' /run/chariox-voice-stream/reopen
    fi ;;
  *) echo "unexpected systemctl $*" >&2; exit 1 ;;
esac
SH
cat > "$work/bin/python3" <<'SH'
#!/bin/bash
if [[ ${!#} == --idle ]]; then [[ -f $STATE/live-call ]] && exit 3; exit 0; fi
exec /usr/bin/python3 "$@"
SH
chmod +x "$work/bin/systemctl" "$work/bin/python3"
export PATH="$work/bin:$PATH" STATE="$work/state"
bin=/usr/local/libexec/chariox/chariox-voice-stream
override=/etc/systemd/system/q6voiced.service.d/chariox.conf
run() {
  ( set -euo pipefail
    # Read by the sourced block.
    # shellcheck disable=SC2034
    U=mobian DRY=0 here=$src/bundle TMP_ROOT=()
    say() { printf '%s\n' "$*"; }; ok() { say "ok: $*"; }
    die() { printf 'die: %s\n' "$*" >&2; exit 1; }
    act() { shift; "$@"; }
    # shellcheck disable=SC1091
    source "$work/block.sh" ) > "$work/out" 2>&1
}
reset() { rm -rf -- "${STATE:?}"/* /run/chariox-voice-stream "$bin" "${override%/*}"; }

# 1 · Fresh install: both files, ready socket.
reset
run
cmp "$src/bundle/audio/chariox-voice-stream" "$bin"
grep -Fxq Group=mobian "$override"
[[ -S /run/chariox-voice-stream/reopen ]]
echo 'PASS fresh install, ready'

# 2 · Restart fails: the previous pair comes back byte for byte.
reset
mkdir -p "${bin%/*}" "${override%/*}"
echo old-owner > "$bin"; chmod 0755 "$bin"; echo '[Service]' > "$override"
touch "$STATE/active" "$STATE/fail-restart"
if run; then echo 'expected failure'; exit 1; fi
grep -q 'previous' "$work/out"
[[ $(cat "$bin") == old-owner && $(cat "$override") == '[Service]' ]]
echo 'PASS failed restart restores the previous owner and override'

# 3 · Starts but never listens, with no previous override: both removed, distribution unit back.
reset
touch "$STATE/no-socket"
if run; then echo 'expected failure'; exit 1; fi
[[ ! -e $bin && ! -e $override ]]
echo 'PASS failed readiness removes both files'

# 4 · A live call: nothing is replaced.
reset
mkdir -p "${bin%/*}"; echo old-owner > "$bin"; chmod 0755 "$bin"
touch "$STATE/active" "$STATE/live-call"
if run; then echo 'expected refusal'; exit 1; fi
grep -q 'call may be in progress' "$work/out"
[[ $(cat "$bin") == old-owner && ! -e $override && ! -f $STATE/log ]]
echo 'PASS no replacement during a call'

# 5 · Same files but the owner is not listening: one restart makes it ready.
reset
run
rm -f /run/chariox-voice-stream/reopen "$STATE/log"
run
grep -qx restart "$STATE/log"
[[ -S /run/chariox-voice-stream/reopen ]]
echo 'PASS rerun restarts an owner that does not listen'
