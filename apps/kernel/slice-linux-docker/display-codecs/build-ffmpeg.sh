#!/usr/bin/env bash
# Build pinned, LGPL-clean libavcodec and libavutil for Chariox Linux releases.
# Usage: build-ffmpeg.sh --output <prefix-dir> [--tarball <cached-tar.xz>] [--jobs <n>]
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
lock_file="$script_dir/ffmpeg.lock.json"
glibc_checker="$script_dir/../docker/check-prebuilt-glibc.sh"

output=""
tarball=""
jobs=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --output) output=${2:?--output needs a directory}; shift 2 ;;
    --tarball) tarball=${2:?--tarball needs a file}; shift 2 ;;
    --jobs) jobs=${2:?--jobs needs a number}; shift 2 ;;
    *) echo "usage: build-ffmpeg.sh --output <prefix-dir> [--tarball <cached-tar.xz>] [--jobs <n>]" >&2; exit 2 ;;
  esac
done
[[ -n "$output" ]] || { echo "build-ffmpeg: --output is required" >&2; exit 2; }
if [[ -z "$jobs" ]]; then
  jobs=$(nproc 2>/dev/null || echo 1)
  if (( jobs > 4 )); then jobs=4; fi
fi

read_lock() {
  python3 - "$lock_file" "$1" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
print(data[sys.argv[2]])
PY
}

version=$(read_lock version)
url=$(read_lock url)
expected_sha=$(read_lock sha256)
avcodec_major=$(read_lock libavcodec_major)
avutil_major=$(read_lock libavutil_major)
avcodec_soname="libavcodec.so.${avcodec_major}"
avutil_soname="libavutil.so.${avutil_major}"

