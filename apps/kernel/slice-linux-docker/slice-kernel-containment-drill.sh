#!/usr/bin/env bash
# Live check that a slice kernel contains its providers (row 822). Run it in a
# KVM guest with its own Docker, NEVER on a shared host whose slice image
# other work uses:
#   slice-kernel-containment-drill.sh SLICE_NAME [SECONDS]
# After the slice runtime started (provision ... start-runtime), start any
# agent or provider in that slice; within SECONDS (default 300) the drill
# checks: (1) the kernel lives in /chariox/kernel of the slice's own cgroup
# namespace and holds no capability (CapEff, CapPrm and CapAmb all zero);
# (2) a process the kernel launched runs under /chariox/runs/ and holds no
# capability either. It prints what it found and exits 0 only when both hold.
set -euo pipefail
[[ $# -ge 1 && $# -le 2 ]] || { echo "usage: $(basename "$0") SLICE_NAME [SECONDS]" >&2; exit 2; }
slice=$1 seconds=${2:-300}
[[ "$seconds" =~ ^[1-9][0-9]*$ ]] || { echo "SECONDS must be a positive number" >&2; exit 2; }
inside() { docker exec -u slice "$slice" sh -c "$1"; }
kernel=$(inside 'pgrep -o -x chariox-kernel') || { echo "FAIL: no chariox-kernel in $slice" >&2; exit 1; }
echo "kernel pid $kernel"
cgroup=$(inside "cat /proc/$kernel/cgroup")
echo "kernel cgroup: $cgroup"
caps=$(inside "grep -E '^Cap(Eff|Prm|Amb):' /proc/$kernel/status")
echo "$caps"
fail=0
[[ "$cgroup" == "0::/chariox/kernel" ]] || { echo "FAIL: the kernel is not in its own leaf"; fail=1; }
if grep -Ev ':[[:space:]]+0+$' <<<"$caps" >/dev/null; then echo "FAIL: the kernel holds a capability"; fail=1; fi
deadline=$((SECONDS + seconds))
found=
while (( SECONDS < deadline )); do
  found=$(inside 'find /sys/fs/cgroup/chariox/runs -name cgroup.procs -exec cat {} + 2>/dev/null | head -1') || true
  [[ -n "$found" ]] && break
  sleep 2
done
if [[ -z "$found" ]]; then
  echo "FAIL: no process ran under /chariox/runs within $seconds s; start an agent or provider in the slice"
  fail=1
else
  echo "run member pid $found: $(inside "tr '\\0' ' ' </proc/$found/cmdline")"
  echo "run member cgroup: $(inside "cat /proc/$found/cgroup")"
  member_caps=$(inside "grep -E '^Cap(Eff|Prm|Amb):' /proc/$found/status")
  echo "$member_caps"
  if grep -Ev ':[[:space:]]+0+$' <<<"$member_caps" >/dev/null; then echo "FAIL: a run member holds a capability"; fail=1; fi
fi
(( fail == 0 )) && echo "PASS: the slice kernel and its run hold no capability; providers run in their run cgroups"
exit "$fail"
