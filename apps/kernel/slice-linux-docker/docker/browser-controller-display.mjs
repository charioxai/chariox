// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { execFile } from "node:child_process";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { BrowserControllerError } from "./browser-controller-cdp.mjs";

const execute = promisify(execFile);
const helper = fileURLToPath(new URL("./canonical-display.py", import.meta.url));

export function managedCanonicalDisplay(environment = process.env) {
  const managed = environment.CHARIOX_SLICE_DISPLAY_SERVER === "Xorg"
    || environment.CHARIOX_SLICE_DISPLAY_SERVER === "Xvfb"
    || environment.CHARIOX_SLICE_ROOT === "/opt/chariox-slice";
  if (environment.CHARIOX_SLICE_DISPLAY_MODE !== "headed" || !managed) return undefined;
  return (viewport) => applyCanonicalDisplay(viewport, {
    ...environment,
    DISPLAY: environment.CHARIOX_SLICE_DISPLAY ?? ":99",
    CHARIOX_SLICE_DISPLAY_SERVER: environment.CHARIOX_SLICE_DISPLAY_SERVER ?? "Xvfb",
  });
}

export async function applyCanonicalDisplay(viewport, environment = process.env) {
  if (
    !viewport || typeof viewport !== "object"
    || !Number.isSafeInteger(viewport.desktop_pixel_width) || viewport.desktop_pixel_width <= 0
    || !Number.isSafeInteger(viewport.desktop_pixel_height) || viewport.desktop_pixel_height <= 0
  ) {
    throw new BrowserControllerError("viewport_apply_failed", "canonical physical display apply failed");
  }
  const pythonBin = environment.CHARIOX_SLICE_VIEWER_BACKEND === "novnc"
    ? "/usr/bin/python3"
    : "/opt/chariox-selkies/bin/python";
  try {
    const { stdout } = await execute(pythonBin, [helper,
      String(viewport.desktop_pixel_width), String(viewport.desktop_pixel_height)],
    { timeout: 35_000, maxBuffer: 1024, env: environment });
    const actual = JSON.parse(stdout);
    if (!actual || typeof actual !== "object" || Array.isArray(actual) || actual.width !== viewport.desktop_pixel_width || actual.height !== viewport.desktop_pixel_height) {
      throw new Error("display mismatch");
    }
  } catch (error) {
    const stderr = String(error?.stderr ?? "").trim();
    if (error?.code === "ENOENT" || stderr.includes("display_program_missing:")) {
      const detail = stderr.includes("display_program_missing:")
        ? stderr
        : `required display program \`${pythonBin}\` is missing`;
      throw new BrowserControllerError("display_program_missing", detail);
    }
    if (
      error?.killed
      || error?.signal === "SIGTERM"
      || error?.code === "ETIMEDOUT"
      || stderr.includes("display_program_timeout:")
      || stderr.includes("canonical display deadline expired")
    ) {
      const detail = stderr.includes("display_program_timeout:")
        ? stderr
        : "display program did not respond before its deadline";
      throw new BrowserControllerError("display_program_timeout", detail);
    }
    throw new BrowserControllerError("viewport_apply_failed", "canonical physical display apply failed");
  }
}
