// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The line between the Finder's list and its preview: drag it or use the arrow keys. Both sides keep a minimum width.
import { memo, useEffect, useState, type KeyboardEvent, type PointerEvent, type RefObject } from "react"

export const minPanePx = 240
const keyStep = 0.05
export const defaultSplit = 0.55

/** The list's share of the width that leaves both sides their minimum; the middle when the host is too narrow for both. */
export function clampSplit(ratio: number, width: number): { readonly ratio: number; readonly min: number; readonly max: number } {
  if (width < minPanePx * 2) return { ratio: 0.5, min: 0.5, max: 0.5 }
  const min = minPanePx / width, max = 1 - minPanePx / width
  return { ratio: Math.min(max, Math.max(min, ratio)), min, max }
}

export const FilesSplitter = memo(function FilesSplitter({ host, ratio, change, commit }: { readonly host: RefObject<HTMLElement | null>; readonly ratio: number; readonly change: (ratio: number) => void; readonly commit: (ratio: number) => void }) {
  const [width, setWidth] = useState(0)
  useEffect(() => {
    const element = host.current
    if (!element) return
    const measure = () => {
      if (element.closest("[hidden]")) return
      const next = element.getBoundingClientRect().width
      if (next > 0) setWidth(next)
    }
    if (typeof ResizeObserver === "undefined") {
      measure()
      return
    }
    const observer = new ResizeObserver(entries => {
      if (element.closest("[hidden]")) return
      const entry = entries[entries.length - 1]
      const box = entry?.borderBoxSize?.[0]
      const next = box ? box.inlineSize : entry?.contentRect ? entry.contentRect.width : element.getBoundingClientRect().width
      if (next > 0) setWidth(next)
    })
    observer.observe(element)
    return () => observer.disconnect()
  }, [host])
  const limits = clampSplit(ratio, width)
  const drag = (event: PointerEvent) => {
    const bounds = host.current?.getBoundingClientRect()
    if (!bounds || bounds.width === 0 || event.button !== 0) return
    event.preventDefault()
    let latest = ratio
    const move = (moved: globalThis.PointerEvent) => { latest = clampSplit((moved.clientX - bounds.left) / bounds.width, bounds.width).ratio; change(latest) }
    const end = () => {
      document.removeEventListener("pointermove", move)
      document.removeEventListener("pointerup", end)
      document.removeEventListener("pointercancel", end)
      commit(latest)
    }
    document.addEventListener("pointermove", move, { passive: true })
    document.addEventListener("pointerup", end, { passive: true })
    document.addEventListener("pointercancel", end, { passive: true })
  }
  const nudge = (event: KeyboardEvent) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return
    // A modified arrow is a shell shortcut: leave it to the document listener.
    if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return
    event.preventDefault()
    event.stopPropagation()
    const next = clampSplit(limits.ratio + (event.key === "ArrowRight" ? keyStep : -keyStep), width).ratio
    change(next)
    commit(next)
  }
  return <div role="separator" tabIndex={0} className="files-split-handle" data-files-split-handle aria-label="Resize list and preview" aria-orientation="vertical"
    aria-valuemin={Math.round(limits.min * 100)} aria-valuemax={Math.round(limits.max * 100)} aria-valuenow={Math.round(limits.ratio * 100)} onPointerDown={drag} onKeyDown={nudge} />
})
