// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { LocalDirectSecurityError } from "./browser-kernel-local-relay-request.js"

/** Leave room for issuer and transport retries before the grant expires. */
export const localLeaseRenewalMarginMs = 10_000
/**
 * The kernel's grant lifetime (OSS local_browser.rs GRANT_TTL_MS). A grant's end is written in the server's clock, which a browser's may
 * not match: a renewal is never scheduled later than this lifetime less the margin after the previous one, whatever the end looks like here.
 */
export const localLeaseGrantMs = 30_000
/**
 * When a lease's current grant ends on this page's clock, for a grant or renewal answer that arrived at `arrivedAtMs`.
 * A kernel that states the grant's remaining lifetime (`expires_in_ms`, local protocol 1014) is timed from the answer's arrival, whatever
 * either clock says (row 236, c#794). A kernel before it gives only its end in its own clock: the page reads that end against its clock,
 * never more than the 30 s maximum ahead, as Landing 12.1 does, so a grant its identity shortened still renews in time (c#794 review).
 */
const endOf = (lease: LocalBrowserLease, arrivedAtMs: number) => typeof lease.lifetimeMs === "number" && Number.isFinite(lease.lifetimeMs) && lease.lifetimeMs > 0
  ? arrivedAtMs + Math.min(lease.lifetimeMs, 300_000)
  : Math.min(arrivedAtMs + localLeaseGrantMs, lease.expiresAtMs)
/** Transient failures retry within the existing kernel-issued lease. */
export const localLeaseRetryDelayMs = 1_000

type Timer = ReturnType<typeof setTimeout> | number

/** `lifetimeMs`: how long the kernel said the current grant lasts from its answer (c#794 review: it can be under 30 s); absent from older kernels. */
export type LocalBrowserLease = { readonly socket: WebSocket; expiresAtMs: number; lifetimeMs?: number }

/** All lanes for a machine share one issuer request per renewal interval. */
export class LocalBrowserLeaseKeeper<T extends LocalBrowserLease> {
  private readonly leases = new Set<T>()
  /**
   * Each lease's end on this page's clock (`endOf`), set when its grant or last renewal answer arrived. With a kernel that states the grant's
   * lifetime this never reads the kernel's clock: read against a page clock that runs ahead, the kernel's end looked nearly over at once, so
   * renewal fell into the one-second retry cadence and a lease the kernel still held was given up (row 236).
   */
  private readonly ends = new Map<T, number>()
  private active = false
  private timer?: Timer
  private scheduledAt = 0

  constructor(private readonly deps: {
    /** Renews the batch and returns the leases the kernel refused. */
    readonly renew: (leases: readonly T[]) => Promise<readonly T[]>
    readonly consented: () => boolean
    /** Whether the person can see the page. A hidden page renews nothing: its local sockets close and its lanes use the relay. */
    readonly visible?: () => boolean
    readonly nowMs?: () => number
    readonly onFailure: () => void
    readonly clearTimeout?: (handle: Timer) => void
    readonly setTimeout?: (callback: () => void, delayMs: number) => Timer
  }) {}

  add(lease: T): void {
    this.leases.add(lease)
    this.ends.set(lease, endOf(lease, this.nowMs()))
    lease.socket.addEventListener("close", () => { this.leases.delete(lease); this.ends.delete(lease) }, { once: true })
    // A new 30-second admission can join a batch with five minutes left.
    if (!this.active) this.schedule(this.renewalDelay())
    else if (this.timer !== undefined && this.end(lease) - localLeaseRenewalMarginMs < this.scheduledAt) {
      const delay = this.renewalDelay()
      if (this.nowMs() + delay < this.scheduledAt) {
        const cancel = this.deps.clearTimeout ?? clearTimeout
        cancel(this.timer)
        this.schedule(delay)
      }
    }
  }

  /** When `lease` ends on this page's clock. */
  private end(lease: T): number { return this.ends.get(lease) ?? this.nowMs() + localLeaseGrantMs }

  /** Until ten seconds before the earliest lease of the batch ends on this page's clock, whatever the kernel's clock says. */
  private renewalDelay(): number {
    let earliest = Infinity
    for (const lease of this.leases) {
      const end = this.end(lease)
      if (end < earliest) earliest = end
    }
    return Math.max(localLeaseRetryDelayMs, earliest - this.nowMs() - localLeaseRenewalMarginMs)
  }

  private schedule(delayMs: number): void {
    this.active = true
    this.scheduledAt = this.nowMs() + delayMs
    this.timer = (this.deps.setTimeout ?? setTimeout)(() => {
      this.timer = undefined
      void this.renew()
    }, delayMs)
  }

  private async renew(): Promise<void> {
    const leases: T[] = []
    for (const lease of this.leases) {
      if (lease.socket.readyState === WebSocket.OPEN) leases.push(lease)
    }
    if (leases.length === 0) {
      this.active = false
      return
    }
    const now = this.nowMs()
    for (let i = 0; i < leases.length; i++) {
      if (this.end(leases[i]!) <= now) {
        this.fail(leases)
        this.active = false
        return
      }
    }
    if (!this.deps.consented()) {
      this.retire(leases, "local connection consent withdrawn")
      this.active = false
      return
    }
    // A hidden tab keeps no direct carrier alive: not a failure, so nothing cools down, and the carrier comes back when it shows.
    if (this.deps.visible && !this.deps.visible()) {
      this.retire(leases, "page hidden: lanes use the relay")
      this.active = false
      return
    }
    try {
      const refused = await this.deps.renew(leases)
      // A renewed lease lives the kernel's grant lifetime again from its answer's arrival.
      const answeredAtMs = this.nowMs()
      const refusedSet = refused.length > 0 ? new Set(refused) : null
      for (let i = 0; i < leases.length; i++) {
        const lease = leases[i]!
        if ((!refusedSet || !refusedSet.has(lease)) && this.leases.has(lease)) this.ends.set(lease, endOf(lease, answeredAtMs))
      }
      if (refused.length > 0) this.fail(refused)
    } catch (error) {
      const live: T[] = []
      let earliest = Infinity
      for (let i = 0; i < leases.length; i++) {
        const lease = leases[i]!
        if (lease.socket.readyState === WebSocket.OPEN) {
          live.push(lease)
          const end = this.end(lease)
          if (end < earliest) earliest = end
        }
      }
      const remainingMs = earliest - this.nowMs()
      if (live.length > 0 && remainingMs > 0 && !(error instanceof LocalDirectSecurityError)) {
        this.schedule(Math.min(localLeaseRetryDelayMs, remainingMs))
        return
      }
      if (live.length > 0) this.fail(live)
    }
    if (this.leases.size > 0) this.schedule(this.renewalDelay())
    else this.active = false
  }

  private nowMs(): number { return this.deps.nowMs?.() ?? Date.now() }

  private fail(leases: readonly T[]): void {
    this.retire(leases, "local browser lease renewal failed")
    this.deps.onFailure()
  }

  private retire(leases: readonly T[], reason: string): void {
    for (const lease of leases) {
      this.leases.delete(lease)
      this.ends.delete(lease)
      lease.socket.close(1000, reason)
    }
  }
}
