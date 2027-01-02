#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Build pinned, LGPL-clean libavcodec/libavutil (with VAAPI h264_vaapi and V4L2 M2M h264_v4l2m2m
# hardware encoders plus H.264 decoder) plus pinned MIT-licensed libva, libva-drm, and libdrm for
# Chariox Linux releases.
# Usage: build-ffmpeg.sh --output <prefix-dir> [--tarball <cached-ffmpeg.tar.xz>]
#                        [--libva-tarball <cached-libva.tar.bz2>]
#                        [--libdrm-tarball <cached-libdrm.tar.xz>] [--jobs <n>]
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
lock_file="$script_dir/ffmpeg.lock.json"
glibc_checker="$script_dir/../docker/check-prebuilt-glibc.sh"

output=""
tarball=""
libva_tarball=""
libdrm_tarball=""
jobs=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --output) output=${2:?--output needs a directory}; shift 2 ;;
    --tarball) tarball=${2:?--tarball needs a file}; shift 2 ;;
    --libva-tarball) libva_tarball=${2:?--libva-tarball needs a file}; shift 2 ;;
    --libdrm-tarball) libdrm_tarball=${2:?--libdrm-tarball needs a file}; shift 2 ;;
    --jobs) jobs=${2:?--jobs needs a number}; shift 2 ;;
    *) echo "usage: build-ffmpeg.sh --output <prefix-dir> [--tarball <cached-tar.xz>] [--libva-tarball <cached-tar.bz2>] [--libdrm-tarball <cached-tar.xz>] [--jobs <n>]" >&2; exit 2 ;;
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
val = data
for part in sys.argv[2].split('.'):
    val = val[part]
print(val)
PY
}

read_lock_urls() {
  python3 - "$lock_file" "$1" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
section = data
if sys.argv[2]:
    for part in sys.argv[2].split('.'):
        section = section[part]
urls = [section['url']] + list(section.get('fallback_urls') or [])
for u in urls:
    print(u)
PY
}

version=$(read_lock version)
url=$(read_lock url)
mapfile -t ffmpeg_urls < <(read_lock_urls "")
expected_sha=$(read_lock sha256)
avcodec_major=$(read_lock libavcodec_major)
avutil_major=$(read_lock libavutil_major)
avcodec_soname="libavcodec.so.${avcodec_major}"
avutil_soname="libavutil.so.${avutil_major}"

libva_version=$(read_lock libva.version)
libva_url=$(read_lock libva.url)
mapfile -t libva_urls < <(read_lock_urls libva)
libva_sha=$(read_lock libva.sha256)
libva_major=$(read_lock libva.major)
libva_soname="libva.so.${libva_major}"
libva_drm_soname="libva-drm.so.${libva_major}"

libdrm_version=$(read_lock libdrm.version)
libdrm_url=$(read_lock libdrm.url)
mapfile -t libdrm_urls < <(read_lock_urls libdrm)
libdrm_sha=$(read_lock libdrm.sha256)
libdrm_major=$(read_lock libdrm.major)
libdrm_soname="libdrm.so.${libdrm_major}"

# Multi-distro VAAPI driver search list (host iHD/i965/radeonsi/mesa drivers);
# LIBVA_DRIVERS_PATH still overrides at runtime when set.
va_drivers_path="/usr/lib/x86_64-linux-gnu/dri:/usr/lib/aarch64-linux-gnu/dri:/usr/lib/dri:/usr/lib64/dri"

work=$(mktemp -d "${TMPDIR:-/tmp}/chariox-ffmpeg-build.XXXXXX")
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
    echo "build-ffmpeg: fetch/verify failed for $candidate; trying next mirror" >&2
    rm -f -- "$tmp_dest"
  done
  echo "build-ffmpeg: failed to fetch verified archive $(basename -- "$dest") (sha256 $sha) from all URLs: $*" >&2
  return 1
}

extract_archive() {
  local archive=$1 dest=$2
  mkdir -p "$dest"
  python3 - "$archive" "$dest" <<'PY'
import os, sys, tarfile
archive, dest = sys.argv[1], sys.argv[2]
with tarfile.open(archive, 'r:*') as tf:
    members = tf.getmembers()
    top = members[0].name.split('/')[0] if members else ''
    for member in members:
        parts = member.name.split('/', 1)
        if len(parts) < 2 or not parts[1]:
            continue
        rel = parts[1]
        if rel.startswith('/') or '..' in rel.split('/'):
            raise RuntimeError(f'unsafe tar path: {member.name}')
        member.name = rel
        member.uid = 0
        member.gid = 0
        member.uname = ''
        member.gname = ''
        tf.extract(member, dest, set_attrs=False)
        out = os.path.join(dest, rel)
        if member.isfile():
            if member.mode & 0o111:
                os.chmod(out, 0o755)
            os.utime(out, (member.mtime, member.mtime))
PY
}

