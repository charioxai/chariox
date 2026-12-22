// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, type KeyboardEvent, type PointerEvent } from "react"

/** Document listeners keep a prototype splitter dragging after the pointer leaves its handle. */
export function usePanelResize() {
  const stop = useRef<(() => void) | null>(null)
  useEffect(() => () => stop.current?.(), [])
  return (event: PointerEvent, move: (event: globalThis.PointerEvent) => void) => {
    if (event.button !== 0) return
    event.preventDefault(); event.stopPropagation(); stop.current?.()
    const doc = event.currentTarget.ownerDocument
    const end = () => { doc.removeEventListener("pointermove", move); doc.removeEventListener("pointerup", end); doc.removeEventListener("pointercancel", end); stop.current = null }
    stop.current = end
    doc.addEventListener("pointermove", move, { passive: true }); doc.addEventListener("pointerup", end, { passive: true }); doc.addEventListener("pointercancel", end, { passive: true })
  }
}

export function panelResizeKey(event: KeyboardEvent, value: number, min: number, max: number, step: number, vertical = false): number {
  if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return value
  const smaller = vertical ? "ArrowUp" : "ArrowLeft", larger = vertical ? "ArrowDown" : "ArrowRight"
  if (![smaller, larger, "Home", "End"].includes(event.key)) return value
  event.preventDefault(); event.stopPropagation()
  return Math.min(max, Math.max(min, event.key === "Home" ? min : event.key === "End" ? max : value + (event.key === larger ? step : -step)))
}
