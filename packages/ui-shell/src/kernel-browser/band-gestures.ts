// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { roomDisplayGeometry } from "../react/terminal/room-display-geometry.js"
import { browserInputPoint, type BrowserViewport } from "./input.js"

/** A primary click taken before the band's first frame: the band size it lands at is known only once that frame arrives. */
export type UnplacedClick = (viewport: BrowserViewport) => KernelBrowserInput | null

/** Chrome's tab strip height in the band (CSS px): a drag there reorders Tabs. */
export const STRIP_HEIGHT = 41

/** (BROWSER-UX-14): the band's pointer gestures. Primary clicks always; with
 * protocol 530 also, like Chrome's own strip, middle-click (close a Tab), right-click (Chrome's
 * menu) and a drag along the strip (reorder; kept on the strip so a Tab never tears off). */
export function bindBandGestures(canvas: HTMLCanvasElement, send: (input: KernelBrowserInput) => void, viewport: () => BrowserViewport | null, gestures: boolean, hold: (click: UnplacedClick) => void): () => void {
  let pressed: { x: number; y: number; clientX: number; pointerId: number } | null = null, dragged = false
  let dragResetTimer: ReturnType<typeof setTimeout> | undefined
  const clearDragReset = () => { if (dragResetTimer !== undefined) { clearTimeout(dragResetTimer); dragResetTimer = undefined } }
  const point = (event: MouseEvent) => {
    const page = viewport()
    return event.isTrusted && page ? browserInputPoint(canvas.getBoundingClientRect(), event.clientX, event.clientY, page) : null
  }
  const click = (event: MouseEvent) => {
    if (dragged) { clearDragReset(); dragged = false; return }
    // A click on the band before its first frame (a panel just opened) waits for that frame, at the box it was aimed in.
    if (event.isTrusted && !viewport()) {
      const bounds = canvas.getBoundingClientRect(), { clientX, clientY } = event
      hold(page => { const at = browserInputPoint(bounds, clientX, clientY, page); return at ? { kind: "click", ...at } : null })
      return
    }
    const at = point(event)
    if (at) send({ kind: "click", ...at })
  }
  const releaseCapture = (pointerId: number) => {
    if (canvas.hasPointerCapture?.(pointerId) === false) return
    try { canvas.releasePointerCapture?.(pointerId) } catch { /* capture may already be released */ }
  }
  const finish = (event: PointerEvent) => {
    const start = pressed, page = viewport(); pressed = null
    if (start) releaseCapture(start.pointerId)
    if (!start || !page || Math.abs(event.clientX - start.clientX) < 6) return
    const bounds = canvas.getBoundingClientRect()
    const geometry = roomDisplayGeometry(bounds, page, page)
    if (!geometry) return
    const clampedX = Math.min(Math.max(event.clientX, bounds.x + geometry.left), bounds.x + geometry.left + Math.max(0, geometry.width - 1))
    const midY = bounds.y + geometry.top + geometry.height / 2
    const at = browserInputPoint(bounds, clampedX, midY, page)
    if (!at) return
    dragged = true
    clearDragReset()
    dragResetTimer = setTimeout(() => { dragResetTimer = undefined; dragged = false }, 0)
    send({ kind: "drag", x: start.x, y: start.y, to_x: at.x, to_y: start.y })
  }
  const down = (event: PointerEvent) => {
    if (!event.isTrusted) return
    if (event.button === 1) event.preventDefault() // no autoscroll
    if (pressed && event.pointerId !== pressed.pointerId) return
    if (event.button !== 0) { if (!pressed) { clearDragReset(); dragged = false }; return }
    clearDragReset(); dragged = false
    const at = gestures ? point(event) : null
    pressed = at && at.y < STRIP_HEIGHT ? { ...at, clientX: event.clientX, pointerId: event.pointerId } : null
    if (pressed) canvas.setPointerCapture?.(event.pointerId)
  }
  const move = (event: PointerEvent) => {
    if (!event.isTrusted || !pressed || event.pointerId !== pressed.pointerId) return
    if (event.pointerType !== "touch" && typeof event.buttons === "number" && (event.buttons & 1) === 0) finish(event)
  }
  const up = (event: PointerEvent) => {
    if (!event.isTrusted || !pressed || event.pointerId !== pressed.pointerId) return
    if (typeof event.buttons === "number" && (event.buttons & 1) !== 0) return
    finish(event)
  }
  const cancel = (event: PointerEvent) => {
    if (!event.isTrusted || !pressed || event.pointerId !== pressed.pointerId) return
    const id = pressed.pointerId
    pressed = null; clearDragReset(); dragged = false
    releaseCapture(id)
  }
  const middle = (event: MouseEvent) => {
    if (event.button !== 1) return
    event.preventDefault()
    const at = gestures ? point(event) : null
    if (at) send({ kind: "click", ...at, button: "middle" })
  }
  const menu = (event: MouseEvent) => {
    event.preventDefault()
    const at = gestures ? point(event) : null
    if (at) send({ kind: "click", ...at, button: "right" })
  }
  const listeners = [["click", click], ["pointerdown", down], ["pointermove", move], ["pointerup", up], ["pointercancel", cancel], ["auxclick", middle], ["contextmenu", menu]] as const
  for (const [type, listener] of listeners) canvas.addEventListener(type, listener as EventListener)
  return () => {
    if (pressed) { const id = pressed.pointerId; pressed = null; releaseCapture(id) }
    clearDragReset()
    for (const [type, listener] of listeners) canvas.removeEventListener(type, listener as EventListener)
  }
}
