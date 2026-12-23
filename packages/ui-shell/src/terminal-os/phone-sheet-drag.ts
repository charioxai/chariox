// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { PointerEvent } from "react"

const DISMISS_PX = 45
const FLICK_PX = 24
const FLICK_PX_PER_MS = 0.45
const OUT_MS = 140
const SPRING_MS = 180
const OUT_EASE = "cubic-bezier(0.4, 0, 1, 1)"
const SPRING_EASE = "cubic-bezier(0.22, 1, 0.36, 1)"

export interface SheetDragTargets {
  readonly sheet: HTMLElement | null
  readonly scrim?: HTMLElement | null
}

interface DragState {
  readonly id: number
  readonly startY: number
  lastY: number
  lastT: number
  readonly height: number
  readonly sheet: HTMLElement
  readonly scrim: HTMLElement | null
  dy: number
  vy: number
}

function allowsMotion(sheet: HTMLElement): boolean {
  const view = sheet.ownerDocument.defaultView
  return Boolean(view?.matchMedia?.("(prefers-reduced-motion: no-preference)")?.matches && sheet.offsetHeight > 0)
}

/**
 * Imperative, zero-setState 1:1 finger-following drag-to-dismiss for pre-promoted bottom sheets (row 1394).
 * Mutates only compositor-backed `transform` (translate3d) and scrim `opacity` during motion.
 */
