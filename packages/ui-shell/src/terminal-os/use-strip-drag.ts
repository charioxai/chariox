// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Dragging a pane by its header (or anywhere with Alt held) to stack it, unstack it, or give it a column of its own.
// The drag is drawn directly (a ghost under the pointer and a marker where the pane would land) because it lasts one gesture.
import { useCallback, useRef, type PointerEvent as ReactPointerEvent } from "react"

import { columnIndexOf, dropPane, stripGap, stripMaxStack, stripPadding, type DropTarget, type StripGeometry } from "@chariox/terminal-os-model/dist/pane-strip.js"
import type { RoomStrip } from "./use-room-strip.js"

const threshold = 6
const edgeDwell = 650
const edgeWidth = 70
const controls = "button, input, textarea, select, a, [role=menuitem], [contenteditable=true]"

type Landing = (DropTarget & { readonly bad?: boolean; readonly box: { readonly x: number; readonly y: number; readonly w: number; readonly h: number } }) | null

/** Where a pane dragged to (x, y), relative to the view, would land. */
function landing(geometry: StripGeometry, strip: RoomStrip, pane: string, x: number, y: number): Landing {
  const visible = geometry.columns.filter(column => column.visible)
  const height = geometry.inner.height
  if (visible.length === 0) return { kind: "column", index: 0, box: { x: stripPadding - 2, y: stripPadding, w: 4, h: height } }
  const source = columnIndexOf(strip.layout, pane)
  const column = (index: number, at: number): Landing => ({ kind: "column", index, box: { x: at - 2, y: stripPadding, w: 4, h: height } })
  for (const [position, shown] of visible.entries()) {
    const last = position === visible.length - 1
    if (!(x >= shown.x - stripGap && x <= shown.x + shown.w + stripGap / 2 || last && x > shown.x)) continue
    if (x > shown.x + shown.w + stripGap / 2) return column(shown.index + 1, shown.x + shown.w + stripGap / 2)
    const edge = Math.min(44, shown.w * 0.16)
    if (x < shown.x + edge) return column(shown.index, shown.x - stripGap / 2)
    if (x > shown.x + shown.w - edge) return column(shown.index + 1, shown.x + shown.w + stripGap / 2)
    const target = strip.layout.columns[shown.index]!
    if (shown.index === source && target.panes.length === 1) return null
    const others = target.panes.filter(other => other !== pane)
    const bad = !target.panes.includes(pane) && target.panes.length >= stripMaxStack
    let at = others.length
    for (const [rank, other] of others.entries()) { const box = geometry.boxes[other]!; if (y < box.y + box.h / 2) { at = rank; break } }
    if (others.length === 0) return { kind: "stack", column: shown.index, at: 0, bad, box: { x: shown.x, y: stripPadding, w: shown.w, h: height } }
    const near = geometry.boxes[others[Math.min(at, others.length - 1)]!]!
    return { kind: "stack", column: shown.index, at, bad, box: at < others.length ? { x: shown.x, y: near.y, w: shown.w, h: near.h / 2 } : { x: shown.x, y: near.y + near.h / 2, w: shown.w, h: near.h / 2 } }
  }
  const end = visible.at(-1)!
  return column(end.index + 1, end.x + end.w + stripGap / 2)
}

export function useStripDrag(strip: RoomStrip): (event: ReactPointerEvent<HTMLElement>) => void {
  const latest = useRef(strip)
  latest.current = strip
  return useCallback((event: ReactPointerEvent<HTMLElement>) => {
    const origin = event.target as Element
    const wrap = origin.closest<HTMLElement>("[data-strip-pane]")
    const current = latest.current
    if (!wrap || current.overview || current.layout.fullScreen || event.button !== 0) return
    if (origin.closest(controls) || !(origin.closest(".agent-head") || event.altKey)) return
    const pane = wrap.dataset.stripPane!
    const view = current.view.current!, doc = view.ownerDocument, win = doc.defaultView!
    const start = { x: event.clientX, y: event.clientY }
    let ghost: HTMLElement | null = null, marker: HTMLElement | null = null
    let at: Landing = null, last = start, edgeSince = 0, edgeDirection = 0, frame = 0
    let viewRect: DOMRect | null = null
    const invalidateRect = () => { viewRect = null }
    const readRect = () => (viewRect ??= view.getBoundingClientRect())

    const place = (rect = readRect()) => {
      const now = latest.current
      at = landing(now.geometry, now, pane, last.x - rect.left, last.y - rect.top)
      if (!marker) return
      const nextDisplay = at ? "" : "none"
      if (marker.style.display !== nextDisplay) marker.style.display = nextDisplay
      if (!at) return
      const nextClass = `drop-ind ${at.kind === "column" ? "column" : `stack${at.bad ? " bad" : ""}`}`
      if (marker.className !== nextClass) marker.className = nextClass
      marker.style.left = `${at.box.x}px`; marker.style.top = `${at.box.y}px`; marker.style.width = `${at.box.w}px`; marker.style.height = `${at.box.h}px`
    }
    const edges = (time: number) => {
      if (!ghost) return
      if (edgeDirection !== 0) {
        if (edgeSince === 0) edgeSince = time
        if (time - edgeSince > edgeDwell) { edgeSince = time; latest.current.scroll(edgeDirection); place() }
      } else edgeSince = 0
      frame = win.requestAnimationFrame(edges)
    }
    const begin = () => {
      wrap.classList.add("dragging-src")
      ghost = doc.createElement("div"); ghost.className = "drag-ghost"; ghost.textContent = wrap.querySelector(".agent-head strong")?.textContent ?? ""; doc.body.appendChild(ghost)
      marker = doc.createElement("div"); marker.className = "drop-ind"; view.querySelector(".strip-inner")?.appendChild(marker)
      doc.body.style.cursor = "grabbing"
      frame = win.requestAnimationFrame(edges)
    }
    const move = (moved: PointerEvent) => {
      last = { x: moved.clientX, y: moved.clientY }
      if (!ghost && Math.hypot(last.x - start.x, last.y - start.y) > threshold) begin()
      if (!ghost) return
      const rect = readRect()
      ghost.style.left = `${last.x + 12}px`; ghost.style.top = `${last.y + 8}px`
      edgeDirection = last.x < rect.left + edgeWidth && last.x >= rect.left ? -1 : last.x > rect.right - edgeWidth && last.x <= rect.right ? 1 : 0
      place(rect)
    }
    const scrollOptions = { capture: true, passive: true } as const
    const finish = () => {
      win.removeEventListener("pointermove", move); win.removeEventListener("pointerup", up); win.removeEventListener("pointercancel", finish)
      win.removeEventListener("resize", invalidateRect); doc.removeEventListener("scroll", invalidateRect, scrollOptions)
      win.cancelAnimationFrame(frame)
      wrap.classList.remove("dragging-src")
      ghost?.remove(); marker?.remove(); doc.body.style.cursor = ""
    }
    const up = () => {
      const dropped = ghost ? at : null
      finish()
      if (!dropped || ("bad" in dropped && dropped.bad)) return
      const target: DropTarget = dropped.kind === "column" ? { kind: "column", index: dropped.index } : { kind: "stack", column: dropped.column, at: dropped.at }
      latest.current.update((layout, size) => dropPane(layout, pane, target, size))
      latest.current.focusPane(pane)
    }
    win.addEventListener("pointermove", move, { passive: true }); win.addEventListener("pointerup", up, { passive: true }); win.addEventListener("pointercancel", finish, { passive: true })
    win.addEventListener("resize", invalidateRect); doc.addEventListener("scroll", invalidateRect, scrollOptions)
  }, [])
}
