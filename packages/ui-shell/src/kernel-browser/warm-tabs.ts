// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Row 486: recently shown Tabs stay warm, i.e. mounted and hidden
 * with their painted page kept, so switching back to one is immediate. Like Chrome's Memory Saver, which keeps
 * background tabs until the device runs short of memory and then discards the least recently used one (it reloads on
 * activation), the limit is memory, not a count:
 * - a warm Tab costs this viewer about WARM_VIEW_MB (measured: viewer renderer PSS per warm Tab, 8 real pages,
 *   25 MB at density 1 and 29 MB at density 2);
 * - warm Tabs may use WARM_SHARE of the device's memory (`navigator.deviceMemory`, rounded by the browser; 4 GB when
 *   unknown): 4 GB keeps 8 Tabs warm at density 1 and 6 at density 2, 8 GB keeps 16 and 13, more reaches the ceiling;
 * - under memory pressure (this page's JS heap over PRESSURE of its limit, where Chrome reports it) only the floor stays;
 * - the floor is WARM_FLOOR (what the Browser always kept) and the ceiling WARM_CEILING;
 * - the shown Tab is never counted or evicted, nor a warm Tab playing video or audio;
 * - an evicted Tab warms again when it is shown, or when the pointer rests on its tab for HOVER_WARM_MS.
 * A hidden Tab gives its kernel stream back after a grace (page-runtime hideGraceMs) and keeps only its painted page,
 * so warm Tabs cost the viewer's memory, not the kernel's. */
export const WARM_VIEW_MB: Record<1 | 2, number> = { 1: 25, 2: 30 }
export const WARM_SHARE = 0.05
export const WARM_FLOOR = 3
export const WARM_CEILING = 16
export const PRESSURE = 0.75
export const HOVER_WARM_MS = 200

export type MemorySignals = { deviceMemoryGb: number | null; heapUsed: number | null; heapLimit: number | null }

const positiveFinite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value) && value > 0
const nonNegativeFinite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value) && value >= 0

export function memorySignals(): MemorySignals {
  const nav = globalThis.navigator as (Navigator & { deviceMemory?: number }) | undefined
  const heap = (globalThis.performance as (Performance & { memory?: { usedJSHeapSize: number; jsHeapSizeLimit: number } }) | undefined)?.memory
  return {
    deviceMemoryGb: positiveFinite(nav?.deviceMemory) ? nav.deviceMemory : null,
    heapUsed: nonNegativeFinite(heap?.usedJSHeapSize) ? heap.usedJSHeapSize : null,
    heapLimit: positiveFinite(heap?.jsHeapSizeLimit) ? heap.jsHeapSizeLimit : null,
  }
}

/** How many Tabs besides the shown one stay warm on this device now. */
export function warmBudget(deviceScaleFactor: 1 | 2, signals: MemorySignals = memorySignals()): number {
  if (nonNegativeFinite(signals.heapUsed) && positiveFinite(signals.heapLimit) && signals.heapUsed / signals.heapLimit > PRESSURE) return WARM_FLOOR
  const memoryGb = positiveFinite(signals.deviceMemoryGb) ? signals.deviceMemoryGb : 4
  const views = Math.floor(memoryGb * 1024 * WARM_SHARE / WARM_VIEW_MB[deviceScaleFactor])
  return Math.max(WARM_FLOOR, Math.min(WARM_CEILING, views))
}

/** The warm Tabs to keep, most recently shown first: every playing one, then the others up to the budget. */
export function keepWarm<T>(recentFirst: readonly T[], budget: number, playing: (view: T) => boolean): T[] {
  const limit = Number.isFinite(budget) ? Math.max(0, Math.floor(budget)) : 0
  const kept: T[] = []
  let others = 0
  for (const view of recentFirst) {
    if (playing(view)) kept.push(view)
    else if (others < limit) { kept.push(view); others++ }
  }
  return kept
}
