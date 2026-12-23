// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An action the person takes (a Lock, a prompt) while the kernel link is not up yet: it waits for the link and is sent at most once,
// or fails clearly when the kernel is certainly out of reach. It is never sent after it has failed.
import type { Store } from "../store.js"
import type { KernelsState } from "./kernels-store.js"
import { connectionOfflineMs } from "../platform/kernel-health-policy.js"
import type { KernelId } from "../platform/kernel-link.js"

/** An action still waiting after this long says "Sending…". */
export const actionSendingMs = 2_000
/** An action that has not found the link up after this long fails. */
export const actionPatienceMs = connectionOfflineMs

export interface KernelActionOptions {
  /** Called once when the wait passes `actionSendingMs`. */
  readonly onSlow?: () => void
  readonly schedule?: (run: () => void, delayMs: number) => () => void
}

const defaultSchedule = (run: () => void, delayMs: number) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) }

/**
 * Resolves when the kernel's link is up. Rejects with the words to show when the kernel is certainly out of reach (offline or unreachable
 * by evidence, or no link after `actionPatienceMs`), when its sign-in ended, or when it needs an update.
 */
export function whenKernelReady(kernels: Store<KernelsState>, kernelId: KernelId, options: KernelActionOptions = {}): Promise<void> {
  const schedule = options.schedule ?? defaultSchedule
  return new Promise<void>((resolve, reject) => {
    const name = () => kernels.get().byId[kernelId]?.name ?? "the machine"
    const unreachable = () => new Error(`Could not reach ${name()}. Try again when it is back.`)
    const verdict = (): "wait" | Error | "ready" => {
      const item = kernels.get().byId[kernelId]
      if (!item) return unreachable()
      switch (item.connectivity.state) {
        // `connected` is a display state that outlives the link by the 5 s grace; only a link that is ready can carry the action.
        case "connected": return item.link?.state === "ready" ? "ready" : "wait"
        case "offline": case "unreachable": return unreachable()
        case "access-expired": return new Error(`Sign in again to reach ${item.name}.`)
        case "needs-update": return new Error("Update this machine.")
        case "unknown": case "connecting": case "reconnecting": return "wait"
      }
    }
    let finish = (_outcome: Error | null) => {}
    const first = verdict()
    if (first === "ready") { resolve(); return }
    if (first !== "wait") { reject(first); return }
    const stopWatching = kernels.subscribe(() => { const next = verdict(); if (next !== "wait") finish(next === "ready" ? null : next) })
    const cancelSlow = options.onSlow ? schedule(() => options.onSlow!(), actionSendingMs) : () => {}
    const cancelDeadline = schedule(() => finish(unreachable()), actionPatienceMs)
    finish = outcome => { stopWatching(); cancelSlow(); cancelDeadline(); if (outcome) reject(outcome); else resolve() }
  })
}
