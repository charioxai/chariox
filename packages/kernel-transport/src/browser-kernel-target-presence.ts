// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { isKernelTargetAwayMessage } from "./browser-kernel-errors.js"
import { clearKernelTargetAway, markKernelTargetAway } from "./kernel-target-away.js"
import { PacedQuestion } from "./browser-kernel-target-pacing.js"

// The Cloud learns a kernel left only a moment after the relay does; an "online"
// answer inside this window may be stale unless it has been seen offline since.
const presenceLagMs = 4_000
// A connect let through on the lag clock and refused again doubles the next hold, up to this cap.
const maximumLagHoldMs = 32_000
/** A kernel that left for a hot reload (the relay says so) is back within about a second; for this long it is asked for often. */
export const kernelReloadWindowMs = 10_000

/**
 * Holds relay connects while the selected kernel is away (restarting): every
 * socket opened then is refused by the relay. While away, the Cloud's target
 * check (an HTTP request, not a socket) must report it online again first.
 */
export class KernelTargetPresence {
  private awaySinceMs: number | null = null
  private offlineSeen = false
  private admittedOnLag = false
  private lagRefusals = 0
  private kernelReloadUntilMs = 0
  private connectionEpoch = 0
  /** What the page asked the Cloud about this target: shared with the page's other clients of it. */
  private readonly answers: PacedQuestion

  constructor(private readonly deps: {
    /** Rejects with the Cloud's "not online" refusal while the target is offline. */
    readonly probe: () => Promise<void>
    readonly nowMs?: () => number
    readonly answers?: PacedQuestion
    /** The kernel this presence belongs to, as the Cloud knows it (daemon id or alias). */
    readonly targetRef?: () => string | undefined
  }) {
    this.answers = deps.answers ?? new PacedQuestion(deps.nowMs)
  }

  /** Records a close or refused connect; only "target away" messages count. `kernelReload`: the relay said the kernel left for a hot reload. */
  note(message: string, kernelReload = false): void {
    if (kernelReload) this.kernelReloadUntilMs = this.now() + kernelReloadWindowMs
    if (!isKernelTargetAwayMessage(message)) return
    const ref = this.deps.targetRef?.()
    if (ref) markKernelTargetAway(ref)
    // A connect let through on the lag clock alone and refused again: the kernel is
    // still away, so hold for a longer lag window instead of refusing a socket per retry.
    if (this.awaySinceMs === null || this.admittedOnLag) {
      this.lagRefusals = this.admittedOnLag ? this.lagRefusals + 1 : 0
      this.awaySinceMs = this.now()
      this.offlineSeen = false
      this.admittedOnLag = false
    }
  }

  noteConnected(): void {
    const ref = this.deps.targetRef?.()
    if (ref) clearKernelTargetAway(ref)
    this.connectionEpoch += 1
    this.lagRefusals = 0
    this.awaySinceMs = null
    this.offlineSeen = false
    this.admittedOnLag = false
    this.kernelReloadUntilMs = 0
    this.answers.forget()
  }

  /**
   * Resolves when a relay connect may be attempted; throws while the target is away.
   * Returns why a connect is let through while the target was noted away (for diagnostics).
   */
  async admit(): Promise<"kernel-reload" | "probe-failed" | "online-after-offline" | "lag-elapsed" | null> {
    // The relay itself answers whether a reloading kernel is back yet; the Cloud would only lag behind it.
    if (this.now() < this.kernelReloadUntilMs) return "kernel-reload"
    if (this.awaySinceMs === null) return null
    const epoch = this.connectionEpoch
    // Every connect loop and queued command of the page asks here, and the Cloud answers the same way each time: the page asks it on
    // its own pace, whatever the answer, and every asker shares the one in flight or the last.
    try {
      await this.answers.ask(this.deps.probe)
    } catch (error) {
      if (this.connectionEpoch !== epoch) return this.awaySinceMs === null ? null : this.admit()
      // A Cloud outage or auth problem says nothing about the kernel: try the relay.
      if (!isKernelTargetAwayMessage(error instanceof Error ? error.message : String(error))) return "probe-failed"
      this.offlineSeen = true
      throw error
    }
    if (this.connectionEpoch !== epoch || this.awaySinceMs === null) {
      return this.awaySinceMs === null ? null : this.admit()
    }
    if (!this.offlineSeen && this.now() - this.awaySinceMs < Math.min(presenceLagMs * 2 ** this.lagRefusals, maximumLagHoldMs)) {
      throw new Error("target daemon is not connected to relay")
    }
    this.admittedOnLag = !this.offlineSeen
    return this.offlineSeen ? "online-after-offline" : "lag-elapsed"
  }

  private now(): number {
    return this.deps.nowMs?.() ?? Date.now()
  }
}
