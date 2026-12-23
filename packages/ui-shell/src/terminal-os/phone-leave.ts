// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { batteryMode } from "./battery-mode.js"

/** A surface that is gone is taken away by its movement's end, and at the latest after this long (ms). */
const latest = 600

/**
 * A closed phone surface moves out instead of vanishing (row 1394). Call it from the layout cleanup of the surface: React then lets go of `layer`,
 * and the same element goes back for the length of its movement, without input, focus or name, so the next touch reaches what is below at once.
 * `scroller` keeps its place. In the saving mode, and where the person wants no movement, the surface is just gone.
 */
export function leaveMoving(layer: HTMLElement, scroller: HTMLElement | null = null, topLayer = false): void {
  const doc = layer.ownerDocument, host = layer.parentElement
  if (!host || typeof layer.animate !== "function" || batteryMode(doc) === "saving" || !doc.defaultView?.matchMedia?.("(max-width: 700px) and (prefers-reduced-motion: no-preference)")?.matches) return
  const top = scroller?.scrollTop ?? 0
  queueMicrotask(() => {
    if (layer.isConnected || !host.isConnected) return
    for (const named of [layer, ...layer.querySelectorAll("[aria-modal]")]) named.removeAttribute("aria-modal")
    layer.inert = true
    layer.setAttribute("aria-hidden", "true")
    layer.dataset.leaving = ""
    host.append(layer)
    if (topLayer && layer.showPopover) { layer.popover = "manual"; layer.showPopover() }
    if (scroller && top) scroller.scrollTop = top
    const gone = () => { clearTimeout(timer); layer.remove() }
    const timer = setTimeout(gone, latest)
    layer.addEventListener("animationend", event => { if (event.target === layer && !event.pseudoElement) gone() })
  })
}
