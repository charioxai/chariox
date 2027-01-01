import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import {
  chipVideoDeviceGroups,
  hardwareVideoDecode,
  policyLaunch,
  rootPolicyLaunch,
  v4l2VideoDecode,
  v4l2VideoDecoderNodes,
  videoDecodeArguments,
  videoDecodeLogLine,
} from "./kernel-browser-linux.mjs";
import { candidates, pruneOrphanedCodeSignClones } from "./kernel-browser-macos.mjs";

test("kernel-browser-linux rejects overlay delimiter injection in policy layer and ignores empty LIBVA_DRIVERS_PATH entries", () => {
  assert.throws(
    () => policyLaunch("/tmp/layer:evil", "/tmp/t", "/usr/bin/chrome", [], 1000, 1000, "/usr/bin/unshare", "/var/storage"),
    /invalid browser policy layer path/,
  );
  assert.throws(
    () => policyLaunch("/tmp/layer,upperdir=/etc", "/tmp/t", "/usr/bin/chrome", [], 1000, 1000, "/usr/bin/unshare", "/var/storage"),
    /invalid browser policy layer path/,
  );
  assert.throws(
    () => rootPolicyLaunch("/tmp/layer", "/tmp/t", "/usr/bin/chrome", [], { uid: 1000, gid: 1000 }, "/tmp/../escape", "/usr/bin/unshare", "/var/storage"),
    /invalid browser workspace path/,
  );
  assert.throws(
    () => policyLaunch("/tmp/layer", "/tmp/t", "/usr/bin/chrome\0", [], 1000, 1000, "/usr/bin/unshare", "/var/storage"),
    /invalid browser binary path/,
  );

  const readDirs = [];
  const ok = hardwareVideoDecode(
    { LIBVA_DRIVERS_PATH: ":/custom/dri:" },
    {
      readdirSync(dir) {
        readDirs.push(dir);
        if (dir === "/dev/dri") return ["renderD128"];
        if (dir === "/custom/dri") return ["iHD_drv_video.so"];
        return [];
      },
      accessSync() {},
    },
  );
  assert.equal(ok, true);
  assert.equal(readDirs.includes(""), false);
});

