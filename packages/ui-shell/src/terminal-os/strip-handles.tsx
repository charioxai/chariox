// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The handles on a strip: one on each boundary between two columns in view (drag to trade width, snapping to a preset when
// released near it), and one between stacked panes (drag to trade height).
import { memo, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react"

import { dragBoundary, dragDivider, nearPreset, snapToPreset, stripGap, stripPadding, type PresetResult, type StripLayout } from "@chariox/terminal-os-model/dist/pane-strip.js"
import type { RoomStrip } from "./use-room-strip.js"

function track(event: ReactPointerEvent, move: (event: PointerEvent) => void, end: () => void): void {
  event.preventDefault()
  const win = event.currentTarget.ownerDocument.defaultView!
  const up = () => { win.removeEventListener("pointermove", move); win.removeEventListener("pointerup", up); win.removeEventListener("pointercancel", up); end() }
  win.addEventListener("pointermove", move, { passive: true }); win.addEventListener("pointerup", up, { passive: true }); win.addEventListener("pointercancel", up, { passive: true })
}

export const StripHandles = memo(function StripHandles({ strip }: { readonly strip: RoomStrip }) {
  const { geometry, layout } = strip
  const [active, setActive] = useState<string | null>(null)
  const [tip, setTip] = useState<{ readonly label: string; readonly x: number } | null>(null)
  const latest = useRef(strip)
  latest.current = strip
  const visible = useMemo(() => geometry.columns.filter(column => column.visible), [geometry.columns])

  const dragWidth = (event: ReactPointerEvent, index: number) => {
    const here = geometry.columns[index]!, next = geometry.columns[index + 1]!
    const startLayout: StripLayout = layout, startX = event.clientX, start = { left: here.w, right: next.w }
    let near: PresetResult | null = null
    strip.hold(true); setActive(`c${index}`)
    track(event, moved => {
      const candidate = dragBoundary(startLayout, index, start, start.left + moved.clientX - startX)
      const size = latest.current.size
      latest.current.update(() => candidate)
      near = nearPreset(candidate, index, size)
      const nextTip = near ? { label: near.preset.label, x: here.x + here.w - 24 } : null
      setTip(previous => previous?.label === nextTip?.label && previous?.x === nextTip?.x ? previous : nextTip)
    }, () => {
      if (near) { const snap = near; latest.current.update((_, size) => snapToPreset(startLayout, index, snap, size)) }
      setTip(null); setActive(null); strip.hold(false)
    })
  }

  const dragHeight = (event: ReactPointerEvent, index: number, at: number) => {
    const column = layout.columns[index]!, startY = event.clientY, startLayout = layout
    const available = geometry.inner.height - (column.panes.length - 1) * stripGap
    strip.hold(true); setActive(`r${index}.${at}`)
    track(event, moved => latest.current.update(() => dragDivider(startLayout, index, at, column.heights, moved.clientY - startY, available)), () => { setActive(null); strip.hold(false) })
  }

  return <>
    {visible.map(shown => {
      const column = layout.columns[shown.index]!
      const last = shown.index === visible.at(-1)!.index
      return <div key={shown.index} className="strip-handles">
        {last ? null : <div className={`col-handle${active === `c${shown.index}` ? " active" : ""}`} data-strip-boundary={shown.index} role="separator" aria-orientation="vertical" aria-label="Resize column" style={{ left: shown.x + shown.w - 4, top: stripPadding, height: geometry.inner.height }} onPointerDown={event => dragWidth(event, shown.index)} />}
        {column.panes.length > 1 ? column.panes.slice(0, -1).map((pane, at) => {
          const box = geometry.boxes[pane]!
          return <div key={pane} className={`row-handle${active === `r${shown.index}.${at}` ? " active" : ""}`} data-strip-divider={pane} role="separator" aria-orientation="horizontal" aria-label="Resize stacked panes" style={{ left: shown.x, width: shown.w, top: box.y + box.h - 2 }} onPointerDown={event => dragHeight(event, shown.index, at)} />
        }) : null}
      </div>
    })}
    {tip ? <div className="snap-tip" style={{ left: tip.x, top: stripPadding + 8 }}>{tip.label}</div> : null}
  </>
})
