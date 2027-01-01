// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MD-2: Linux host policy. The renderer sandbox is never disabled.
import { spawnSync } from "node:child_process";
import { accessSync, constants, readdirSync, readFileSync, statSync } from "node:fs";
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
// Row 2899: map Linux DRM kernel drivers (from /sys/class/drm/renderD*/device/uevent) to the VA-API
// driver basenames libva actually loads, so mesa-va-drivers' unrelated *_drv_video.so files on ARM64
// SoCs (such as Qualcomm msm / msm_dpu) do not falsely enable VA-API video decode.
const DRM_TO_VA_DRIVERS = {
  i915: ["iHD", "i965"],
  xe: ["iHD"],
  amdgpu: ["radeonsi"],
  radeon: ["r600", "radeonsi"],
  nouveau: ["nouveau"],
  virtio_gpu: ["virtio_gpu"],
  "virtio-pci": ["virtio_gpu"],
  d3d12: ["d3d12"],
  "nvidia-drm": ["nvidia"],
};
function drmDriverForRenderNode(node, fs) {
  if (typeof fs.readFileSync !== "function") return null;
  try {
    const uevent = String(fs.readFileSync(`/sys/class/drm/${node}/device/uevent`, "utf8"));
    const match = uevent.match(/^DRIVER=(.+)$/m);
    return match ? match[1].trim() : null;
  } catch {
    return null;
  }
}
export function usableRenderNodes(fs = { accessSync, readdirSync }) {
  try {
    return fs.readdirSync("/dev/dri").filter(name => {
      if (!/^renderD\d+$/.test(name)) return false;
      try { fs.accessSync(`/dev/dri/${name}`, constants.R_OK | constants.W_OK); return true; } catch { return false; }
    }).sort();
  } catch {
    return [];
  }
}
export function hardwareVideoDecode(environment, fs = { accessSync, readdirSync, readFileSync }) {
  const usable = (directory, test) => { try { return fs.readdirSync(directory).some(test); } catch { return false; } };
  const renderNodes = usableRenderNodes(fs);
  if (renderNodes.length === 0) return false;
  const rawDrivers = typeof environment?.LIBVA_DRIVERS_PATH === "string"
    ? environment.LIBVA_DRIVERS_PATH.split(":").filter(Boolean)
    : [];
  const drivers = rawDrivers.length > 0 ? rawDrivers : VA_DRIVER_DIRECTORIES;
  const explicit = typeof environment?.LIBVA_DRIVER_NAME === "string" ? environment.LIBVA_DRIVER_NAME.trim() : "";
  if (explicit) {
    const wanted = `${explicit}_drv_video.so`;
    return drivers.some(directory => usable(directory, name => name === wanted));
  }
  const hasAnyVaDriver = () => drivers.some(directory => usable(directory, name => name.endsWith("_drv_video.so")));
  return renderNodes.some(node => {
    const drmDriver = drmDriverForRenderNode(node, fs);
    if (!drmDriver) return hasAnyVaDriver();
    const candidates = DRM_TO_VA_DRIVERS[drmDriver] ?? [drmDriver];
    const wanted = new Set(candidates.map(name => `${name}_drv_video.so`));
    return drivers.some(directory => usable(directory, name => wanted.has(name)));
  });
}
// Row 2894: strict allowlist of Linux V4L2 M2M hardware video decoders under
// /sys/class/video4linux/<node>/name so cameras and encoders never match.
const V4L2_VIDEO_DECODER_NAMES = new Set([
  "qcom-venus-decoder",
  "qcom-iris-decoder",
  "mtk-vcodec-dec",
  "rkvdec",
  "rk-vdec",
  "hantro-vpu-dec",
  "s5p-mfc-dec",
  "meson-vdec",
  "bcm2835-codec-decode",
  "rpi-hevc-dec",
  "amphion-vpu-decoder",
]);
const VIDEO_DECODE_FALLBACK_REASONS = new Set([
  "v4l2_start_failed",
  "v4l2_gpu_missing",
  "v4l2_crashed",
]);
export function v4l2VideoDecoderNodes(fs = { accessSync, readdirSync, readFileSync }) {
  if (typeof fs?.readFileSync !== "function") return [];
  let entries = [];
  try { entries = fs.readdirSync("/sys/class/video4linux"); } catch { return []; }
  const nodes = entries
    .filter(name => /^video\d+$/.test(name))
    .sort((a, b) => Number(a.slice(5)) - Number(b.slice(5)));
  const decoders = [];
  for (const name of nodes) {
    let driverName;
    try { driverName = String(fs.readFileSync(`/sys/class/video4linux/${name}/name`, "utf8")).trim().toLowerCase(); } catch { continue; }
    if (!V4L2_VIDEO_DECODER_NAMES.has(driverName)) continue;
    const devicePath = `/dev/${name}`;
    try { fs.accessSync(devicePath, constants.R_OK | constants.W_OK); } catch { continue; }
    decoders.push(devicePath);
  }
  return decoders;
}
export function v4l2VideoDecode(fs = { accessSync, readdirSync, readFileSync }) {
  return usableRenderNodes(fs).length > 0 && v4l2VideoDecoderNodes(fs).length > 0;
}
export function chipVideoDeviceGroups(primaryGid, fs = { accessSync, readdirSync, readFileSync, statSync }) {
  if (typeof fs?.statSync !== "function") return [];
  const decoders = v4l2VideoDecoderNodes(fs);
  if (!decoders.length) return [];
  const renders = usableRenderNodes(fs).map(name => `/dev/dri/${name}`);
  if (!renders.length) return [];
  const gids = new Set();
  for (const device of [...renders, ...decoders]) {
    let info;
    try { info = fs.statSync(device); } catch { continue; }
    if (typeof info?.isCharacterDevice === "function" && !info.isCharacterDevice()) continue;
    const gid = info?.gid;
    if (Number.isSafeInteger(gid) && gid > 0 && gid !== primaryGid) gids.add(gid);
  }
  return [...gids].sort((a, b) => a - b);
}
export function videoDecodeLogLine(kind, reason) {
  if (kind === "v4l2") return "CHARIOX-LOG browser_video_decode v4l2";
  if (kind !== "software" || !VIDEO_DECODE_FALLBACK_REASONS.has(reason)) {
    throw new Error("MP-11: unknown video decode reason");
  }
  return `CHARIOX-LOG browser_video_decode software reason=${reason}`;
}
export function videoDecodeArguments(environment, fs, { chipScreen = false, allowV4l2 = true } = {}) {
  if (hardwareVideoDecode(environment, fs)) return ["--enable-features=AcceleratedVideoDecodeLinuxGL"];
  if (chipScreen && allowV4l2 && v4l2VideoDecode(fs)) {
    return ["--enable-features=AcceleratedVideoDecodeLinuxGL,PreferV4L2VideoAcceleration"];
  }
  return [];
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
  '  if [ -L "$e" ]; then ln -s "$(readlink "$e")" "$2${e#"$1"}"; continue; fi',
  '  [ -d "$e" ] || continue; [ "$e" = "$storage" ] && continue; [ "$e" = "$new" ] && continue',
  '  mkdir "$2${e#"$1"}"',
  '  case $storage in "$e"/*) copy "$e" "$2${e#"$1"}";; *) /usr/bin/mount --rbind "$e" "$2${e#"$1"}";; esac',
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
export function rootPolicyLaunch(layer, temporary, binary, args, user, workspace, launcher = namespaceLauncher(), storage, fs = { accessSync, readdirSync, readFileSync, statSync }, { allowChipDeviceGroups = false } = {}) {
  requireStorageRoot(storage);
  requireMountPath(layer, "policy layer", { forbidOverlayDelimiters: true });
  requireMountPath(temporary, "temporary");
  requireMountPath(workspace, "workspace");
  requireBinaryPath(binary);
  if (![user?.uid,user?.gid].every(n=>Number.isSafeInteger(n)&&n>0)) throw new Error('MP-11: invalid browser user');
  const deviceGroups = allowChipDeviceGroups ? chipVideoDeviceGroups(user.gid, fs) : [];
  const groupFlag = deviceGroups.length > 0 ? `--groups=${deviceGroups.join(",")}` : "--clear-groups";
  const rootScript = script
    .replace('storage=$6; shift 6', 'storage=$6; workspace=$7; shift 7')
    .replaceAll('$temporary/.root', '$workspace/.root')
    .replace('exec "$launcher" --user --map-user="$uid" --map-group="$gid" -- "$@"',
      `exec /usr/bin/setpriv --reuid="$uid" --regid="$gid" ${groupFlag} --inh-caps=-all --ambient-caps=-all -- "$@"`);
  return {command:launcher,args:['--mount','--propagation','private','--','/bin/sh','-c',rootScript,'chariox-browser','unused',layer,temporary,String(user.uid),String(user.gid),storage,workspace,binary,...args]};
}
