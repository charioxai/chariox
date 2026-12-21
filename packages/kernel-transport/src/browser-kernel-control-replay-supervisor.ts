// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RelayTarget } from "./browser-kernel-transport.js"

type BrowserKernelTransportLog = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

type BrowserControlReplayTimer = {
  setTimeout(callback: () => void, delayMs: number): number
  clearTimeout(timerId: number): void
}

const controlReplayJitterSpreadMs = 250
const defaultControlReplayTimer: BrowserControlReplayTimer = {
  setTimeout: (callback, delayMs) => window.setTimeout(callback, delayMs),
  clearTimeout: (timerId) => window.clearTimeout(timerId),
}

export class BrowserKernelControlReplaySupervisor {
  private replayTimer: number | null = null
  private replayDelayMs = 250
  private replayGeneration = 0
  private interruptedRequests = new Set<string>()

  constructor(private readonly dependencies: {
    readonly pendingControlRequestCount: () => number
    readonly unreplayedControlRequestCount?: (ids: ReadonlySet<string>) => number
    readonly pendingControlRequestIds: () => readonly string[]
    readonly replayPendingControlRequests: (ids: ReadonlySet<string>) => Promise<number>
    readonly safeRelayTarget: () => RelayTarget
    readonly logTransport: BrowserKernelTransportLog
    readonly timer?: BrowserControlReplayTimer
    readonly random?: () => number
  }) {}

  schedule(message: string, pendingRequestCount = this.dependencies.pendingControlRequestCount()): void {
    // only commands interrupted by this fault belong to recovery.
    // Continuous display ACKs and inventory reads must not prolong its backoff.
    const pendingIds = this.dependencies.pendingControlRequestIds()
    if (!this.hasRemainingInterruptedRequests(pendingIds)) this.clear()
    for (let i = 0; i < pendingIds.length; i += 1) this.interruptedRequests.add(pendingIds[i]!)
    this.enqueue(message, pendingRequestCount)
  }

  private enqueue(message: string, pendingRequestCount: number): void {
    if (this.replayTimer !== null) {
      return
    }
    if (pendingRequestCount <= 0) {
      this.replayDelayMs = 250
      return
    }
    const baseDelayMs = this.replayDelayMs
    const jitterMs = this.replayJitterMs()
    const delayMs = baseDelayMs + jitterMs
    this.dependencies.logTransport("info", "relay_control_replay_scheduled", {
      delayMs,
      baseDelayMs,
      jitterMs,
      pendingRequestCount,
      message,
      target: this.dependencies.safeRelayTarget(),
    })
    this.replayTimer = this.timer.setTimeout(() => {
      this.replayTimer = null
      void this.replayPendingRequests(this.replayGeneration)
    }, delayMs)
    this.replayDelayMs = Math.min(Math.max(baseDelayMs * 2, 250), 1_000)
  }

  /** The browser reports its link is back: a replay wait in progress ends now. */
  linkRestored(): void {
    if (this.replayTimer === null) return
    this.timer.clearTimeout(this.replayTimer)
    this.replayDelayMs = 250
    this.replayTimer = this.timer.setTimeout(() => {
      this.replayTimer = null
      void this.replayPendingRequests(this.replayGeneration)
    }, 0)
  }

  clear(): void {
    if (this.replayTimer !== null) {
      this.timer.clearTimeout(this.replayTimer)
      this.replayTimer = null
    }
    this.replayDelayMs = 250
    this.replayGeneration += 1
    this.interruptedRequests.clear()
  }

  private hasRemainingInterruptedRequests(pendingIds: readonly string[]): boolean {
    if (this.interruptedRequests.size === 0) return false
    for (let i = 0; i < pendingIds.length; i += 1) {
      if (this.interruptedRequests.has(pendingIds[i]!)) return true
    }
    return false
  }

  private remainingInterruptedRequests(): Set<string> {
    const remaining = new Set<string>()
    if (this.interruptedRequests.size === 0) return remaining
    const pendingIds = this.dependencies.pendingControlRequestIds()
    for (let i = 0; i < pendingIds.length; i += 1) {
      const id = pendingIds[i]!
      if (this.interruptedRequests.has(id)) remaining.add(id)
    }
    return remaining
  }

  private async replayPendingRequests(generation: number): Promise<void> {
    if (!this.isCurrentReplayGeneration(generation)) return
    const interrupted = this.remainingInterruptedRequests()
    const pendingRequestCount = interrupted.size
    if (pendingRequestCount === 0) {
      this.clear()
      return
    }
    try {
      const replayed = await this.dependencies.replayPendingControlRequests(interrupted)
      if (!this.isCurrentReplayGeneration(generation)) {
        return
      }
      this.dependencies.logTransport("info", "relay_control_replay_sent", {
        replayed,
        pendingRequestCount,
        target: this.dependencies.safeRelayTarget(),
      })
      const remaining = this.remainingInterruptedRequests()
      const remainingPendingRequestCount = this.dependencies.unreplayedControlRequestCount?.(remaining) ?? remaining.size
      if (!this.isCurrentReplayGeneration(generation)) {
        return
      }
      if (remainingPendingRequestCount > 0) {
        const message = "pending control requests remain after replay"
        this.dependencies.logTransport("warn", "relay_control_replay_incomplete", {
          message,
          replayed,
          pendingRequestCount,
          remainingPendingRequestCount,
          target: this.dependencies.safeRelayTarget(),
        })
        this.enqueue(message, remainingPendingRequestCount)
        return
      }
      this.clear()
    } catch (error) {
      if (!this.isCurrentReplayGeneration(generation)) {
        return
      }
      const message = error instanceof Error ? error.message : String(error)
      this.dependencies.logTransport("warn", "relay_control_replay_failed", {
        message,
        pendingRequestCount,
        target: this.dependencies.safeRelayTarget(),
      })
      this.enqueue(message, this.remainingInterruptedRequests().size)
    }
  }

  private get timer(): BrowserControlReplayTimer {
    return this.dependencies.timer ?? defaultControlReplayTimer
  }

  private replayJitterMs(): number {
    return Math.floor(this.random() * controlReplayJitterSpreadMs)
  }

  private random(): number {
    return this.dependencies.random?.() ?? Math.random()
  }

  private isCurrentReplayGeneration(generation: number): boolean {
    return this.replayGeneration === generation
  }
}