ffmpeg_archive="$work/ffmpeg-${version}.tar.xz"
libva_archive="$work/libva-${libva_version}.tar.bz2"
libdrm_archive="$work/libdrm-${libdrm_version}.tar.xz"

fetch_and_verify "$tarball" "$ffmpeg_archive" "$expected_sha" "${ffmpeg_urls[@]}"
fetch_and_verify "$libva_tarball" "$libva_archive" "$libva_sha" "${libva_urls[@]}"
fetch_and_verify "$libdrm_tarball" "$libdrm_archive" "$libdrm_sha" "${libdrm_urls[@]}"

mkdir -p "$work/src/ffmpeg" "$work/src/libva" "$work/src/libdrm" "$work/stage/usr/lib/pkgconfig" "$work/stage/usr/include/libdrm"
tar --no-same-owner --no-same-permissions -xf "$ffmpeg_archive" -C "$work/src/ffmpeg" --strip-components=1
tar --no-same-owner --no-same-permissions -xf "$libdrm_archive" -C "$work/src/libdrm" --strip-components=1
extract_archive "$libva_archive" "$work/src/libva"

# 1. Build minimal MIT-licensed libdrm.so.2 directly from pinned upstream sources
# (no meson/ninja build dependency required; only core DRM ioctl helpers needed by libva-drm).
(
  cd "$work/src/libdrm"
  python3 gen_table_fourcc.py include/drm/drm_fourcc.h generated_static_table_fourcc.h
  cat > config.h <<'EOF'
#define _GNU_SOURCE 1
#define HAVE_VISIBILITY 1
#define HAVE_SECURE_GETENV 1
#define HAVE_OPEN_MEMSTREAM 1
#define MAJOR_IN_SYSMACROS 1
#define HAVE_ALLOCA_H 1
#define HAVE_SYS_SELECT_H 1
#define HAVE_LIBDRM_ATOMIC_PRIMITIVES 1
#define UDEV 0
EOF
  cc -O2 -fPIC -fvisibility=hidden "-ffile-prefix-map=$work=." -include config.h \
    -I. -Iinclude/drm \
    -shared "-Wl,-soname,${libdrm_soname}" -Wl,--disable-new-dtags,-rpath,'$ORIGIN' \
    xf86drm.c xf86drmHash.c xf86drmRandom.c xf86drmSL.c xf86drmMode.c \
    -o "$work/stage/usr/lib/$libdrm_soname"
  ln -sf "$libdrm_soname" "$work/stage/usr/lib/libdrm.so"
  cp xf86drm.h xf86drmMode.h libsync.h "$work/stage/usr/include/"
  cp include/drm/*.h "$work/stage/usr/include/libdrm/"
  cat > "$work/stage/usr/lib/pkgconfig/libdrm.pc" <<EOF
prefix=/usr
libdir=\${prefix}/lib
includedir=\${prefix}/include
Name: libdrm
Description: Userspace interface to kernel DRM services
Version: ${libdrm_version}
Libs: -L\${libdir} -ldrm
Cflags: -I\${includedir} -I\${includedir}/libdrm
EOF
)

# 2. Build MIT-licensed libva.so.2 and libva-drm.so.2 (DRM backend only, no X11/GLX/Wayland).
# Configure with fixed /usr and /etc paths and stage via DESTDIR so libva.so.2 reads /etc/libva.conf
# rather than embedding the temporary build directory.
(
  cd "$work/src/libva"
  PKG_CONFIG_SYSROOT_DIR="$work/stage" \
  PKG_CONFIG_PATH="$work/stage/usr/lib/pkgconfig" \
  CPATH="$work/stage/usr/include:$work/stage/usr/include/libdrm" \
  LIBRARY_PATH="$work/stage/usr/lib" \
  CFLAGS="-O2 -ffile-prefix-map=$work=." \
  ./configure --prefix=/usr \
    --sysconfdir=/etc \
    --disable-static \
    --enable-shared \
    --enable-drm \
    --disable-x11 \
    --disable-glx \
    --disable-wayland \
    --disable-docs \
    --with-drivers-path="$va_drivers_path"
  # Strip build-directory RPATH/RUNPATH from libtool and pin only DT_RPATH=$ORIGIN.
  sed -i \
    -e 's|^hardcode_libdir_flag_spec=.*|hardcode_libdir_flag_spec=""|' \
    -e 's|^hardcode_into_libs=.*|hardcode_into_libs=no|' \
    -e 's|^runpath_var=.*|runpath_var=|' \
    libtool
  CPATH="$work/stage/usr/include:$work/stage/usr/include/libdrm" \
  LIBRARY_PATH="$work/stage/usr/lib" \
  make -j"$jobs" LDFLAGS="-Wl,--disable-new-dtags,-rpath,'\$\$ORIGIN'"
  LIBRARY_PATH="$work/stage/usr/lib" \
  make DESTDIR="$work/stage" install
)

# 3. Build LGPL-clean minimal FFmpeg: H.264 output-guard decoder + VAAPI h264_vaapi and
#    Linux V4L2 M2M h264_v4l2m2m (Qualcomm Venus / ARM64 SoCs) hardware encoders.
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
  --enable-vaapi
  --enable-v4l2-m2m
  --enable-encoder=h264_vaapi
  --enable-encoder=h264_v4l2m2m
  --enable-decoder=h264
)
if ! command -v nasm >/dev/null 2>&1 && ! command -v yasm >/dev/null 2>&1; then
  configure_flags+=(--disable-x86asm)
fi

(
  cd "$work/src/ffmpeg"
  # Pass staging search paths through environment variables rather than --prefix/--extra-cflags/--extra-ldflags
  # so FFMPEG_CONFIGURATION does not record the temporary build directory in shipped binaries.
  PKG_CONFIG_SYSROOT_DIR="$work/stage" \
  PKG_CONFIG_PATH="$work/stage/usr/lib/pkgconfig" \
  CPATH="$work/stage/usr/include:$work/stage/usr/include/libdrm" \
  LIBRARY_PATH="$work/stage/usr/lib" \
  ./configure --prefix=/usr "${configure_flags[@]}"
  # Pin DT_RPATH=$ORIGIN directly in config.mak (library.mak runs SHFLAGS through
  # Make's $(eval), so $$$$ORIGIN expands to $$ORIGIN in the recipe -> '$ORIGIN').
  # Also remap $work in CFLAGS here (rather than --extra-cflags) so neither FFMPEG_CONFIGURATION nor debug info leaks $work.
  printf '\nSHFLAGS += -Wl,--disable-new-dtags,-rpath,\x27$$$$ORIGIN\x27\nCFLAGS += -ffile-prefix-map=%s=.\n' "$work" >> ffbuild/config.mak
  grep -qx '#define CONFIG_GPL 0' config.h || { echo "build-ffmpeg: CONFIG_GPL must be 0" >&2; exit 1; }
  grep -qx '#define CONFIG_NONFREE 0' config.h || { echo "build-ffmpeg: CONFIG_NONFREE must be 0" >&2; exit 1; }
  grep -qx '#define CONFIG_VAAPI 1' config.h || { echo "build-ffmpeg: CONFIG_VAAPI must be 1" >&2; exit 1; }
  grep -qx '#define CONFIG_V4L2_M2M 1' config.h || { echo "build-ffmpeg: CONFIG_V4L2_M2M must be 1" >&2; exit 1; }
  grep -qx '#define CONFIG_H264_VAAPI_ENCODER 1' config_components.h || { echo "build-ffmpeg: CONFIG_H264_VAAPI_ENCODER must be 1" >&2; exit 1; }
  grep -qx '#define CONFIG_H264_V4L2M2M_ENCODER 1' config_components.h || { echo "build-ffmpeg: CONFIG_H264_V4L2M2M_ENCODER must be 1" >&2; exit 1; }
  CPATH="$work/stage/usr/include:$work/stage/usr/include/libdrm" \
  LIBRARY_PATH="$work/stage/usr/lib" \
  make -j"$jobs"
  make DESTDIR="$work/stage" install
)

mkdir -p "$output/include" "$output/lib"
cp -R "$work/stage/usr/include/libavcodec" "$work/stage/usr/include/libavutil" "$output/include/"
# Dereference version symlinks into regular files: release manifests refuse symlinks.
for soname in "$avcodec_soname" "$avutil_soname" "$libva_soname" "$libva_drm_soname" "$libdrm_soname"; do
  cp -L "$work/stage/usr/lib/$soname" "$output/lib/$soname"
done

# "make install" takes the function names out. scripts/check-program-processor.mjs needs them to see which function asks for the
# processor first, so the same libraries with their names stand beside the ones we hand out.
mkdir -p "$output/with-names"
cp "$work/src/ffmpeg/libavcodec/$avcodec_soname" "$work/src/ffmpeg/libavutil/$avutil_soname" \
  "$output/lib/$libva_soname" "$output/lib/$libva_drm_soname" "$output/lib/$libdrm_soname" "$output/with-names/"

# Ship LGPL-2.1 license text, MIT VAAPI/DRM license text, and source/build notice beside the bundled libraries.
cp "$work/src/ffmpeg/COPYING.LGPLv2.1" "$output/lib/COPYING.LGPLv2.1"
grep -q 'GNU LESSER GENERAL PUBLIC LICENSE' "$output/lib/COPYING.LGPLv2.1" \
  || { echo "build-ffmpeg: COPYING.LGPLv2.1 missing expected license header" >&2; exit 1; }
grep -q 'Version 2\.1' "$output/lib/COPYING.LGPLv2.1" \
  || { echo "build-ffmpeg: COPYING.LGPLv2.1 missing expected version 2.1" >&2; exit 1; }

{
  echo "libva ${libva_version} (${libva_soname}, ${libva_drm_soname})"
  echo "Source: ${libva_url} (SHA256: ${libva_sha})"
  echo ""
  cat "$work/src/libva/COPYING"
  echo ""
  echo "------------------------------------------------------------------------"
  echo "libdrm ${libdrm_version} (${libdrm_soname})"
  echo "Source: ${libdrm_url} (SHA256: ${libdrm_sha})"
  echo "License: MIT (see copyright headers in xf86drm.c / xf86drmMode.c)."
  echo ""
  sed -n '1,28p' "$work/src/libdrm/xf86drm.c"
} > "$output/lib/COPYING.VAAPI-MIT"
grep -q 'Permission is hereby granted, free of charge' "$output/lib/COPYING.VAAPI-MIT" \
  || { echo "build-ffmpeg: COPYING.VAAPI-MIT missing MIT license text" >&2; exit 1; }

cat > "$output/lib/FFMPEG-NOTICE.txt" <<EOF
FFmpeg ${version} (${avcodec_soname}, ${avutil_soname})
Copyright (c) 2000-2025 the FFmpeg developers.

License: GNU Lesser General Public License version 2.1 or later (LGPL-2.1-or-later).
The full LGPL-2.1 license text is shipped beside this notice in COPYING.LGPLv2.1.

Corresponding source tarball:
  URL:    ${url}
  SHA256: ${expected_sha}

Bundled VAAPI runtime libraries (MIT license, full text in COPYING.VAAPI-MIT):
  libva ${libva_version} (${libva_soname}, ${libva_drm_soname}):
    URL:    ${libva_url}
    SHA256: ${libva_sha}
    VA_DRIVERS_PATH: ${va_drivers_path}
  libdrm ${libdrm_version} (${libdrm_soname}):
    URL:    ${libdrm_url}
    SHA256: ${libdrm_sha}

Build recipe (apps/kernel/slice-linux-docker/display-codecs/build-ffmpeg.sh):
  ./configure ${configure_flags[*]}
  SHFLAGS += -Wl,--disable-new-dtags,-rpath,'\$ORIGIN'

These shared libraries are loaded dynamically at runtime via dlopen from the
release display-codecs directory (or CHARIOX_BROWSER_DISPLAY_CODEC_DIR), so users
may replace them with ABI-compatible FFmpeg/libva shared libraries.
EOF
chmod 0644 \
  "$output/lib/$avcodec_soname" \
  "$output/lib/$avutil_soname" \
  "$output/lib/$libva_soname" \
  "$output/lib/$libva_drm_soname" \
  "$output/lib/$libdrm_soname" \
  "$output/lib/COPYING.LGPLv2.1" \
  "$output/lib/COPYING.VAAPI-MIT" \
  "$output/lib/FFMPEG-NOTICE.txt"

# Verify DT_RPATH=$ORIGIN, minimal DT_NEEDED, LGPL license, h264_vaapi encoder, and glibc floor.
check_rpath_and_needed() {
  local soname=$1
  shift
  local file="$output/lib/$soname"
  # Capture readelf output once so grep -q cannot close a pipe early and trigger SIGPIPE under pipefail.
  local dynamic
  dynamic=$(readelf -d "$file")
  grep -q 'Library rpath: \[\$ORIGIN\]' <<< "$dynamic" \
    || { echo "build-ffmpeg: $soname missing DT_RPATH=\$ORIGIN" >&2; exit 1; }
  if grep -q '(RUNPATH)' <<< "$dynamic"; then
    echo "build-ffmpeg: $soname must not carry DT_RUNPATH" >&2
    exit 1
  fi
  local actual
  actual=$(awk -F'[][]' '/\(NEEDED\)/{print $2}' <<< "$dynamic" | sort)
  local allowed_list=""
  for allowed in "$@"; do
    allowed_list+="${allowed}"$'\n'
  done
  local dep
  while IFS= read -r dep; do
    [[ -n "$dep" ]] || continue
    if ! grep -Fxq "$dep" <<< "$allowed_list"; then
      echo "build-ffmpeg: unexpected DT_NEEDED '$dep' on $soname (actual: $actual)" >&2
      exit 1
    fi
  done <<< "$actual"
}

# On arm64 the stack protector reads __stack_chk_guard from the loader, so a library compiled with it needs the loader.
# libva's own build turns the protector on; Ubuntu's compiler, which builds the release, turns it on for all five.
arm64_loader=()
if [[ $(uname -m) == aarch64 ]]; then arm64_loader=("ld-linux-aarch64.so.1"); fi
check_rpath_and_needed "$libdrm_soname" "libc.so.6" "libm.so.6" "${arm64_loader[@]}"
check_rpath_and_needed "$libva_soname" "libc.so.6" "libdl.so.2" "${arm64_loader[@]}"
check_rpath_and_needed "$libva_drm_soname" "$libva_soname" "$libdrm_soname" "libc.so.6" "libdl.so.2" "${arm64_loader[@]}"
check_rpath_and_needed "$avutil_soname" "$libva_soname" "$libva_drm_soname" "$libdrm_soname" "libc.so.6" "libm.so.6" "libpthread.so.0" "libdl.so.2" "${arm64_loader[@]}"
check_rpath_and_needed "$avcodec_soname" "$avutil_soname" "$libva_soname" "libc.so.6" "libm.so.6" "libpthread.so.0" "${arm64_loader[@]}"

grep -aFq "$va_drivers_path" "$output/lib/$libva_soname" \
  || { echo "build-ffmpeg: $libva_soname missing multi-distro VA_DRIVERS_PATH" >&2; exit 1; }
# Keep exact /etc/libva.conf (NUL-terminated in ELF .rodata) and ensure no temporary build path leaks.
python3 -c 'import pathlib, sys; sys.exit(0 if b"\x00/etc/libva.conf\x00" in pathlib.Path(sys.argv[1]).read_bytes() else 1)' "$output/lib/$libva_soname" \
  || { echo "build-ffmpeg: $libva_soname missing exact /etc/libva.conf sysconfdir" >&2; exit 1; }
for soname in "$avcodec_soname" "$avutil_soname" "$libva_soname" "$libva_drm_soname" "$libdrm_soname"; do
  if grep -aFq "$work" "$output/lib/$soname"; then
    echo "build-ffmpeg: $soname embeds temporary build path $work" >&2
    exit 1
  fi
done
grep -aFq 'libavcodec license: LGPL version 2.1 or later' "$output/lib/$avcodec_soname" \
  || { echo "build-ffmpeg: $avcodec_soname did not report LGPL license" >&2; exit 1; }
grep -aFq 'h264_vaapi' "$output/lib/$avcodec_soname" \
  || { echo "build-ffmpeg: $avcodec_soname missing h264_vaapi encoder" >&2; exit 1; }
grep -aFq 'h264_v4l2m2m' "$output/lib/$avcodec_soname" \
  || { echo "build-ffmpeg: $avcodec_soname missing h264_v4l2m2m encoder" >&2; exit 1; }

if [[ -n "${CHARIOX_GLIBC_FLOOR:-}" && -f "$glibc_checker" ]]; then
  bash "$glibc_checker" \
    "$output/lib/$avcodec_soname" \
    "$output/lib/$avutil_soname" \
    "$output/lib/$libva_soname" \
    "$output/lib/$libva_drm_soname" \
    "$output/lib/$libdrm_soname"
fi
