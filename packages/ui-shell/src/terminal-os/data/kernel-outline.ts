// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"

/** Newline-joined IDs of machines currently answering, so passkey and app-install retention follows every connected machine. */
export function answeringKernelIds(kernels: readonly OutlineKernel[]): string {
  return kernels.filter(kernel => kernel.connectivity.state === "connected").map(kernel => kernel.id).join("\n")
}

/** Machines whose Room list is still loading while the connection is opening or up. */
export function loadingRoomListKernels(kernels: readonly OutlineKernel[]): Set<KernelId> {
  return new Set(
    kernels
      .filter(kernel =>
        kernel.roomList.state === "loading"
        && (kernel.connectivity.state === "unknown" || kernel.connectivity.state === "connecting" || kernel.connectivity.state === "connected"),
      )
      .map(kernel => kernel.id),
  )
}
