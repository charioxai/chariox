// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A hidden dock comes back while the pointer rests at the left screen edge, over the content, and slides away once the
// pointer has left it; it stays while one of its menus is open or a tile is dragged.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"

/** How long the pointer rests at the left screen edge before a hidden dock slides in. */
export const revealDelayMs = 400
/** How long after the pointer leaves a revealed dock it slides away; it stays while the pointer comes straight back. */
export const leaveDelayMs = 250

export function useDockReveal(hidden: boolean, held: boolean, dock: () => HTMLElement | null) {
  const [revealed, setRevealed] = useState(false)
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const later = useCallback((work: () => void, delay: number) => { clearTimeout(timer.current); timer.current = setTimeout(work, delay) }, [])
  useEffect(() => () => clearTimeout(timer.current), [])
  useEffect(() => { clearTimeout(timer.current); setRevealed(false) }, [hidden])
  useEffect(() => { if (held) clearTimeout(timer.current) }, [held])
  const leave = useCallback(() => { if (hidden && !held) later(() => setRevealed(false), leaveDelayMs) }, [hidden, held, later])
  const show = (visible: boolean) => { clearTimeout(timer.current); setRevealed(hidden && visible) }
  // The pointer may leave without crossing the dock (it was revealed under a still pointer, or a menu held it): the first move
  // away from it lets it go.
  useEffect(() => {
    const element = dock(), view = element?.ownerDocument.defaultView
    if (!hidden || !revealed || held || !element || !view) return
    const settledRight = () => {
      if (element.offsetWidth > 0) return element.offsetLeft + element.offsetWidth + 4
      const rect = element.getBoundingClientRect()
      return Math.max(rect.right, rect.width) + 4
    }
    let rightEdge = settledRight()
    const refresh = (event: TransitionEvent) => {
      if (event.target === element && event.propertyName === "transform") rightEdge = settledRight()
    }
    const away = (event: PointerEvent) => { if (event.clientX <= rightEdge) return; view.removeEventListener("pointermove", away); leave() }
    element.addEventListener("transitionend", refresh)
    view.addEventListener("pointermove", away, { passive: true })
    return () => {
      element.removeEventListener("transitionend", refresh)
      view.removeEventListener("pointermove", away)
    }
  }, [hidden, revealed, held])
  return useMemo(() => ({
    revealed: hidden && revealed,
    show,
    edge: {
      onPointerEnter: () => later(() => setRevealed(true), revealDelayMs),
      onPointerLeave: () => { if (!revealed) clearTimeout(timer.current) },
    },
    dock: { onEnter: () => clearTimeout(timer.current), onLeave: leave },
  }), [hidden, revealed, later, leave])
}
