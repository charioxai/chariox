#!/usr/bin/env bash
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Installs a Chariox Linux release bundle: the one root step, after checking the bundle.
#
#   sudo ./install.sh --user NAME --release-key HEX [--dry-run]
#   ./install.sh --check --release-key HEX
#
# --release-key is the release's Ed25519 public key as published by Chariox (64
# hexadecimal characters), never read from this directory.
#
# 1. Verify the release signature, every declared file and absence of additions.
# 2. Install browser dependencies and ordinary-user setup with install-root.sh.
# 3. Installs the slice build context the kernel provisions slices from into
#    /usr/lib/chariox/slice-build-context, and chariox (the CLI/TUI) and
#    chariox-app-package into /usr/local/bin.
# 4. Prints the ordinary user's step, deploy/local-linux/install-user.sh, which
#    installs and starts the kernel as that user's systemd --user unit.
#
# Requires bash, python3, openssl, diffutils and coreutils. To remove Chariox, see
# deploy/local-linux/install-user.sh uninstall and install-root.sh uninstall, then
# remove /usr/lib/chariox/slice-build-context and the two /usr/local/bin commands.
set -euo pipefail
umask 022

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
say() { printf '[chariox-install] %s\n' "$*"; }
die() { printf '[chariox-install] error: %s\n' "$*" >&2; exit 1; }
usage() { echo "usage: sudo ./install.sh --user NAME --release-key HEX [--dry-run] | ./install.sh --check --release-key HEX"; }

users=() key= check=0 dry_run=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --user) users+=("${2:?--user needs a name}"); shift 2 ;;
    --release-key) key=${2:?--release-key needs a key}; shift 2 ;;
    --check) check=1; shift ;;
    --dry-run) dry_run=(--dry-run); shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done