work=$(mktemp -d "${TMPDIR:-/tmp}/chariox-ffmpeg-build.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

archive="$work/ffmpeg-${version}.tar.xz"
if [[ -n "$tarball" ]]; then
  cp -- "$tarball" "$archive"
else
  curl --fail --silent --show-error --location --max-time 180 "$url" -o "$archive"
fi
printf '%s  %s\n' "$expected_sha" "$archive" | sha256sum --check --strict

mkdir -p "$work/src" "$work/stage"
tar --no-same-owner --no-same-permissions -xf "$archive" -C "$work/src" --strip-components=1

configure_flags=(
  --disable-everything
  --disable-programs
  --disable-doc
  --disable-network
  --disable-autodetect
  --disable-avdevice
  --disable-avformat
  --disable-swscale
  --disable-swresample
  --disable-postproc
  --disable-avfilter
  --disable-vaapi
  --disable-vdpau
  --disable-xlib
  --disable-zlib
  --disable-bzlib
  --disable-lzma
  --disable-iconv
  --disable-static
  --enable-shared
  --enable-avcodec
  --enable-avutil
  --enable-decoder=h264
)
if ! command -v nasm >/dev/null 2>&1 && ! command -v yasm >/dev/null 2>&1; then
  configure_flags+=(--disable-x86asm)
fi

(
  cd "$work/src"
  # LGPL-clean minimal build: H.264 output-guard decoder only.
  # VAAPI is disabled so libavutil carries no DT_NEEDED on host libva/libdrm
  # and loads on every Linux host including minimal containers.
  ./configure --prefix="$work/stage" "${configure_flags[@]}"
  # Pin DT_RPATH=$ORIGIN directly in config.mak (library.mak runs SHFLAGS through
  # Make's $(eval), so $$$$ORIGIN expands to $$ORIGIN in the recipe -> '$ORIGIN').
  printf '\nSHFLAGS += -Wl,--disable-new-dtags,-rpath,\x27$$$$ORIGIN\x27\n' >> ffbuild/config.mak
  grep -qx '#define CONFIG_GPL 0' config.h || { echo "build-ffmpeg: CONFIG_GPL must be 0" >&2; exit 1; }
  grep -qx '#define CONFIG_NONFREE 0' config.h || { echo "build-ffmpeg: CONFIG_NONFREE must be 0" >&2; exit 1; }
  make -j"$jobs"
  make install
)

mkdir -p "$output/include" "$output/lib"
cp -R "$work/stage/include/libavcodec" "$work/stage/include/libavutil" "$output/include/"
# Dereference version symlinks into regular files: release manifests refuse symlinks.
cp -L "$work/stage/lib/$avcodec_soname" "$output/lib/$avcodec_soname"
cp -L "$work/stage/lib/$avutil_soname" "$output/lib/$avutil_soname"
# Ship LGPL-2.1 license text and source/build notice beside the bundled libraries.
cp "$work/src/COPYING.LGPLv2.1" "$output/lib/COPYING.LGPLv2.1"
grep -q 'GNU LESSER GENERAL PUBLIC LICENSE' "$output/lib/COPYING.LGPLv2.1" \
  || { echo "build-ffmpeg: COPYING.LGPLv2.1 missing expected license header" >&2; exit 1; }
grep -q 'Version 2\.1' "$output/lib/COPYING.LGPLv2.1" \
  || { echo "build-ffmpeg: COPYING.LGPLv2.1 missing expected version 2.1" >&2; exit 1; }
cat > "$output/lib/FFMPEG-NOTICE.txt" <<EOF
FFmpeg ${version} (${avcodec_soname}, ${avutil_soname})
Copyright (c) 2000-2025 the FFmpeg developers.

License: GNU Lesser General Public License version 2.1 or later (LGPL-2.1-or-later).
The full LGPL-2.1 license text is shipped beside this notice in COPYING.LGPLv2.1.

Corresponding source tarball:
  URL:    ${url}
  SHA256: ${expected_sha}

Build recipe (apps/kernel/slice-linux-docker/display-codecs/build-ffmpeg.sh):
  ./configure ${configure_flags[*]}
  SHFLAGS += -Wl,--disable-new-dtags,-rpath,'\$ORIGIN'

These shared libraries are loaded dynamically at runtime via dlopen from the
release display-codecs directory (or CHARIOX_BROWSER_DISPLAY_CODEC_DIR), so users
may replace them with ABI-compatible FFmpeg shared libraries.
EOF
chmod 0644 "$output/lib/$avcodec_soname" "$output/lib/$avutil_soname" "$output/lib/COPYING.LGPLv2.1" "$output/lib/FFMPEG-NOTICE.txt"

# Verify DT_RPATH=$ORIGIN, minimal DT_NEEDED, LGPL license, and glibc floor.
readelf -d "$output/lib/$avcodec_soname" | grep -q 'Library rpath: \[\$ORIGIN\]' \
  || { echo "build-ffmpeg: $avcodec_soname missing DT_RPATH=\$ORIGIN" >&2; exit 1; }
avcodec_needed=$(readelf -d "$output/lib/$avcodec_soname" | awk -F'[][]' '/\(NEEDED\)/{print $2}' | sort)
expected_avcodec_needed=$(printf '%s\n' "$avutil_soname" "libc.so.6" | sort)
if [[ "$avcodec_needed" != "$expected_avcodec_needed" && "$avcodec_needed" != "$(printf '%s\n' "$avutil_soname" "libc.so.6" "libm.so.6" | sort)" ]]; then
  echo "build-ffmpeg: unexpected DT_NEEDED on $avcodec_soname: $avcodec_needed" >&2
  exit 1
fi
avutil_needed=$(readelf -d "$output/lib/$avutil_soname" | awk -F'[][]' '/\(NEEDED\)/{print $2}' | sort)
expected_avutil_needed=$(printf '%s\n' "libc.so.6" "libm.so.6" | sort)
if [[ "$avutil_needed" != "$expected_avutil_needed" ]]; then
  echo "build-ffmpeg: unexpected DT_NEEDED on $avutil_soname: $avutil_needed" >&2
  exit 1
fi
strings "$output/lib/$avcodec_soname" | grep -q 'libavcodec license: LGPL version 2\.1 or later' \
  || { echo "build-ffmpeg: $avcodec_soname did not report LGPL license" >&2; exit 1; }
if [[ -n "${CHARIOX_GLIBC_FLOOR:-}" && -f "$glibc_checker" ]]; then
  bash "$glibc_checker" "$output/lib/$avcodec_soname" "$output/lib/$avutil_soname"
fi
