// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { isKernelAccessPendingError, isKernelAwayMessage } from "@chariox/terminal-domain"

const uiErrorBurstWindowMs = 10_000
const uiErrorBurstLimit = 3
const uiErrorMaxTrackedKeys = 64

type BurstBucket = {
  windowStart: number
  logged: number
  suppressed: number
}

const burstBuckets = new Map<string, BurstBucket>()

function admitConsoleError(level: "error" | "debug", scope: string, message: string): { readonly allow: boolean; readonly suppressed: number } {
  const key = `${level}\u0000${scope}\u0000${message.slice(0, 160)}`
  const now = Date.now()
  const existing = burstBuckets.get(key)
  if (!existing) {
    if (burstBuckets.size >= uiErrorMaxTrackedKeys) {
      const oldest = burstBuckets.keys().next().value
      if (oldest !== undefined) burstBuckets.delete(oldest)
    }
    burstBuckets.set(key, { windowStart: now, logged: 1, suppressed: 0 })
    return { allow: true, suppressed: 0 }
  }
  if (now - existing.windowStart >= uiErrorBurstWindowMs) {
    const suppressed = existing.suppressed
    existing.windowStart = now
    existing.logged = 1
    existing.suppressed = 0
    return { allow: true, suppressed }
  }
  if (existing.logged < uiErrorBurstLimit) {
    existing.logged += 1
    return { allow: true, suppressed: 0 }
  }
  existing.suppressed += 1
  return { allow: false, suppressed: 0 }
}

// The new UI never shows a failure to the person (owner decision 2026-10-30): the surface draws its neutral state and the failure goes to the console.
export function reportUiError(scope: string, error: unknown): void {
  const message = error instanceof Error ? error.message : String(error)
  const decision = admitConsoleError("error", scope, message)
  if (!decision.allow) return
  if (decision.suppressed > 0) {
    console.error(`[terminal-os] ${scope} (${decision.suppressed} repeats suppressed)`, error instanceof Error ? error : String(error))
  } else {
    console.error(`[terminal-os] ${scope}`, error instanceof Error ? error : String(error))
  }
}

/** A background read interrupted by reconnecting, startup handshake or its deadline keeps its remembered state and retries. */
export function reportBackgroundReadError(scope: string, error: unknown): void {
  const message = error instanceof Error ? error.message : String(error)
  if (
    isKernelAwayMessage(message)
    || /^(?:kernel client closed|kernel request timed out|kernel did not answer on the control socket|The kernel is not connected\.?)$/.test(message)
    || isKernelAccessPendingError(error)
  ) {
    const decision = admitConsoleError("debug", scope, message)
    if (!decision.allow) return
    if (decision.suppressed > 0) {
      console.debug(`[terminal-os] ${scope} (${decision.suppressed} repeats suppressed)`, error)
    } else {
      console.debug(`[terminal-os] ${scope}`, error)
    }
  } else reportUiError(scope, error)
}
