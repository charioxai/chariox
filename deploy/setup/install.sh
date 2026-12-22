#!/bin/sh
# MP-07 / MP-08 / MP-11: versioned public bootstrap; only public trust inputs embedded.
set -eu
umask 077
version='@VERSION@'
release_key='@RELEASE_PUBLIC_KEY@'
base='@RELEASE_BASE@'
case "$(uname -s):$(uname -m)" in
  Linux:x86_64) @LINUX_X64_SETUP@ ;;
  Linux:aarch64) @LINUX_ARM64_SETUP@ ;;
  Darwin:arm64) @DARWIN_SETUP@ ;;
  *) printf '%s\n' 'MP-07/MP-08/MP-11: unsupported Setup platform' >&2; exit 1 ;;
esac
# No argument may carry a code. --enroll takes no value; Setup reads stdin or prompts once.
previous=
for argument do
  if [ "$previous" = --enroll ]; then
    case "$argument" in --*) ;; *) printf '%s\n' 'MP-11: enrollment codes must be supplied on stdin' >&2; exit 1 ;; esac
  fi
  previous=$argument
done
case "$version" in ''|*@*) printf '%s\n' 'MP-07: use a published versioned installer' >&2; exit 1 ;; esac
stage=$(mktemp -d "${TMPDIR:-/tmp}/chariox-setup.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT HUP INT TERM
# MP-07/MP-11: probe the required capability, independent of version labels.
# RFC 8032 section 7.1 test 2 contains only public verification inputs here.
python3 - "$stage" <<'PY'
import base64, pathlib, sys
stage = pathlib.Path(sys.argv[1])
spki = bytes.fromhex('302a300506032b65700321003d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c')
(stage / 'probe.pem').write_text('-----BEGIN PUBLIC KEY-----\n' + base64.b64encode(spki).decode() + '\n-----END PUBLIC KEY-----\n')
(stage / 'probe.message').write_bytes(b'r')
(stage / 'probe.signature').write_bytes(bytes.fromhex('92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00'))
PY
openssl_bin=openssl
if ! "$openssl_bin" pkeyutl -verify -pubin -inkey "$stage/probe.pem" -rawin -in "$stage/probe.message" -sigfile "$stage/probe.signature" >/dev/null 2>&1; then
  found_openssl=
  if [ "$platform" = darwin-arm64 ]; then
    for candidate in ${CHARIOX_SETUP_OPENSSL_CANDIDATES:-/opt/homebrew/opt/openssl@3/bin/openssl /usr/local/opt/openssl@3/bin/openssl}; do
      if [ -x "$candidate" ] && "$candidate" pkeyutl -verify -pubin -inkey "$stage/probe.pem" -rawin -in "$stage/probe.message" -sigfile "$stage/probe.signature" >/dev/null 2>&1; then
        found_openssl=$candidate
        break
      fi
    done
  fi
  if [ -n "$found_openssl" ]; then
    openssl_bin=$found_openssl
  else
    printf '%s\n' 'MP-07/MP-11: Setup requires OpenSSL with Ed25519 pkeyutl -rawin verification on PATH; macOS system LibreSSL is unsupported.' >&2
    case "$platform" in
      darwin-arm64) printf '%s\n' 'MP-07/MP-11: Run brew install openssl@3, then export PATH="$(brew --prefix openssl@3)/bin:$PATH" and rerun this installer.' >&2 ;;
      *) printf '%s\n' 'MP-07/MP-11: Install a compatible OpenSSL using your system package manager, put its bin directory on PATH and rerun this installer.' >&2 ;;
    esac
    exit 1
  fi
fi
curl -fsS --location --max-redirs 5 --proto-redir '=https' --proto '=https' --max-time 300 --max-filesize 268435456 "$base/v$version/chariox-setup-$version-$platform" -o "$stage/chariox-setup"
curl -fsS --location --max-redirs 5 --proto-redir '=https' --proto '=https' --max-time 30 --max-filesize 128 "$base/v$version/chariox-setup-$version-$platform.sig" -o "$stage/signature.hex"
python3 - "$release_key" "$stage" "$platform" <<'PY'
import base64, hashlib, pathlib, sys
key, stage, platform = sys.argv[1], pathlib.Path(sys.argv[2]), sys.argv[3]
if len(key) != 64 or any(c not in '0123456789abcdef' for c in key): sys.exit('MP-07: invalid published release pin')
sig = (stage / 'signature.hex').read_text().strip()
if len(sig) != 128 or any(c not in '0123456789abcdef' for c in sig): sys.exit('MP-07: invalid Setup signature')
(stage / 'signature').write_bytes(bytes.fromhex(sig))
if '@SETUP_SIGNATURE_INPUT@' == 'setup.digest':
    with (stage / 'chariox-setup').open('rb') as binary:
        sha = hashlib.sha256()
        for block in iter(lambda: binary.read(1024 * 1024), b''):
            sha.update(block)
        digest = sha.hexdigest()
    prefix = 'chariox-setup-sha256:' if platform == 'darwin-arm64' else 'chariox-linux-setup-sha256:'
    (stage / 'setup.digest').write_bytes((prefix + digest).encode('ascii'))
spki = bytes.fromhex('302a300506032b6570032100' + key)
(stage / 'public.pem').write_text('-----BEGIN PUBLIC KEY-----\n' + base64.b64encode(spki).decode() + '\n-----END PUBLIC KEY-----\n')
PY
if ! "$openssl_bin" pkeyutl -verify -pubin -inkey "$stage/public.pem" -rawin -in "$stage/@SETUP_SIGNATURE_INPUT@" -sigfile "$stage/signature" >/dev/null 2>&1; then
  printf '%s\n' 'MP-07/MP-11: Setup signature refused' >&2; exit 1
fi
chmod 700 "$stage/chariox-setup"
"$stage/chariox-setup" "$@"
