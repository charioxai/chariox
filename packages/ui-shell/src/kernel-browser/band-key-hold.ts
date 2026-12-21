// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import type { BrowserViewport } from "./input.js"

const WHEEL_STEP_MAX = 10_000
const clampWheel = (value: number) => Math.max(-WHEEL_STEP_MAX, Math.min(WHEEL_STEP_MAX, Math.trunc(value)))

function isBandControlKey(input: KernelBrowserInput): boolean {
  if (input.kind !== "key") return false
  if (input.key === "Escape") return true
  const modifiers = "modifiers" in input && typeof input.modifiers === "number" ? input.modifiers : 0
  return (modifiers & 7) !== 0
}

/** (BROWSER-UX-09): keys typed while an Enter in the band swaps the Tab's document wait here and go out in order
 * once the new document is live. Clicks and Chrome UI shortcuts (Escape, Ctrl/Alt/Meta chords) are not held: clicks aim at
 * the layout that is going away, and Chrome shortcuts control the window/omnibox immediately instead of waiting for the page.
 * Keys keep queueing behind held ones until `release`, so a key typed just after the swap cannot overtake those typed during it. */
export class BandKeyHold {
  private held: KernelBrowserInput[] = []
  constructor(private readonly max = 256) {}

  /** True when the input waits here; the caller sends it only when this returns false. */
  take(input: KernelBrowserInput, holding: boolean): boolean {
    if (input.kind !== "text" && input.kind !== "key") return false
    if (isBandControlKey(input)) {
      this.held.length = 0
      return false
    }
    if (!holding && !this.held.length) return false
    if (this.held.length < this.max) this.held.push(input)
    return true
  }

  clear(): void { this.held.length = 0 }

  release(): KernelBrowserInput[] { return this.held.splice(0) }
}

export type BandScrollInput = Extract<KernelBrowserInput, { kind: "scroll" }>

/** Holds coalesced wheel motion over the Chrome band during a Tab or resize rebind until the replacement frame paints. */
export class BandWheelHold {
  private held: { input: BandScrollInput; at: number; aim: BrowserViewport } | null = null
  constructor(private readonly now: () => number = () => performance.now(), private readonly maxAgeMs = 2000) {}

  get pending(): boolean { return this.held !== null }

  push(input: BandScrollInput, aim: BrowserViewport): boolean {
    if (!Number.isFinite(aim.width) || !Number.isFinite(aim.height) || aim.width < 1 || aim.height < 1) return false
    const now = this.now()
    if (this.held && now - this.held.at <= this.maxAgeMs && this.held.aim.width === aim.width && this.held.aim.height === aim.height) {
      this.held = {
        ...this.held,
        input: {
          ...input,
          delta_x: clampWheel(this.held.input.delta_x + input.delta_x),
          delta_y: clampWheel(this.held.input.delta_y + input.delta_y),
        },
      }
      return true
    }
    this.held = {
      input: { ...input, delta_x: clampWheel(input.delta_x), delta_y: clampWheel(input.delta_y) },
      at: now,
      aim: { width: aim.width, height: aim.height },
    }
    return true
  }

  drain(aim: BrowserViewport | null): BandScrollInput | null {
    const entry = this.held
    this.held = null
    if (!entry || !aim || !Number.isFinite(aim.width) || !Number.isFinite(aim.height) || aim.width < 1 || aim.height < 1) return null
    if (this.now() - entry.at > this.maxAgeMs) return null
    if (entry.aim.height !== aim.height) return null
    if (entry.input.delta_x === 0 && entry.input.delta_y === 0) return null
    return {
      ...entry.input,
      x: Math.max(0, Math.min(aim.width - 1, entry.input.x)),
      y: Math.max(0, Math.min(aim.height - 1, entry.input.y)),
    }
  }

  clear(): void { this.held = null }
}
