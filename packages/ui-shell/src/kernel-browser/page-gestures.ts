// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { roomDisplayGeometry } from "../react/terminal/room-display-geometry.js"
import { WheelScrollAccumulator } from "../screenshot/wheel-scroll.js"
import { browserInputPoint, type BrowserViewport } from "./input.js"
import { browserCanvasInputState } from "./canvas-text-input.js"

const TOUCH_SCROLL_SLOP_PX = 12

/** (protocol 530, coordinator 15:08Z): pointer gestures on the page's video. A click,
 * single-finger touch scrolling (rAF-coalesced, 12 px tap slop), and with 530 a mouse primary-button drag (select text, e.g. for a
 * Note while the page shows video); the end point is kept inside the painted page rect so the drag never drops on letterbox bars.
 * With `holds` (protocol 1089) a mouse's or pen's primary button goes down when the finger does and up when it does; touch stays a
 * whole tap, because a finger that comes down may be about to scroll. */
export function bindPageGestures(canvas: HTMLCanvasElement, send: (input: KernelBrowserInput) => void, viewport: () => BrowserViewport | null, drags: boolean, onContextMenu?: (request: { clientX: number; clientY: number }) => void, holds = false): () => void {
  let pressed: { x: number; y: number; clientX: number; clientY: number; pointerId: number } | null = null, dragged = false
  let dragResetTimer: ReturnType<typeof setTimeout> | undefined
  const clearDragReset = () => { if (dragResetTimer !== undefined) { clearTimeout(dragResetTimer); dragResetTimer = undefined } }
  const scheduleDragReset = () => { clearDragReset(); dragResetTimer = setTimeout(() => { dragResetTimer = undefined; dragged = false }, 0) }
  let touch: { id: number; startX: number; startY: number; lastX: number; lastY: number; x: number; y: number; moved: boolean; wheel: WheelScrollAccumulator; pendingX: number; pendingY: number; page: BrowserViewport | null; bounds: DOMRect } | null = null
  let held: { press: number; pointerId: number; x: number; y: number; next?: { x: number; y: number } } | null = null, presses = 0, moveFrame = 0
  let scrollFrame = 0
  const cancelScrollFrame = () => {
    if (!scrollFrame) return
    if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(scrollFrame)
    scrollFrame = 0
  }
  const flushTouchScroll = () => {
    cancelScrollFrame()
    if (!touch || !touch.page || (touch.pendingX === 0 && touch.pendingY === 0)) return
    const dx = touch.pendingX, dy = touch.pendingY
    touch.pendingX = 0; touch.pendingY = 0
    const delta = touch.wheel.take(dx, dy, 0, touch.page)
    if (delta) send({ kind: "scroll", x: touch.x, y: touch.y, ...delta })
  }
  const point = (event: MouseEvent) => {
    const page = viewport()
    return event.isTrusted && page ? browserInputPoint(canvas.getBoundingClientRect(), event.clientX, event.clientY, page) : null
  }
  const click = (event: MouseEvent) => {
    if (dragged) { clearDragReset(); dragged = false; return }
    const at = point(event)
    if (!at) return
    if (!browserCanvasInputState(canvas).focused) canvas.focus?.({ preventScroll: true })
    send({ kind: "click", ...at })
  }
  const releaseCapture = (pointerId: number) => {
    if (canvas.hasPointerCapture?.(pointerId) === false) return
    try { canvas.releasePointerCapture?.(pointerId) } catch { /* capture may already be released */ }
  }
  // The finger's place, kept on the painted page.
  const clamped = (event: PointerEvent) => {
    const page = viewport(), bounds = canvas.getBoundingClientRect(), geometry = page ? roomDisplayGeometry(bounds, page, page) : null
    if (!page || !geometry) return null
    const clamp = (v: number, lo: number, size: number) => Math.min(Math.max(v, lo), lo + Math.max(0, size - 1))
    return browserInputPoint(bounds, clamp(event.clientX, bounds.x + geometry.left, geometry.width), clamp(event.clientY, bounds.y + geometry.top, geometry.height), page)
  }
  const flushMove = () => {
    if (moveFrame && typeof cancelAnimationFrame === "function") cancelAnimationFrame(moveFrame)
    moveFrame = 0
    if (!held?.next) return
    const next = held.next; delete held.next
    if (next.x === held.x && next.y === held.y) return
    Object.assign(held, next); send({ kind: "press", phase: "move", press: held.press, ...next })
  }
  // The one end of a held press: the finger's own release, or `cancel` for everything else that takes the pointer away.
  const letGo = (phase: "up" | "cancel", at?: { x: number; y: number } | null) => {
    if (!held) return
    if (phase === "up") flushMove()
    if (moveFrame && typeof cancelAnimationFrame === "function") cancelAnimationFrame(moveFrame)
    moveFrame = 0
    const { press, x, y, pointerId } = held; held = null
    send({ kind: "press", phase, press, ...(at ?? { x, y }) })
    releaseCapture(pointerId)
    // The browser's own click of this press has already been made on the page.
    dragged = true; scheduleDragReset()
  }
  const giveUp = () => letGo("cancel")
  const finish = (event: PointerEvent) => {
    const start = pressed, page = viewport(); pressed = null
    if (start) releaseCapture(start.pointerId)
    // The page copy took this canvas's place while the button was down: no click follows, and a hidden canvas has no place.
    if (start && canvas.hidden) { if (Math.hypot(event.clientX - start.clientX, event.clientY - start.clientY) < 5) send({ kind: "click", x: start.x, y: start.y }); return }
    if (!start || !page || Math.hypot(event.clientX - start.clientX, event.clientY - start.clientY) < 5) return
    const bounds = canvas.getBoundingClientRect()
    const geometry = roomDisplayGeometry(bounds, page, page)
    if (!geometry) return
    const clamp = (v: number, lo: number, size: number) => Math.min(Math.max(v, lo), lo + Math.max(0, size - 1))
    const at = browserInputPoint(bounds, clamp(event.clientX, bounds.x + geometry.left, geometry.width), clamp(event.clientY, bounds.y + geometry.top, geometry.height), page)
    if (!at) return
    dragged = true
    scheduleDragReset()
    send({ kind: "drag", x: start.x, y: start.y, to_x: at.x, to_y: at.y })
  }
  const down = (event: PointerEvent) => {
    if (!event.isTrusted) return
    if (pressed && event.pointerId !== pressed.pointerId || held && event.pointerId !== held.pointerId) return
    if (event.button !== 0 || event.pointerType === "touch") { if (!pressed) { clearDragReset(); dragged = false }; return }
    clearDragReset(); dragged = false
    // Control with the primary button is a right click on a Mac: it stays the browser's own gesture.
    if (holds && !event.ctrlKey) {
      giveUp()
      const at = point(event)
      if (!at) return
      if (!browserCanvasInputState(canvas).focused) canvas.focus?.({ preventScroll: true })
      clearDragReset(); dragged = false
      held = { press: ++presses, pointerId: event.pointerId, ...at }
      canvas.setPointerCapture?.(event.pointerId)
      send({ kind: "press", phase: "down", press: held.press, ...at })
      return
    }
    const at = drags ? point(event) : null
    pressed = at ? { ...at, clientX: event.clientX, clientY: event.clientY, pointerId: event.pointerId } : null
    if (pressed) canvas.setPointerCapture?.(event.pointerId)
  }
  const move = (event: PointerEvent) => {
    if (held && event.isTrusted && event.pointerId === held.pointerId) {
      if (typeof event.buttons === "number" && (event.buttons & 1) === 0) { letGo("up", clamped(event)); return }
      const at = clamped(event)
      if (!at) return
      held.next = at
      if (typeof requestAnimationFrame !== "function") flushMove()
      else if (!moveFrame) moveFrame = requestAnimationFrame(() => { moveFrame = 0; flushMove() })
      return
    }
    if (!pressed || event.pointerId !== pressed.pointerId) return
    // Mouse button chord: releasing the primary button while another button stays held emits pointermove with buttons & 1 === 0.
    if (event.isTrusted && event.pointerType !== "touch" && typeof event.buttons === "number" && (event.buttons & 1) === 0) finish(event)
  }
  const up = (event: PointerEvent) => {
    if (held && event.isTrusted && event.pointerId === held.pointerId) {
      if (typeof event.buttons !== "number" || (event.buttons & 1) === 0) letGo("up", clamped(event))
      return
    }
    if (!event.isTrusted || !pressed || event.pointerId !== pressed.pointerId) return
    if (typeof event.buttons === "number" && (event.buttons & 1) !== 0) return
    finish(event)
  }
  const cancel = (event: PointerEvent) => {
    if (held && event.pointerId === held.pointerId) { giveUp(); return }
    if (!event.isTrusted || !pressed || event.pointerId !== pressed.pointerId) return
    const id = pressed.pointerId
    pressed = null; clearDragReset(); dragged = false
    releaseCapture(id)
  }
  const mousedown = (event: MouseEvent) => {
    if (event.isTrusted && event.button === 1) event.preventDefault()
  }
  const auxclick = (event: MouseEvent) => {
    if (event.button !== 1) return
    event.preventDefault()
    const at = point(event)
    if (at) send({ kind: "click", ...at, button: "middle" })
  }
  const contextmenu = (event: MouseEvent) => {
    event.preventDefault()
    if (event.isTrusted) onContextMenu?.({ clientX: event.clientX, clientY: event.clientY })
  }
  const touchstart = (event: TouchEvent) => {
    flushTouchScroll()
    clearDragReset(); dragged = false
    if (!event.isTrusted || event.touches.length !== 1) { touch = null; return }
    const active = event.touches[0], page = viewport()
    const bounds = active && page ? canvas.getBoundingClientRect() : null
    const at = active && page && bounds ? browserInputPoint(bounds, active.clientX, active.clientY, page) : null
    touch = active && at && bounds ? { id: active.identifier, startX: active.clientX, startY: active.clientY, lastX: active.clientX, lastY: active.clientY, x: at.x, y: at.y, moved: false, wheel: new WheelScrollAccumulator(), pendingX: 0, pendingY: 0, page, bounds } : null
  }
  const touchmove = (event: TouchEvent) => {
    if (!event.isTrusted || !touch) return
    if (event.touches.length !== 1) { flushTouchScroll(); touch = null; return }
    const active = Array.from(event.touches).find(entry => entry.identifier === touch!.id)
    if (!active) { flushTouchScroll(); touch = null; return }
    if (!touch.moved) {
      if (Math.hypot(active.clientX - touch.startX, active.clientY - touch.startY) < TOUCH_SCROLL_SLOP_PX) return
      touch.moved = true; dragged = true
    }
    if (event.cancelable) event.preventDefault()
    const page = viewport()
    if (touch.bounds.width <= 0 || touch.bounds.height <= 0) touch.bounds = canvas.getBoundingClientRect()
    const geometry = page ? roomDisplayGeometry(touch.bounds, page, page) : null
    const dx = active.clientX - touch.lastX, dy = active.clientY - touch.lastY
    touch.lastX = active.clientX; touch.lastY = active.clientY
    if (!page || !geometry || geometry.width <= 0 || geometry.height <= 0) return
    touch.page = page
    touch.pendingX += (-dx * page.width) / geometry.width
    touch.pendingY += (-dy * page.height) / geometry.height
    if (typeof requestAnimationFrame === "function") {
      if (!scrollFrame) scrollFrame = requestAnimationFrame(() => { scrollFrame = 0; flushTouchScroll() })
    } else {
      flushTouchScroll()
    }
  }
  const finishTouch = (event: TouchEvent) => {
    flushTouchScroll()
    if (touch?.moved) scheduleDragReset()
    if (event.type === "touchcancel" || event.touches.length === 0) touch = null
  }
  const listeners = [["click", click], ["mousedown", mousedown], ["auxclick", auxclick], ["pointerdown", down], ["pointermove", move], ["pointerup", up], ["pointercancel", cancel], ["lostpointercapture", cancel], ["contextmenu", contextmenu]] as const
  const passiveTouchListeners = [["touchstart", touchstart], ["touchend", finishTouch], ["touchcancel", finishTouch]] as const
  for (const [type, listener] of listeners) canvas.addEventListener(type, listener as EventListener)
  for (const [type, listener] of passiveTouchListeners) canvas.addEventListener(type, listener as EventListener, { passive: true })
  canvas.addEventListener("touchmove", touchmove as EventListener, { passive: false })
  const view = holds ? canvas.ownerDocument?.defaultView : null
  view?.addEventListener("blur", giveUp)
  return () => {
    giveUp(); view?.removeEventListener("blur", giveUp)
    if (pressed) { const id = pressed.pointerId; pressed = null; releaseCapture(id) }
    cancelScrollFrame()
    clearDragReset()
    for (const [type, listener] of listeners) canvas.removeEventListener(type, listener as EventListener)
    for (const [type, listener] of passiveTouchListeners) canvas.removeEventListener(type, listener as EventListener)
    canvas.removeEventListener("touchmove", touchmove as EventListener)
  }
}
