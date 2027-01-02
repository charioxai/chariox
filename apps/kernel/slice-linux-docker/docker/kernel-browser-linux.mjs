// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MD-2: Linux host policy. The renderer sandbox is never disabled.
import { spawnSync } from "node:child_process";
import { accessSync, constants, readdirSync, statSync } from "node:fs";
import { browserConfinementFailure, browserUserFailure } from "./linux-browser-user.mjs";
import { browserUserMessages } from "./kernel-browser-error-label.mjs";
// install-root.sh installs the pinned Chromium (deploy/local-linux/kernel-browser-chromium.lock.json)
// read-only under /usr/lib/chariox; the kernel prefers it over a system browser.
export const pinnedChromium = "/usr/lib/chariox/browser/chromium/155.0.8059.79/chrome-linux64/chrome";
function rootOwned(file, stat) {
  try { const entry = stat(file); return entry.isFile() && entry.uid === 0 && (entry.mode & 0o022) === 0; } catch { return false; }
}
export function candidates(_environment, stat = statSync) {
  return [...(rootOwned(pinnedChromium, stat) ? [pinnedChromium] : []), "/usr/bin/chromium", "/usr/bin/chromium-browser", "/usr/bin/google-chrome"];
}
// MP-08/MP-10: Linux Chrome decodes video in hardware only through VA-API and keeps it off by default. A host with a
// render node this user can open and a VA-API driver gets it (github.com's HEVC-only hero has no software decoder);
// without one, the launch is unchanged and pages show what Chrome shows there.
const VA_DRIVER_DIRECTORIES = ["/usr/lib/x86_64-linux-gnu/dri", "/usr/lib/aarch64-linux-gnu/dri", "/usr/lib64/dri", "/usr/lib/dri"];
export function hardwareVideoDecode(environment, fs = { accessSync, readdirSync }) {
  const usable = (directory, test) => { try { return fs.readdirSync(directory).some(test); } catch { return false; } };
  const renderNode = usable("/dev/dri", name => { if (!/^renderD\d+$/.test(name)) return false; try { fs.accessSync(`/dev/dri/${name}`, constants.R_OK | constants.W_OK); return true; } catch { return false; } });
  const rawDrivers = typeof environment?.LIBVA_DRIVERS_PATH === "string"
    ? environment.LIBVA_DRIVERS_PATH.split(":").filter(Boolean)
    : [];
  const drivers = rawDrivers.length > 0 ? rawDrivers : VA_DRIVER_DIRECTORIES;
  return renderNode && drivers.some(directory => usable(directory, name => name.endsWith("_drv_video.so")));
}
export function videoDecodeArguments(environment, fs) {
  return hardwareVideoDecode(environment, fs) ? ["--enable-features=AcceleratedVideoDecodeLinuxGL"] : [];
}
export function disableFeatures() { return []; }
export const headless = environment => environment.CHARIOX_KERNEL_BROWSER_HEADLESS === "1";
export function launchEnvironment(environment, uid = process.getuid?.()) {
  return environment;
}
// MP-11: Chromium reads managed policies only from its compiled /etc path. Run it
// in a private user+mount namespace whose /etc is a read-only overlay of the
// kernel's policy layer over the real /etc, then map back to the caller's own
// uid/gid (Chromium refuses root) and keep Chromium's namespace sandbox. Each
// step execs, so the spawned PID stays the browser's PID. The kernel's private
// temporary directory becomes /tmp there: a short singleton socket path that the
// namespace can open (it cannot open the kernel's /proc/<pid>/fd).
// Build a fresh root excluding the kernel-owned WASM data directory. App data
// must remain private even when the browser and kernel use the same Unix uid.
const script = [
  'set -e; launcher=$1; layer=$2; temporary=$3; uid=$4; gid=$5; storage=$6; shift 6',
  // The folders made here stand for the machine's own; the browser user must pass them whatever umask the kernel has.
  'mask=$(umask); umask 022',
  'pivot=/usr/sbin/pivot_root; [ -x "$pivot" ] || pivot=/usr/bin/pivot_root; new=$temporary/.root; mkdir "$new"; /usr/bin/mount -t tmpfs tmpfs "$new"; /usr/bin/mount --make-unbindable "$new"',
  'copy() { for e in "$1"/* "$1"/.[!.]*; do',
  '  if [ -L "$e" ]; then if ! t=$(readlink "$e"); then [ ! -L "$e" ] && continue; exit 1; fi; ln -s "$t" "$2${e#"$1"}"; continue; fi',
  '  [ -d "$e" ] || continue; [ "$e" = "$storage" ] && continue; [ "$e" = "$new" ] && continue',
  '  mkdir "$2${e#"$1"}"',
  '  case $storage in "$e"/*) copy "$e" "$2${e#"$1"}";; *) if ! err=$(/usr/bin/mount --rbind "$e" "$2${e#"$1"}" 2>&1); then if [ -L "$e" ] || [ ! -d "$e" ]; then rmdir "$2${e#"$1"}"; continue; fi; printf "%s\\n" "$err" >&2; exit 1; fi;; esac',
  'done; }',
  'copy "" "$new"; mkdir "$new/.old"; "$pivot" "$new" "$new/.old"; cd /; /usr/bin/umount -l /.old; rmdir /.old; rmdir "$temporary/.root" || :; umask "$mask"',
  '/usr/bin/mount -t overlay overlay -o "lowerdir=$layer:/etc" /etc; /usr/bin/mount --rbind "$temporary" /tmp; export TMPDIR=/tmp; exec "$launcher" --user --map-user="$uid" --map-group="$gid" -- "$@"',
].join("\n");
function requireStorageRoot(storage) {
  if (typeof storage !== "string" || !storage.startsWith("/") || storage === "/" || storage.includes("\0") || storage.split("/").some(part => part === "." || part === "..")) throw new Error("MP-11: missing or invalid WASM App storage root");
}
function requireMountPath(value, label, { forbidOverlayDelimiters = false } = {}) {
  if (
    typeof value !== "string"
    || !value.startsWith("/")
    || value.includes("\0")
    || value.split("/").some(part => part === "." || part === "..")
    || (forbidOverlayDelimiters && (value.includes(":") || value.includes(",")))
  ) {
    throw new Error(`MP-11: invalid browser ${label} path`);
  }
}
function requireBinaryPath(binary) {
  if (typeof binary !== "string" || !binary.trim() || binary.includes("\0")) {
    throw new Error("MP-11: invalid browser binary path");
  }
}
// Ubuntu >= 23.10 restricts unprivileged user namespaces through AppArmor unless a
// profile allows them (Chrome's own package installs one for its binary only).
// install-root.sh installs this root-owned copy of util-linux unshare; its AppArmor
// profile (chariox-browser-unshare) is the only userns exception the lockdown needs.
export const browserLauncher = "/usr/lib/chariox/browser/chariox-browser-unshare";
export function namespaceLauncher(stat = statSync) {
  return rootOwned(browserLauncher, stat) ? browserLauncher : "/usr/bin/unshare";
}
export function policyNamespaceAvailable(run = spawnSync, launcher = namespaceLauncher()) {
  const probe = run(launcher, ["--user", "--map-root-user", "--mount", "--", "/bin/true"], { stdio: "ignore", timeout: 5000 });
  return probe.status === 0;
}
// Row 2089 / 2153: an ordinary user's Chariox asks before anything starts. The desktop goes through the same launcher and would only end without a reason.
export function requireUserPolicyNamespace(run = spawnSync, launcher = namespaceLauncher(), confinement = browserConfinementFailure) {
  const probe = run(launcher, ["--user", "--map-root-user", "--mount", "--", "/bin/true"], { stdio: ["ignore", "ignore", "pipe"], encoding: "utf8", maxBuffer: 8192, timeout: 5000 });
  if (probe.status === 0) return;
  if (probe.error?.code === "ENOENT") throw browserUserFailure("launcher");
  const nested = confinement();
  if (nested.message === browserUserMessages.nested) throw nested;
  const stderr = probe.stderr ?? "";
  // "No space left on device" is the kernel's answer when user.max_user_namespaces is 0 (no user namespaces permitted at all).
  if (/no space left on device/i.test(stderr)) throw browserUserFailure("userNamespacesDisabled");
  throw browserUserFailure(/operation not permitted|permission denied/i.test(stderr) ? "ordinary" : "probe");
}
// The launch script needs it; without it the browser would end before it starts, with no reason given.
export function requirePivotRoot(access = accessSync) {
  for (const file of ["/usr/sbin/pivot_root", "/usr/bin/pivot_root"]) try { access(file, constants.X_OK); return; } catch { /* the other place */ }
  throw browserUserFailure("pivot");
}
export function policyLaunch(layer, temporary, binary, args, uid = process.getuid(), gid = process.getgid(), launcher = namespaceLauncher(), storage) {
  requireStorageRoot(storage);
  requireMountPath(layer, "policy layer", { forbidOverlayDelimiters: true });
  requireMountPath(temporary, "temporary");
  requireBinaryPath(binary);
  if (!Number.isSafeInteger(uid) || uid <= 0 || !Number.isSafeInteger(gid) || gid < 0) throw new Error("MP-11: invalid browser user");
  return { command: launcher, args: ["--user", "--map-root-user", "--mount", "--", "/bin/sh", "-c", script, "chariox-browser", launcher, layer, temporary, String(uid), String(gid), storage, binary, "--disable-setuid-sandbox", ...args] };
}

