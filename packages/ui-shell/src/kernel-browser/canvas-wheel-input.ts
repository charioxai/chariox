// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { WheelScrollAccumulator } from "../screenshot/wheel-scroll.js"
import { browserInputPoint, browserMirrorViewport, type BrowserViewport } from "./input.js"

// each mounted tab/generation retains its own subpixel motion.
export function bindBrowserCanvasWheel(canvas: HTMLCanvasElement, send: (input: KernelBrowserInput) => void, viewport: () => BrowserViewport | null = () => browserMirrorViewport): () => void {
  const wheel = new WheelScrollAccumulator()
  let lastViewport: BrowserViewport | null = null
  const onWheel = (event: WheelEvent) => {
    if (!event.isTrusted || event.ctrlKey) return
    const bounds = canvas.getBoundingClientRect()
    const live = viewport()
    if (live && live.width > 0 && live.height > 0) lastViewport = live
    const page = (live && live.width > 0 && live.height > 0 ? live : lastViewport)
      ?? (bounds.width > 0 && bounds.height > 0 ? { width: Math.round(bounds.width), height: Math.round(bounds.height) } : null)
    if (!page) return
    const point = browserInputPoint(bounds, event.clientX, event.clientY, page)
    if (!point) return
    event.preventDefault()
    const shiftHorizontal = event.shiftKey && !event.deltaX
    const delta = wheel.take(shiftHorizontal ? event.deltaY : event.deltaX, shiftHorizontal ? 0 : event.deltaY, event.deltaMode, page)
    if (delta) send({kind:"scroll",...point,...delta})
  }
  canvas.addEventListener("wheel", onWheel, {passive:false})
  return () => canvas.removeEventListener("wheel", onWheel)
}
