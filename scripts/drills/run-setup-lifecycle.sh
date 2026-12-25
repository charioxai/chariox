#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Row 2302: one-command landing runner for scripts/drills/setup-lifecycle.mjs.
# Compiles setup-lifecycle into a standalone executable (keeping the target VM bare,
# without Node/Bun), uploads it via an SSH helper for an ordinary user with systemd --user,
# runs it under systemd-run --user, fetches all evidence, and exits 0 (GREEN) or 1 (RED).
set -Eeuo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
LIFECYCLE_SRC="$SCRIPT_DIR/setup-lifecycle.mjs"

usage() {
  cat <<'EOF'
Usage: run-setup-lifecycle.sh --ssh <ssh-helper> --setup <install.sh-url> --evidence <dir> [--run-seconds 180]
EOF
}

SSH_HELPER=""
SETUP_URL=""
EVIDENCE_DIR=""
RUN_SECONDS="180"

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
    --evidence)
      EVIDENCE_DIR="${2:-}"
      shift 2
      ;;
    --run-seconds)
      RUN_SECONDS="${2:-}"
      shift 2
      ;;
    *)
      printf 'run-setup-lifecycle: unknown argument: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -z "$SSH_HELPER" || -z "$SETUP_URL" || -z "$EVIDENCE_DIR" ]]; then
  printf 'run-setup-lifecycle: --ssh, --setup, and --evidence are required\n' >&2
  usage >&2
  exit 2
fi
if [[ ! -f "$SSH_HELPER" || ! -x "$SSH_HELPER" ]]; then
  printf 'run-setup-lifecycle: SSH helper is not an executable file: %s\n' "$SSH_HELPER" >&2
  exit 2
fi
if [[ ! "$SETUP_URL" =~ ^https?:// ]]; then
  printf 'run-setup-lifecycle: --setup must be an http:// or https:// URL: %s\n' "$SETUP_URL" >&2
  exit 2
fi
if [[ ! "$RUN_SECONDS" =~ ^[0-9]+$ ]]; then
  printf 'run-setup-lifecycle: --run-seconds must be a non-negative integer: %s\n' "$RUN_SECONDS" >&2
  exit 2
fi

mkdir -p "$EVIDENCE_DIR"
TMPD="$(mktemp -d "${TMPDIR:-/tmp}/chariox-setup-lifecycle-XXXXXX")"
trap 'rm -rf "$TMPD"' EXIT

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
"$SSH_HELPER" "systemd-run --user --unit='$UNIT' --property=StandardOutput=file:'$REMOTE_DIR/run.stdout' --property=StandardError=file:'$REMOTE_DIR/run.stderr' '$REMOTE_DIR/setup-lifecycle' --setup '$SETUP_URL' --evidence '$REMOTE_DIR/evidence' --run-seconds '$RUN_SECONDS'"

POLL_INTERVAL="${CHARIOX_SETUP_LIFECYCLE_POLL_SECONDS:-10}"
while "$SSH_HELPER" "systemctl --user is-active -q '$UNIT'"; do
  sleep "$POLL_INTERVAL"
done

"$SSH_HELPER" "cd '$REMOTE_DIR' && tar czf - evidence run.stdout run.stderr" | tar --no-same-owner -xzf - -C "$EVIDENCE_DIR"

if [[ -f "$EVIDENCE_DIR/evidence/trial.log" ]]; then
  tail -n 5 "$EVIDENCE_DIR/evidence/trial.log"
fi

if [[ -f "$EVIDENCE_DIR/evidence/summary.json" ]]; then
  verdict="$(node -e 'const fs=require("fs"); console.log(JSON.parse(fs.readFileSync(process.argv[1],"utf8")).verdict || "RED")' "$EVIDENCE_DIR/evidence/summary.json")"
  if [[ "$verdict" == "GREEN" ]]; then
    exit 0
  fi
  exit 1
fi

printf 'run-setup-lifecycle: summary.json missing; check %s/run.stderr\n' "$EVIDENCE_DIR" >&2
if [[ -f "$EVIDENCE_DIR/run.stderr" ]]; then
  tail -n 20 "$EVIDENCE_DIR/run.stderr" >&2
fi
exit 1
