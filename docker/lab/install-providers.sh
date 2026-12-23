#!/usr/bin/env bash
set -euo pipefail

worker="${1:-chariox-worker-a}"

if ! command -v docker >/dev/null 2>&1; then
  echo "docker is required to install providers in a lab worker" >&2
  exit 127
fi

if ! docker inspect "$worker" >/dev/null 2>&1; then
  echo "container $worker was not found; start the lab first" >&2
  echo "  docker/lab/up.sh" >&2
  exit 1
fi

docker_exec=(docker exec)
if [[ -t 0 ]]; then
  docker_exec+=(--interactive --tty)
fi
docker_exec+=("$worker" sh -lc)

"${docker_exec[@]}" '
  set -eu
  npm uninstall -g opencode-ai # version 1 has the same command
  npm install -g @openai/codex @opencode/cli
  echo "installed provider CLIs:"
  command -v codex && codex --version || true
  command -v opencode && opencode --version || true
'

cat <<MSG
Provider CLIs are installed in $worker.

Next manual steps inside the worker:
  docker exec -it $worker zsh
  codex login
  opencode auth login --standalone

If a provider prints a browser URL, open it in the host browser.
If it uses a localhost callback, use the mapped lab port ranges or provider-specific fixed-port options.
MSG