[[ "$key" =~ ^[0-9a-f]{64}$ ]] || { usage >&2; die "--release-key must be 64 lowercase hexadecimal characters"; }
(( check )) || [[ ${#users[@]} -gt 0 ]] || { usage >&2; exit 2; }
(( check )) || [[ "$(id -u)" == 0 ]] || die "run this as root (sudo), or use --check"

# check DIR: verifies DIR against the signed manifest; prints "KEY DIGEST VERSION".
check_bundle() {
  python3 - "$1" "$key" <<'PY'
import base64, hashlib, json, os, subprocess, sys, tempfile
root, key = sys.argv[1], bytes.fromhex(sys.argv[2])
def fail(message): sys.exit(f"[chariox-install] error: {message}")
def verify(key, message, signature, what):
    if len(signature) != 128 or any(c not in "0123456789abcdef" for c in signature):
        fail(f"{what} must be 128 lowercase hexadecimal characters")
    spki = bytes.fromhex("302a300506032b6570032100") + key
    pem = "-----BEGIN PUBLIC KEY-----\n" + base64.b64encode(spki).decode() + "\n-----END PUBLIC KEY-----\n"
    with tempfile.TemporaryDirectory() as scratch:
        paths = {name: os.path.join(scratch, name) for name in ("key.pem", "signature", "message")}
        for name, data in (("key.pem", pem.encode()), ("signature", bytes.fromhex(signature)), ("message", message)):
            open(paths[name], "wb").write(data)
        verified = subprocess.run(["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", paths["key.pem"], "-rawin",
                                   "-in", paths["message"], "-sigfile", paths["signature"]], capture_output=True)
    return verified.returncode == 0
manifest_bytes = open(os.path.join(root, "manifest.json"), "rb").read()
signature = open(os.path.join(root, "manifest.sig"), "rb").read().decode("ascii", "replace")
if not verify(key, manifest_bytes, signature, "manifest.sig"):
    fail("manifest.sig does not verify with the release key: this bundle is not that release")
manifest = json.loads(manifest_bytes)
if manifest.get("schema") != "chariox.release-bundle.v1" or manifest.get("platform") not in ("linux-x64", "linux-arm64"):
    fail("this is not a Chariox Linux release bundle")
listed = {entry["path"]: entry for entry in manifest["files"]}
for directory, subdirectories, names in os.walk(root):
    for name in subdirectories + names:
        path = os.path.join(directory, name)
        if os.path.islink(path) or not (os.path.isdir(path) or os.path.isfile(path)):
            fail(f"{os.path.relpath(path, root)} is a link or special file")
    for name in names:
        relative = os.path.relpath(os.path.join(directory, name), root)
        if relative in ("manifest.json", "manifest.sig"):
            continue
        entry = listed.pop(relative, None)
        if entry is None:
            fail(f"{relative} is not in the signed manifest")
        data = open(os.path.join(root, relative), "rb").read()
        if len(data) != entry["size"] or hashlib.sha256(data).hexdigest() != entry["sha256"]:
            fail(f"{relative} does not match the signed manifest")
if listed:
    fail("the bundle is missing " + ", ".join(sorted(listed)))
print(manifest["version"], manifest["platform"])
PY
}

if (( check )); then
  read -r version _platform < <(check_bundle "$here") || exit 1
  say "bundle $here is Chariox $version, signed by the release key"
  exit 0
fi

stage=$(mktemp -d /var/tmp/chariox-install.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
chmod 0700 "$stage"
# Check and install from a root-owned copy, so the source directory cannot change underneath.
cp -R -- "$here/." "$stage/"
chown -R 0:0 "$stage"
chmod -R go-w "$stage"
read -r version platform < <(check_bundle "$stage") || exit 1
host_arch=$(uname -m)
case "$host_arch:$platform" in
  x86_64:linux-x64|aarch64:linux-arm64) ;;
  *) die "bundle platform $platform does not match host architecture $host_arch" ;;
esac
say "bundle is Chariox $version, signed by the release key"

args=(install)
for user in "${users[@]}"; do args+=(--user "$user"); done
"$stage/deploy/local-linux/install-root.sh" "${args[@]}" "${dry_run[@]}"

# A release kernel looks for its slice provisioner in the context beside its bin/, then
# in this system-wide one (apps/kernel/base/src/slice/local_docker.rs). install-user.sh
# copies the kernel to ~/.local/bin, so the installed kernel uses this copy.
context=/usr/lib/chariox/slice-build-context
if [[ ${#dry_run[@]} -gt 0 ]]; then
  say "would install $context"
elif [[ -d "$context" && ! -L "$context" ]] && diff -rq -- "$stage/share/chariox/slice-build-context" "$context" > /dev/null 2>&1; then
  say "unchanged $context"
else
  say "install $context"
  install -d -m 0755 -o 0 -g 0 /usr/lib/chariox
  rm -rf -- "$context.chariox-new" "$context.chariox-old"
  cp -R -- "$stage/share/chariox/slice-build-context" "$context.chariox-new"
  if [[ -e "$context" || -L "$context" ]]; then mv -- "$context" "$context.chariox-old"; fi
  mv -- "$context.chariox-new" "$context"
  rm -rf -- "$context.chariox-old"
fi

if [[ -d "$stage/share/chariox/agent-trigger-gateway" ]]; then
  gateway_dir=/usr/local/share/chariox/agent-trigger-gateway
  if [[ ${#dry_run[@]} -gt 0 ]]; then
    say "would install $gateway_dir"
  elif [[ -d "$gateway_dir" && ! -L "$gateway_dir" ]] && diff -rq -- "$stage/share/chariox/agent-trigger-gateway" "$gateway_dir" > /dev/null 2>&1; then
    say "unchanged $gateway_dir"
  else
    say "install $gateway_dir"
    install -d -m 0755 -o 0 -g 0 /usr/local/share/chariox
    rm -rf -- "$gateway_dir.chariox-new" "$gateway_dir.chariox-old"
    cp -R -- "$stage/share/chariox/agent-trigger-gateway" "$gateway_dir.chariox-new"
    if [[ -e "$gateway_dir" || -L "$gateway_dir" ]]; then mv -- "$gateway_dir" "$gateway_dir.chariox-old"; fi
    mv -- "$gateway_dir.chariox-new" "$gateway_dir"
    rm -rf -- "$gateway_dir.chariox-old"
  fi
fi

if [[ -d "$stage/share/chariox/apps" ]]; then
  builtin_apps=/usr/local/share/chariox/apps
  if [[ ${#dry_run[@]} -gt 0 ]]; then
    say "would install $builtin_apps"
  elif [[ -d "$builtin_apps" && ! -L "$builtin_apps" ]] && diff -rq -- "$stage/share/chariox/apps" "$builtin_apps" > /dev/null 2>&1; then
    say "unchanged $builtin_apps"
  else
    say "install $builtin_apps"
    install -d -m 0755 -o 0 -g 0 /usr/local/share/chariox
    rm -rf -- "$builtin_apps.chariox-new" "$builtin_apps.chariox-old"
    cp -R -- "$stage/share/chariox/apps" "$builtin_apps.chariox-new"
    if [[ -e "$builtin_apps" || -L "$builtin_apps" ]]; then mv -- "$builtin_apps" "$builtin_apps.chariox-old"; fi
    mv -- "$builtin_apps.chariox-new" "$builtin_apps"
    rm -rf -- "$builtin_apps.chariox-old"
  fi
fi

for name in chariox chariox-app-package; do
  if [[ ${#dry_run[@]} -gt 0 ]]; then
    say "would install /usr/local/bin/$name"
  elif cmp -s -- "$stage/bin/$name" "/usr/local/bin/$name"; then
    say "unchanged /usr/local/bin/$name"
  else
    say "install /usr/local/bin/$name"
    install -D -m 0755 -o 0 -g 0 -- "$stage/bin/$name" "/usr/local/bin/$name.chariox-new"
    mv -f -- "/usr/local/bin/$name.chariox-new" "/usr/local/bin/$name"
  fi
done

for user in "${users[@]}"; do
  say "next, as $user (no root): $here/deploy/local-linux/install-user.sh install --kernel $here/bin/chariox-kernel"
done
