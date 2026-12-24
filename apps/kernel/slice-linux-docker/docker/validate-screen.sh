#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
set -Eeuo pipefail

SCREEN="${CHARIOX_SLICE_ROOT:-/opt/chariox-slice}/slice-screen.sh"
CDP="${CHARIOX_SLICE_ROOT:-/opt/chariox-slice}/browser-cdp.mjs"
TEST_PAGE="/tmp/chariox-slice-screen-test.html"
SHOT="/tmp/chariox-slice-screen-test.png"
PROFILE="/tmp/chariox-slice-chromium-validation"
# Keep slice-screen.sh subcommands (screenshot, find-text, ocr, dialog, clipboard, status)
# pointed at the validation Chromium profile started by prepare().
export CHARIOX_SLICE_CHROME_PROFILE="$PROFILE"

find_or_retry() {
  local text="$1"
  local output="$2"
  local attempt shot_out
  for attempt in $(seq 1 10); do
    if ! shot_out="$("$SCREEN" screenshot "$SHOT" 2>&1)"; then
      printf 'validate-screen: screenshot failed on attempt %s:\n%s\n' "$attempt" "$shot_out" >&2
      return 1
    fi
    if "$SCREEN" find-text "$text" "$SHOT" >"$output"; then
      return
    fi
    sleep 0.5
  done
  printf 'validate-screen: heading "%s" not found after 10 attempts; OCR saw:\n' "$text" >&2
  "$SCREEN" ocr "$SHOT" >&2 || true
  return 1
}

write_page() {
  cat >"$TEST_PAGE" <<'HTML'
<!doctype html>
<html>
  <head>
    <meta charset="utf-8">
    <title>Chariox Slice Screen Test</title>
    <style>
      body { margin: 48px; font: 26px Arial, sans-serif; background: white; color: #111; }
      #status { margin-top: 32px; font-size: 34px; font-weight: 700; }
    </style>
  </head>
  <body>
    <h1>CHARIOX SLICE OCR READY</h1>
    <input id="input" autofocus placeholder="type here">
    <button id="button">PRESS SLICE BUTTON</button>
    <div id="status">WAITING FOR INPUT</div>
    <script>
      const input = document.getElementById("input");
      const status = document.getElementById("status");
      input.addEventListener("input", () => {
        status.textContent = "TYPED " + input.value.toUpperCase();
      });
      document.getElementById("button").addEventListener("click", () => {
        alert("CHARIOX SLICE DIALOG READY");
        status.textContent = "DIALOG ACCEPTED";
      });
      setTimeout(() => input.focus(), 300);
    </script>
  </body>
</html>
HTML
}

prepare() {
  # Retire any previous desktop/browser before wiping the validation profile;
  # otherwise Browser.close during `start` recreates $PROFILE/Default and makes
  # slice-screen.sh launch with --restore-last-session instead of $TEST_PAGE.
  "$SCREEN" stop >/dev/null 2>&1 || true
  rm -rf "$PROFILE"
  write_page
  if ! CHARIOX_SLICE_CHROME_PROFILE="$PROFILE" \
    CHARIOX_SLICE_CHROME_URL="file://$TEST_PAGE" \
      "$SCREEN" start >/tmp/chariox-slice-screen-start.out 2>&1; then
    printf 'validate-screen: slice-screen.sh start failed:\n' >&2
    cat /tmp/chariox-slice-screen-start.out >&2 || true
    return 1
  fi
  sleep 3
  find_or_retry "CHARIOX SLICE OCR READY" /tmp/chariox-slice-find-heading.json
  printf 'ocr_heading=%s\n' "$(cat /tmp/chariox-slice-find-heading.json)"
  printf 'browser_opened_url=ok\n'
}

interact() {
  "$CDP" click 117 170
  sleep 0.3
  "$CDP" type "sliceprobe"
  "$CDP" key Shift
  local cdp_text
  cdp_text="$("$CDP" text)"
  if ! grep -q "SLICEPROBE" <<< "$cdp_text"; then
    printf 'validate-screen: expected SLICEPROBE after typing; CDP text was:\n%s\n' "$cdp_text" >&2
    "$SCREEN" ocr "$SHOT" >&2 || true
    exit 1
  fi
  printf 'browser_input=SLICEPROBE\n'

  "$CDP" click-selector "#button" >/dev/null
  local cursor_out dialog_out wait_out clip_set_out
  if ! dialog_out="$("$SCREEN" browser-dialog accept 2>&1)"; then
    printf 'validate-screen: browser-dialog accept failed:\n%s\n' "$dialog_out" >&2
    exit 1
  fi
  if ! grep -q '"ok":true' <<< "$dialog_out"; then
    printf 'validate-screen: browser-dialog accept unexpected output: %s\n' "$dialog_out" >&2
    exit 1
  fi
  printf 'browser_dialog=accepted\n'
  if ! cursor_out="$("$CDP" cursor-status 2>&1)"; then
    printf 'validate-screen: cursor-status failed:\n%s\n' "$cursor_out" >&2
    exit 1
  fi
  if ! grep -q '"visible":true' <<< "$cursor_out"; then
    printf 'validate-screen: agent cursor was not visible: %s\n' "$cursor_out" >&2
    exit 1
  fi
  printf 'agent_cursor=visible\n'
  if ! wait_out="$("$CDP" wait-text "DIALOG ACCEPTED" 5000 2>&1)"; then
    printf 'validate-screen: DIALOG ACCEPTED wait failed:\n%s\n' "$wait_out" >&2
    exit 1
  fi
  if ! grep -q '"ok":true' <<< "$wait_out"; then
    printf 'validate-screen: DIALOG ACCEPTED not observed: %s\n' "$wait_out" >&2
    exit 1
  fi

  if ! clip_set_out="$("$SCREEN" clipboard-set "slice clipboard ok" 2>&1)"; then
    printf 'validate-screen: clipboard-set failed:\n%s\n' "$clip_set_out" >&2
    exit 1
  fi
  if ! clipboard="$("$SCREEN" clipboard-get 2>&1)"; then
    printf 'validate-screen: clipboard-get failed:\n%s\n' "$clipboard" >&2
    exit 1
  fi
  if [[ "$clipboard" != "slice clipboard ok" ]]; then
    printf 'validate-screen: clipboard mismatch: got %q, expected "slice clipboard ok"\n' "$clipboard" >&2
    exit 1
  fi
  printf 'clipboard=%s\n' "$clipboard"

  "$SCREEN" status | sed -n '1,12p'
}

case "${1:-full}" in
  prepare) prepare ;;
  interact) interact ;;
  full)
    prepare
    printf 'run_interact_in_separate_exec=required\n'
    ;;
  *)
    printf 'Usage: %s [prepare|interact|full]\n' "$(basename "$0")" >&2
    exit 2
    ;;
esac
