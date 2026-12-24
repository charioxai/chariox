#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Build pinned, BSD-3-Clause libyuv as a static archive (libyuv.a) plus headers for
# Chariox Linux native-display builds so every Linux runner links one verified revision.
# Usage: build-libyuv.sh --output <prefix-dir> [--tarball <cached-libyuv.tar.gz>] [--jobs <n>]
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
lock_file="$script_dir/libyuv.lock.json"

output=""
tarball=""
jobs=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --output) output=${2:?--output needs a directory}; shift 2 ;;
    --tarball) tarball=${2:?--tarball needs a file}; shift 2 ;;
    --jobs) jobs=${2:?--jobs needs a number}; shift 2 ;;
    *) echo "usage: build-libyuv.sh --output <prefix-dir> [--tarball <cached-libyuv.tar.gz>] [--jobs <n>]" >&2; exit 2 ;;
  esac
done
[[ -n "$output" ]] || { echo "build-libyuv: --output is required" >&2; exit 2; }
if [[ -z "$jobs" ]]; then
  jobs=$(nproc 2>/dev/null || echo 1)
  if (( jobs > 4 )); then jobs=4; fi
fi

read_lock() {
  python3 - "$lock_file" "$1" <<'PY'
import json, sys
print(json.load(open(sys.argv[1]))[sys.argv[2]])
PY
}

read_lock_urls() {
  python3 - "$lock_file" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
for u in [data['url']] + list(data.get('fallback_urls') or []):
    print(u)
PY
}

version=$(read_lock version)
revision=$(read_lock revision)
expected_sha=$(read_lock sha256)
mapfile -t urls < <(read_lock_urls)

work=$(mktemp -d "${TMPDIR:-/tmp}/chariox-libyuv-build.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

fetch_and_verify() {
  local cached=$1 dest=$2 sha=$3
  shift 3
  if [[ -n "$cached" ]]; then
    cp -- "$cached" "$dest"
    printf '%s  %s\n' "$sha" "$dest" | sha256sum --check --strict
    return 0
  fi
  local tmp_dest="${dest}.part"
  local candidate
  for candidate in "$@"; do
    rm -f -- "$tmp_dest"
    if curl --fail --silent --show-error --location \
      --connect-timeout 15 --max-time 90 \
      --retry 2 --retry-delay 2 \
      "$candidate" -o "$tmp_dest" \
      && printf '%s  %s\n' "$sha" "$tmp_dest" | sha256sum --check --strict; then
      mv -f -- "$tmp_dest" "$dest"
      return 0
    fi
    echo "build-libyuv: fetch/verify failed for $candidate; trying next mirror" >&2
    rm -f -- "$tmp_dest"
  done
  echo "build-libyuv: failed to fetch verified archive $(basename -- "$dest") (sha256 $sha) from all URLs: $*" >&2
  return 1
}

archive="$work/libyuv-${version}.tar.gz"
fetch_and_verify "$tarball" "$archive" "$expected_sha" "${urls[@]}"

mkdir -p "$work/src" "$work/obj"
tar --no-same-owner --no-same-permissions -xzf "$archive" -C "$work/src" --strip-components=1

grep -Fq "#define LIBYUV_VERSION ${version}" "$work/src/include/libyuv/version.h" \
  || { echo "build-libyuv: expected LIBYUV_VERSION ${version} in include/libyuv/version.h" >&2; exit 1; }

cxx=${CXX:-c++}
ar_tool=${AR:-ar}
# Compile with -O2 and -fno-exceptions so static linkage into Rust needs no libstdc++ runtime.
find "$work/src/source" -maxdepth 1 -name '*.cc' -print0 | sort -z \
  | xargs -0 -P "$jobs" -I{} bash -c '
    src=$1; out_dir=$2; inc_dir=$3; cxx=$4
    base=$(basename "$src" .cc)
    "$cxx" -O2 -fPIC -fno-exceptions -I"$inc_dir" -c "$src" -o "$out_dir/${base}.o"
  ' _ {} "$work/obj" "$work/src/include" "$cxx"

mkdir -p "$output/include" "$output/lib"
rm -f "$output/lib/libyuv.a"
"$ar_tool" rcs "$output/lib/libyuv.a" "$work/obj"/*.o
rm -rf "$output/include/libyuv"
cp -R "$work/src/include/libyuv" "$output/include/"
cp "$work/src/include/libyuv.h" "$output/include/"
chmod 0644 "$output/lib/libyuv.a"

[[ -s "$output/lib/libyuv.a" && -s "$output/include/libyuv.h" ]] \
  || { echo "build-libyuv: missing libyuv.a or libyuv.h in $output" >&2; exit 1; }

verify_simd_symbols() {
  local lib=$1 machine=$2
  local syms
  syms=$(nm --defined-only "$lib" | awk '$2 == "T" { print $3 }')
  local required=()
  case "$machine" in
    x86_64)
      required=(
        ARGBToYRow_AVX2
        ARGBToYRow_SSSE3
        ARGBToUVRow_AVX2
        ARGBToUVRow_SSSE3
        MergeUVRow_AVX2
        MergeUVRow_SSE2
        I422ToARGBRow_AVX2
        I422ToARGBRow_SSSE3
        ScaleARGBFilterCols_SSSE3
        ScaleARGBRowDown2_SSE2
        ScaleARGBRowDown2Box_SSE2
        ScaleARGBRowDownEvenBox_SSE2
        ScaleRowUp2_Linear_SSSE3
      )
      ;;
    aarch64)
      required=(
        ARGBToYRow_NEON
        ARGBToUVRow_NEON
        MergeUVRow_NEON
        I422ToARGBRow_NEON
        ScaleARGBFilterCols_NEON
        ScaleARGBRowDown2_NEON
        ScaleARGBRowDown2Box_NEON
        ScaleARGBRowDownEvenBox_NEON
      )
      ;;
    *)
      echo "build-libyuv: unsupported architecture '$machine' for SIMD verification" >&2
      return 1
      ;;
  esac
  echo "build-libyuv: verified libyuv ${version} (${revision:0:12}) SIMD symbols on ${machine}:"
  local sym
  for sym in "${required[@]}"; do
    if ! grep -Fxq "$sym" <<< "$syms"; then
      echo "build-libyuv: missing expected SIMD symbol '$sym' in $lib" >&2
      return 1
    fi
    echo "  ok: $sym"
  done
  if [[ "$machine" == x86_64 ]]; then
    local disasm
    disasm=$(objdump -d "$lib" | awk '/<ScaleRowUp2_Linear_SSSE3>:/{p=1} p{print} p && /^$/{p=0}')
    if grep -Eq '\bvpackuswb\b|\bvmovdqu\b' <<< "$disasm"; then
      echo "build-libyuv: ScaleRowUp2_Linear_SSSE3 still contains AVX instructions" >&2
      return 1
    fi
    grep -q '\bpackuswb\b' <<< "$disasm" \
      || { echo "build-libyuv: ScaleRowUp2_Linear_SSSE3 missing expected SSE2 packuswb" >&2; return 1; }
  fi
}

verify_simd_symbols "$output/lib/libyuv.a" "$(uname -m)"
