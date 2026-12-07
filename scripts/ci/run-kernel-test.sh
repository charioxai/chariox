#!/usr/bin/env bash
# Runs a kernel test command inside a delegated systemd cgroup on Linux
# (matching ci.yml) and directly on other platforms such as macOS.
set -euo pipefail
[[ $# -ge 1 ]] || { echo "usage: run-kernel-test.sh COMMAND [ARGS...]" >&2; exit 2; }
if [ "${RUNNER_OS:-$(uname -s)}" = "Linux" ]; then
  exec "$(dirname "$0")/delegated.sh" "$@"
fi
exec "$@"
