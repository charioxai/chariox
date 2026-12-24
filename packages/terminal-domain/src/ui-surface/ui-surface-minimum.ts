// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { OutlineKernel } from "../navigator/outline.js"

/** The first local protocol whose kernel takes `RegisterUiSurface` with this shell's catalogue (row 2204: `room.job` without `run_remotely`); an older
 *  kernel holds another catalogue and refuses the registration, so the tab does not try and the Machines window says so. */
export const uiSurfaceMinimumProtocolVersion = 1099

/** Whether this is the person's own machine that is open here but too old to offer this screen to its agents. */
export function kernelTooOldForUiSurface(kernel: Pick<OutlineKernel, "connectivity" | "shared">): boolean {
  return !kernel.shared && kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) < uiSurfaceMinimumProtocolVersion
}
