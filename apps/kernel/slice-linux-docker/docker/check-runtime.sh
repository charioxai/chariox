#!/bin/sh
# MP-08/MP-10/MP-11: check the loader and libraries in the actual slice runtime.
set -eu
runtime_bin=${1:-/opt/chariox-slice/bin}
runtime_prefix=$(dirname "$runtime_bin")
if ! "$runtime_bin/chariox-kernel" --print-local-daemon-protocol-version >/dev/null \
    || ! "$runtime_bin/chariox-relay" --help >/dev/null \
    || ! test -f "$runtime_prefix/lib/chariox/display-codecs/libavcodec.so.61" \
    || ! test -f "$runtime_prefix/lib/chariox/display-codecs/libavutil.so.59" \
    || ! test -f "$runtime_prefix/lib/chariox/display-codecs/libva.so.2" \
    || ! test -f "$runtime_prefix/lib/chariox/display-codecs/libva-drm.so.2" \
    || ! test -f "$runtime_prefix/lib/chariox/display-codecs/libdrm.so.2" \
    || ! test -f "$runtime_prefix/lib/chariox/display-codecs/COPYING.LGPLv2.1" \
    || ! test -f "$runtime_prefix/lib/chariox/display-codecs/COPYING.VAAPI-MIT" \
    || ! test -f "$runtime_prefix/lib/chariox/display-codecs/FFMPEG-NOTICE.txt"; then
  echo 'Slice runtime binaries or bundled display codec libraries cannot start with this image libc/libraries. Rebuild the slice image from source without CHARIOX_PREBUILT_RUNTIME=1, or supply binaries built for Debian 12 (glibc 2.36) and their bundled display codec libraries.' >&2
  exit 1
fi
