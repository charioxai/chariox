// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Overview: the strip zoomed out so every column is one frame with its panes drawn live inside. Drag a frame to
// reorder the columns; click a pane to zoom back into it.
import { memo, useRef } from "react"

import { stripPadding, type OverviewMetrics } from "@chariox/terminal-os-model/dist/pane-strip.js"
import { AgentDot } from "./agent-pane.js"
import { useBackdropDismiss } from "./dismiss-gesture.js"
import type { RoomStrip } from "./use-room-strip.js"

export interface OverviewAgent { readonly name: string; readonly status: "working" | "unread" | "waiting" | "idle" | "error" | "unreachable" }

const dragThreshold = 6

export const PaneOverview = memo(function PaneOverview({ strip, metrics, agents }: { readonly strip: RoomStrip; readonly metrics: OverviewMetrics; readonly agents: ReadonlyMap<string, OverviewAgent> }) {
  const { geometry, layout, selected } = strip
  const { scale, x: left, y: top } = metrics
  const drag = useRef<{ column: number; startX: number; startY: number; moved: boolean; layerLeft: number; layerTop: number } | null>(null)
  const layer = useRef<HTMLDivElement | null>(null)
  const backdropDismiss = useBackdropDismiss(() => strip.leaveOverview())

  const down = (event: React.PointerEvent<HTMLElement>, column: number) => {
    event.currentTarget.setPointerCapture?.(event.pointerId)
    const rect = layer.current!.getBoundingClientRect()
    drag.current = { column, startX: event.clientX, startY: event.clientY, moved: false, layerLeft: rect.left, layerTop: rect.top }
  }
  const move = (event: React.PointerEvent<HTMLElement>) => {
    const current = drag.current
    if (!current) return
    if (!current.moved && Math.hypot(event.clientX - current.startX, event.clientY - current.startY) > dragThreshold) current.moved = true
    if (!current.moved) return
    const inner = (event.clientX - current.layerLeft - left) / scale
    let target = 0
    geometry.columns.forEach(other => { if (other.index !== current.column && inner > other.x + other.w / 2) target++ })
    if (target !== current.column) { strip.reorder(current.column, target); current.column = target }
  }
  const up = (event: React.PointerEvent<HTMLElement>) => {
    const current = drag.current
    drag.current = null
    if (!current || current.moved) return
    // A click zooms back into the pane under the pointer.
    const y = (event.clientY - current.layerTop - top) / scale
    const panes = layout.columns[current.column]!.panes
    const pick = panes.find(pane => { const box = geometry.boxes[pane]!; return y >= box.y - 5 && y <= box.y + box.h + 5 }) ?? panes[0]!
    strip.leaveOverview(pick)
  }

  return (
    <div ref={layer} className="strip-overview-layer" {...backdropDismiss}>
      {geometry.columns.map(column => {
        const panes = layout.columns[column.index]!.panes
        const current = selected !== null && panes.includes(selected), stacked = current && panes.length > 1
        let allUnreachable = true, working = false, unread = false, waiting = false
        const names = panes.map(pane => {
          const agent = agents.get(pane)
          const state = agent?.status ?? "idle"
          if (state !== "unreachable") allUnreachable = false
          if (state === "working") working = true
          else if (state === "unread") unread = true
          else if (state === "waiting") waiting = true
          return agent?.name ?? pane
        }).join(" · ")
        const status = allUnreachable ? "unreachable" : working ? "working" : unread ? "unread" : waiting ? "waiting" : "idle"
        const focused = stacked ? geometry.boxes[selected!] : undefined
        const x = left + column.x * scale, w = column.w * scale
        return <div key={panes[0]} className="strip-overview-column" data-overview-column={column.index}>
          {focused ? <div className="ov-focus" style={{ left: x, top: top + focused.y * scale, width: w, height: focused.h * scale }} /> : null}
          <div className={`ov-tile${current ? " cur" : ""}${stacked ? " stacked" : ""}`} role="button" tabIndex={0} aria-label={names}
            style={{ left: x, top: top + stripPadding * scale, width: w, height: geometry.inner.height * scale }}
            onPointerDown={event => down(event, column.index)} onPointerMove={move} onPointerUp={up}
            onKeyDown={event => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); strip.leaveOverview(panes[0]) } }} />
          <div className={`ov-label${current ? " cur" : ""}`} style={{ left: x, top: top + (stripPadding + geometry.inner.height) * scale + 8, width: w }}><AgentDot status={status} /><span>{names}</span></div>
        </div>
      })}
    </div>
  )
})
