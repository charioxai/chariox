// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Store } from "../store.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { KernelItem, KernelsState } from "./kernels-store.js"

export const heartbeatlessRetryMs = 30_000

export function kernelIsDormant(kernel: KernelItem): boolean {
  return kernel.connectivity.state === "offline" || kernel.connectivity.state === "unreachable" || kernel.connectivity.state === "needs-update"
}

/** Settled directories with heartbeats wait for fresh presence; paired relays must be probed. */
export function automaticKernelRetryDelay(kernel: KernelItem | undefined): number | null {
  if (!kernel || kernel.connectivity.state === "access-expired") return null
  if (!kernelIsDormant(kernel)) return 0
  return kernel.presence === "unknown" && kernel.heartbeatAt === null ? heartbeatlessRetryMs : null
}

export interface KernelRetryPolicy {
  /** Minimum automatic retry delay; null waits for new directory evidence. */
  delay(): number | null
  /** The central connection has answered; this may change while the retry delay remains zero. */
  connected(): boolean
  subscribe(listener: () => void): () => void
}

export function kernelRetryPolicy(kernels: Store<KernelsState>, kernelId: KernelId): KernelRetryPolicy {
  return { delay: () => automaticKernelRetryDelay(kernels.get().byId[kernelId]), connected: () => kernels.get().byId[kernelId]?.link?.state === "ready", subscribe: kernels.subscribe }
}
