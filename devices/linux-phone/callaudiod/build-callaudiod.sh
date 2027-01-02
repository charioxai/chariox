#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Build the patched callaudiod 0.1.10 binary from the pinned upstream tarball.
#
# Usage:
#   build-callaudiod.sh --output DIR [--tarball FILE] [--cross-file FILE] [--unpatched]
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
lock_file="$script_dir/callaudiod.lock.json"

output=""
tarball=""
cross_file=""
unpatched=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --output) output=${2:?--output needs a directory}; shift 2 ;;
    --tarball) tarball=${2:?--tarball needs a file}; shift 2 ;;
    --cross-file) cross_file=${2:?--cross-file needs a file}; shift 2 ;;
    --unpatched) unpatched=1; shift ;;
    *) echo "usage: build-callaudiod.sh --output DIR [--tarball FILE] [--cross-file FILE] [--unpatched]" >&2; exit 2 ;;
  esac
done
[[ -n "$output" ]] || { echo "build-callaudiod: --output is required" >&2; exit 2; }

read_lock() {
  python3 - "$lock_file" "$1" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
val = data[sys.argv[2]]
if isinstance(val, list):
    print("\n".join(val))
else:
    print(val)
PY
}

version=$(read_lock version)
url=$(read_lock url)
expected_sha=$(read_lock sha256)
mapfile -t patches < <(read_lock patches)

work=$(mktemp -d "${TMPDIR:-/tmp}/build-callaudiod-XXXXXX")
trap 'rm -rf "$work"' EXIT

if [[ -z "$tarball" ]]; then
  tarball="$work/callaudiod-${version}.tar.gz"
  curl -fsSL "$url" -o "$tarball"
fi

got_sha=$(sha256sum "$tarball" | awk '{print $1}')
if [[ "$got_sha" != "$expected_sha" ]]; then
  echo "build-callaudiod: tarball sha256 mismatch: got $got_sha, expected $expected_sha" >&2
  exit 1
fi

mkdir -p "$work/src"
tar -xzf "$tarball" -C "$work/src" --strip-components=1

applied_patches="none"
if (( ! unpatched )); then
  applied_list=()
  for rel in "${patches[@]}"; do
    [[ -n "$rel" ]] || continue
    patch -d "$work/src" -p1 < "$script_dir/$rel"
    applied_list+=("$(basename "$rel")")
  done
  if (( ${#applied_list[@]} > 0 )); then
    applied_patches=$(IFS=,; echo "${applied_list[*]}")
  fi
fi

meson_args=(setup "$work/build" "$work/src" -Dgtk_doc=false --buildtype=debugoptimized)
if [[ -n "$cross_file" ]]; then
  meson_args+=(--cross-file "$cross_file")
fi
meson "${meson_args[@]}"
ninja -C "$work/build" src/callaudiod

bin="$work/build/src/callaudiod"
[[ -x "$bin" ]] || { echo "build-callaudiod: built binary missing: $bin" >&2; exit 1; }

# Verify glibc ceiling matches the phone target (Mobian / Debian <= 2.39) unless skipped.
if [[ -z "${CALLAUDIOD_SKIP_GLIBC_CHECK:-}" ]] && command -v readelf >/dev/null 2>&1; then
  max_glibc=$(readelf -V "$bin" | grep -oE 'GLIBC_[0-9]+\.[0-9]+(\.[0-9]+)?' | sed 's/GLIBC_//' | sort -uV | tail -n1 || true)
  if [[ -n "$max_glibc" ]]; then
    if [[ $(printf '%s\n%s\n' "$max_glibc" "2.39" | sort -V | tail -n1) != "2.39" ]]; then
      echo "build-callaudiod: binary requires GLIBC_$max_glibc > 2.39" >&2
      exit 1
    fi
  fi
fi

mkdir -p "$output"
install -m 0755 "$bin" "$output/callaudiod"
install -m 0644 "$work/src/COPYING" "$output/COPYING"
install -m 0755 "$script_dir/install-callaudiod.sh" "$output/install-callaudiod.sh"

arch=$(file -b "$output/callaudiod" 2>/dev/null | head -c 120 || uname -m)
cat > "$output/MANIFEST" <<EOF
package=callaudiod
version=${version}
tarball_sha256=${expected_sha}
patches=${applied_patches}
arch=${arch}
built_utc=$(date -u +%FT%TZ)
EOF

(cd "$output" && sha256sum callaudiod > SHA256SUMS)
echo "build-callaudiod: wrote $output/callaudiod ($(cat "$output/SHA256SUMS"))"
