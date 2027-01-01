import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { hardwareVideoDecode, policyLaunch, rootPolicyLaunch } from "./kernel-browser-linux.mjs";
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
