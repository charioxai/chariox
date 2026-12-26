#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Row 2302: one-command landing runner for scripts/drills/setup-lifecycle.mjs.
# Operates against an already-existing bare host (such as a boat from farmfix) via --ssh;
# never creates or deletes machines and never reads any signing key. Compiles setup-lifecycle
# into a standalone executable (keeping the target host bare, without Node/Bun), runs it under
# systemd-run --user, fetches all evidence, leaves the host clean, prints one line per cell
# plus the total, and exits 0 (GREEN) or 1 (RED).
set -Eeuo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
LIFECYCLE_SRC="$SCRIPT_DIR/setup-lifecycle.mjs"

usage() {
  cat <<'EOF'
Usage: run-setup-lifecycle.sh --ssh <ssh-helper> (--setup <install.sh-url> | --bundle-dir <dir>) --evidence <dir> [--run-seconds 180] [--model <provider/model>] [--keep-install]
EOF
}

SSH_HELPER=""
SETUP_URL=""
BUNDLE_DIR=""
EVIDENCE_DIR=""
RUN_SECONDS="180"
MODEL=""
LEAVE_CLEAN="1"

while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --ssh)
      SSH_HELPER="${2:-}"
      shift 2
      ;;
    --setup)
      SETUP_URL="${2:-}"
      shift 2
      ;;
    --bundle-dir)
      BUNDLE_DIR="${2:-}"
      shift 2
      ;;
    --evidence)
      EVIDENCE_DIR="${2:-}"
      shift 2
      ;;
    --run-seconds)
      RUN_SECONDS="${2:-}"
      shift 2
      ;;
    --model)
      MODEL="${2:-}"
      shift 2
      ;;
    --keep-install)
      LEAVE_CLEAN="0"
      shift
      ;;
    *)
      printf 'run-setup-lifecycle: unknown argument: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -z "$SSH_HELPER" || -z "$EVIDENCE_DIR" ]]; then
  printf 'run-setup-lifecycle: --ssh, --evidence, and either --setup or --bundle-dir are required\n' >&2
  usage >&2
  exit 2
fi
if [[ -n "$SETUP_URL" && -n "$BUNDLE_DIR" ]]; then
  printf 'run-setup-lifecycle: pass either --setup or --bundle-dir, not both\n' >&2
  usage >&2
  exit 2
fi
if [[ -z "$SETUP_URL" && -z "$BUNDLE_DIR" ]]; then
  printf 'run-setup-lifecycle: either --setup or --bundle-dir is required\n' >&2
  usage >&2
  exit 2
fi
if [[ ! -f "$SSH_HELPER" || ! -x "$SSH_HELPER" ]]; then
  printf 'run-setup-lifecycle: SSH helper is not an executable file: %s\n' "$SSH_HELPER" >&2
  exit 2
