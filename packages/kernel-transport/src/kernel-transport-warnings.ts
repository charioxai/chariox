// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// A kernel that stays down makes every lane report the same failure again and again. The console gets the first warning of
// each kind in full; later ones are counted and summarised once per window, so a dead kernel costs a few lines, not a flood.
export const transportWarningWindowMs = 30_000

export class TransportWarningLimiter {
  private readonly seen = new Set<string>()
  private repeats = new Map<string, number>()
  private timer: ReturnType<typeof setTimeout> | null = null
  private disposed = false

  constructor(
    private readonly summarise: (repeats: Readonly<Record<string, number>>) => void,
    private readonly timers: Pick<typeof globalThis, "setTimeout" | "clearTimeout"> = globalThis,
    private readonly windowMs = transportWarningWindowMs,
  ) {}

  /** True for the first warning of its kind: log it in full. Any other is counted for the next summary. */
  admit(event: string): boolean {
    if (this.disposed) return false
    if (!this.seen.has(event)) { this.seen.add(event); return true }
    this.repeats.set(event, (this.repeats.get(event) ?? 0) + 1)
    this.timer ??= this.timers.setTimeout(() => {
      this.timer = null
      if (this.disposed) return
      const counted = Object.fromEntries(this.repeats)
      this.repeats = new Map()
      this.summarise(counted)
    }, this.windowMs)
    return false
  }

  dispose(): void {
    this.disposed = true
    if (this.timer !== null) this.timers.clearTimeout(this.timer)
    this.timer = null
    this.repeats = new Map()
  }
}
