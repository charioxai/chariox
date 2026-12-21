// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Restart a kernel's browser (row 548): Chrome and its display start again and every Tab comes back at its URL with its opener.
import type { OutlineKernel } from "../navigator/outline.js"

/** The first local protocol whose kernel takes `KernelBrowser { op: "restart" }` (provisional, restamped at merge). */
export const browserRestartMinimumProtocolVersion = 1015
export const kernelSupportsBrowserRestart = (kernel: OutlineKernel): boolean => kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= browserRestartMinimumProtocolVersion
/** The request a restart sends. The kernel answers with the browser state once the browser is up again. */
export const browserRestartRequest = { KernelBrowser: { command: { op: "restart" } } } as const
