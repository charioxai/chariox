// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room's agent panes laid out as a strip of columns. Each pane is drawn by `renderPane`; this places it, takes the
// pointer for moving the view and the panes, and zooms the whole strip out for the Overview.
import { memo, useMemo, useState, type ReactNode } from "react"

import { overviewMetrics, stripPadding } from "@chariox/terminal-os-model/dist/pane-strip.js"
import { PaneOverview, type OverviewAgent } from "./pane-overview.js"
import { StripHandles } from "./strip-handles.js"
import { useCompact } from "./use-compact.js"
import { useDrawnPanes } from "./use-drawn-panes.js"
import { useStripDrag } from "./use-strip-drag.js"
import { useStripWheel } from "./use-strip-wheel.js"
import type { RoomStrip } from "./use-room-strip.js"

function hasSinglePane(layout: RoomStrip["layout"]): boolean {
  let count = 0
  for (const column of layout.columns) {
    count += column.panes.length
    if (count > 1) return false
  }
  return count === 1
}

export const PaneStrip = memo(function PaneStrip({ strip, agents, ready, renderPane, label, overviewAgents }: {
  readonly strip: RoomStrip
  /** The agents whose panes the strip draws, in the Room's order. */
  readonly agents: readonly string[]
  /** Whether the Room's conversations are read, so the panes out of view can be drawn ahead. */
  readonly ready: boolean
  /** Draws an agent's pane; `drawn` is false while it waits out of view for the page to be idle, and an empty frame holds its place. */
  readonly renderPane: (agentId: string, drawn: boolean, visible: boolean) => ReactNode
  readonly label: string
  readonly overviewAgents: ReadonlyMap<string, OverviewAgent>
}) {
  const { geometry, layout, overview, size, settled } = strip
  const [scroll, setScroll] = useState(0)
  const metrics = useMemo(
    () => (overview ? overviewMetrics(size, geometry.plan.flatWidth, scroll) : null),
    [overview, size, geometry.plan.flatWidth, scroll],
  )
  useStripWheel(strip, delta => {
    const maxScroll = metrics?.maxScroll ?? 0
    setScroll(previous => Math.max(0, Math.min(maxScroll, previous + delta)))
  })
  const startDrag = useStripDrag(strip)
  const measured = size.width > 0
  const compact = useCompact()
  const singlePane = hasSinglePane(layout)
  const padInset = stripPadding * 2
  const classes = ["room-strip", layout.fullScreen && !overview ? "strip-full" : "", overview ? "strip-over" : "", singlePane ? "strip-single" : "", settled ? "" : "strip-still"].filter(Boolean).join(" ")
  // In full screen one pane is in view; otherwise the panes of the columns in view.
  const shown = useMemo(() => {
    const visible = new Set<string | null>()
    if (layout.fullScreen && !overview) {
      visible.add(strip.selected)
      return visible
    }
    for (const column of geometry.columns) {
      if (!column.visible) continue
      const panes = layout.columns[column.index]?.panes
      if (panes) for (const pane of panes) visible.add(pane)
    }
    return visible
  }, [layout, geometry, overview, strip.selected])
  // Before the view is measured only the selected agent is known to be in it; the Overview shows them all.
  const inView = useMemo(() => overview ? new Set(agents) : measured ? shown : new Set([strip.selected]), [overview, agents, measured, shown, strip.selected])
  const drawn = useDrawnPanes(agents, inView, ready && measured, strip.view)
  return (
    <div ref={strip.view} className={classes} data-panes={agents.length} role="group" aria-label={label} onPointerDown={startDrag}>
      <div className="strip-inner" style={overview && metrics ? { transform: `translate(${metrics.x}px, ${metrics.y}px) scale(${metrics.scale})` } : undefined}>
        {agents.map(id => {
          const box = geometry.boxes[id]
          // A phone hides a pane out of view with content-visibility, which also takes it from focus and from screen readers. `inert` on
          // top of that would restyle the whole conversation at each switch, because every element inherits it.
          const off = measured && !overview && !shown.has(id)
          // Before ResizeObserver reports the strip's size on a cold Room open, stripGeometry yields 0x0 boxes.
          // A single, full-screen or compact selected pane always spans the padded strip, so sizing it via CSS
          // avoids a 0px-to-full-width layout jump without forcing a synchronous reflow; multi-pane strips stay
          // hidden until the first observation places every column.
          const fillsBeforeMeasure = !measured && !overview && Boolean(box) && (singlePane || ((layout.fullScreen || compact) && id === strip.selected))
          const hiddenBeforeMeasure = !measured && !overview && Boolean(box) && !fillsBeforeMeasure
          const paneStyle = !box
            ? { display: "none" }
            : fillsBeforeMeasure
              ? { transform: `translate(${stripPadding}px, ${stripPadding}px)`, width: `calc(100% - ${padInset}px)`, height: `calc(100% - ${padInset}px)` }
              : hiddenBeforeMeasure
                ? { transform: `translate(${box.x}px, ${box.y}px)`, width: box.w, height: box.h, visibility: "hidden" as const }
                : { transform: `translate(${box.x}px, ${box.y}px)`, width: box.w, height: box.h }
          const paneVisible = Boolean(box) && !off && !hiddenBeforeMeasure && !overview
          return (
            <div key={strip.paneKey(id)} className="strip-pane" data-strip-pane={id} style={paneStyle} data-out-of-view={off || undefined} inert={off && !compact || undefined} aria-hidden={off || undefined}>
              {renderPane(id, drawn(id), paneVisible)}
            </div>
          )
        })}
        {overview || layout.fullScreen ? null : <StripHandles strip={strip} />}
      </div>
      {overview && metrics ? <PaneOverview strip={strip} metrics={metrics} agents={overviewAgents} /> : null}
    </div>
  )
})
