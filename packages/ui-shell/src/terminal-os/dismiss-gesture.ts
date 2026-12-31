// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useRef, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent, type RefObject } from "react"

export const PRESS_TAP_SLOP_PX = 10

/** Bottom floating notices and Undo toasts whose buttons should never dismiss an open panel. */
export const FLOATING_TOAST_SELECTOR = ".toast, .undo-toast, .ds-toast, .ds-toast-region"

function findTouch(list: TouchList, id: number): Touch | undefined {
  for (let i = 0; i < list.length; i++) {
    const touch = list[i]
    if (touch && touch.identifier === id) return touch
  }
  return undefined
}

function toElement(doc: Document, target: EventTarget | null): Element | null {
  if (!target) return null
  const view = doc.defaultView
  if (view && target instanceof view.Element) return target
  if (typeof (target as Node).nodeType === "number") {
    return (target as Node).nodeType === 1 ? (target as Element) : (target as Node).parentElement
  }
  return null
}

/**
 * Dismisses a backdrop or scrim on the press gesture's last event (`click`),
 * never on `pointerdown`, `mousedown`, or `pointerup`. Keeping the backdrop
 * mounted through the full touch sequence ensures compatibility mouse and click
 * events hit the backdrop itself and never tap through to controls behind it.
 */
export function useBackdropDismiss(
  onDismiss: () => void,
  options?: { readonly enabled?: boolean; readonly slopPx?: number },
) {
  const enabled = options?.enabled ?? true
  const slopPx = options?.slopPx ?? PRESS_TAP_SLOP_PX
  const onDismissRef = useRef(onDismiss)
  onDismissRef.current = onDismiss
  const press = useRef<{ readonly x: number; readonly y: number } | null>(null)
  const startedElsewhere = useRef(false)

  return useMemo(() => ({
    onPointerDownCapture(event: ReactPointerEvent<HTMLElement>) {
      if (!enabled || event.isPrimary === false || (event.button ?? 0) !== 0) {
        press.current = null
        startedElsewhere.current = false
        return
      }
      if (event.target === event.currentTarget) {
        press.current = { x: event.clientX, y: event.clientY }
        startedElsewhere.current = false
      } else {
        press.current = null
        startedElsewhere.current = true
      }
    },
    onPointerCancel() {
      press.current = null
      startedElsewhere.current = false
    },
    onClick(event: ReactMouseEvent<HTMLElement>) {
      const origin = press.current
      const elsewhere = startedElsewhere.current
      press.current = null
      startedElsewhere.current = false
      if (!enabled || elsewhere || event.target !== event.currentTarget) return
      if (origin && Math.hypot(event.clientX - origin.x, event.clientY - origin.y) >= slopPx) return
      event.preventDefault()
      event.stopPropagation()
      onDismissRef.current()
    },
  }), [enabled, slopPx])
}

/**
 * Dismisses an un-scrimmed panel or menu on an outside press's last event:
 * - On touch, if `touchend` is cancelable, prevents the compatibility click,
 *   stops propagation so underlying fast-touch-tap controls never activate,
 *   and closes.
 * - Otherwise (non-cancelable touch, mouse, pen, or programmatic click),
 *   closes on capture `click` (consuming touch clicks so nothing behind
 *   activates).
 * Never closes on `pointerdown` or `mousedown`, and keeps all pointer listeners
 * passive so scroll responsiveness is unaffected.
 */
