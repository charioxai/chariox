// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { BrowserKernelRequestError, isKernelTargetAwayMessage } from "@chariox/kernel-transport/browser-kernel-errors"
import { browserBeingRestarted, browserFailureReason } from "./diagnostics.js"
import type { Watched } from "./watched.js"

/** Row 668: true when the browser/display itself is stopped, restarting, or stale (not a transient target blip). */
export function isBrowserUnavailableError(error: unknown): boolean {
  const reason = browserFailureReason(error)
  if (reason === "browser_unavailable" || browserBeingRestarted(reason)) return true
  if (error instanceof BrowserKernelRequestError && error.code === "local_browser_unavailable") return true
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  return /\b(?:browser_unavailable|browser_display_unavailable|stale_browser_generation)\b/.test(message)
}

/** Row 668: a refusal proving the kernel browser or its display is down/restarting (or the target kernel is away).
 * Re-subscribing in a tight loop will only flood refused retries until the display is ready. */
export function isDisplayUnavailableError(error: unknown): boolean {
  if (isBrowserUnavailableError(error)) return true
  if (error instanceof BrowserKernelRequestError && (error.code === "target_disconnected" || error.code === "target_not_connected")) return true
  return isKernelTargetAwayMessage(error instanceof Error ? error.message : typeof error === "string" ? error : "")
}

/** Reactive readiness gate: false while the controller is restarting or recovering the browser display. */
export type DisplayReadiness = Watched

/** Resolves immediately when ready or aborted; otherwise waits until readiness flips true. */
export function waitForReadiness(ready: DisplayReadiness | undefined, signal?: AbortSignal): Promise<void> {
  if (!ready || ready.value || signal?.aborted) return Promise.resolve()
  return new Promise<void>(resolve => {
    let settled = false
    let off: (() => void) | undefined
    const done = () => {
      if (settled) return
      settled = true
      off?.()
      signal?.removeEventListener("abort", done)
      resolve()
    }
    off = ready.subscribe(value => { if (value) done() })
    if (settled) { off(); return }
    signal?.addEventListener("abort", done, { once: true })
    if (ready.value || signal?.aborted) done()
  })
}

export function abortableWait(ms: number, signal?: AbortSignal): Promise<void> {
  if (signal?.aborted) return Promise.resolve()
  return new Promise<void>(resolve => {
    let settled = false
    const done = () => { if (settled) return; settled = true; clearTimeout(timer); signal?.removeEventListener("abort", done); resolve() }
    const timer = setTimeout(done, ms)
    signal?.addEventListener("abort", done, { once: true })
  })
}

/** Row 668: waits until the browser display is ready before re-subscribing.
 * When a controller readiness gate is false, waits silently on that gate (zero extra requests).
 * Otherwise backs off and checks lightweight `state` until the browser reports a live display. */
export async function waitUntilDisplayReady(options: {
  client?: Pick<UserAppKernelClient, "send">
  ready?: DisplayReadiness
  requireWindow?: boolean
  probeDelayMs?: number
  maxProbeDelayMs?: number
  signal?: AbortSignal
  active?: () => boolean
  wait?: (ms: number, signal?: AbortSignal) => Promise<void>
}): Promise<void> {
  const isActive = () => (options.active ? options.active() : true) && !options.signal?.aborted
  const wait = options.wait ?? abortableWait
  let delay = options.probeDelayMs ?? 1000
  const maxDelay = options.maxProbeDelayMs ?? 8000
  while (isActive()) {
    if (options.ready && !options.ready.value) {
      await waitForReadiness(options.ready, options.signal)
      return
    }
    // If the controller marks the display unavailable while sleeping, cut the sleep short and wait on the gate.
    const sleepAbort = options.ready ? new AbortController() : undefined
    const offReady = options.ready?.subscribe(value => { if (!value) sleepAbort?.abort() })
    const onSignal = () => sleepAbort?.abort()
    options.signal?.addEventListener("abort", onSignal, { once: true })
    if (options.signal?.aborted || (options.ready && !options.ready.value)) sleepAbort?.abort()
    try {
      await wait(delay, sleepAbort ? sleepAbort.signal : options.signal)
    } finally {
      offReady?.()
      options.signal?.removeEventListener("abort", onSignal)
    }
    if (!isActive()) return
    if (options.ready && !options.ready.value) {
      await waitForReadiness(options.ready, options.signal)
      return
    }
    if (!options.client) return
    const interrupted = Symbol("interrupted")
    let offProbeReady: (() => void) | undefined
    let onProbeAbort: (() => void) | undefined
    try {
      const sendPromise = options.client.send<{ KernelBrowser?: { result?: { state?: string; tabs?: unknown[]; chrome_window?: unknown } }; Error?: unknown }>(
        { KernelBrowser: { command: { op: "state" } } },
        { timeoutMs: 2500, retryOnTimeout: false },
      )
      sendPromise.then(undefined, () => undefined)
      const interruptPromise = (options.signal || options.ready)
        ? new Promise<typeof interrupted>(resolve => {
          const trigger = () => resolve(interrupted)
          onProbeAbort = trigger
          options.signal?.addEventListener("abort", trigger, { once: true })
          offProbeReady = options.ready?.subscribe(value => { if (!value) trigger() })
          if (options.signal?.aborted || (options.ready && !options.ready.value)) trigger()
        })
        : null
      const reply = interruptPromise ? await Promise.race([sendPromise, interruptPromise]) : await sendPromise
      if (!isActive()) return
      if (reply === interrupted || (options.ready && !options.ready.value)) {
        if (options.ready && !options.ready.value) {
          await waitForReadiness(options.ready, options.signal)
          return
        }
        continue
      }
      if (reply?.Error) {
        delay = Math.min(maxDelay, delay * 2)
        continue
      }
      const result = reply?.KernelBrowser?.result
      // Minimal test clients returning `{}` cannot answer state; allow one retry after the backoff pause.
      if (!result) return
      if (result.state !== "stopped" && (!options.requireWindow || result.chrome_window)) {
        if (!Array.isArray(result.tabs) || result.tabs.length > 0 || result.chrome_window) return
      }
    } catch {
      // Display still unavailable; keep backing off without issuing display_subscribe / mirror_subscribe.
    } finally {
      offProbeReady?.()
      if (onProbeAbort) options.signal?.removeEventListener("abort", onProbeAbort)
    }
    delay = Math.min(maxDelay, delay * 2)
  }
}
