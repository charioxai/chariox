// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { BrowserKernelRenewalDeniedError } from "./browser-kernel-bootstrap-state.js"

type Timer = { setTimeout(callback: () => void, delayMs: number): ReturnType<typeof setTimeout>; clearTimeout(id: ReturnType<typeof setTimeout>): void }

// A grant renews once half of its life is gone, so a failed refresh keeps the
// other half to retry in. Retries back off to a bounded cadence and are reported.
const retryBaseMs = 1_000
const retryMaxMs = 30_000

// an idle socket needs proactive renewal too. Only an
// acknowledged grant extends its deadline; failed refreshes retain no authority
// past the previously admitted expiry. Generation changes discard late work.
export class BrowserKernelRelayRenewal {
  private generation = 0
  private active = false
  private busy = false
  private failures = 0
  private expiryMs = 0
  private timer: ReturnType<typeof setTimeout> | null = null
  private deadline: ReturnType<typeof setTimeout> | null = null
  private readonly clock: () => number
  private readonly timers: Timer

  constructor(private readonly deps: {
    readonly expiresAtMs: () => number
    readonly renew: () => Promise<void>
    readonly onExpired: (reason: "expired" | "denied", error?: unknown) => void
    readonly onRenewed?: () => void
    readonly onRenewalFailed?: (error: unknown, attempt: number) => void
    readonly nowMs?: () => number
    readonly timer?: Timer
  }) {
    this.clock = deps.nowMs ?? Date.now
    this.timers = deps.timer ?? {
      setTimeout: (callback, delay) => {
        const id = setTimeout(callback, delay)
        ;(id as unknown as { unref?: () => void }).unref?.()
        return id
      },
      clearTimeout: (id) => clearTimeout(id),
    }
  }

  start(): void {
    const expiryMs = this.deps.expiresAtMs()
    // no admitted lane has a finite deadline.
    if (!Number.isFinite(expiryMs)) { this.stop(); return }
    if (this.active && expiryMs === this.expiryMs) return
    // a replacement admission retires the old
    // deadline and fences any refresh still running for that binding.
    this.stop()
    this.active = true
    this.expiryMs = expiryMs
    this.armDeadline()
    this.schedule()
  }

  stop(): void {
    this.generation += 1
    this.active = false
    this.busy = false
    this.failures = 0
    if (this.timer !== null) this.timers.clearTimeout(this.timer)
    if (this.deadline !== null) this.timers.clearTimeout(this.deadline)
    this.timer = null
    this.deadline = null
  }

  private armDeadline(): void {
    if (this.deadline !== null) this.timers.clearTimeout(this.deadline)
    const generation = this.generation
    this.deadline = this.timers.setTimeout(() => {
      if (!this.active || generation !== this.generation) return
      // Long-lived grants may exceed the timer API's maximum delay.
      if (this.clock() < this.expiryMs) this.armDeadline()
      else this.expire()
    }, boundedDelay(this.expiryMs - this.clock()))
  }

  private schedule(retry = false): void {
    if (this.timer !== null) { this.timers.clearTimeout(this.timer); this.timer = null }
    const remaining = this.expiryMs - this.clock()
    if (remaining <= 0) { this.expire(); return }
    const generation = this.generation
    const delay = retry ? Math.min(retryMaxMs, retryBaseMs * 2 ** Math.min(this.failures - 1, 5), remaining) : remaining / 2
    this.timer = this.timers.setTimeout(() => {
      this.timer = null
      if (!this.active || generation !== this.generation || this.busy) return
      void this.renew(generation)
    }, boundedDelay(delay))
  }

  private async renew(generation: number): Promise<void> {
    this.busy = true
    try {
      await this.deps.renew()
      if (!this.active || generation !== this.generation) return
      const expiryMs = this.deps.expiresAtMs()
      if (!Number.isFinite(expiryMs) || expiryMs <= this.expiryMs || expiryMs <= this.clock()) throw new Error("relay renewal did not extend expiry")
      this.expiryMs = expiryMs
      this.failures = 0
      this.armDeadline()
      this.deps.onRenewed?.()
      if (this.active && generation === this.generation) this.schedule()
    } catch (error) {
      if (!this.active || generation !== this.generation) return
      if (isRenewalDenied(error)) this.expire("denied", error)
      else if (this.clock() >= this.expiryMs) this.expire()
      else {
        this.failures += 1
        this.deps.onRenewalFailed?.(error, this.failures)
        if (this.active && generation === this.generation) this.schedule(true)
      }
    } finally {
      if (generation === this.generation) this.busy = false
    }
  }

  private expire(reason: "expired" | "denied" = "expired", error?: unknown): void {
    this.stop()
    this.deps.onExpired(reason, error)
  }
}

function boundedDelay(ms: number): number { return Math.min(2_147_483_647, Math.max(1, ms)) }

function isRenewalDenied(error: unknown): boolean {
  if (error instanceof BrowserKernelRenewalDeniedError) return true
  if (!error || typeof error !== "object") return false
  const candidate = error as { status?: unknown; statusCode?: unknown; code?: unknown; message?: unknown; name?: unknown }
  return candidate.status === 401 || candidate.status === 403 || candidate.statusCode === 401 || candidate.statusCode === 403
    || candidate.code === "authorization_denied" || candidate.code === "client_revoked" || candidate.code === "login_required"
    || candidate.name === "BrowserEdgeAuthError"
    || (typeof candidate.message === "string" && /(?:\b401\b|\b403\b|unauthori[sz]ed|authorization_denied|client_revoked|login_required)/i.test(candidate.message))
}