test("kernel-browser-macos guards NaN minAgeMs, Infinity deadlineMs, and traversal translocationDir", async () => {
  assert.equal(candidates(undefined).length, 3);

  const root = mkdtempSync(path.join(tmpdir(), "brfid-macos-clones-"));
  try {
    const bundleDir = path.join(root, "com.google.Chrome.code_sign_clone");
    const freshClone = path.join(bundleDir, "code_sign_clone.abc123");
    mkdirSync(freshClone, { recursive: true });
    let removedCount = 0;
    const res = await pruneOrphanedCodeSignClones({
      platform: "darwin",
      translocationDir: root,
      minAgeMs: Number.NaN,
      deadlineMs: Number.POSITIVE_INFINITY,
      runCommand: async () => ({ stdout: "100 00:01 Mon Dec 21 16:00:00 2026 /bin/sh\n" }),
      removeEntry: async () => { removedCount += 1; },
    });
    assert.equal(res.timedOut, false);
    assert.equal(res.removed, 0);
    assert.equal(res.kept, 1);
    assert.equal(removedCount, 0);

    const traversal = await pruneOrphanedCodeSignClones({
      platform: "darwin",
      translocationDir: `${root}/../escape`,
      runCommand: async () => ({ stdout: "" }),
      removeEntry: async () => { throw new Error("must not remove"); },
    });
    assert.deepEqual(traversal, { removed: 0, kept: 0, timedOut: false });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("row 2899: hardwareVideoDecode matches DRM render-node driver and rejects unrelated mesa-va-drivers on Qualcomm msm", () => {
  const makeFs = (driver, files) => ({
    readdirSync(dir) {
      if (dir === "/dev/dri") return ["renderD128"];
      if (dir === "/usr/lib/aarch64-linux-gnu/dri") return files;
      return [];
    },
    accessSync() {},
    readFileSync(file) {
      if (file === "/sys/class/drm/renderD128/device/uevent") return `DRIVER=${driver}\n`;
      const err = new Error("ENOENT"); err.code = "ENOENT"; throw err;
    },
  });
  const unrelatedMesa = ["radeonsi_drv_video.so", "nouveau_drv_video.so", "r600_drv_video.so", "virtio_gpu_drv_video.so"];
  assert.equal(hardwareVideoDecode({}, makeFs("msm", unrelatedMesa)), false, "Qualcomm msm must not match radeonsi/nouveau/virtio VA-API drivers");
  assert.equal(hardwareVideoDecode({}, makeFs("msm_dpu", unrelatedMesa)), false, "Qualcomm msm_dpu must not match unrelated VA-API drivers");
  assert.equal(hardwareVideoDecode({}, makeFs("amdgpu", unrelatedMesa)), true, "amdgpu matches radeonsi_drv_video.so");
  assert.equal(hardwareVideoDecode({}, makeFs("virtio_gpu", unrelatedMesa)), true, "virtio_gpu matches virtio_gpu_drv_video.so");
  assert.equal(hardwareVideoDecode({ LIBVA_DRIVER_NAME: "radeonsi" }, makeFs("msm", unrelatedMesa)), true, "explicit LIBVA_DRIVER_NAME is honored when its .so exists");
  assert.equal(hardwareVideoDecode({ LIBVA_DRIVER_NAME: "missing" }, makeFs("amdgpu", unrelatedMesa)), false, "explicit LIBVA_DRIVER_NAME fails when its .so is absent");
});

test("row 2894: v4l2VideoDecoderNodes detects allowlisted V4L2 M2M decoders and rejects cameras and encoders", () => {
  const names = {
    "/sys/class/video4linux/video0/name": "uvcvideo\n",
    "/sys/class/video4linux/video1/name": "qcom-camss\n",
    "/sys/class/video4linux/video32/name": "qcom-venus-decoder\n",
    "/sys/class/video4linux/video33/name": "qcom-venus-encoder\n",
  };
  const makeFs = (denied = []) => ({
    readdirSync(dir) {
      if (dir === "/dev/dri") return ["card0", "renderD128"];
      if (dir === "/sys/class/video4linux") return ["video0", "video1", "video32", "video33"];
      return [];
    },
    accessSync(file) {
      if (denied.includes(file)) throw Object.assign(new Error("EACCES"), { code: "EACCES" });
    },
    readFileSync(file) {
      if (file in names) return names[file];
      if (file === "/sys/class/drm/renderD128/device/uevent") return "DRIVER=msm\n";
      throw Object.assign(new Error("ENOENT"), { code: "ENOENT" });
    },
  });
  assert.deepEqual(v4l2VideoDecoderNodes(makeFs()), ["/dev/video32"]);
  assert.equal(v4l2VideoDecode(makeFs()), true);
  assert.equal(v4l2VideoDecode(makeFs(["/dev/video32"])), false, "inaccessible decoder node must not enable V4L2");
  assert.equal(v4l2VideoDecode(makeFs(["/dev/dri/renderD128"])), false, "inaccessible render node must not enable V4L2");

  // Software/desktop screen (chipScreen=false) never emits V4L2 flags.
  assert.deepEqual(videoDecodeArguments({}, makeFs()), []);
  assert.deepEqual(videoDecodeArguments({}, makeFs(), { chipScreen: false }), []);
  // Verified chip screen with allowV4l2=true emits V4L2 flags.
  assert.deepEqual(
    videoDecodeArguments({}, makeFs(), { chipScreen: true }),
    ["--enable-features=AcceleratedVideoDecodeLinuxGL,PreferV4L2VideoAcceleration"],
  );
  // Automatic fallback (allowV4l2=false) drops V4L2 flags.
  assert.deepEqual(videoDecodeArguments({}, makeFs(), { chipScreen: true, allowV4l2: false }), []);
});

test("row 2894: chipVideoDeviceGroups preserves positive non-root device groups and keeps non-decoder hosts on --clear-groups", () => {
  const makeFs = ({ withDecoder = true, renderGid = 109, videoGid = 44, isChar = true } = {}) => ({
    readdirSync(dir) {
      if (dir === "/dev/dri") return ["renderD128"];
      if (dir === "/sys/class/video4linux") return withDecoder ? ["video32"] : ["video0"];
      return [];
    },
    accessSync() {},
    readFileSync(file) {
      if (file === "/sys/class/video4linux/video32/name") return "qcom-venus-decoder\n";
      if (file === "/sys/class/video4linux/video0/name") return "uvcvideo\n";
      throw Object.assign(new Error("ENOENT"), { code: "ENOENT" });
    },
    statSync(file) {
      const gid = file.startsWith("/dev/dri/") ? renderGid : videoGid;
      return { gid, isCharacterDevice: () => isChar };
    },
  });
  assert.deepEqual(chipVideoDeviceGroups(1000, makeFs()), [44, 109]);
  assert.deepEqual(chipVideoDeviceGroups(44, makeFs()), [109], "primary gid is excluded");
  assert.deepEqual(chipVideoDeviceGroups(1000, makeFs({ renderGid: 0, videoGid: 44 })), [44], "root gid 0 is never kept");
  assert.deepEqual(chipVideoDeviceGroups(1000, makeFs({ isChar: false })), [], "non-character devices are ignored");
  assert.deepEqual(chipVideoDeviceGroups(1000, makeFs({ withDecoder: false })), [], "computers without V4L2 decoder stay empty");

  const defaultOnDecoderHost = rootPolicyLaunch("/tmp/layer", "/tmp/t", "/usr/bin/chrome", [], { uid: 1000, gid: 1000 }, "/tmp/w", "/usr/bin/unshare", "/var/storage", makeFs());
  assert.ok(defaultOnDecoderHost.args.some(a => a.includes("--clear-groups")), "rootPolicyLaunch keeps --clear-groups when V4L2 is not active even if host has decoder");
  const fallbackOnDecoderHost = rootPolicyLaunch("/tmp/layer", "/tmp/t", "/usr/bin/chrome", [], { uid: 1000, gid: 1000 }, "/tmp/w", "/usr/bin/unshare", "/var/storage", makeFs(), { allowChipDeviceGroups: false });
  assert.ok(fallbackOnDecoderHost.args.some(a => a.includes("--clear-groups")), "rootPolicyLaunch keeps --clear-groups after V4L2 fallback");
  const withChip = rootPolicyLaunch("/tmp/layer", "/tmp/t", "/usr/bin/chrome", [], { uid: 1000, gid: 1000 }, "/tmp/w", "/usr/bin/unshare", "/var/storage", makeFs(), { allowChipDeviceGroups: true });
  assert.ok(withChip.args.some(a => a.includes("--groups=44,109")), "rootPolicyLaunch keeps render+video groups only when V4L2 is requested");
  const desktopHost = rootPolicyLaunch("/tmp/layer", "/tmp/t", "/usr/bin/chrome", [], { uid: 1000, gid: 1000 }, "/tmp/w", "/usr/bin/unshare", "/var/storage", makeFs({ withDecoder: false }), { allowChipDeviceGroups: true });
  assert.ok(desktopHost.args.some(a => a.includes("--clear-groups")), "computers without V4L2 decoder stay on --clear-groups");
});

test("row 2894: videoDecodeLogLine emits only fixed public reasons", () => {
  assert.equal(videoDecodeLogLine("v4l2"), "CHARIOX-LOG browser_video_decode v4l2");
  assert.equal(videoDecodeLogLine("software", "v4l2_start_failed"), "CHARIOX-LOG browser_video_decode software reason=v4l2_start_failed");
  assert.equal(videoDecodeLogLine("software", "v4l2_gpu_missing"), "CHARIOX-LOG browser_video_decode software reason=v4l2_gpu_missing");
  assert.equal(videoDecodeLogLine("software", "v4l2_crashed"), "CHARIOX-LOG browser_video_decode software reason=v4l2_crashed");
  assert.throws(() => videoDecodeLogLine("software", "/dev/video32"), /unknown video decode reason/);
});
