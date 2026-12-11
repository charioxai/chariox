#!/bin/bash
# ONE command, run on a machine that reaches the phone over ssh: arm and run the call-audio test on the OnePlus 6
# (call-audio modules installed and loaded) and collect all evidence.
#
#   call-test.sh --dry-run            no call expected: every step that needs no call runs (about 1 minute)
#   call-test.sh                      LIVE: wait (default 15 min) for the incoming call to become ACTIVE, whoever
#                                     answers (the owner taps Answer on the phone), then run the test and hang up
#   call-test.sh --auto-answer        LIVE: the test itself accepts the incoming call through ModemManager after
#                                     4 s of ringing (works with the phone locked at the greeter; the SIM PIN must
#                                     still have been entered)
#   options: --wait SECS (default 900)  --ring-secs N (default 4)  --listen-secs N (default 14)  --no-hangup
#
# Environment: PHONE_SSH (required) the ssh command that reaches the phone as root, e.g. "ssh -p 22 root@phone";
# CALL_TEST_EVIDENCE (default ~/.chariox/dev/call-test) where the evidence goes; CALL_TEST_PROMPTS (default
# ~/.cache/chariox-call-test/prompts) the spoken prompts, written by make_prompts.py (needs espeak-ng) when missing.
#
# It never dials. Evidence: $CALL_TEST_EVIDENCE/call-test-<UTC>/ (result.txt has one line per probe:
# PASS / FAIL / WARN / WAITING + the reason). Phone numbers and SIM identifiers are masked in every file.
# Exit: 0 = no FAIL line, 1 = at least one FAIL, 2 = the test could not run.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
read -ra SSH <<<"${PHONE_SSH:?PHONE_SSH: the ssh command that reaches the phone as root}"
SSH=("${SSH[0]}" -o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=15 -o ServerAliveCountMax=4 "${SSH[@]:1}")
PROMPTS=${CALL_TEST_PROMPTS:-$HOME/.cache/chariox-call-test/prompts}
TS=$(date -u +%Y%m%dT%H%M%SZ)
EV=${CALL_TEST_EVIDENCE:-$HOME/.chariox/dev/call-test}/call-test-$TS
RDIR=/root/chariox-call-test/test
ROUT=/root/chariox-call-test/runs/call-test-$TS
ARGS=("$@")

ph() { "${SSH[@]}" "$@"; }
retry() { local n=0; until "$@"; do n=$((n + 1)); [ $n -ge 6 ] && return 1; sleep 5; done; }

mkdir -p "$EV"
echo "call-test $TS: evidence -> $EV"
if [ ! -f "$PROMPTS/closing.wav" ]; then
	python3 "$HERE/make_prompts.py" "$PROMPTS" || { echo "FAIL     prompts: make_prompts.py could not write $PROMPTS (needs espeak-ng)"; exit 2; }
fi
STAGE=$(mktemp -d)
trap 'rm -rf "${STAGE:?}"' EXIT
mkdir "$STAGE/prompts"
cp "$HERE/call_test_phone.py" "$STAGE/"
cp "$PROMPTS"/*.wav "$STAGE/prompts/"

# 1. the test files on the phone (sent once; later runs only compare checksums)
want=$(cd "$STAGE" && sha256sum call_test_phone.py prompts/*.wav | sha256sum | cut -d' ' -f1)
have=$(retry ph "if cd $RDIR 2>/dev/null; then sha256sum call_test_phone.py prompts/*.wav 2>/dev/null | sha256sum | cut -d' ' -f1; else echo none; fi") || {
	echo "FAIL     SSH: the phone does not answer on the lane tunnel"; exit 2; }
if [ "$want" != "$have" ]; then
	echo "sending the test files to the phone (about 1.4 MB, can take a minute)"
	retry bash -c "tar cz -C '$STAGE' call_test_phone.py prompts | ${SSH[*]} 'mkdir -p $RDIR && tar xz -C $RDIR'" || {
		echo "FAIL     SSH: could not send the test files"; exit 2; }
fi

# 2. start it detached on the phone, so a dropped tunnel does not stop the test
qargs=""; for a in "${ARGS[@]:-}"; do [ -n "$a" ] && qargs="$qargs '$a'"; done
retry ph "mkdir -p $ROUT && cd $RDIR && (setsid nohup python3 call_test_phone.py --out $ROUT $qargs > $ROUT/stdout.log 2>&1 < /dev/null & echo \$! > $ROUT/pid)" || {
	echo "FAIL     SSH: could not start the test on the phone"; exit 2; }

# 3. follow it
seen=0
while :; do
	out=$(ph "tail -n +$((seen + 1)) $ROUT/stdout.log 2>/dev/null; kill -0 \$(cat $ROUT/pid) 2>/dev/null && echo __RUNNING__ || echo __DONE__" 2>/dev/null) || { sleep 5; continue; }
	state=$(tail -n 1 <<<"$out")
	body=$(sed '$d' <<<"$out")
	if [ -n "$body" ]; then
		printf '%s\n' "$body"
		seen=$((seen + $(wc -l <<<"$body")))
	fi
	[ "$state" = __DONE__ ] && break
	sleep 3
done

# 4. bring the evidence home (WAV files: a few MB over a slow tunnel)
echo "fetching the evidence (can take 1-3 minutes)"
ok=0
for try in 1 2 3 4; do
	if ph "tar cz -C /root/chariox-call-test/runs call-test-$TS" > "$EV.tgz.part" 2>/dev/null &&
	   [ "$(sha256sum < "$EV.tgz.part" | cut -d' ' -f1)" = "$(ph "tar cz -C /root/chariox-call-test/runs call-test-$TS | sha256sum | cut -d' ' -f1" 2>/dev/null)" ]; then
		tar xz -C "$(dirname "${EV:?}")" -f "$EV.tgz.part" && ok=1
		break
	fi
	sleep 5
done
rm -f "$EV.tgz.part"
if [ $ok = 1 ]; then
	echo "evidence: $EV"
	ls "$EV" | tr '\n' ' '; echo
else
	echo "WARN     evidence not fetched; it is on the phone: $ROUT"
fi

echo "==== RESULT (also in $EV/result.txt) ===="
res=$(cat "$EV/result.txt" 2>/dev/null || ph "cat $ROUT/result.txt" 2>/dev/null)
printf '%s\n' "$res"
[ -z "$res" ] && { echo "FAIL     no result file: the test did not finish (see stdout.log)"; exit 2; }
grep -q '^FAIL' <<<"$res" && exit 1
exit 0
