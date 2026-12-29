// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import { chmod, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { applyCanonicalDisplay, managedCanonicalDisplay } from "./browser-controller-display.mjs";

test("generic local CDP and headless controllers do not require Linux display tooling", () => {
  assert.equal(managedCanonicalDisplay({}), undefined);
  assert.equal(managedCanonicalDisplay({ CHARIOX_SLICE_DISPLAY_MODE: "headless", CHARIOX_SLICE_DISPLAY_SERVER: "Xorg" }), undefined);
  assert.equal(managedCanonicalDisplay({ CHARIOX_SLICE_DISPLAY_MODE: "headed" }), undefined);
});

test("the managed headed Xorg worker enables physical verification", () => {
  assert.equal(typeof managedCanonicalDisplay({ CHARIOX_SLICE_DISPLAY_MODE: "headed", CHARIOX_SLICE_DISPLAY_SERVER: "Xorg" }), "function");
});


test("old managed Xvfb images keep physical verification instead of CDP-only acceptance", () => {
  assert.equal(typeof managedCanonicalDisplay({ CHARIOX_SLICE_DISPLAY_MODE: "headed", CHARIOX_SLICE_ROOT: "/opt/chariox-slice" }), "function");
  assert.equal(typeof managedCanonicalDisplay({ CHARIOX_SLICE_DISPLAY_MODE: "headed", CHARIOX_SLICE_DISPLAY_SERVER: "Xvfb" }), "function");
});

test("missing display command reports display_program_missing instead of transient viewport_apply_failed", async () => {
  const emptyPath = await mkdtemp(path.join(os.tmpdir(), "chariox-missing-display-"));
  try {
    await assert.rejects(
      applyCanonicalDisplay(
        { desktop_pixel_width: 1280, desktop_pixel_height: 800 },
        {
          PATH: emptyPath,
          DISPLAY: ":99",
          CHARIOX_SLICE_DISPLAY_SERVER: "Xvfb",
          CHARIOX_SLICE_VIEWER_BACKEND: "novnc",
        },
      ),
      (error) => error?.code === "display_program_missing" && /xdpyinfo/.test(error.message),
    );
  } finally {
    await rm(emptyPath, { recursive: true, force: true });
  }
});

test("timed-out display command reports display_program_timeout instead of transient viewport_apply_failed", async () => {
  const slowPath = await mkdtemp(path.join(os.tmpdir(), "chariox-slow-display-"));
  try {
    const fakeXdpy = path.join(slowPath, "xdpyinfo");
    await writeFile(fakeXdpy, "#!/bin/sh\nsleep 3\n");
    await chmod(fakeXdpy, 0o755);
    await assert.rejects(
      applyCanonicalDisplay(
        { desktop_pixel_width: 1280, desktop_pixel_height: 800 },
        {
          PATH: `${slowPath}:/bin:/usr/bin`,
          DISPLAY: ":99",
          CHARIOX_SLICE_DISPLAY_SERVER: "Xvfb",
          CHARIOX_SLICE_VIEWER_BACKEND: "novnc",
        },
      ),
      (error) => error?.code === "display_program_timeout" && /xdpyinfo/.test(error.message),
    );
  } finally {
    await rm(slowPath, { recursive: true, force: true });
  }
});
