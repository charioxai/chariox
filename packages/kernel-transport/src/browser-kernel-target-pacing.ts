// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { retryDelayAfter } from "./retry-delays.js"
import { isKernelTargetAwayMessage } from "./browser-kernel-errors.js"
import { pageRuntimeState } from "./page-runtime-state.js"

/**
 * A page holds several clients to one kernel (the Room list, the Prompt bar, every Room window), and each one has commands
 * and connect loops of its own. When the kernel is down they all ask the Cloud the same things, and the Cloud answers the same
 * way every time, so the page asks at most once per interval and the others share the answer.
 */

/** How long the Cloud's answer to a presence question stands when it did not refuse; a refusal stands for a growing pause. */
export const presenceAnswerMs = 10_000
/** At most one forced refresh of the relay endpoints per this long, for the whole page. */
export const failureRefreshIntervalMs = 10_000

/** One question put to the Cloud for the whole page: the answer in flight, or the last one while its pause lasts, is every asker's answer. */
export class PacedQuestion {
  private pending: Promise<void> | null = null
  private answer: { readonly until: number; readonly error: Error | null } | null = null
  private refusals = 0
  private generation = 0

  constructor(private readonly nowMs: () => number = Date.now) {}

  ask(question: () => Promise<void>): Promise<void> {
    if (this.pending) return this.pending
    if (this.answer && this.nowMs() < this.answer.until) return this.answer.error ? Promise.reject(this.answer.error) : Promise.resolve()
    const gen = this.generation
    let attempt: Promise<void>
    try { attempt = question() } catch (error) { attempt = Promise.reject(error) }
    const asked = attempt.then(
      () => {
        if (this.generation !== gen) return
        this.refusals = 0
        this.answer = { until: this.nowMs() + presenceAnswerMs, error: null }
      },
      (error: unknown) => {
        const failure = error instanceof Error ? error : new Error(String(error))
        if (this.generation === gen) {
          // A refusal means the kernel is offline and is asked again on a growing pause; any other failure says nothing of the kernel.
          const pause = isKernelTargetAwayMessage(failure.message) ? retryDelayAfter(++this.refusals) : presenceAnswerMs
          this.answer = { until: this.nowMs() + pause, error: failure }
        }
        throw failure
      },
    ).finally(() => { if (this.pending === asked) this.pending = null })
    this.pending = asked
    return asked
  }

  /** The kernel is connected: whatever the Cloud last said is old. */
  forget(): void {
    this.generation += 1
    this.pending = null
    this.answer = null
    this.refusals = 0
  }
}

/** Lets the first caller of each interval through and turns the others away. */
export class IntervalGate {
  private lastAtMs: number | null = null

  constructor(private readonly intervalMs: number) {}

  passes(atMs: number): boolean {
    if (this.lastAtMs !== null && atMs - this.lastAtMs < this.intervalMs) return false
    this.lastAtMs = atMs
    return true
  }
}

export type KernelTargetPace = {
  readonly presence: PacedQuestion
  readonly failureRefreshes: IntervalGate
  /** Incremented whenever any client in this page learns this kernel hot-reloaded (`kernel_reload: true`). */
  readonly reloadEpoch: () => number
  readonly noteKernelReload: () => void
  readonly onKernelReload: (listener: () => void) => () => void
}

/** What one page has asked the Cloud about each of its kernels, by target. */
export class KernelTargetPacing {
  private readonly targets = new Map<string, KernelTargetPace>()

  constructor(private readonly nowMs: () => number = Date.now) {}

  of(target: string): KernelTargetPace {
    let pace = this.targets.get(target)
    if (!pace) {
      let epoch = 0
      const reloadListeners = new Set<() => void>()
      pace = {
        presence: new PacedQuestion(this.nowMs),
        failureRefreshes: new IntervalGate(failureRefreshIntervalMs),
        reloadEpoch: () => epoch,
        noteKernelReload: () => {
          epoch += 1
          for (const listener of [...reloadListeners]) listener()
        },
        onKernelReload: (listener) => {
          reloadListeners.add(listener)
          return () => { reloadListeners.delete(listener) }
        },
      }
      this.targets.set(target, pace)
    }
    return pace
  }
}

/** The pacing shared by every client of this page. */
export const pageKernelTargetPacing = (): KernelTargetPacing => pageRuntimeState("kernel-target-pacing", () => new KernelTargetPacing())
