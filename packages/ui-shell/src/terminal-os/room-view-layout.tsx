// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A Room window's workspace as the prototype draws it (room-views.js): the main view, and beside it the secondary
// views as tiles whose tabs stack several views. Tiles can be dragged together or apart, resized, expanded and closed.
// What each view shows, and what its tab is called, comes from the window; the arrangement is the window's state.
import { WindowTabButton } from "../design-system/WindowTabButton.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useEffect, useLayoutEffect, useRef, type CSSProperties, type KeyboardEvent, type PointerEvent as ReactPointerEvent, type ReactNode, type RefObject } from "react"
import { maximumViewRatio, minimumViewRatio, roomLayoutOf, roomViewDropIntent, roomViewSize, type DropOptions, type RoomWindow, type WindowTab } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { canStartTabDrag, trackPointerDrag } from "./tab-drag.js"

export interface ViewLabel { readonly label: string; readonly icon: string }
export interface ViewHeading { readonly name?: string; readonly icon?: string; readonly action?: ReactNode }

export interface RoomViewTiles {
  readonly select: (id: string) => void
  readonly close: (id: string) => void
  readonly arrange: () => void
  readonly move: (id: string, tile: number, options: DropOptions) => void
  readonly fullScreen: () => void
  readonly resize: (first: string, second: string, ratio: number) => void
}

type Split = "main" | "rows" | "columns"

const keyOf = (element: HTMLElement) => element.dataset.viewSize ?? ""

/** The two panes a separator sits between; at narrow widths the columns dissolve and their views form one stack. */
function sides(handle: HTMLElement) {
  let first = handle.previousElementSibling as HTMLElement, second = handle.nextElementSibling as HTMLElement
  const columns = handle.dataset.roomViewSplit === "columns"
  const vertical = handle.dataset.roomViewSplit === "main" || columns && handle.ownerDocument.defaultView!.getComputedStyle(handle.parentElement!).flexDirection === "row"
  if (columns && !vertical) { first = first.lastElementChild as HTMLElement; second = second.firstElementChild as HTMLElement }
  return { first, second, vertical }
}

const Separator = memo(function Separator({ type }: { readonly type: Split }) {
  return <div className="room-view-separator" data-room-view-split={type} role="separator" tabIndex={0} aria-label="Resize views" aria-orientation={type === "main" ? "vertical" : "horizontal"} aria-valuemin={12.5} aria-valuemax={87.5} aria-valuenow={50} />
})

const surfaceClass = (secondary: boolean, focused: boolean) => `workspace-surface room-view-surface ${secondary ? "secondary-view" : "main-view"}${focused ? " view-focused" : ""}`

const roomLayoutTerminalCounts = new WeakMap<HTMLElement, number>()

/** Ref-counts mounted `.workspace-terminal` surfaces on the enclosing `.room-views-layout` so narrow CSS avoids `:has()`. */
export function useRoomLayoutTerminal(ref: RefObject<HTMLElement | null>) {
  useLayoutEffect(() => {
    const layout = ref.current?.closest<HTMLElement>("[data-room-views-layout]")
    if (!layout) return
    const next = (roomLayoutTerminalCounts.get(layout) ?? 0) + 1
    roomLayoutTerminalCounts.set(layout, next)
    layout.dataset.hasTerminal = "true"
    return () => {
      const remaining = (roomLayoutTerminalCounts.get(layout) ?? 1) - 1
      if (remaining <= 0) {
        roomLayoutTerminalCounts.delete(layout)
        delete layout.dataset.hasTerminal
      } else {
        roomLayoutTerminalCounts.set(layout, remaining)
      }
    }
  }, [ref])
}

