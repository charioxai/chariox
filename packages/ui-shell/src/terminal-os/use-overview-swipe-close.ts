// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, type RefObject } from "react"

// Same single-finger touch gesture thresholds as Row 1090 (use-edge-swipe):
// deliberate upward travel (>= 48 px, vertical > 1.5x horizontal) closes a window
// card while horizontal scrolling of the overview remains native and uncontested.
export const SWIPE_LOCK_PX = 12
export const SWIPE_CANCEL_X_PX = 12
export const SWIPE_DISMISS_PX = 48
export const SWIPE_RATIO = 1.5
const SCROLL_CANCEL_PX = 4
const TAP_SLOP_PX = 10

export function isDeliberateSwipeUp(dx: number, dy: number): boolean {
  const upward = -dy
  return upward >= SWIPE_DISMISS_PX && upward > Math.abs(dx) * SWIPE_RATIO
}

export function isUpwardSwipeLock(dx: number, dy: number): boolean {
  const upward = -dy
  return upward >= SWIPE_LOCK_PX && upward > Math.abs(dx) * SWIPE_RATIO
}

type CardTouchTrack = {
  readonly kind: "card"
  readonly id: number
  readonly x: number
  readonly y: number
  readonly scrollLeft: number
  readonly card: HTMLElement
  readonly cardId: string
  readonly button: HTMLButtonElement | null
  locked: boolean
  moved: boolean
}

type OutsideTouchTrack = {
  readonly kind: "outside"
  readonly id: number
  readonly x: number
  readonly y: number
  readonly scrollLeft: number
  moved: boolean
}

type TouchTrack = CardTouchTrack | OutsideTouchTrack

function findTouch(list: TouchList, identifier: number): Touch | undefined {
  for (let i = 0; i < list.length; i++) {
    const touch = list[i]
    if (touch && touch.identifier === identifier) return touch
  }
  return undefined
}

function clearCardFeedback(track: HTMLElement, card: HTMLElement) {
  card.style.removeProperty("translate")
  card.style.removeProperty("opacity")
  delete card.dataset.swipingUp
  delete track.dataset.dragging
}

export function useOverviewSwipeClose(
  surfaceRef: RefObject<HTMLElement | null>,
  trackRef: RefObject<HTMLElement | null>,
  closeWindow: (id: string) => void,
  onOutsideTap: () => void,
  swallowedRef: RefObject<boolean>,
) {
  const closeRef = useRef(closeWindow)
  closeRef.current = closeWindow
  const outsideRef = useRef(onOutsideTap)
  outsideRef.current = onOutsideTap

  useLayoutEffect(() => {
    const surface = surfaceRef.current
    const track = trackRef.current
    if (!surface || !track) return
    let active: TouchTrack | null = null
    // A single-card overview cannot scroll horizontally; skip forced scrollLeft layout reads on touch.
    const readScrollLeft = () => (track.children.length > 1 ? track.scrollLeft : 0)

    const cancel = () => {
      if (active?.kind === "card") clearCardFeedback(track, active.card)
      active = null
    }

    const onTouchStart = (event: TouchEvent) => {
      if (event.touches.length !== 1) return cancel()
      const touch = event.touches[0]
      const target = event.target as Element | null
      if (!touch || !target || target.closest("input,textarea,[contenteditable=true]")) return cancel()
      const card = target.closest<HTMLElement>("[data-phone-card]")
      const cardId = card?.dataset.phoneCard
      if (card && cardId) {
        swallowedRef.current = false
        active = {
          kind: "card",
          id: touch.identifier,
          x: touch.clientX,
          y: touch.clientY,
          scrollLeft: readScrollLeft(),
          card,
          cardId,
          button: card.querySelector<HTMLButtonElement>(".phone-card-open"),
          locked: false,
          moved: false,
        }
        return
      }
      if (target.closest("button")) return cancel()
      swallowedRef.current = false
      active = {
        kind: "outside",
        id: touch.identifier,
        x: touch.clientX,
        y: touch.clientY,
        scrollLeft: readScrollLeft(),
        moved: false,
      }
    }

    const onTouchMove = (event: TouchEvent) => {
      if (!active) return
      if (event.touches.length !== 1) return cancel()
      const touch = findTouch(event.touches, active.id)
      if (!touch) return cancel()
      const dx = touch.clientX - active.x
      const dy = touch.clientY - active.y
      if (Math.hypot(dx, dy) >= TAP_SLOP_PX) active.moved = true

      if (active.kind === "outside") {
        if (active.moved || Math.abs(readScrollLeft() - active.scrollLeft) > SCROLL_CANCEL_PX) cancel()
        return
      }

      if (!active.locked) {
        // Horizontal scroll owns this gesture: never fight native scrolling of the overview.
        if (!event.cancelable) return cancel()
        if (Math.abs(readScrollLeft() - active.scrollLeft) > SCROLL_CANCEL_PX) return cancel()
        if (Math.abs(dx) > SWIPE_CANCEL_X_PX && Math.abs(dx) > Math.abs(dy)) return cancel()
        if (dy > SWIPE_CANCEL_X_PX) return cancel()
        if (!isUpwardSwipeLock(dx, dy)) return
        active.locked = true
        active.card.dataset.swipingUp = "true"
        track.dataset.dragging = "true"
      }

      if (event.cancelable) event.preventDefault()
      const lift = Math.min(0, dy)
      active.card.style.translate = `0 ${lift}px`
      active.card.style.opacity = String(Math.max(0.25, 1 + lift / 240))
    }

    const onTouchEnd = (event: TouchEvent) => {
      const origin = active
      if (!origin) return
      const touch = findTouch(event.changedTouches, origin.id)
      if (!touch) {
        if (event.touches.length === 0) cancel()
        return
      }
      cancel()

      const dx = touch.clientX - origin.x
      const dy = touch.clientY - origin.y
      const scrolled = Math.abs(readScrollLeft() - origin.scrollLeft) > SCROLL_CANCEL_PX

      if (origin.kind === "outside") {
        if (event.touches.length === 0 && !origin.moved && !scrolled && Math.hypot(dx, dy) < TAP_SLOP_PX) {
          swallowedRef.current = true
          if (event.cancelable) event.preventDefault()
          outsideRef.current()
        }
        return
      }

      if (origin.locked) {
        swallowedRef.current = true
        if (event.cancelable) event.preventDefault()
        if (event.touches.length === 0 && isDeliberateSwipeUp(dx, dy)) {
          closeRef.current(origin.cardId)
        }
        return
      }

      // Chrome can omit the compatibility click on a tap right after swiping a snap track,
      // or deliver the delayed click to the Desk underneath after opening a card.
      if (
        event.touches.length === 0
        && !origin.moved
        && !scrolled
        && Math.hypot(dx, dy) < TAP_SLOP_PX
        && origin.card.contains(event.target as Node)
        && origin.button
        && event.cancelable
      ) {
        event.preventDefault()
        origin.button.click()
      }
    }

    surface.addEventListener("touchstart", onTouchStart, { passive: true })
    surface.addEventListener("touchmove", onTouchMove, { passive: false })
    surface.addEventListener("touchend", onTouchEnd, { passive: false })
    surface.addEventListener("touchcancel", cancel)
    return () => {
      cancel()
      surface.removeEventListener("touchstart", onTouchStart)
      surface.removeEventListener("touchmove", onTouchMove)
      surface.removeEventListener("touchend", onTouchEnd)
      surface.removeEventListener("touchcancel", cancel)
    }
  }, [surfaceRef, trackRef, swallowedRef])
}
