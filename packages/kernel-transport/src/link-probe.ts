// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** (BROWSER-OUTAGE-RECOVERY): while the view cannot hear the kernel it asks something cheap every `intervalMs`;
 * the first answer after a failed ask means the link is back and `resumed` runs at once, instead of waiting out a long request
 * timeout. Answers that never failed change nothing (a busy page is not a lost link). */
export class LinkProbe {
  private timer: ReturnType<typeof setTimeout> | null = null
  private generation = 0
  private running = false
  private failed = false
  private heard = false

  constructor(private readonly options: { intervalMs: number; ask(): Promise<unknown>; resumed(): void; answered?(): void; failed?(): void }) {}

  get active(): boolean { return this.running }

  /** The kernel answered the latest ask of this watch: only then is it safe to send typing again. */
  get answering(): boolean { return this.heard }

  /** A live kernel reply (e.g. a replacement mirror's first packet) already proved the link is answering. */
  noteAnswer(): void {
    this.heard = true
    this.failed = false
  }

  /** `observedFailure`: the caller already saw the link fail (a lost credit, undelivered typing); the first answer then ends it. */
  start(observedFailure = false): void {
    if (this.running) {
      // A failure seen while the watch already runs still counts: the next answer ends it, and an earlier one is stale.
      if (observedFailure) { this.failed = true; this.heard = false }
      return
    }
    this.running = true
    this.failed = observedFailure
    this.heard = false
    this.schedule(this.generation)
  }

  stop(): void {
    this.generation += 1
    this.running = false
    if (this.timer) clearTimeout(this.timer)
    this.timer = null
  }

  private schedule(generation: number): void {
    if (!this.running || this.generation !== generation) return
    if (this.timer) clearTimeout(this.timer)
    this.timer = setTimeout(() => { this.timer = null; void this.probe(generation) }, this.options.intervalMs)
  }

  private async probe(generation: number): Promise<void> {
    try {
      await this.options.ask()
      if (!this.running || this.generation !== generation) return
      this.heard = true
      if (this.failed) { this.stop(); this.options.resumed(); this.options.answered?.(); return }
      this.options.answered?.()
    } catch {
      if (!this.running || this.generation !== generation) return
      this.failed = true
      this.heard = false
      this.options.failed?.()
    }
    this.schedule(generation)
  }
}
