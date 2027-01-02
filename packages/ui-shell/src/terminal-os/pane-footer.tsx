// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room footer's pane controls: arrows and a minimap to move the view, the keys that do it, and the buttons for the
// Overview and for full screen.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useRef, type KeyboardEvent, type PointerEvent } from "react"

import { formatShortcut, shortcutTable, type KeyPlatform } from "@chariox/terminal-os-model"
import { edgeDragSteps, edgeLimit, minimapCellWidth, minimapColumnAt, minimapGap, planStrip } from "@chariox/terminal-os-model/dist/pane-strip.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import type { RoomStrip } from "./use-room-strip.js"

const moved = 3

type Edge = "left" | "right"
/** The pager's edge being dragged: where the pointer and the view's span were when the drag began, and the panes the edge has moved by since, so each move is read against them. */
type EdgeDrag = { readonly edge: Edge; readonly x: number; readonly first: number; readonly end: number; applied: number }

/** The keys that move the focus sideways, named by their modifiers: the arrows themselves are the same on every OS. */
function hint(platform: KeyPlatform): string {
  const modifiers = formatShortcut(shortcutTable.previousRoomPane[platform === "mac" ? "mac" : "pc"].replace(/\+ArrowLeft$/, ""), platform, "compact")
  return platform === "mac" ? `swipe · ⇧ scroll · ${modifiers} ← →` : `swipe · Shift+wheel · ${modifiers}+← →`
}

