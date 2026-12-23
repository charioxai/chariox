// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ChromeWindow } from "./controller.js"

export const WINDOW_REBIND_HOLD_MS = 3000

/** a live resize retires Chrome's window binding until the kernel rebinds it (well under a second).
 * The layout keeps the last window of the same browser generation meanwhile: dropping the band would change the
 * page area and ask for another resize, which retires the binding again. A binding that does not return in time is let go. */
export class WindowRebindHold {
  private held: { generation: number; window: ChromeWindow; since: number | null } | null = null
  constructor(private readonly now: () => number = () => performance.now()) {}
  resolve(live: ChromeWindow | null, generation: number | null, holds: boolean): { window: ChromeWindow | null; rebinding: boolean } {
    if (live) {
      this.held = generation !== null ? { generation, window: live, since: null } : null
      return { window: live, rebinding: false }
    }
    if (!holds || !this.held || this.held.generation !== generation) { this.held = null; return { window: null, rebinding: false } }
    this.held.since ??= this.now()
    const rebinding = this.now() - this.held.since < WINDOW_REBIND_HOLD_MS
    if (!rebinding) { this.held = null; return { window: null, rebinding: false } }
    return { window: this.held.window, rebinding: true }
  }
}

export const BAND_OFFER_WAIT_MS = 2000

/** the page area is only final once Chrome's band settled: painted for this window, held through a
 * rebind, known unavailable (the client strip stays), or never offered. Resizing before that sizes the window for a
 * layout that is about to change, and that resize retires the band again. */
export function bandLayoutSettled(band: { capable: boolean; key: string; paintedKey: string | null; rebinding: boolean; unavailable: boolean; unofferedFor: number | null }): boolean {
  if (!band.capable || band.rebinding || band.unavailable) return true
  if (band.key) return band.paintedKey === band.key
  return band.unofferedFor !== null && band.unofferedFor >= BAND_OFFER_WAIT_MS
}