export function useOutsidePressDismiss(
  getDoc: () => Document | null | undefined,
  enabled: boolean,
  isInside: (target: Element | null) => boolean,
  onDismiss: () => void,
  options?: { readonly slopPx?: number },
) {
  const getDocRef = useRef(getDoc)
  getDocRef.current = getDoc
  const isInsideRef = useRef(isInside)
  isInsideRef.current = isInside
  const onDismissRef = useRef(onDismiss)
  onDismissRef.current = onDismiss
  const slopPx = options?.slopPx ?? PRESS_TAP_SLOP_PX

  useEffect(() => {
    if (!enabled) return
    const doc = getDocRef.current()
    if (!doc) return
    let press: {
      readonly id: number
      readonly x: number
      readonly y: number
      readonly touch: boolean
      moved: boolean
    } | null = null
    let startedInside = false

    const onPointerDown = (event: PointerEvent) => {
      if (event.isPrimary === false || (event.button ?? 0) !== 0) {
        press = null
        startedInside = false
        return
      }
      const target = toElement(doc, event.target)
      if (isInsideRef.current(target)) {
        press = null
        startedInside = true
        return
      }
      startedInside = false
      press = {
        id: event.pointerId ?? 0,
        x: event.clientX,
        y: event.clientY,
        touch: event.pointerType === "touch",
        moved: false,
      }
    }

    const onPointerMove = (event: PointerEvent) => {
      if (!press || (event.pointerId ?? 0) !== press.id) return
      if (!press.moved && Math.hypot(event.clientX - press.x, event.clientY - press.y) >= slopPx) {
        press.moved = true
      }
    }

    const onPointerCancel = (event: PointerEvent) => {
      if (press && (event.pointerId ?? 0) === press.id) press = null
      startedInside = false
    }

    const onTouchEnd = (event: TouchEvent) => {
      if (!press || !press.touch) return
      if (event.touches.length !== 0) {
        press.moved = true
        return
      }
      const touch = event.changedTouches[0]
      if (press.moved || (touch && Math.hypot(touch.clientX - press.x, touch.clientY - press.y) >= slopPx)) {
        press.moved = true
        return
      }
      if (!event.cancelable) return
      press = null
      startedInside = false
      event.preventDefault()
      event.stopPropagation()
      onDismissRef.current()
    }

    const onClick = (event: MouseEvent) => {
      const target = toElement(doc, event.target)
      if (event.detail === 0 && isInsideRef.current(target)) {
        press = null
        startedInside = false
        return
      }
      const origin = press
      const inside = startedInside
      press = null
      startedInside = false
      if (inside) return
      if (origin) {
        if (origin.moved) return
        if (origin.touch) {
          event.preventDefault()
          event.stopPropagation()
        }
        onDismissRef.current()
        return
      }
      if (!isInsideRef.current(target)) {
        onDismissRef.current()
      }
    }

    doc.addEventListener("pointerdown", onPointerDown, { capture: true, passive: true })
    doc.addEventListener("pointermove", onPointerMove, { capture: true, passive: true })
    doc.addEventListener("pointercancel", onPointerCancel, { capture: true, passive: true })
    doc.addEventListener("touchend", onTouchEnd, { capture: true, passive: false })
    doc.addEventListener("click", onClick, { capture: true })
    return () => {
      doc.removeEventListener("pointerdown", onPointerDown, true)
      doc.removeEventListener("pointermove", onPointerMove, true)
      doc.removeEventListener("pointercancel", onPointerCancel, true)
      doc.removeEventListener("touchend", onTouchEnd, true)
      doc.removeEventListener("click", onClick, true)
    }
  }, [enabled, slopPx])
}

/**
 * Activates a tapped button inside a draggable touch surface at the gesture's
 * last event: on `touchend` only when cancelable (calling `preventDefault()` to
 * suppress compatibility mouse/click events), otherwise leaving the surface
 * mounted so the browser's own `click` lands on the button itself. Keeps
 * `touchstart` passive and never closes a panel inside `pointerup`.
 */
export function useTouchTapOnEnd(
  surfaceRef: RefObject<HTMLElement | null>,
  enabled: boolean,
  isSuppressed: () => boolean,
  slopPx = 8,
) {
  const suppressedRef = useRef(isSuppressed)
  suppressedRef.current = isSuppressed

  useEffect(() => {
    const surface = surfaceRef.current
    if (!enabled || !surface) return
    let active: {
      readonly id: number
      readonly x: number
      readonly y: number
      readonly button: HTMLButtonElement
    } | null = null

    const cancel = () => { active = null }

    const onTouchStart = (event: TouchEvent) => {
      if (event.touches.length !== 1) return cancel()
      const touch = event.touches[0]
      const button = (event.target as Element | null)?.closest?.("button") as HTMLButtonElement | null
      if (
        !touch
        || !button
        || !surface.contains(button)
        || button.disabled
        || button.getAttribute("aria-disabled") === "true"
      ) return cancel()
      active = { id: touch.identifier, x: touch.clientX, y: touch.clientY, button }
    }

    const onTouchMove = (event: TouchEvent) => {
      if (!active) return
      if (event.touches.length !== 1) return cancel()
      const touch = findTouch(event.touches, active.id)
      if (!touch || Math.hypot(touch.clientX - active.x, touch.clientY - active.y) >= slopPx) cancel()
    }

    const onTouchEnd = (event: TouchEvent) => {
      const origin = active
      if (!origin) return
      const touch = findTouch(event.changedTouches, origin.id)
      if (!touch) {
        if (event.touches.length === 0) cancel()
        return
      }
      active = null
      if (
        event.touches.length !== 0
        || !event.cancelable
        || suppressedRef.current()
        || Math.hypot(touch.clientX - origin.x, touch.clientY - origin.y) >= slopPx
        || !origin.button.isConnected
        || origin.button.disabled
        || origin.button.getAttribute("aria-disabled") === "true"
        || !origin.button.contains(event.target as Node)
      ) return
      event.preventDefault()
      origin.button.click()
    }

    surface.addEventListener("touchstart", onTouchStart, { passive: true })
    surface.addEventListener("touchmove", onTouchMove, { passive: true })
    surface.addEventListener("touchend", onTouchEnd, { passive: false })
    surface.addEventListener("touchcancel", cancel)
    return () => {
      cancel()
      surface.removeEventListener("touchstart", onTouchStart)
      surface.removeEventListener("touchmove", onTouchMove)
      surface.removeEventListener("touchend", onTouchEnd)
      surface.removeEventListener("touchcancel", cancel)
    }
  }, [surfaceRef, enabled, slopPx])
}