export const PaneMinimap = memo(function PaneMinimap({ strip, platform }: { readonly strip: RoomStrip; readonly platform: KeyPlatform }) {
  const { layout, size, overview, selected } = strip
  const drag = useRef<{ readonly x: number; moved: boolean; readonly target: string | null } | null>(null)
  const edgeDrag = useRef<EdgeDrag | null>(null)
  const count = layout.columns.length
  if (count === 0) return null
  const cell = minimapCellWidth(count)
  const plan = planStrip(layout, size)
  const inView = layout.fullScreen ? { first: Math.max(0, layout.columns.findIndex(column => selected !== null && column.panes.includes(selected))), count: 1 } : { first: plan.first, count: plan.count }
  const adjustable = !layout.fullScreen && !overview
  const span = { first: inView.first, end: inView.first + inView.count }
  const edgeProps = (edge: Edge) => {
    const label = edge === "left" ? "Panes in view, left edge" : "Panes in view, right edge"
    return {
      className: `mm-edge ${edge}`, role: "slider", tabIndex: adjustable ? 0 : -1, "data-room-pager-edge": edge, "aria-label": label, "aria-orientation": "horizontal" as const,
      "aria-valuemin": 1, "aria-valuemax": edgeLimit(layout, edge, span, size), "aria-valuenow": inView.count, "aria-valuetext": `${inView.count} of ${count} panes in view`, "aria-disabled": adjustable ? undefined : true,
      onPointerDown: (event: PointerEvent<HTMLDivElement>) => {
        if (!adjustable) return
        event.stopPropagation()
        event.currentTarget.setPointerCapture?.(event.pointerId)
        edgeDrag.current = { edge, x: event.clientX, first: inView.first, end: inView.first + inView.count, applied: 0 }
      },
      onPointerMove: (event: PointerEvent<HTMLDivElement>) => {
        const current = edgeDrag.current
        if (!current || current.edge !== edge) return
        // Measured from where the pointer first took the edge, in whole panes, and only when it changes: a stationary or vertical move leaves the view alone.
        const applied = edgeDragSteps(event.clientX - current.x, cell + minimapGap, current.applied)
        if (applied === current.applied) return
        current.applied = applied
        strip.resizeView(edge, (edge === "right" ? current.end : current.first) + applied, current)
      },
      onPointerUp: (event: PointerEvent<HTMLDivElement>) => { event.stopPropagation(); edgeDrag.current = null },
      onPointerCancel: () => { edgeDrag.current = null },
      onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => {
        if (!adjustable || (event.key !== "ArrowLeft" && event.key !== "ArrowRight")) return
        event.preventDefault()
        // On the right edge Right adds a pane and Left removes one; on the left edge the other way round: the edge moves where the arrow points.
        const grow = (event.key === "ArrowRight") === (edge === "right")
        strip.resizeView(edge, (edge === "right" ? span.end : span.first) + (grow === (edge === "right") ? 1 : -1), span)
      },
    }
  }
  const goTo = (clientX: number, element: HTMLElement) => {
    if (layout.fullScreen || overview) return
    const column = minimapColumnAt(clientX - element.getBoundingClientRect().left, count)
    strip.viewFrom(Math.max(0, Math.min(count - 1, column - Math.floor((plan.count - 1) / 2))))
  }
  return <>
    <ActionControl action="room.pane_previous"><ToolbarButton className="pane-action room-footer-step" data-action="room-panes-previous" data-tooltip={layout.fullScreen ? "Previous pane" : "Move one column left"} label={layout.fullScreen ? "Previous pane" : "Move one column left"} onClick={() => strip.scroll(-1)}><Icon name="chevron" /></ToolbarButton></ActionControl>
    <div className="room-minimap" data-room-minimap role="group" aria-label="Columns" data-tooltip={hint(platform)}
      onPointerDown={event => { event.currentTarget.setPointerCapture?.(event.pointerId); drag.current = { x: event.clientX, moved: false, target: (event.target as HTMLElement).closest<HTMLElement>("[data-agent]")?.dataset.agent ?? null } }}
      onPointerMove={event => { const current = drag.current; if (!current) return; if (Math.abs(event.clientX - current.x) > moved) current.moved = true; if (current.moved) goTo(event.clientX, event.currentTarget) }}
      onPointerUp={event => {
        const current = drag.current
        drag.current = null
        if (!current || current.moved) return
        if (current.target) strip.focusPane(current.target)
        else if (overview) strip.leaveOverview()
        else goTo(event.clientX, event.currentTarget)
      }}>
      {layout.columns.map((column, index) => (
        <div key={column.panes[0]} className="mm-col" style={{ left: 2 + index * (cell + minimapGap), width: cell }}>
          {column.panes.map(pane => <div key={pane} className={`mm-pane${pane === selected ? " focus" : ""}`} data-agent={pane} />)}
        </div>
      ))}
      {overview ? null : <div className="mm-view" style={{ left: 2 + inView.first * (cell + minimapGap) - 2.5, width: inView.count * (cell + minimapGap) - minimapGap + 5 }}>
        <div {...edgeProps("left")} />
        <div {...edgeProps("right")} />
      </div>}
    </div>
    <ActionControl action="room.pane_next"><ToolbarButton className="pane-action room-footer-step" data-action="room-panes-next" data-tooltip={layout.fullScreen ? "Next pane" : "Move one column right"} label={layout.fullScreen ? "Next pane" : "Move one column right"} onClick={() => strip.scroll(1)}><Icon name="chevron" /></ToolbarButton></ActionControl>
  </>
})


export const PaneModeButtons = memo(function PaneModeButtons({ strip, onFullScreen }: { readonly strip: RoomStrip; readonly onFullScreen: () => void }) {
  const { layout, overview } = strip
  return <>
    <ActionControl action="room.overview"><ToolbarButton className={`pane-action room-footer-overview${overview ? " active" : ""}`} data-action="room-panes-overview" data-tooltip-shortcut="toggleRoomOverview" data-tooltip={overview ? "Return to the panes" : "Overview"} label={overview ? "Return to the panes" : "Overview"} aria-pressed={overview} onClick={strip.toggleOverview}><Icon name="overview" /></ToolbarButton></ActionControl>
    <ActionControl action="room.panes_fullscreen"><ToolbarButton className={`pane-action room-footer-fullscreen${layout.fullScreen ? " active" : ""}`} data-action="room-panes-fullscreen" data-tooltip-shortcut="toggleRoomPanesFullscreen" data-tooltip={layout.fullScreen ? "Exit full screen" : "Full screen"} label={layout.fullScreen ? "Exit full screen" : "Full screen"} aria-pressed={layout.fullScreen} onClick={onFullScreen}><Icon name={layout.fullScreen ? "fullscreen-exit" : "maximize"} /></ToolbarButton></ActionControl>
  </>
})
