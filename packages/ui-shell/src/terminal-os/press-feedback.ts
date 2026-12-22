// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

const controls = 'button, summary, a[href], [role="button"], [role^="menuitem"], [role="option"], [role="tab"], [role="switch"], [role="row"][tabindex], input, textarea, select'
/** A finger that begins to scroll moves within this time, so a list does not flash under it; a press is still seen well within 100 ms. */
const restingMs = 40
const movedPx = 8
/** A tap shorter than this is still seen. */
const shownMs = 90

/**
 * Marks the control under a finger as pressed (`data-pressed`, drawn by the one shared rule in button-styles.ts). A browser waits about
 * 100 ms after a touch before it applies `:active`, and a quick tap is over by then. A mouse has `:active` at once and needs no mark.
 */
export function bindPressFeedback(doc: Document): () => void {
  let press: { readonly id: number; readonly control: Element; readonly x: number; readonly y: number; frame: number } | null = null
  const view = doc.defaultView!
  const fading = new Map<Element, ReturnType<typeof setTimeout>>()
  const clear = (control: Element) => {
    const timer = fading.get(control)
    if (timer !== undefined) clearTimeout(timer)
    fading.delete(control)
    control.removeAttribute("data-pressed")
  }
  const show = () => {
    if (!press) return
    view.cancelAnimationFrame(press.frame)
    press.control.setAttribute("data-pressed", "")
  }
  const drop = () => {
    if (!press) return
    view.cancelAnimationFrame(press.frame)
    clear(press.control)
    press = null
  }
  const down = (event: PointerEvent) => {
    drop()
    const control = event.pointerType !== "mouse" && event.isPrimary ? (event.target as Element | null)?.closest?.(controls) : null
    if (!control) return
    clear(control)
    // Counted in frames: a browser holds timers back for about 100 ms after a touch, but not the frames.
    const rest = (now: number) => { if (now - event.timeStamp >= restingMs) show(); else if (press) press.frame = view.requestAnimationFrame(rest) }
    press = { id: event.pointerId, control, x: event.clientX, y: event.clientY, frame: view.requestAnimationFrame(rest) }
  }
  const move = (event: PointerEvent) => { if (press && event.pointerId === press.id && Math.hypot(event.clientX - press.x, event.clientY - press.y) > movedPx) drop() }
  const up = (event: PointerEvent) => {
    if (!press || event.pointerId !== press.id) return
    show()
    const { control } = press
    press = null
    fading.set(control, setTimeout(() => clear(control), shownMs))
  }
  const passive = { capture: true, passive: true } as const
  doc.addEventListener("pointerdown", down, passive)
  doc.addEventListener("pointermove", move, passive)
  doc.addEventListener("pointerup", up, passive)
  doc.addEventListener("pointercancel", drop, passive)
  return () => {
    drop()
    for (const control of [...fading.keys()]) clear(control)
    doc.removeEventListener("pointerdown", down, true)
    doc.removeEventListener("pointermove", move, true)
    doc.removeEventListener("pointerup", up, true)
    doc.removeEventListener("pointercancel", drop, true)
  }
}
