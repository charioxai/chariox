// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type HeartbeatWatchdogTimer = {
  setTimeout(callback: () => void, delayMs: number): number
  clearTimeout(timerId: number): void
}

export type HeartbeatWatchdogLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

export type BrowserKernelHeartbeatWatchdogDeps = {
  /**
   * How long to wait for any inbound event (the kernel emits a heartbeat every
   * ~5s on an active subscription) before treating that subscription as silently
   * dead. Should comfortably exceed the heartbeat interval.
   */
  readonly timeoutMs: number | ((lane: HeartbeatWatchdogLane) => number)
  /** Whether there is a recoverable subscription worth watching. */
  readonly isActive: (lane: HeartbeatWatchdogLane, watchKey: string) => boolean
  /** Fresh partial bytes defer inventory timeouts, or one shared event interval. */
  readonly isReceiving?: (lane: HeartbeatWatchdogLane) => boolean
  /** Remaining partial-byte progress grace; when a tightened check defers, re-arm for this exact remaining window instead of reverting to the full idle timeout. */
  readonly receivingRemainingMs?: (lane: HeartbeatWatchdogLane) => number | null
  /** Invoked when the connection has gone silent past the timeout. */
  readonly onTimeout: (lane: HeartbeatWatchdogLane, watchKey: string) => void
  readonly logTransport?: HeartbeatWatchdogLog
  readonly timer?: HeartbeatWatchdogTimer
}

/**
 * Detects a silently-dead kernel subscription. A dropped socket fires `close`
 * and drives reconnection, but a half-open connection (the kernel process died
 * while the TCP/WebSocket layer still believes it is open) produces neither a
 * close nor any further events. This watchdog notices the absence of the
 * periodic heartbeat and trips a reconnect so the terminal recovers instead of
 * sitting on a dead stream.
 */
const defaultWindowTimer: HeartbeatWatchdogTimer = {
  setTimeout: (callback, delayMs) => (globalThis.window ?? globalThis).setTimeout(callback, delayMs) as unknown as number,
  clearTimeout: (timerId) => (globalThis.window ?? globalThis).clearTimeout(timerId),
}

export class BrowserKernelHeartbeatWatchdog {
  private readonly timerIds = new Map<string, number>()
  private readonly timerGenerations = new Map<string, number>()
  private readonly lanes = new Map<string, HeartbeatWatchdogLane>()

  private readonly timeoutForLane: (lane: HeartbeatWatchdogLane) => number
  private readonly timer: HeartbeatWatchdogTimer

  constructor(private readonly deps: BrowserKernelHeartbeatWatchdogDeps) {
    const timeoutMs = deps.timeoutMs
    this.timeoutForLane = typeof timeoutMs === "number" ? () => timeoutMs : timeoutMs
    this.timer = deps.timer ?? defaultWindowTimer
  }

  /** Reset the watchdog; call on every inbound event (heartbeat included). */
  noteActivity(lane: HeartbeatWatchdogLane, watchKey: string = lane): void {
    this.lanes.set(watchKey, lane)
    if (this.deps.isActive(lane, watchKey)) {
      this.arm(lane, watchKey)
    } else {
      this.stop(watchKey)
    }
  }

  /** Shorten the current silence deadline (e.g. after returning from a background tab) without dropping a healthy lane. */
  tighten(lane: HeartbeatWatchdogLane, timeoutMs: number, watchKey: string = lane): void {
    this.lanes.set(watchKey, lane)
    if (this.deps.isActive(lane, watchKey)) {
      this.arm(lane, watchKey, false, timeoutMs)
    } else {
      this.stop(watchKey)
    }
  }

  stop(watchKey?: string): void {
    if (watchKey) {
      this.timerGenerations.set(watchKey, (this.timerGenerations.get(watchKey) ?? 0) + 1)
      const timerId = this.timerIds.get(watchKey)
      if (timerId !== undefined) {
        this.timer.clearTimeout(timerId)
        this.timerIds.delete(watchKey)
      }
      this.lanes.delete(watchKey)
      return
    }
    for (const [watchedKey, generation] of this.timerGenerations) {
      this.timerGenerations.set(watchedKey, generation + 1)
    }
    for (const [watchedKey, timerId] of this.timerIds) {
      this.timer.clearTimeout(timerId)
      if (!this.timerGenerations.has(watchedKey)) {
        this.timerGenerations.set(watchedKey, 1)
      }
    }
    this.timerIds.clear()
    for (const watchedKey of this.lanes.keys()) {
      if (!this.timerGenerations.has(watchedKey)) {
        this.timerGenerations.set(watchedKey, 1)
      }
    }
    this.lanes.clear()
  }

  stopLane(lane: HeartbeatWatchdogLane): void {
    for (const [watchKey, watchedLane] of this.lanes) {
      if (watchedLane === lane) {
        this.stop(watchKey)
      }
    }
  }

  private arm(lane: HeartbeatWatchdogLane, watchKey: string, progressDeferred = false, overrideTimeoutMs?: number): void {
    const timeoutMs = overrideTimeoutMs ?? this.timeoutForLane(lane)
    this.stopTimer(watchKey)
    const generation = this.timerGenerations.get(watchKey) ?? 0
    const timerId = this.timer.setTimeout(() => {
      if (this.timerGenerations.get(watchKey) !== generation || this.timerIds.get(watchKey) !== timerId) {
        return
      }
      this.timerIds.delete(watchKey)
      if (!this.deps.isActive(lane, watchKey)) {
        // The timer has fired, but the subscription may have disappeared
        // without a matching stop(). Remove its lane entry while retaining a
        // newer generation tombstone so an old callback cannot win an ABA
        // reuse of this watch key.
        this.stop(watchKey)
        return
      }
      // Inventory has one watch, so fresh chunks can safely keep it alive
      // until the catalog decodes. Shared event frames have no subscription
      // identity yet: cap their deferral so a sibling cannot hide silence.
      if (lane === "inventory_event" || !progressDeferred) {
        if (overrideTimeoutMs !== undefined && this.deps.receivingRemainingMs) {
          const remainingMs = this.deps.receivingRemainingMs(lane)
          if (remainingMs !== null) {
            this.arm(lane, watchKey, true, Math.max(1, Math.ceil(remainingMs)))
            return
          }
        } else if (this.deps.isReceiving?.(lane)) {
          this.arm(lane, watchKey, true)
          return
        }
      }
      this.deps.logTransport?.("warn", `relay_${lane}_heartbeat_watchdog_timeout`, {
        lane,
        watchKey,
        timeoutMs,
      })
      this.deps.onTimeout(lane, watchKey)
      // Keep watching: if the reconnect does not restore the heartbeat, trip
      // again on the next interval. onTimeout may synchronously deliver an
      // event and arm a newer generation, which must win.
      if (this.timerGenerations.get(watchKey) === generation && !this.timerIds.has(watchKey)) {
        this.arm(lane, watchKey)
      }
    }, timeoutMs)
    this.timerIds.set(watchKey, timerId)
  }

  private stopTimer(watchKey: string): void {
    this.timerGenerations.set(watchKey, (this.timerGenerations.get(watchKey) ?? 0) + 1)
    const timerId = this.timerIds.get(watchKey)
    if (timerId !== undefined) {
      this.timer.clearTimeout(timerId)
      this.timerIds.delete(watchKey)
    }
  }
}
import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"

export type HeartbeatWatchdogLane = Extract<KernelSocketLane, "event" | "inventory_event">
