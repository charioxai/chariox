// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, type RefObject } from "react"

const TAP_SLOP_PX = 10
const SCROLL_SLOP_PX = 4
const LONG_PRESS_GUARD_MS = 400

function findTouch(list: TouchList, id: number): Touch | undefined {
  for (let i = 0; i < list.length; i++) {
    const touch = list[i]
    if (touch && touch.identifier === id) return touch
  }
  return undefined
}

/**
 * Dispatches a clean single-finger tap directly on `touchend` (with `preventDefault()` suppressing the
 * browser's delayed compatibility `click`) while cancelling on movement, scroll, multi-touch, or hold.
 * Matches `useOverviewSwipeClose` so taps start their transition on Frame 1 without tap-through.
 */
export function useFastTouchTap(
  containerRef: RefObject<HTMLElement | null>,
  enabled: boolean,
  targetSelector: string,
  scrollContainerSelector?: string,
) {
  useEffect(() => {
    const container = containerRef.current
    if (!enabled || !container) return
    let active: {
      readonly id: number
      readonly x: number
      readonly y: number
      readonly startedAt: number
      readonly target: HTMLElement
      readonly scroller: Element | null
      readonly scrollTop: number
      readonly scrollLeft: number
      moved: boolean
    } | null = null

    const cancel = () => { active = null }

    const onTouchStart = (event: TouchEvent) => {
      if (event.touches.length !== 1) return cancel()
      const touch = event.touches[0]
      const raw = event.target as Element | null
      if (!touch || !raw || raw.closest("input,textarea,select,[contenteditable=true]")) return cancel()
      const target = raw.closest<HTMLElement>(targetSelector)
      if (!target || !container.contains(target) || target.hasAttribute("disabled") || target.getAttribute("aria-disabled") === "true") return cancel()
      const scroller = scrollContainerSelector ? target.closest(scrollContainerSelector) : null
      active = {
        id: touch.identifier,
        x: touch.clientX,
        y: touch.clientY,
        startedAt: Date.now(),
        target,
        scroller,
        scrollTop: scroller?.scrollTop ?? 0,
        scrollLeft: scroller?.scrollLeft ?? 0,
        moved: false,
      }
    }

    const onTouchMove = (event: TouchEvent) => {
      if (!active) return
      if (event.touches.length !== 1) return cancel()
      const touch = findTouch(event.touches, active.id)
      if (!touch) return cancel()
      if (Math.hypot(touch.clientX - active.x, touch.clientY - active.y) >= TAP_SLOP_PX) {
        active.moved = true
        cancel()
      }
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
      if (event.touches.length !== 0 || origin.moved || !event.cancelable) return
      if (Date.now() - origin.startedAt >= LONG_PRESS_GUARD_MS) return
      if (Math.hypot(touch.clientX - origin.x, touch.clientY - origin.y) >= TAP_SLOP_PX) return
      if (origin.scroller && (
        Math.abs(origin.scroller.scrollTop - origin.scrollTop) > SCROLL_SLOP_PX
        || Math.abs(origin.scroller.scrollLeft - origin.scrollLeft) > SCROLL_SLOP_PX
      )) return
      if (!origin.target.isConnected || !origin.target.contains(event.target as Node)) return
      event.preventDefault()
      origin.target.click()
    }

    container.addEventListener("touchstart", onTouchStart, { passive: true })
    container.addEventListener("touchmove", onTouchMove, { passive: true })
    container.addEventListener("touchend", onTouchEnd, { passive: false })
    container.addEventListener("touchcancel", cancel)
    return () => {
      cancel()
      container.removeEventListener("touchstart", onTouchStart)
      container.removeEventListener("touchmove", onTouchMove)
      container.removeEventListener("touchend", onTouchEnd)
      container.removeEventListener("touchcancel", cancel)
    }
  }, [containerRef, enabled, targetSelector, scrollContainerSelector])
}
