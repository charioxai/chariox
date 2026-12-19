#!/usr/bin/env bash
# pack-bundle.sh — assemble the OnePlus 6 phone image chariox-phone-arm64.tar.xz from built parts and the files of
# one commit of this repository (read with git, never from the working tree):
#
#   pack-bundle.sh --rev REV --binaries DIR --codecs DIR --call-audio DIR [--web-ui DIR] --out DIR
#
#   --binaries    arm64 builds of chariox-kernel, chariox-cli, chariox-app-wasm-worker, chariox-app-node-worker
#                 (stripped) and the chariox terminal client
#   --codecs      the display codec libraries of the product's build-ffmpeg.sh, built for the phone
#   --call-audio  the output of call-audio/build-modules.sh for the phone's kernel (.ko files, MANIFEST, SHA256SUMS)
#   --web-ui      optional built static web UI dist/ directory served locally by chariox-kernel on 127.0.0.1
#   --out         where chariox-phone-arm64/ and chariox-phone-arm64.tar.xz are written
set -euo pipefail
usage() { echo "usage: pack-bundle.sh --rev REV --binaries DIR --codecs DIR --call-audio DIR [--web-ui DIR] --out DIR" >&2; exit 2; }
REV=; BIN=; CODECS=; CALL_AUDIO=; WEB_UI=; OUT=
while [[ $# -gt 0 ]]; do
  case "$1" in
    --rev) REV=${2:?}; shift 2 ;;
    --binaries) BIN=${2:?}; shift 2 ;;
    --codecs) CODECS=${2:?}; shift 2 ;;
    --call-audio) CALL_AUDIO=${2:?}; shift 2 ;;
    --web-ui) WEB_UI=${2:?}; shift 2 ;;
    --out) OUT=${2:?}; shift 2 ;;
    *) usage ;;
  esac
done
[[ -n $REV && -n $BIN && -n $CODECS && -n $CALL_AUDIO && -n $OUT ]] || usage
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo=$(git -C "$here" rev-parse --show-toplevel)
rev=$(git -C "$repo" rev-parse --verify --quiet "$REV^{commit}") || { echo "pack-bundle: $REV is not a commit" >&2; exit 2; }
node "$repo/scripts/check-kernel-browser-embedded-assets.mjs" --repo "$repo" --rev "$rev" || { echo "pack-bundle: $rev has incomplete embedded browser controller assets" >&2; exit 1; }
(cd "$CALL_AUDIO" && sha256sum --quiet -c SHA256SUMS) || { echo "pack-bundle: $CALL_AUDIO does not match its SHA256SUMS" >&2; exit 1; }

B="${OUT:?}/chariox-phone-arm64"
rm -rf "${B:?}"
mkdir -p "$B"/{bin,lib/chariox/display-codecs,lib/chariox/call-audio,local-linux}
for b in chariox-kernel chariox-cli chariox-app-wasm-worker chariox-app-node-worker chariox; do
  install -m 0755 "$BIN/$b" "$B/bin/$b"
done
install -m 0644 "$CODECS"/* "$B/lib/chariox/display-codecs/"
install -m 0644 "$CALL_AUDIO"/*.ko "$CALL_AUDIO/MANIFEST" "$CALL_AUDIO/SHA256SUMS" "$B/lib/chariox/call-audio/"
git -C "$repo" archive --format=tar "$rev:deploy/local-linux" \
  install-user.sh start-kernel.sh chariox-kernel.service chariox-app-bwrap.apparmor | tar -xf - -C "${B:?}/local-linux"
git -C "$repo" archive --format=tar "$rev:devices/oneplus6/bundle" | tar -xf - -C "${B:?}"
git -C "$repo" archive --format=tar "$rev:devices/oneplus6" provision-phone.sh phone_update.py lockdown.sh autologin.sh call-audio/call-audio-modules.sh | tar -xf - -C "${B:?}"
if [[ -n $WEB_UI ]]; then
  [[ -f $WEB_UI/index.html ]] || { echo "pack-bundle: --web-ui $WEB_UI must contain index.html" >&2; exit 2; }
  mkdir -p "$B/web-ui"
  tar -C "$WEB_UI" --exclude='*.map' --exclude='*.test.*' -cf - . | tar -xf - -C "$B/web-ui"
  [[ -f $B/web-ui/index.html ]] || { echo "pack-bundle: web-ui copy missing index.html" >&2; exit 1; }
fi
{
  echo "oss_head=$rev"
  echo "target=aarch64-unknown-linux-gnu (Debian trixie glibc)"
  echo "call_audio=$(grep -E '^(release|build)=' "$CALL_AUDIO/MANIFEST" | tr '\n' ' ')"
  echo "packed=$(date -u +%FT%TZ)"
} > "$B/BUILD_INFO"
(cd "$B" && find . -type f ! -path ./SHA256SUMS -printf '%P\n' | sort | xargs sha256sum > SHA256SUMS)
tar -C "${OUT:?}" -cf - chariox-phone-arm64 | xz -T0 -6 > "${OUT:?}/chariox-phone-arm64.tar.xz"
sha256sum "$OUT/chariox-phone-arm64.tar.xz"
