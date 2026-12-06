#!/usr/bin/env bash
# Runs a command in a cgroup delegated to the calling user, as the kernel's
# systemd unit runs the kernel (Delegate=yes, DelegateSubgroup=kernel): kernel
# tests start provider processes, which a kernel starts only inside a cgroup of
# its own. The command keeps this user, directory and test environment.
#   delegated.sh COMMAND [ARGS...]
set -euo pipefail
[[ $# -ge 1 ]] || { echo "usage: delegated.sh COMMAND [ARGS...]" >&2; exit 2; }
# Resolve the executable on the caller's PATH before sudo resets PATH and
# systemd-run looks up the binary name before applying --setenv=PATH=...
cmd=$(command -v -- "$1") || { echo "delegated.sh: command not found: $1" >&2; exit 127; }
# Values, not names: sudo has already reset the environment systemd-run sees.
keep=()
while IFS= read -r name; do
  keep+=("--setenv=$name=${!name}")
done < <(compgen -e | grep -E '^(PATH|HOME|USER|LANG|CI|TMPDIR|CARGO_.*|RUST.*|RUSTUP_.*|TEST_SHARD|GITHUB_.*|RUNNER_.*|CHARIOX_.*)$')
exec sudo systemd-run --quiet --pipe --wait --collect --same-dir \
  --uid="$(id -u)" --gid="$(id -g)" \
  -p Delegate=yes -p DelegateSubgroup=kernel \
  "${keep[@]}" -- "$cmd" "${@:2}"