export const RoomViewLayout = memo(function RoomViewLayout({ tab, views, content, heading, tiles, phoneServiceLayout }: {
  readonly tab: WindowTab
  readonly views: Readonly<Record<string, ViewLabel>>
  readonly content: (id: string) => ReactNode
  readonly heading: (id: string) => ViewHeading
  readonly tiles: RoomViewTiles
  readonly phoneServiceLayout?: "workbench" | "menu"
}) {
  const layout = roomLayoutOf(tab)
  const root = useRef<HTMLDivElement>(null)
  const cancelDrag = useRef<(() => void) | null>(null)
  const cancelResize = useRef<(() => void) | null>(null)
  const latest = useRef({ tab, tiles, layout })
  latest.current = { tab, tiles, layout }
  const groups = layout.groups
  const total = groups.reduce((count, group) => count + group.ids.length, 0)
  const sized: RoomWindow = { viewSplitSizes: { ...layout.sizes } }
  const size = (key: string) => roomViewSize(sized, key)
  const sizeStyle = (key: string) => ({ "--view-size": size(key) }) as CSSProperties
  const fullScreenLabel = layout.fullScreen ? "Restore split view" : "Expand secondary views"

  useEffect(() => () => { cancelDrag.current?.(); cancelResize.current?.() }, [])

  // The separators describe their pair: the share the first one has, and which way they cut at this width.
  const splitSignature = groups.length === 0
    ? ""
    : JSON.stringify([layout.main, groups.map(group => [group.ids[0], group.active]), layout.sizes])
  useLayoutEffect(() => {
    if (!splitSignature) return
    const element = root.current
    if (!element) return
    const update = (handle: HTMLElement) => {
      const currentSized: RoomWindow = { viewSplitSizes: { ...latest.current.layout.sizes } }
      const { first, second, vertical } = sides(handle)
      const a = roomViewSize(currentSized, keyOf(first)), b = roomViewSize(currentSized, keyOf(second))
      const orientation = vertical ? "vertical" : "horizontal"
      const valueNow = String(Math.round(a / (a + b) * 1000) / 10)
      if (handle.getAttribute("aria-orientation") !== orientation) handle.setAttribute("aria-orientation", orientation)
      if (handle.getAttribute("aria-valuenow") !== valueNow) handle.setAttribute("aria-valuenow", valueNow)
    }
    const handles = [...element.querySelectorAll<HTMLElement>("[data-room-view-split]")]
    if (!element.ownerDocument.hidden && !element.closest("[hidden]")) handles.forEach(update)
    const view = element.ownerDocument.defaultView!
    const observer = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(entries => {
      if (element.ownerDocument.hidden || element.closest("[hidden]")) return
      const anyVisible = entries.some(entry => {
        const box = entry.borderBoxSize?.[0]
        return box ? (box.inlineSize > 0 && box.blockSize > 0) : (entry.contentRect.width > 0 && entry.contentRect.height > 0)
      })
      if (!anyVisible) return
      handles.forEach(update)
    }) : null
    element.querySelectorAll(".room-secondary-tiles").forEach(tiles => observer?.observe(tiles))
    return () => observer?.disconnect()
  }, [splitSignature])

  const commit = (handle: HTMLElement, ratio: number) => {
    const { first, second } = sides(handle)
    latest.current.tiles.resize(keyOf(first), keyOf(second), ratio)
  }
  const ratioOf = (handle: HTMLElement) => {
    const { first, second } = sides(handle)
    const a = roomViewSize(sized, keyOf(first)), b = roomViewSize(sized, keyOf(second))
    return { a, b, ratio: a / (a + b) }
  }
  const resizeKey = (event: KeyboardEvent<HTMLElement>) => {
    const handle = event.target as HTMLElement
    const { vertical } = sides(handle)
    const backward = vertical ? "ArrowLeft" : "ArrowUp", forward = vertical ? "ArrowRight" : "ArrowDown"
    if (![backward, forward, "Home", "End"].includes(event.key)) return
    event.preventDefault(); event.stopPropagation()
    const { ratio } = ratioOf(handle)
    commit(handle, event.key === "Home" ? minimumViewRatio : event.key === "End" ? maximumViewRatio : ratio + (event.key === forward ? 1 : -1) * (event.shiftKey ? 0.05 : 0.01))
  }
  const resizePointer = (event: ReactPointerEvent<HTMLElement>) => {
    if (event.button !== 0 || !(event.target as HTMLElement).matches("[data-room-view-split]")) return
    event.preventDefault(); event.stopPropagation()
    cancelResize.current?.()
    const handle = event.target as HTMLElement
    const { first, second, vertical } = sides(handle)
    const axis = vertical ? "width" : "height"
    const length = first.getBoundingClientRect()[axis] + second.getBoundingClientRect()[axis]
    if (!length) return
    const { ratio } = ratioOf(handle)
    const start = vertical ? event.clientX : event.clientY
    const container = handle.closest<HTMLElement>("[data-room-views-layout]")!
    handle.focus({ preventScroll: true })
    handle.setPointerCapture?.(event.pointerId)
    container.classList.add("views-resizing")
    let current = ratio
    const apply = (next: number) => {
      const total = roomViewSize(sized, keyOf(first)) + roomViewSize(sized, keyOf(second))
      current = Math.max(minimumViewRatio, Math.min(maximumViewRatio, next))
      first.style.setProperty("--view-size", String(total * current))
      second.style.setProperty("--view-size", String(total * (1 - current)))
    }
    cancelResize.current = trackPointerDrag(event.pointerId, move => apply(ratio + ((vertical ? move.clientX : move.clientY) - start) / length), end => {
      cancelResize.current = null
      container.classList.remove("views-resizing")
      if (handle.hasPointerCapture?.(event.pointerId)) handle.releasePointerCapture(event.pointerId)
      if (end.type === "pointerup") commit(handle, current)
      else apply(ratio)
    }, handle.ownerDocument.defaultView!)
  }

  const beginDrag = (event: ReactPointerEvent<HTMLElement>, id: string) => {
    const header = event.currentTarget
    const origin = event.target as HTMLElement
    if (!canStartTabDrag(event.nativeEvent) || origin.closest(".room-view-header-actions, .window-tab-action")) return
    event.stopPropagation()
    cancelDrag.current?.()
    const view = header.ownerDocument.defaultView!
    const draggedTab = origin.closest<HTMLElement>("[data-view-tab-shell]")
    const draggedId = draggedTab?.dataset.viewTabShell ?? id
    const start = { x: event.clientX, y: event.clientY }
    const source = header.closest<HTMLElement>("[data-room-view]")!
    let target: HTMLElement | null = null
    let drop: { readonly type: "split" | "bundle"; readonly tile: number } | null = null
    let dragging = false
    const clearTarget = () => {
      target?.classList.remove("view-drop-target", "view-detach-target")
      if (target) delete target.dataset.viewDropHint
      target = null; drop = null
    }
    cancelDrag.current = trackPointerDrag(event.pointerId, move => {
      if (!dragging && Math.hypot(move.clientX - start.x, move.clientY - start.y) < 6) return
      dragging = true
      source.classList.add("view-dragging")
      clearTarget()
      const element = header.ownerDocument.elementFromPoint(move.clientX, move.clientY)
      const hit = element?.closest<HTMLElement>("[data-view-tile]")
      if (!hit || hit.dataset.window !== latest.current.tab.id) return
      const split = hit === source && draggedTab !== null && !element!.closest("[data-view-drag]")
      const intent = roomViewDropIntent(windowOf(latest.current.layout), draggedId, Number(hit.dataset.viewTile), { wholeGroup: !draggedTab, split })
      if (!intent) return
      target = hit; drop = intent
      hit.classList.add(intent.type === "split" ? "view-detach-target" : "view-drop-target")
      hit.dataset.viewDropHint = intent.type === "split" ? "Release to split tab below" : "Release to combine into tabs"
    }, end => {
      cancelDrag.current = null
      source.classList.remove("view-dragging")
      const dropped = drop
      clearTarget()
      if (dragging) header.addEventListener("click", click => { click.preventDefault(); click.stopPropagation() }, { once: true, capture: true })
      if (end.type === "pointerup" && dropped) latest.current.tiles.move(draggedId, dropped.tile, { wholeGroup: !draggedTab, split: dropped.type === "split" })
    }, view)
  }

  const surface = (id: string, index: number, shown = true) => {
    const group = index < 0 ? null : groups[index]!
    const secondary = index >= 0
    const info = views[id]
    const title = heading(id)
    const label = title.name ?? info?.label ?? "View"
    const sizeKey = secondary ? `view-${group!.ids[0]}` : "main"
    const focused = group ? group.ids.includes(layout.panelSection) : id === layout.panelSection
    const strip = group && group.ids.length > 1 ? (
      <div className="room-view-tabs" role="tablist" aria-label="View tabs">
        {group.ids.map(member => {
          const item = views[member]
          const memberTitle = heading(member)
          const memberLabel = memberTitle.name ?? item?.label ?? member
          return (
            <div key={member} className={`window-tab${member === id ? " active" : ""}`} data-view-tab-shell={member} role="presentation">
              <ActionControl action="room.view_select"><WindowTabButton role="tab" aria-selected={member === id} data-view-tab={member} data-window={tab.id} data-tooltip={memberLabel} data-tooltip-placement="bottom" data-tooltip-overflow="span" onClick={event => { event.stopPropagation(); tiles.select(member) }}>
                <Icon name={memberTitle.icon ?? item?.icon ?? "grid"} /><span>{memberLabel}</span>
              </WindowTabButton></ActionControl>
              {memberTitle.action}
            </div>
          )
        })}
      </div>
    ) : (
      <span className="workspace-related-title"><Icon name={title.icon ?? info?.icon ?? "grid"} /><span data-tooltip={label} data-tooltip-placement="bottom" data-tooltip-overflow>{label}</span>{title.action}</span>
    )
    return (
      <section key={id} hidden={!shown} className={surfaceClass(secondary, focused)} data-room-view={id} data-view-tile={index} data-window={tab.id} data-view-size={sizeKey} data-phone-service-menu-surface={focused && shown && phoneServiceLayout === "menu" ? "true" : undefined} style={sizeStyle(sizeKey)} aria-label={`${tab.title} ${info?.label ?? "View"}`.trim()}
        onPointerDownCapture={event => { if (!focused && !(event.target as Element).closest("[data-view-drag]")) tiles.select(id) }} onFocusCapture={() => { if (!focused) tiles.select(id) }}>
        {secondary ? (
          <header className="workspace-related-header room-view-header" data-view-drag={id} data-window={tab.id} onPointerDown={event => beginDrag(event, id)}>
            {strip}
            <span className="room-view-header-actions">
              {index === 0 ? (
                <>
                  <ActionControl action="room.views_arrange"><ToolbarButton className="pane-action" data-room-arrange={tab.id} label="Arrange views" data-tooltip-shortcut="arrangeViews" data-tooltip="Arrange views" data-tooltip-placement="bottom" disabled={total < 2} onClick={event => { event.stopPropagation(); tiles.arrange() }}><Icon name="grid" /></ToolbarButton></ActionControl>
                  <ActionControl action="room.views_fullscreen"><ToolbarButton className={`pane-action${layout.fullScreen ? " active" : ""}`} data-room-secondary-fullscreen={tab.id} label={fullScreenLabel} aria-pressed={layout.fullScreen} data-tooltip-shortcut="toggleViewsFullscreen" data-tooltip={fullScreenLabel} data-tooltip-placement="bottom" onClick={event => { event.stopPropagation(); tiles.fullScreen() }}><Icon name="maximize" /></ToolbarButton></ActionControl>
                </>
              ) : null}
              <ActionControl action="room.view_close"><ToolbarButton className="pane-action" data-close-window-view={id} data-window={tab.id} label={`Close ${info?.label ?? label} view`} data-tooltip-shortcut="closeView" data-tooltip="Close view" data-tooltip-placement="bottom" onClick={event => { event.stopPropagation(); tiles.close(id) }}><Icon name="close" /></ToolbarButton></ActionControl>
            </span>
          </header>
        ) : null}
        {content(id)}
      </section>
    )
  }

  const middle = Math.ceil(groups.length / 2)
  // A hidden Terminal keeps its emulator and offset; other inactive views release their work.
  const column = (part: typeof groups, start: number, index: number) => (
    <div className="room-secondary-column" data-view-size={`column-${index}`} style={sizeStyle(`column-${index}`)}>
      {part.map((group, offset) => {
        const ids = group.active !== "terminal" && group.ids.includes("terminal") ? ["terminal", group.active] : [group.active]
        return <Row key={group.ids[0]} first={offset === 0}>{ids.map(id => surface(id, start + offset, id === group.active))}</Row>
      })}
    </div>
  )
  const mainFocused = layout.main === layout.panelSection
  const terminalSecondaryFocused = groups.some(group => group.ids.includes("terminal") && group.ids.includes(layout.panelSection))
  return (
    <div ref={root} className={`room-views-layout${groups.length ? " has-secondary" : ""}${layout.fullScreen ? " secondary-fullscreen" : ""}`} data-room-views-layout={tab.id} data-main-focused={mainFocused ? "true" : undefined} data-terminal-secondary-focused={terminalSecondaryFocused ? "true" : undefined} data-phone-service-layout={phoneServiceLayout}
      onPointerDown={resizePointer} onKeyDown={event => { if ((event.target as HTMLElement).matches("[data-room-view-split]")) resizeKey(event) }}
      onDoubleClick={event => { const handle = event.target as HTMLElement; if (event.button !== 0 || !handle.matches("[data-room-view-split]")) return; event.preventDefault(); event.stopPropagation(); cancelResize.current?.(); commit(handle, 0.5) }}>
      {surface(layout.main, -1)}
      {groups.length ? (
        <>
          <Separator type="main" />
          <div className="room-secondary-views" data-view-size="secondary" style={sizeStyle("secondary")}>
            <div className={`room-secondary-tiles${groups.length > 2 ? " multi-column" : ""}`}>
              {column(groups.slice(0, middle), 0, 0)}
              {groups.length > middle ? <><Separator type="columns" />{column(groups.slice(middle), middle, 1)}</> : null}
            </div>
          </div>
        </>
      ) : null}
    </div>
  )
})

/** A tile with the separator above it, when another tile is above. */
const Row = memo(function Row({ first, children }: { readonly first: boolean; readonly children: ReactNode }) {
  return <>{first ? null : <Separator type="rows" />}{children}</>
})

function windowOf(layout: ReturnType<typeof roomLayoutOf>): RoomWindow {
  return { kind: layout.main === "workflow" ? "workflow" : "room", secondaryViewGroups: layout.groups.map(group => ({ ids: [...group.ids], active: group.active })) }
}
