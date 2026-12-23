// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** restore direct transport after sleep or restart without a user action. */
const busyRecheckMs = 1_000

export class BrowserKernelLocalRetry {
  private timer: ReturnType<typeof setTimeout> | null = null
  private inFlight = false
  private retryRequested = false
  private closed = false

  constructor(private readonly deps: {
    readonly available: () => boolean
    readonly pendingControlRequestCount?: () => number
    readonly canReplayPendingControlRequests?: () => boolean
    readonly cooldownMs: () => number
    /** Another client of this tab reaches the kernel directly now: proof that a retry can succeed. */
    readonly kernelDirect?: () => boolean
    readonly retry: () => Promise<void>
    readonly log?: (event: string, fields: Record<string, unknown>) => void
  }) {}

  schedule(afterAttempt = false, afterProof = false): void {
    const available = this.deps.available()
    if (this.closed || this.timer !== null || this.inFlight || !available) return
    const delay = this.deps.cooldownMs() || (afterAttempt ? 30_000 : 0)
    if (delay === 0 && !afterProof && !this.deps.kernelDirect?.()) return
    this.deps.log?.("local_retry_scheduled", { delayMs: delay + 100 })
    this.arm(delay + 100)
  }

  /** The network changed, which is proof a retry can succeed: drop any old deadline and try as soon as the pending-command guard allows. */
  retryNow(): void {
    if (this.closed) return
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
    if (this.inFlight) {
      this.retryRequested = true
      return
    }
    this.schedule(false, true)
  }

  private arm(delayMs: number): void {
    this.timer = setTimeout(() => {
      this.timer = null
      this.deps.log?.("local_retry_started", {})
      if (this.closed || !this.deps.available()) return
      if ((this.deps.pendingControlRequestCount?.() ?? 0) > 0
        && !this.deps.canReplayPendingControlRequests?.()) {
        // A command the kernel accepted must settle before the switch, but a proven local kernel should not wait a full cooldown for it.
        this.arm(busyRecheckMs)
        return
      }
      // A transient bootstrap failure must not permanently stop recovery.
      this.inFlight = true
      let attempt: Promise<void>
      try { attempt = this.deps.retry() } catch { attempt = Promise.resolve() }
      void attempt.catch(() => {}).finally(() => {
        this.inFlight = false
        const immediate = this.retryRequested
        this.retryRequested = false
        this.schedule(!immediate, immediate)
      })
    }, delayMs)
    this.timer.unref?.()
  }

  close(): void {
    this.deps.log?.("local_retry_closed", {})
    this.closed = true
    this.retryRequested = false
    if (this.timer !== null) clearTimeout(this.timer)
    this.timer = null
  }
}
