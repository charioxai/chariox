// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Restart a kernel (row 551): a hot reload. Terminals, running agents and the Vault carry on; every client reconnects.
import type { OutlineKernel } from "../navigator/outline.js"

/** The first local protocol whose kernel takes `RestartKernel` (provisional, restamped at merge). */
export const kernelRestartMinimumProtocolVersion = 1016
export const kernelSupportsKernelRestart = (kernel: Pick<OutlineKernel, "connectivity">): boolean => kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= kernelRestartMinimumProtocolVersion
/** The request a restart sends. The kernel answers `KernelRestarting` once the hot reload is prepared, or refuses with its reason. */
export const restartKernelRequest = { RestartKernel: {} } as const
/** A kernel that is too old for this web cannot take the request; the relay tells such a machine's owner the same: "update Chariox on this machine and restart the kernel"
 * (apps/relay/src/server/connection/update_needed.rs:94 in the OSS repo). */
export const updateThenRestartHint = "Update Chariox on this machine, then restart it"
