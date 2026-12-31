// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { WheelScrollAccumulator } from "../screenshot/wheel-scroll.js"
import { browserInputPoint, browserMirrorViewport, type BrowserViewport } from "./input.js"

// each mounted tab/generation retains its own subpixel motion.
export function bindBrowserCanvasWheel(canvas: HTMLCanvasElement, send: (input: KernelBrowserInput) => void, viewport: () => BrowserViewport | null = () => browserMirrorViewport): () => void {
  const wheel = new WheelScrollAccumulator()
  const onWheel = (event: WheelEvent) => {
    if (!event.isTrusted || event.ctrlKey) return
    const shiftHorizontal = event.shiftKey && !event.deltaX
    const rawDx = shiftHorizontal ? event.deltaY : event.deltaX
    const rawDy = shiftHorizontal ? 0 : event.deltaY
    // Row 3289: inside an embedded Browser card in a Room strip, let clearly horizontal swipes
    // pass to the Room strip instead of swallowing them on the video canvas.
    if (
      (event.shiftKey || (Math.abs(rawDx) >= 2 * Math.abs(rawDy) && Math.abs(rawDx) > 0))
      && canvas.closest(".interaction-browser-region")
      && canvas.closest(".room-strip")
    ) {
      return
    }
    const bounds = canvas.getBoundingClientRect()
    const page = viewport()
    if (!page) return
    const point = browserInputPoint(bounds, event.clientX, event.clientY, page)
    if (!point) return
    event.preventDefault()
    const delta = wheel.take(rawDx, rawDy, event.deltaMode, page)
    if (delta) send({kind:"scroll",...point,...delta})
  }
  canvas.addEventListener("wheel", onWheel, {passive:false})
  return () => canvas.removeEventListener("wheel", onWheel)
}