// Root owns the policy mount, then irrevocably drops to the browser account.
// Chromium creates its normal renderer sandbox; no sandbox-disabling switch.
export function requireRootPolicyNamespace(user, run = spawnSync, launcher = namespaceLauncher()) {
  const target = user.command('/bin/true',[]);
  const probe=run(launcher,['--mount','--propagation','private','--',target.binary,...target.args],{stdio:['ignore','ignore','pipe'],encoding:'utf8',maxBuffer:8192,timeout:5000});
  if(probe.error?.code==='ENOENT')throw browserUserFailure('launcher');
  if(probe.status===0)return;
  if(/operation not permitted|permission denied/i.test(probe.stderr??''))throw browserConfinementFailure('namespaceCapability');
  throw browserUserFailure('probe');
}
export function rootPolicyLaunch(layer, temporary, binary, args, user, workspace, launcher = namespaceLauncher(), storage) {
  requireStorageRoot(storage);
  requireMountPath(layer, "policy layer", { forbidOverlayDelimiters: true });
  requireMountPath(temporary, "temporary");
  requireMountPath(workspace, "workspace");
  requireBinaryPath(binary);
  if (![user?.uid,user?.gid].every(n=>Number.isSafeInteger(n)&&n>0)) throw new Error('MP-11: invalid browser user');
  const rootScript = script
    .replace('storage=$6; shift 6', 'storage=$6; workspace=$7; shift 7')
    .replaceAll('$temporary/.root', '$workspace/.root')
    .replace('exec "$launcher" --user --map-user="$uid" --map-group="$gid" -- "$@"',
      'exec /usr/bin/setpriv --reuid="$uid" --regid="$gid" --clear-groups --inh-caps=-all --ambient-caps=-all -- "$@"');
  return {command:launcher,args:['--mount','--propagation','private','--','/bin/sh','-c',rootScript,'chariox-browser','unused',layer,temporary,String(user.uid),String(user.gid),storage,workspace,binary,...args]};
}
