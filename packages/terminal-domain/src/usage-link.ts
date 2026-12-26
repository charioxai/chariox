// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A usage view reads the kernel over a link of its own. This keeps that link open
// while the Navigator's link to the same kernel is ready, opens it again with
// backoff when it fails, and keeps the last values while it is down.
import type { Navigator } from "./navigator/navigator.js"
import { defaultRetryDelaysMs, defaultSchedule } from "./navigator/navigator.js"
import { kernelConnectivity, type KernelItem } from "./navigator/kernels-store.js"
import type { KernelId, KernelLink } from "./platform/kernel-link.js"
import { createStore, type Store } from "./store.js"

export const USAGE_SNAPSHOT_PROTOCOL = 589
export const PROVIDER_ACCOUNTS_PROTOCOL = 770
// Local protocol version that adds `SetUsageAlert` / `UsageAlertUpdated` (row 537, OSS PR #2022).
export const USAGE_ALERT_PROTOCOL = 1026

export function kernelSupportsUsageAlert(protocol: number | null | undefined): boolean {
  return typeof protocol === "number" && Number.isInteger(protocol) && protocol >= USAGE_ALERT_PROTOCOL
}

export function kernelEntrySupportsUsageAlert(
  kernel: { readonly connectivity: { readonly state: string; readonly protocol?: number | null } } | null | undefined,
): boolean {
  return kernel?.connectivity.state === "connected" && kernelSupportsUsageAlert(kernel.connectivity.protocol)
}

export interface UsageReading<T> { readonly snapshot: T | null; readonly error: string | null }
export interface UsageRefreshOptions { readonly active?: boolean }
/** One kernel request kept current: read when its link is ready and whenever `refresh` is called. */
export interface UsageReference<T> { readonly state: Store<UsageReading<T>>; refresh(options?: UsageRefreshOptions): void; close(): void }
export interface UsageTiming {
  readonly retryDelaysMs?: readonly number[]
  readonly schedule?: (run: () => void, delayMs: number) => () => void
}

/** The kernel answers usage requests: it is connected, the Navigator's link is ready and speaks protocol 589. */
export function usageReadable(kernel: KernelItem): boolean {
  return kernelConnectivity(kernel).state === "connected" && kernel.link?.state === "ready"
    && (kernel.link.protocol === null || kernel.link.protocol >= USAGE_SNAPSHOT_PROTOCOL)
}

export function openUsage<T>(
  navigator: Pick<Navigator, "kernels" | "openViewLink">,
  kernelId: KernelId,
  make: (link: KernelLink) => UsageReference<T>,
  timing: UsageTiming = {},
): UsageReference<T> {
  const schedule = timing.schedule ?? defaultSchedule
  const delays = timing.retryDelaysMs ?? defaultRetryDelaysMs
  const state = createStore<UsageReading<T>>({ snapshot: null, error: null })
  let open: { readonly reference: UsageReference<T>; readonly link: KernelLink; readonly stop: () => void } | null = null
  let cancelRetry: (() => void) | null = null
  let attempt = 0
  let closed = false
  const wanted = () => { const kernel = navigator.kernels.get().byId[kernelId]; return !!kernel && usageReadable(kernel) }
  const lost = (reason: string) => { console.debug("[chariox:usage]", reason); shut(); state.update(shown => ({ snapshot: shown.snapshot, error: reason })); retry() }
  const shut = () => { if (!open) return; const { reference, link, stop } = open; open = null; stop(); reference.close(); void link.close() }
  const retry = () => {
    if (closed || cancelRetry || !wanted()) return
    const delay = delays[Math.min(attempt++, delays.length - 1)] ?? 10_000
    cancelRetry = schedule(() => { cancelRetry = null; connect() }, delay)
  }
  const connect = () => {
    if (closed || open || !wanted()) return
    const link = navigator.openViewLink(kernelId)
    const reference = make(link)
    // The first reading of a fresh reference is empty; only its answers replace what is shown.
    const stopReading = reference.state.subscribe(() => {
      const { snapshot, error } = reference.state.get()
      if (error) { lost(error); return }
      attempt = 0
      state.update(() => ({ snapshot, error: null }))
    })
    const stopStatus = link.onStatus(status => {
      if (status.state === "unreachable") lost(status.reason)
      else if (status.state === "access-expired") lost("Machine access expired.")
    })
    open = { reference, link, stop: () => { stopReading(); stopStatus() } }
    const status = link.status()
    if (status.state === "unreachable") lost(status.reason)
    else if (status.state === "access-expired") lost("Machine access expired.")
  }
  // The Navigator's own link decides when a view link is worth opening at all.
  const stopKernels = navigator.kernels.subscribe(() => {
    if (wanted()) connect()
    else { cancelRetry?.(); cancelRetry = null; attempt = 0; shut() }
  })
  connect()
  return {
    state,
    refresh(options) { open?.reference.refresh(options) },
    close() { closed = true; stopKernels(); cancelRetry?.(); cancelRetry = null; shut() },
  }
}