export function createSheetDrag(getTargets: () => SheetDragTargets, onDismiss: () => void) {
  let drag: DragState | null = null
  let dismissing = false
  let settling: { readonly sheet: HTMLElement; readonly scrim: HTMLElement | null } | null = null
  let settleTimer: ReturnType<typeof setTimeout> | null = null
  let settleCleanup: (() => void) | null = null

  const clearSettle = () => {
    if (settleTimer !== null) {
      clearTimeout(settleTimer)
      settleTimer = null
    }
    settleCleanup?.()
    settleCleanup = null
    settling = null
  }

  /** A sheet without a scrim of its own lies in a layer that is the shade. */
  const shadeOf = (sheet: HTMLElement, scrim: HTMLElement | null) => !scrim && sheet.parentElement?.matches(".shell-overlay") ? sheet.parentElement : null

  const clearInline = (sheet: HTMLElement, scrim: HTMLElement | null) => {
    const shade = shadeOf(sheet, scrim)
    shade?.style.removeProperty("transition")
    shade?.style.removeProperty("background-color")
    sheet.style.removeProperty("transition")
    sheet.style.removeProperty("transform")
    delete sheet.dataset.sheetDragging
    if (scrim) {
      scrim.style.removeProperty("transition")
      scrim.style.removeProperty("opacity")
      delete scrim.dataset.sheetDragging
    }
  }

  const onPointerDown = (event: PointerEvent<HTMLElement>) => {
    if (dismissing || event.isPrimary === false || (event.button ?? 0) !== 0 || (event.target as Element).closest("button")) return
    const { sheet, scrim = null } = getTargets()
    if (!sheet) return
    // Interrupt any in-flight spring-back cleanly and re-grab immediately.
    clearSettle()
    const height = Math.max(120, sheet.offsetHeight || 280)
    const id = event.pointerId ?? 0
    drag = { id, startY: event.clientY, lastY: event.clientY, lastT: event.timeStamp, height, sheet, scrim, dy: 0, vy: 0 }
    sheet.dataset.sheetDragging = ""
    sheet.style.transition = "none"
    // A sheet still on its way in is in its place at once: a running animation is stronger than the finger's own transform.
    for (const running of sheet.getAnimations?.() ?? []) running.finish()
    if (scrim) {
      scrim.dataset.sheetDragging = ""
      scrim.style.transition = "none"
    }
    event.currentTarget.setPointerCapture?.(id)
  }

  const onPointerMove = (event: PointerEvent<HTMLElement>) => {
    const active = drag
    if (!active || active.id !== (event.pointerId ?? 0)) return
    const dy = Math.max(0, event.clientY - active.startY)
    const dt = Math.max(1, event.timeStamp - active.lastT)
    active.vy = (event.clientY - active.lastY) / dt
    active.lastY = event.clientY
    active.lastT = event.timeStamp
    active.dy = dy
    active.sheet.style.transform = `translate3d(0, ${dy}px, 0)`
    if (active.scrim) {
      active.scrim.style.opacity = String(Math.max(0, 1 - dy / active.height))
    }
  }

  const finish = (event: PointerEvent<HTMLElement>, cancel: boolean) => {
    const active = drag
    if (!active || active.id !== (event.pointerId ?? 0)) return
    drag = null
    const { sheet, scrim } = active
    const dy = Math.max(0, event.clientY - active.startY)
    const rawDt = Math.max(0, event.timeStamp - active.lastT)
    const vy = event.clientY !== active.lastY ? (event.clientY - active.lastY) / Math.max(1, rawDt) : rawDt <= 80 ? active.vy : 0
    const shouldDismiss = !cancel && (dy >= DISMISS_PX || (dy >= FLICK_PX && vy >= FLICK_PX_PER_MS))
    delete sheet.dataset.sheetDragging
    if (scrim) delete scrim.dataset.sheetDragging

    if (shouldDismiss) {
      if (!allowsMotion(sheet)) {
        clearInline(sheet, scrim)
        onDismiss()
        return
      }
      dismissing = true
      settling = { sheet, scrim }
      let settled = false
      const done = () => {
        if (settled) return
        settled = true
        dismissing = false
        clearSettle()
        clearInline(sheet, scrim)
        sheet.dataset.sheetGone = ""
        onDismiss()
      }
      const onEnd = (e: TransitionEvent) => { if (e.target === sheet && e.propertyName === "transform") done() }
      sheet.addEventListener("transitionend", onEnd)
      settleCleanup = () => sheet.removeEventListener("transitionend", onEnd)
      settleTimer = setTimeout(done, OUT_MS + 30)
      sheet.style.transition = `transform ${OUT_MS}ms ${OUT_EASE}`
      sheet.style.transform = "translate3d(0, 100%, 0)"
      if (scrim) {
        scrim.style.transition = `opacity ${OUT_MS}ms linear`
        scrim.style.opacity = "0"
      }
      const shade = shadeOf(sheet, scrim)
      if (shade) {
        shade.style.transition = `background-color ${OUT_MS}ms linear`
        shade.style.backgroundColor = "transparent"
      }
      return
    }

    if (dy <= 0 || !allowsMotion(sheet)) {
      clearInline(sheet, scrim)
      return
    }
    settling = { sheet, scrim }
    let settled = false
    const done = () => {
      if (settled) return
      settled = true
      clearSettle()
      clearInline(sheet, scrim)
    }
    const onEnd = (e: TransitionEvent) => { if (e.target === sheet && e.propertyName === "transform") done() }
    sheet.addEventListener("transitionend", onEnd)
    settleCleanup = () => sheet.removeEventListener("transitionend", onEnd)
    settleTimer = setTimeout(done, SPRING_MS + 30)
    sheet.style.transition = `transform ${SPRING_MS}ms ${SPRING_EASE}`
    sheet.style.transform = "translate3d(0, 0, 0)"
    if (scrim) {
      scrim.style.transition = `opacity ${SPRING_MS}ms ${SPRING_EASE}`
      scrim.style.opacity = "1"
    }
  }

  return {
    onPointerDown,
    onPointerMove,
    onPointerUp: (event: PointerEvent<HTMLElement>) => finish(event, false),
    onPointerCancel: (event: PointerEvent<HTMLElement>) => finish(event, true),
    onLostPointerCapture: (event: PointerEvent<HTMLElement>) => finish(event, true),
    cancel: () => {
      const active = drag
      const pending = settling
      drag = null
      dismissing = false
      clearSettle()
      if (active) clearInline(active.sheet, active.scrim)
      else if (pending) clearInline(pending.sheet, pending.scrim)
    },
  }
}
