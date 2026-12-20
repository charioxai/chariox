// SPDX-License-Identifier: AGPL-3.0-only
import { useEffectEvent, useLayoutEffect, type RefObject } from "react"

// Reserve the two noninteractive edge strips for a single finger. The sheet
// only observes touches, leaving native controls and scrolling alone.
export function useEdgeSwipe(ref: RefObject<HTMLElement | null>, zone: "top" | "bottom" | "panel", perform: () => void) {
  const run = useEffectEvent(perform)
  useLayoutEffect(() => {
    const element = ref.current!
    let start: Touch | null = null
    function cancel() { start = null }
    function down(event: TouchEvent) {
      const touch = event.touches[0]
      // Chrome may adjust a nearby contact onto the strip. Only claim starts inside the bottom edge.
      if (zone === "bottom" && touch && touch.clientY < element.getBoundingClientRect().top) return cancel()
      start = event.touches.length === 1 && touch && !(event.target as Element).closest("input,textarea,[contenteditable=true]") ? touch : null
      if (start && event.cancelable && zone !== "panel") event.preventDefault()
    }
    function move(event: TouchEvent) {
      const touch = event.touches[0]
      if (!start || !touch || event.touches.length !== 1) return cancel()
      const dx = Math.abs(touch.clientX - start.clientX)
      const dy = Math.abs(touch.clientY - start.clientY)
      if (dx > 12 && dx > dy) return cancel()
      const distance = (touch.clientY - start.clientY) * (zone === "top" ? 1 : -1)
      if (distance >= 48 && distance > dx * 1.5) {
        cancel()
        run()
      }
    }
    function end(event: TouchEvent) {
      const origin = start
      cancel()
      const touch = event.changedTouches[0]
      if (!origin || !touch || touch.identifier !== origin.identifier || event.touches.length) return
      const distance = (touch.clientY - origin.clientY) * (zone === "top" ? 1 : -1)
      if (distance < 48 || distance <= Math.abs(touch.clientX - origin.clientX) * 1.5) return
      run()
    }
    // Chrome adjusts touches toward mouse targets. Keep the handle eligible without taking focus.
    function keepFocus(event: MouseEvent) { event.preventDefault() }
    if (zone === "bottom") element.addEventListener("mousedown", keepFocus)
    element.addEventListener("touchstart", down, { passive: zone === "panel" })
    element.addEventListener("touchmove", move, { passive: true })
    element.addEventListener("touchcancel", cancel)
    element.addEventListener("touchend", end, { passive: true })
    return () => {
      if (zone === "bottom") element.removeEventListener("mousedown", keepFocus)
      element.removeEventListener("touchstart", down)
      element.removeEventListener("touchmove", move)
      element.removeEventListener("touchcancel", cancel)
      element.removeEventListener("touchend", end)
    }
  }, [ref, zone])
}