fi
if [[ -n "$SETUP_URL" && ! "$SETUP_URL" =~ ^https?:// ]]; then
  printf 'run-setup-lifecycle: --setup must be an http:// or https:// URL: %s\n' "$SETUP_URL" >&2
  exit 2
fi
if [[ -n "$BUNDLE_DIR" && ! -d "$BUNDLE_DIR" ]]; then
  printf 'run-setup-lifecycle: --bundle-dir is not a directory: %s\n' "$BUNDLE_DIR" >&2
  exit 2
fi
if [[ ! "$RUN_SECONDS" =~ ^[0-9]+$ ]]; then
  printf 'run-setup-lifecycle: --run-seconds must be a non-negative integer: %s\n' "$RUN_SECONDS" >&2
  exit 2
fi
if [[ -n "$MODEL" && ! "$MODEL" =~ ^[A-Za-z0-9._:/-]+$ ]]; then
  printf 'run-setup-lifecycle: --model has unsupported characters: %s\n' "$MODEL" >&2
  exit 2
fi

mkdir -p "$EVIDENCE_DIR"
rm -f "$EVIDENCE_DIR/evidence/summary.json" "$EVIDENCE_DIR/evidence/cells.json"
TMPD="$(mktemp -d "${TMPDIR:-/tmp}/chariox-setup-lifecycle-XXXXXX")"
REMOTE_DIR=""
UNIT=""
UNIT_STARTED="0"
UNIT_DONE="0"

query_unit_state() {
  "$SSH_HELPER" "systemctl --user show '$UNIT' -p ActiveState --value" 2>/dev/null
}

wait_unit_stopped() {
  local limit="${CHARIOX_SETUP_LIFECYCLE_STOP_WAIT_SECONDS:-60}"
  local waited=0
  while [[ "$waited" -lt "$limit" ]]; do
    local state=""
    if state="$(query_unit_state)" && [[ "$state" == "inactive" || "$state" == "failed" ]]; then
      UNIT_DONE="1"
      return 0
    fi
    sleep 1
    waited=$((waited + 1))
  done
  return 1
}

cleanup() {
  rm -rf "$TMPD"
  if [[ "$UNIT_STARTED" == "1" && "$UNIT_DONE" == "0" && -n "$UNIT" ]]; then
    if "$SSH_HELPER" "systemctl --user stop '$UNIT' >/dev/null 2>&1 || true" >/dev/null 2>&1; then
      wait_unit_stopped || true
    fi
  fi
  if [[ -n "$REMOTE_DIR" && ( "$UNIT_STARTED" == "0" || "$UNIT_DONE" == "1" ) ]]; then
    "$SSH_HELPER" "rm -rf -- '$REMOTE_DIR'" >/dev/null 2>&1 || true
  fi
  if [[ -n "$UNIT" && "$UNIT_DONE" == "1" ]]; then
    "$SSH_HELPER" "systemctl --user reset-failed '$UNIT' >/dev/null 2>&1 || true" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

BIN="${CHARIOX_SETUP_LIFECYCLE_BIN:-}"
if [[ -z "$BIN" ]]; then
  BUN_BIN="$(command -v bun || true)"
  if [[ -z "$BUN_BIN" && -x "${HOME:-}/.bun/bin/bun" ]]; then
    BUN_BIN="$HOME/.bun/bin/bun"
  fi
  if [[ -z "$BUN_BIN" && -x "/root/.bun/bin/bun" ]]; then
    BUN_BIN="/root/.bun/bin/bun"
  fi
  if [[ -z "$BUN_BIN" ]]; then
    printf 'run-setup-lifecycle: bun is required locally to compile setup-lifecycle.mjs\n' >&2
    exit 1
  fi
  BIN="$TMPD/setup-lifecycle"
  "$BUN_BIN" build --compile "$LIFECYCLE_SRC" --outfile "$BIN" >/dev/null
fi

RUN_ID="$(date -u +%Y%m%dT%H%M%SZ)-$$"
REMOTE_DIR="/tmp/chariox-setup-lifecycle-$RUN_ID"
UNIT="chariox-setup-lifecycle-$RUN_ID"

"$SSH_HELPER" "mkdir -p '$REMOTE_DIR/evidence'"
"$SSH_HELPER" "cat > '$REMOTE_DIR/setup-lifecycle' && chmod +x '$REMOTE_DIR/setup-lifecycle'" < "$BIN"

REMOTE_ARGS="'$REMOTE_DIR/setup-lifecycle' --evidence '$REMOTE_DIR/evidence' --run-seconds '$RUN_SECONDS'"
if [[ -n "$BUNDLE_DIR" ]]; then
  "$SSH_HELPER" "mkdir -p '$REMOTE_DIR/bundle'"
  tar -C "$BUNDLE_DIR" -czf - . | "$SSH_HELPER" "tar -xzf - -C '$REMOTE_DIR/bundle'"
  REMOTE_ARGS="$REMOTE_ARGS --bundle-dir '$REMOTE_DIR/bundle'"
else
  REMOTE_ARGS="$REMOTE_ARGS --setup '$SETUP_URL'"
fi
if [[ -n "$MODEL" ]]; then
  REMOTE_ARGS="$REMOTE_ARGS --model '$MODEL'"
fi
if [[ "$LEAVE_CLEAN" == "1" ]]; then
  REMOTE_ARGS="$REMOTE_ARGS --leave-clean"
fi

UNIT_STARTED="1"
"$SSH_HELPER" "systemd-run --user --unit='$UNIT' --property=TimeoutStopSec=90 --property=StandardOutput=file:'$REMOTE_DIR/run.stdout' --property=StandardError=file:'$REMOTE_DIR/run.stderr' $REMOTE_ARGS"

POLL_INTERVAL="${CHARIOX_SETUP_LIFECYCLE_POLL_SECONDS:-10}"
POLL_FAIL_LIMIT="${CHARIOX_SETUP_LIFECYCLE_SSH_FAIL_LIMIT:-6}"
POLL_FAILS=0
while true; do
  set +e
  STATE="$(query_unit_state)"
  POLL_RC=$?
  set -e
  if [[ "$POLL_RC" -ne 0 || -z "$STATE" ]]; then
    POLL_FAILS=$((POLL_FAILS + 1))
    if [[ "$POLL_FAILS" -ge "$POLL_FAIL_LIMIT" ]]; then
      printf 'run-setup-lifecycle: lost SSH connection while polling %s (%d consecutive failures)\n' "$UNIT" "$POLL_FAILS" >&2
      exit 1
    fi
    sleep "$POLL_INTERVAL"
    continue
  fi
  POLL_FAILS=0
  case "$STATE" in
    inactive|failed)
      UNIT_DONE="1"
      break
      ;;
    *)
      sleep "$POLL_INTERVAL"
      ;;
  esac
done

"$SSH_HELPER" "cd '$REMOTE_DIR' && tar czf - evidence run.stdout run.stderr" | tar --no-same-owner -xzf - -C "$EVIDENCE_DIR"

if [[ -f "$EVIDENCE_DIR/evidence/summary.json" ]]; then
  verdict="$(node -e '
const fs = require("fs");
const summary = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
const cellsPath = process.argv[2];
const cells = fs.existsSync(cellsPath) ? JSON.parse(fs.readFileSync(cellsPath, "utf8")) : [];
for (const c of cells) {
  const tag = c.status === "good" ? "PASS" : "FAIL";
  console.log(`${tag} ${c.name}${c.detail ? `: ${c.detail}` : ""}`);
}
const good = summary.good ?? cells.filter(c => c.status === "good").length;
const bad = summary.bad ?? cells.filter(c => c.status === "bad").length;
const total = cells.length || (good + bad);
const v = summary.verdict || (bad ? "RED" : "GREEN");
console.log(`TOTAL: ${good}/${total} good, ${bad} bad (${v})`);
process.stdout.write(`__VERDICT__=${v}\n`);
' "$EVIDENCE_DIR/evidence/summary.json" "$EVIDENCE_DIR/evidence/cells.json")"
  printf '%s\n' "$verdict" | grep -v '^__VERDICT__='
  if printf '%s\n' "$verdict" | grep -qx '__VERDICT__=GREEN'; then
    exit 0
  fi
  exit 1
fi

printf 'run-setup-lifecycle: summary.json missing; check %s/run.stderr\n' "$EVIDENCE_DIR" >&2
if [[ -f "$EVIDENCE_DIR/run.stderr" ]]; then
  tail -n 20 "$EVIDENCE_DIR/run.stderr" >&2
fi
exit 1
