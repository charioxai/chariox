// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, type RefObject } from "react"

const TAP_SLOP_PX = 10
const SCROLL_SLOP_PX = 4
const LONG_PRESS_GUARD_MS = 400

/** Pre-warm a minimized built-in phone feature window on touchstart so touchend reveals a GPU-warm layer (Row 1394). */
export function prewarmHiddenPhoneFeature(desktop: HTMLElement | null, feature: string | undefined): (() => void) | undefined {
  if (!desktop || !feature) return
  const frames = desktop.querySelectorAll<HTMLElement>(":scope > .window-layer > .window-frame[hidden]")
  let match: HTMLElement | null = null
  for (let i = 0; i < frames.length; i++) {
    const candidate = frames[i]!
    if (candidate.dataset.windowFeature === feature && !candidate.hasAttribute("data-has-app-view")) {
      match = candidate
      break
    }
  }
  if (!match) return
  match.dataset.phonePrewarm = "true"
  return () => { delete match.dataset.phonePrewarm }
}

/** For `onTouchStartTarget`: marks the touched target until its tap is done or called off. The browser's own `:active` waits longer than a tap lasts. */
export function markPressed(target: HTMLElement): () => void {
  target.dataset.pressed = "true"
  return () => { delete target.dataset.pressed }
}

const REST_MS = 64

/**
 * As `markPressed`, for large cards in a list: only once the finger has rested on one for four pictures, so that moving the list neither flashes a
 * card nor draws it again: Chromium tells of a movement only after 15 px. Counted in pictures, because it holds every timer back for the first 100 ms of
 * a touch, longer than many taps last.
 */
export function markPressedAtRest(target: HTMLElement): () => void {
  const view = target.ownerDocument.defaultView!
  let unmark: (() => void) | undefined, first: number | undefined
  let frame = view.requestAnimationFrame(function rest(time) {
    first ??= time
    if (time - first < REST_MS) frame = view.requestAnimationFrame(rest)
    else unmark = markPressed(target)
  })
  return () => { view.cancelAnimationFrame(frame); unmark?.() }
}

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
 * Optional `onTouchStartTarget` pre-warms the target during the finger-down window and returns a cleanup.
 */
export function useFastTouchTap(
  containerRef: RefObject<HTMLElement | null>,
  enabled: boolean,
  targetSelector: string,
  scrollContainerSelector?: string,
  onTouchStartTarget?: (target: HTMLElement) => (() => void) | void,
) {
  const prewarmRef = useRef(onTouchStartTarget)
  prewarmRef.current = onTouchStartTarget
  useEffect(() => {
    const container = containerRef.current
    if (!enabled || !container) return
    let active: {
      readonly id: number
      readonly x: number
      readonly y: number
      readonly startedAt: number
      readonly target: HTMLElement
      readonly scrollers: readonly { readonly el: Element; readonly top: number; readonly left: number }[]
      moved: boolean
      cleanup: (() => void) | null
      cleanupTimer: ReturnType<typeof setTimeout> | null
    } | null = null

    const clearPrewarm = (origin: typeof active) => {
      if (!origin) return
      if (origin.cleanupTimer !== null) {
        clearTimeout(origin.cleanupTimer)
        origin.cleanupTimer = null
      }
      if (origin.cleanup) {
        const fn = origin.cleanup
        origin.cleanup = null
        fn()
      }
    }

    const cancel = () => {
      clearPrewarm(active)
      active = null
    }

    const onTouchStart = (event: TouchEvent) => {
      if (event.touches.length !== 1) return cancel()
      const touch = event.touches[0]
      const raw = event.target as Element | null
      if (!touch || !raw || raw.closest('input:not([type="checkbox"][role="switch"]),textarea,select,[contenteditable=true]')) return cancel()
      const target = raw.closest<HTMLElement>(targetSelector)
      const labelControl = target?.tagName === "LABEL" ? (target as HTMLLabelElement).control as HTMLElement | null : null
      if (
        !target
        || !container.contains(target)
        || target.hasAttribute("disabled")
        || target.getAttribute("aria-disabled") === "true"
        || labelControl?.hasAttribute("disabled")
        || labelControl?.getAttribute("aria-disabled") === "true"
      ) return cancel()
      clearPrewarm(active)
      // Read scroll positions before pre-warm mutates hidden window visibility so touchstart never forces synchronous layout (Row 1394).
      const scrollers: { readonly el: Element; readonly top: number; readonly left: number }[] = []
      if (scrollContainerSelector) {
        for (let cur = target.closest(scrollContainerSelector); cur; cur = cur.parentElement?.closest(scrollContainerSelector) ?? null) {
          scrollers.push({ el: cur, top: cur.scrollTop, left: cur.scrollLeft })
        }
      }
      const cleanup = prewarmRef.current?.(target) ?? null
      const next: NonNullable<typeof active> = {
        id: touch.identifier,
        x: touch.clientX,
        y: touch.clientY,
        startedAt: Date.now(),
        target,
        scrollers,
        moved: false,
        cleanup,
        cleanupTimer: null,
      }
      if (cleanup) {
        next.cleanupTimer = setTimeout(() => { clearPrewarm(next) }, LONG_PRESS_GUARD_MS + 50)
      }
      active = next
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
      active = null
      const valid = event.touches.length === 0
        && !origin.moved
        && event.cancelable
        && Date.now() - origin.startedAt < LONG_PRESS_GUARD_MS
        && Math.hypot(touch.clientX - origin.x, touch.clientY - origin.y) < TAP_SLOP_PX
        && origin.scrollers.every(s => Math.abs(s.el.scrollTop - s.top) <= SCROLL_SLOP_PX && Math.abs(s.el.scrollLeft - s.left) <= SCROLL_SLOP_PX)
        && origin.target.isConnected
        && origin.target.contains(event.target as Node)
      if (!valid) {
        clearPrewarm(origin)
        return
      }
      event.preventDefault()
      // Suppressing compatibility click also skips the browser's tap blur of an unrelated control
      // (e.g., a prompt-bar button intercepting Escape after tapping the phone Dock Start button).
      const doc = origin.target.ownerDocument
      const activeEl = doc.activeElement as HTMLElement | null
      if (activeEl && activeEl !== doc.body && !origin.target.contains(activeEl)) {
        activeEl.blur?.()
      }
      try {
        origin.target.click()
      } finally {
        clearPrewarm(origin)
      }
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
