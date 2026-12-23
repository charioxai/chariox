// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The window switcher collapses to a menu when its tab strip overflows. The
// platform supplies the measurements and the observers.

export interface OverflowObserver {
  area: { readonly clientWidth: number }
  strip: { readonly scrollWidth: number }
  onChange(collapsed: boolean): void
  /** Returns how to stop observing, or nothing when the platform cannot observe sizes. */
  observeResize(sync: () => void): (() => void) | void
  observeContent(sync: () => void): (() => void) | void
  requestFrame(sync: () => void): void
}

export function observeWindowSwitcherOverflow({ area, strip, onChange, observeResize, observeContent, requestFrame }: OverflowObserver): () => void {
  let lastCollapsed: boolean | null = null
  const sync = () => {
    const collapsed = strip.scrollWidth > area.clientWidth + 0.5
    if (collapsed === lastCollapsed) return
    lastCollapsed = collapsed
    onChange(collapsed)
  }
  const stopResize = observeResize(sync)
  const stopContent = observeContent(sync)
  // A resize observer's first notice comes once the browser has laid the strip out; reading it in a frame before that lays the page out once more.
  if (!stopResize) requestFrame(sync)
  return () => {
    stopResize?.()
    stopContent?.()
  }
}
