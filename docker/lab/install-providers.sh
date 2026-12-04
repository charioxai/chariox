#!/usr/bin/env bash
set -euo pipefail

worker="${1:-chariox-worker-a}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
provider_packages="$(node "$REPO_ROOT/scripts/lib/provider-cli-install.mjs" --providers codex,opencode)"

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

# shellcheck disable=SC2086
"${docker_exec[@]}" '
  set -eu
  npm install -g "$@"
  echo "installed provider CLIs:"
  command -v codex && codex --version || true
  command -v opencode && opencode --version || true
' sh $provider_packages

cat <<MSG
Provider CLIs are installed in $worker.

Next manual steps inside the worker:
  docker exec -it $worker zsh
  codex login
  opencode auth login

If a provider prints a browser URL, open it in the host browser.
If it uses a localhost callback, use the mapped lab port ranges or provider-specific fixed-port options.
MSG
