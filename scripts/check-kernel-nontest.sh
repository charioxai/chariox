#!/usr/bin/env bash
# Lightweight pre-push / local compile gate for production kernel binaries without #[cfg(test)].
# Defaults to --release (metadata check only: no LLVM codegen or linking), catching both
# #[cfg(test)] and #[cfg(debug_assertions)] leaks into chariox-kernel and chariox-cli.
set -euo pipefail

CARGO_BIN="${CARGO_BIN:-cargo}"
PROFILE="release"
TARGET=""

usage() {
  echo "usage: scripts/check-kernel-nontest.sh [--debug] [--target TRIPLE]" >&2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --debug) PROFILE="debug"; shift ;;
    --target)
      [ $# -ge 2 ] && [ -n "${2:-}" ] || { echo "check-kernel-nontest.sh: --target requires a target triple" >&2; usage; exit 2; }
      TARGET="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "check-kernel-nontest.sh: unknown argument '$1'" >&2; usage; exit 2 ;;
  esac
done

args=(check --locked)
if [ "$PROFILE" = release ]; then
  args+=(--release)
fi
if [ -n "$TARGET" ]; then
  args+=(--target "$TARGET")
fi
args+=(-p chariox-kernel --bin chariox-kernel --bin chariox-cli)

exec "$CARGO_BIN" "${args[@]}"
