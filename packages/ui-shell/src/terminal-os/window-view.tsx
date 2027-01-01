// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One window of the Desk: its header (tabs and controls) and its body, tiled
// in the Desktop. Tabs are window tabs, a client concept; they may belong to
// any kernel and move between windows with the keyboard shortcuts or by dragging.
import { createPortal } from "react-dom"
import { memo, useEffect, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent, type ReactNode } from "react"

import { minimumFloatSize, activeTabForFrame, arrangementColumn, displayedTabArrangement, isTabPutAway, tabArrangementOf, tabsForFrame, visibleTabsForFrame, type Arrangement, type PlacedWindow, type WindowFrame, type WindowTab } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import { usePanelResize } from "./use-panel-resize.js"
import { Icon } from "./icon.js"
import { TabArrangementPopover } from "./lazy-surfaces.js"
import type { TabDragView } from "./use-tab-drag.js"
import { WindowIcon } from "./window-icon.js"
import { WindowErrorBoundary, WindowTeardownGuard, windowErrorName } from "./window-error-boundary.js"
import { windowTitle } from "./window-title.js"
import { AgentDot } from "./agent-dot.js"
import { markWindowScrollTracked, rememberWindowScrollOffset } from "./window-scroll-memory.js"
import { outOfReach } from "./out-of-reach.js"

export type WindowActions = {
  readonly popOutWindow: (windowId: string) => void
  readonly returnWindow?: () => void
  readonly setFloatRect: (windowId: string, rect: NonNullable<WindowFrame["float"]>) => void
  readonly focusWindow: (windowId: string) => void
  readonly selectTab: (windowId: string, tabId: string) => void
  readonly closeTab: (windowId: string, tabId: string) => void
  readonly closeWindow: (windowId: string) => void
  readonly maximizeWindow: (windowId: string) => void
  readonly minimizeWindow: (windowId: string) => void
  readonly arrangeTabs: (windowId: string, draft: Arrangement) => void
}

/** How a window takes part in a tab drag: what is being dragged, and where a person starts one. */
export type TabDragHandle = {
  readonly view: TabDragView | null
  readonly begin: (frameId: string, tabId: string, event: ReactPointerEvent<HTMLElement>) => void
  readonly consumeClick: (tabId: string) => boolean
}

type WindowViewProps = {
  readonly phone: boolean
  readonly hidden: boolean
  readonly covered?: boolean
  readonly putAway?: boolean
  readonly activeMachineId?: string | null
  readonly tabLabel: (tab: WindowTab) => string
  /** The Room's projected waiting or unread state on an inactive tab. */
  readonly tabStatus: (tab: WindowTab) => "unread" | "waiting" | null
  /** Row 1264: audible browser audio inside this window tab, with a direct mute action. */
  readonly tabAudio?: ((tab: WindowTab) => { readonly playing: boolean; readonly mute: () => void } | null) | undefined
  readonly tabDrag: TabDragHandle
  readonly frame: WindowFrame
  readonly placed: PlacedWindow
  readonly focused: boolean
  readonly deskActive: boolean
  readonly renderTab: (tab: WindowTab, windowId: string, focused: boolean, tabActive?: boolean, covered?: boolean) => ReactNode
  readonly beginSwap: (id: string, event: ReactPointerEvent<HTMLElement>) => void
  readonly actions: WindowActions
}

function sameHiddenFeatureFrame(prev: WindowFrame, next: WindowFrame): boolean {
  if (
    prev.id !== next.id
    || prev.activeTabId !== next.activeTabId
    || Boolean(prev.minimized) !== Boolean(next.minimized)
    || Boolean(prev.maximized) !== Boolean(next.maximized)
    || Boolean(prev.float) !== Boolean(next.float)
  ) return false
  const prevTabs = tabsForFrame(prev)
  const nextTabs = tabsForFrame(next)
  if (prevTabs.length !== nextTabs.length) return false
  for (let i = 0; i < prevTabs.length; i++) {
    const a = prevTabs[i]!
    const b = nextTabs[i]!
    if (a.kind !== "feature" || b.kind !== "feature") return false
    if (a.id !== b.id || a.title !== b.title || a.kernel !== b.kernel) return false
    if (a.feature !== b.feature && JSON.stringify(a.feature ?? null) !== JSON.stringify(b.feature ?? null)) return false
  }
  return true
}

function skipHiddenPhoneWindowUpdate(prev: WindowViewProps, next: WindowViewProps): boolean {
  // On phone, a retained feature window that stays hidden across a Desk/window transition is visually inert
  // (`visibility: hidden; content-visibility: hidden`), so skipping its re-render avoids burning tap-frame JS
  // on every previously visited window (Row 1394). Rooms and App views keep normal rendering for live hosts.
  return prev.phone
    && next.phone
    && prev.hidden
    && next.hidden
    && prev.focused === next.focused
    && Boolean(prev.putAway) === Boolean(next.putAway)
    && prev.deskActive === next.deskActive
    && (prev.activeMachineId ?? null) === (next.activeMachineId ?? null)
    && prev.placed.z === next.placed.z
    && sameHiddenFeatureFrame(prev.frame, next.frame)
}

function sameWindowViewProps(prev: WindowViewProps, next: WindowViewProps): boolean {
  if (skipHiddenPhoneWindowUpdate(prev, next)) return true
  return prev.phone === next.phone
    && prev.hidden === next.hidden
    && Boolean(prev.covered) === Boolean(next.covered)
    && prev.putAway === next.putAway
    && prev.activeMachineId === next.activeMachineId
    && prev.tabLabel === next.tabLabel
    && prev.tabStatus === next.tabStatus
    && prev.tabAudio === next.tabAudio
    && prev.tabDrag === next.tabDrag
    && prev.frame === next.frame
    && prev.placed === next.placed
    && prev.focused === next.focused
    && prev.deskActive === next.deskActive
    && prev.renderTab === next.renderTab
    && prev.beginSwap === next.beginSwap
    && prev.actions === next.actions
}

export const WindowView = memo(function WindowView({ phone, hidden, covered = false, putAway = false, activeMachineId = null, beginSwap, frame, placed, deskActive, focused, actions, renderTab, tabStatus, tabAudio, tabLabel, tabDrag }: WindowViewProps) {
  const frameRef = useRef<HTMLElement | null>(null)
  const lastControl = useRef<HTMLElement | null>(null)
  const visitedRoomTabs = useRef<string[]>([])
  const wasHidden = useRef(hidden)
  useEffect(() => {
    const el = frameRef.current
    if (!el || hidden) return
    markWindowScrollTracked(el)
    const onScroll = (event: Event) => {
      if (el.hidden) return
      const target = event.target as Node | null
      if (target?.nodeType === 1) rememberWindowScrollOffset(target as Element)
    }
    el.addEventListener("scroll", onScroll, { capture: true, passive: true })
    return () => el.removeEventListener("scroll", onScroll, { capture: true })
  }, [hidden])
  useEffect(() => {
    const revealed = wasHidden.current && hidden === false
    wasHidden.current = hidden
    const control = lastControl.current
    // A view can claim its own keyboard target on reveal, including a document nested inside an iframe.
    if (!revealed || !control?.isConnected) return
    const restoreFocus = () => {
      if (!control.isConnected || control.closest(outOfReach)) return
      const frame = control.closest(".window-frame"), at = control.ownerDocument.activeElement
      // The frame alone only keeps the keyboard in the window until the control the person was in has it again.
      if (at === frame || !frame?.contains(at)) control.focus({ preventScroll: true })
    }
    const view = control.ownerDocument.defaultView
    if (phone && typeof view?.requestAnimationFrame === "function") {
      const hostFrame = frameRef.current
      const motion = Boolean(hostFrame && view.matchMedia?.("(prefers-reduced-motion: no-preference)")?.matches)
      if (!motion || !hostFrame) {
        const frameId = view.requestAnimationFrame(restoreFocus)
        return () => view.cancelAnimationFrame(frameId)
      }
      let settled = false
      let frameId = 0
      let timer: ReturnType<typeof setTimeout> | null = null
      const finish = () => {
        if (settled) return
        settled = true
        hostFrame.removeEventListener("animationend", onEnd)
        if (timer !== null) { clearTimeout(timer); timer = null }
        frameId = view.requestAnimationFrame(restoreFocus)
      }
      const onEnd = (event: AnimationEvent) => { if (event.target === hostFrame) finish() }
      hostFrame.addEventListener("animationend", onEnd)
      timer = setTimeout(finish, 160)
      return () => {
        settled = true
        hostFrame.removeEventListener("animationend", onEnd)
        if (timer !== null) { clearTimeout(timer); timer = null }
        if (frameId) view.cancelAnimationFrame(frameId)
      }
    }
    restoreFocus()
  }, [hidden, phone])
  const trackFloat = usePanelResize()
  const beginFloat = (event: ReactPointerEvent<HTMLElement>, edge = "") => {
    if (phone || actions.returnWindow || !frame.float || frame.maximized || event.button !== 0 || !edge && (event.target as Element).closest("button, input, select, textarea")) return
    const desktop = event.currentTarget.closest<HTMLElement>(".desktop")!.getBoundingClientRect()
    if (desktop.width <= 0 || desktop.height <= 0) return
    const start = frame.float, x = event.clientX, y = event.clientY
    actions.focusWindow(frame.id)
    trackFloat(event, moved => {
      const dx = (moved.clientX - x) / desktop.width, dy = (moved.clientY - y) / desktop.height
      if (!edge) { actions.setFloatRect(frame.id, { ...start, x: start.x + dx, y: start.y + dy }); return }
      let left = start.x, top = start.y, right = left + start.w, bottom = top + start.h
      if (edge.includes("w")) left = Math.max(0, Math.min(right - minimumFloatSize, left + dx))
      if (edge.includes("e")) right = Math.min(1, Math.max(left + minimumFloatSize, right + dx))
      if (edge.includes("n")) top = Math.max(0, Math.min(bottom - minimumFloatSize, top + dy))
      if (edge.includes("s")) bottom = Math.min(1, Math.max(top + minimumFloatSize, bottom + dy))
      actions.setFloatRect(frame.id, { x: left, y: top, w: right - left, h: bottom - top })
    })
  }
  const allTabs = tabsForFrame(frame)
  const shownTabs = putAway ? allTabs : visibleTabsForFrame(frame, activeMachineId)
  const tabs = shownTabs.length ? shownTabs : allTabs
  const active = tabs.find(tab => tab.id === frame.activeTabId) ?? tabs[0] ?? activeTabForFrame(frame)
  // Keep recently visited Room and App-view tabs mounted while hidden so switching tabs stays instant
  // and App iframes (such as Sheets offline) keep non-zero layout instead of rebooting on resume.
  const retainedRoomIds = visitedRoomTabs.current.filter(id => tabs.some(tab => tab.id === id && (tab.kind === "room" || tab.kind === "app-view")))
  if (!hidden && (active.kind === "room" || active.kind === "app-view")) visitedRoomTabs.current = [active.id, ...retainedRoomIds.filter(id => id !== active.id)].slice(0, retainedRoomTabsLimit)
  else visitedRoomTabs.current = retainedRoomIds
  const mountedTabs = allTabs.filter(tab => tab.id === active.id || (!putAway && isTabPutAway(tab, activeMachineId)) || ((tab.kind === "room" || tab.kind === "app-view") && visitedRoomTabs.current.includes(tab.id)))
  const split = phone ? null : displayedTabArrangement(frame)
  const prevTabGuards = useRef<{
    mode: "split" | "single" | null
    single: Map<string, string>
    left: Map<string, string>
    right: Map<string, string>
    putAway: Map<string, string>
  }>({ mode: null, single: new Map(), left: new Map(), right: new Map(), putAway: new Map() })
  const [, bumpTabDrain] = useState(0)
  const currentMode: "split" | "single" = split ? "split" : "single"
  const splitColumns = split
    ? (["left", "right"] as const).map(side => {
        const placed = arrangementColumn(split, side).flatMap(id => allTabs.filter(tab => tab.id === id))
        const shownCount = placed.filter(tab => putAway || !isTabPutAway(tab, activeMachineId)).length
        return { side, placed, shownCount }
      })
    : null
  const splitPlacedIds = splitColumns ? new Set(splitColumns.flatMap(col => col.placed.map(tab => tab.id))) : null
  const splitPutAwayTabs = splitPlacedIds
    ? allTabs.filter(tab => !splitPlacedIds.has(tab.id) && !putAway && isTabPutAway(tab, activeMachineId))
    : []
  const nextSingle = new Map<string, string>()
  const nextLeft = new Map<string, string>()
  const nextRight = new Map<string, string>()
  const nextPutAway = new Map<string, string>()
  if (splitColumns) {
    for (const col of splitColumns) {
      const target = col.side === "left" ? nextLeft : nextRight
      for (const tab of col.placed) target.set(tab.id, windowErrorName(tab))
    }
    for (const tab of splitPutAwayTabs) nextPutAway.set(tab.id, windowErrorName(tab))
  } else {
    for (const tab of mountedTabs) nextSingle.set(tab.id, windowErrorName(tab))
  }
  const drainFor = (prev: Map<string, string>, next: Map<string, string>): ReactNode[] => {
    const out: ReactNode[] = []
    for (const [id, name] of prev) {
      if (!next.has(id)) out.push(<WindowTeardownGuard key={id} name={name} />)
    }
    return out
  }
  const prev = prevTabGuards.current
  const drainingSingleLayout = prev.mode === "single" && currentMode === "split"
  const drainingSplitLayout = prev.mode === "split" && currentMode === "single"
  const singleDrains = currentMode === "single" && prev.mode === "single" ? drainFor(prev.single, nextSingle) : []
  const leftDrains = currentMode === "split" && prev.mode === "split" ? drainFor(prev.left, nextLeft) : []
  const rightDrains = currentMode === "split" && prev.mode === "split" ? drainFor(prev.right, nextRight) : []
  const putAwayDrains = currentMode === "split" && prev.mode === "split" ? drainFor(prev.putAway, nextPutAway) : []
  const hasTabDraining = drainingSingleLayout || drainingSplitLayout
    || singleDrains.length > 0 || leftDrains.length > 0 || rightDrains.length > 0 || putAwayDrains.length > 0
  useEffect(() => {
    prevTabGuards.current = { mode: currentMode, single: nextSingle, left: nextLeft, right: nextRight, putAway: nextPutAway }
    if (hasTabDraining) queueMicrotask(() => bumpTabDrain(n => n + 1))
  })
  const [arranging, setArranging] = useState(false)
  useEffect(() => { if (!deskActive) setArranging(false) }, [deskActive])
  const arrangeSlot = useRef<HTMLSpanElement | null>(null)
  // Fewer than two tabs have nothing to arrange.
  const arrangeable = tabs.length > 1
  const rect = placed.rect
  const dragged = tabDrag.view?.tab
  const drop = tabDrag.view?.drop
  const receiving = drop?.type === "header" && drop.frameId === frame.id ? drop : null
  const splitting = drop?.type === "split" && drop.frameId === frame.id ? drop : null
  // While a tab hovers this header the strip shows where it would land: a placeholder among the tabs. The dragged
  // tab stays mounted (hidden) in its own strip: it is the element the pointer is captured on.
  const placeholderAt = receiving?.beforeTabId ? tabs.findIndex(tab => tab.id === receiving.beforeTabId) : -1
  const entries: readonly (WindowTab | "placeholder")[] = receiving
    ? [...tabs.slice(0, placeholderAt < 0 ? tabs.length : placeholderAt), "placeholder", ...tabs.slice(placeholderAt < 0 ? tabs.length : placeholderAt)]
    : tabs
  // Working in a sub-window makes its tab the window's selected one: the Prompt bar and the shortcuts follow the selected tab.
  const selectSubwindow = (tab: WindowTab) => { if (tab.id !== active.id) actions.selectTab(frame.id, tab.id) }
  // A split shows every tab it holds, so an App in it counts even while another tab is selected and the App never was.
  const preserveAppLayout = mountedTabs.some(tab => tab.kind === "app-view")
    || (split !== null && allTabs.some(tab => tab.kind === "app-view" && split.slots.includes(tab.id)))
  const activeFeature = active.kind === "feature" && typeof active.feature === "object" && active.feature !== null && typeof (active.feature as { id?: unknown }).id === "string"
    ? (active.feature as { id: string }).id
    : undefined
  return (
    <section ref={frameRef} hidden={hidden} inert={hidden} className={`window-frame tiled-window window-${windowKind(active)}${actions.returnWindow ? " browser-popout-window" : ""}${focused ? " focused" : ""}`} data-window-id={frame.id} data-window-feature={activeFeature} data-has-app-view={preserveAppLayout ? "" : undefined} data-floating={frame.float ? true : undefined} data-put-away={putAway ? "true" : undefined} data-focused={deskActive && focused} data-desktop-drop={splitting ? "split" : undefined} data-desktop-drop-axis={splitting?.axis} tabIndex={-1} aria-label={`Window ${windowTitle(frame)}`}
      style={{ display: hidden && !preserveAppLayout && !phone ? "none" : undefined, left: `calc(${rect.x * 100}% + var(--desktop-tile-gap, 4px))`, top: `calc(${rect.y * 100}% + var(--desktop-tile-gap, 4px))`, width: `calc(${rect.w * 100}% - var(--desktop-tile-gap, 4px) * 2)`, height: `calc(${rect.h * 100}% - var(--desktop-tile-gap, 4px) * 2)`, zIndex: hidden && (preserveAppLayout || phone) ? -1 : placed.z }}
      onPointerDown={() => { if (!focused) actions.focusWindow(frame.id) }}
      // A tap beside every control leaves the field the person was in.
      onMouseDown={event => { if (phone && (event.target as Element).closest("button, a[href], input, textarea, select, summary, [contenteditable], [tabindex]") === event.currentTarget) lastControl.current = null }}
      onFocus={event => { if (phone && event.target !== event.currentTarget) lastControl.current = event.target; if (!focused) actions.focusWindow(frame.id) }}>
      {!phone && <header className={`window-header${receiving ? " window-drop-target" : ""}`} data-drag-window={frame.id} onPointerDown={event => frame.float ? beginFloat(event) : beginSwap(frame.id, event)}>
        {/* A Room always reads as a tab, with its All agents and close controls, even when it is the window's only one. */}
        {tabs.length > 1 || receiving || active.kind === "room" ? (
          <div role="group" className={`window-tabs${receiving ? " tab-preview-strip" : ""}`} aria-label="Window tabs">
            {entries.map(entry => entry === "placeholder"
              ? <div key="placeholder" className="window-tab tab-drop-placeholder" data-tab-placeholder>
                <span className="window-tab-main"><span className="window-tab-icon"><WindowIcon tab={dragged!} /></span><span className="window-tab-label">{String(dragged!.title ?? dragged!.id)}</span></span>
              </div>
              : (() => {
                const title = String(entry.title ?? entry.id)
                const hidden = entry.id === dragged?.id
                const status = tabStatus(entry)
                const audio = tabAudio?.(entry) ?? null
                return (
                  <div key={entry.id} className={`window-tab${entry.id === active.id ? " active" : ""}${split?.slots.includes(entry.id) ? " split-visible" : ""}${hidden ? " tab-source-hidden" : ""}${audio?.playing ? " playing-audio" : ""}`} data-tab-shell={entry.id} data-tab-audio={audio?.playing ? "playing" : undefined}>
                    <ActionControl action="tab.select">
                      <button type="button" className="window-tab-main" data-action="select-tab" data-tab-id={entry.id} aria-current={entry.id === active.id ? "true" : undefined} aria-label={tabLabel(entry)} data-tooltip={tabLabel(entry)} data-tooltip-overflow=".window-tab-label"
                        onPointerDown={event => tabDrag.begin(frame.id, entry.id, event)}
                        onClick={() => { if (!tabDrag.consumeClick(entry.id)) actions.selectTab(frame.id, entry.id) }}>
                        <span className="window-tab-icon"><WindowIcon tab={entry} /></span>
                        <span className="window-tab-label">{title}</span>
                        {entry.id !== active.id && status ? <AgentDot status={status} role="img" aria-hidden={false} aria-label={status === "waiting" ? "Waiting" : "Unread reply"} data-tab-unread={status === "unread" ? "" : undefined} data-tab-waiting={status === "waiting" ? "" : undefined} /> : null}
                      </button>
                    </ActionControl>
                    {audio?.playing ? <button type="button" className="window-tab-action window-tab-audio" data-action="mute-window-audio" aria-label={`Mute audio in ${tabLabel(entry)}`} data-tooltip="Mute audio" onPointerDown={event => event.stopPropagation()} onClick={event => { event.stopPropagation(); audio.mute() }}><Icon name="speaker" /></button> : null}
                    <ActionControl action="tab.close"><button type="button" className="window-tab-action window-tab-close" data-action="close-tab" data-tooltip-shortcut="closeWindowTab" aria-label={`Close ${tabLabel(entry)} tab`} data-tooltip={`Close ${tabLabel(entry)}`} onClick={() => actions.closeTab(frame.id, entry.id)}><Icon name="close" /></button></ActionControl>
                  </div>
                )
              })())}
          </div>
        ) : (() => {
          const audio = tabAudio?.(active) ?? null
          const status = tabStatus(active)
          return (
            <div className="window-single-title" data-window-audio={audio?.playing ? "playing" : undefined}>
              <span className="window-kind"><WindowIcon tab={active} /></span>
              <div className="window-title" data-tooltip={windowTitle(frame)} data-tooltip-overflow="strong"><strong>{windowTitle(frame)}</strong></div>
              {status === "waiting" ? <AgentDot status="waiting" role="img" aria-hidden={false} aria-label="Waiting" data-tab-waiting="" /> : null}
              {audio?.playing ? <button type="button" className="window-tab-action window-tab-audio" data-action="mute-window-audio" aria-label={`Mute audio in ${windowTitle(frame)}`} data-tooltip="Mute audio" onPointerDown={event => event.stopPropagation()} onClick={event => { event.stopPropagation(); audio.mute() }}><Icon name="speaker" /></button> : null}
            </div>
          )
        })()}
        <span className="window-actions">
          {actions.returnWindow ? <button type="button" className="window-action window-return-action" data-tooltip="Return to Chariox" aria-label="Return window to Chariox" onClick={actions.returnWindow}><Icon name="return" /></button> : <>
          {arrangeable ? (
            <span ref={arrangeSlot} className="window-tab-arrangement-slot">
              <ActionControl action="window.arrange_tabs"><button type="button" className={`window-action${tabArrangementOf(frame) ? " active" : ""}`} data-window-tab-arrangement={frame.id} data-tooltip-shortcut="arrangeWindowTabs" data-tooltip={arranging ? undefined : "Arrange tabs"} aria-label="Arrange tabs in window" aria-expanded={arranging} onClick={() => setArranging(open => !open)}><Icon name="grid" /></button></ActionControl>
              {arranging ? createPortal(<TabArrangementPopover anchor={arrangeSlot.current} frame={frame} onClose={() => setArranging(false)} onApply={draft => { actions.arrangeTabs(frame.id, draft); setArranging(false) }} />, arrangeSlot.current?.closest(".shell") ?? document.body) : null}
            </span>
          ) : null}
          <ActionControl action="window.popout"><button type="button" className="window-action" data-action="popout-window" data-window-popout={frame.id} data-tooltip-shortcut="popOutWindow" data-tooltip="Open window in a browser tab" aria-label="Open window in another browser tab" onClick={() => actions.popOutWindow(frame.id)}><Icon name="popout" /></button></ActionControl>
          <ActionControl action="window.minimize"><button type="button" className="window-action" data-action="minimize-window" data-tooltip="Minimize window" data-tooltip-shortcut="minimizeWindow" aria-label="Minimize window" onClick={() => actions.minimizeWindow(frame.id)}><Icon name="minus" /></button></ActionControl>
          <ActionControl action="window.maximize"><button type="button" className="window-action" data-action="maximize-window" data-tooltip-shortcut="maximizeWindow" data-tooltip={frame.maximized ? "Restore window" : "Maximize window"} aria-label={frame.maximized ? "Restore window" : "Maximize window"} onClick={() => actions.maximizeWindow(frame.id)}><Icon name={frame.maximized ? "fullscreen-exit" : "maximize"} /></button></ActionControl>
          <ActionControl action="window.close"><button type="button" className="window-action" data-action="close-window" data-tooltip="Close window" data-tooltip-shortcut="closeWindow" aria-label="Close window" onClick={() => actions.closeWindow(frame.id)}><Icon name="close" /></button></ActionControl>
          </>}
        </span>
      </header>}
      {splitColumns ? (
        <WindowTeardownGuard key="split-layout" name={windowErrorName(active)} resetKey={frame.activeTabId} fallback>
          {(() => {
            const visibleCols = Math.max(1, splitColumns.filter(col => col.shownCount > 0).length)
            return (
              <div className="window-body tab-subwindow-layout" data-tab-cols={visibleCols}>
                {splitColumns.map(({ side, placed, shownCount }) => {
                  const colHidden = shownCount === 0
                  const colPreservesApp = placed.some(tab => tab.kind === "app-view")
                  const colNodes: ReactNode[] = placed.map(tab => {
                    const tabHidden = !putAway && isTabPutAway(tab, activeMachineId)
                    const preserveTabLayout = tab.kind === "app-view"
                    return (
                      <WindowTeardownGuard key={tab.id} name={windowErrorName(tab)} resetKey={tab.id} fallback>
                        <section className="tab-subwindow" data-tab-subwindow={tabHidden ? undefined : tab.id} data-app-view-panel={preserveTabLayout ? "" : undefined} data-put-away-tab={tabHidden ? tab.id : undefined} aria-label={String(tab.title ?? tab.id)} hidden={tabHidden} inert={tabHidden} style={tabHidden && !preserveTabLayout ? { display: "none" } : undefined} onPointerDownCapture={() => selectSubwindow(tab)} onFocusCapture={() => selectSubwindow(tab)}><WindowErrorBoundary name={windowErrorName(tab)} resetKey={tab.id} className="tab-subwindow-body" render={() => renderTab(tab, frame.id, !hidden && !tabHidden && focused && tab.id === active.id, !hidden && !tabHidden, covered)} /></section>
                      </WindowTeardownGuard>
                    )
                  })
                  colNodes.push(...(side === "left" ? leftDrains : rightDrains))
                  return (
                    <div key={side} className="tab-subwindow-column" data-app-view-panel={colPreservesApp ? "" : undefined} hidden={colHidden} inert={colHidden} style={{ "--rows": Math.max(1, shownCount), ...(colHidden && !colPreservesApp ? { display: "none" } : {}) } as CSSProperties}>
                      {colNodes}
                    </div>
                  )
                })}
                {[
                  ...splitPutAwayTabs.map(tab => {
                    const preserveTabLayout = tab.kind === "app-view"
                    return (
                      <WindowTeardownGuard key={tab.id} name={windowErrorName(tab)} resetKey={tab.id} fallback>
                        <WindowErrorBoundary name={windowErrorName(tab)} resetKey={tab.id} hidden inert data-put-away-tab={tab.id} data-app-view-panel={preserveTabLayout ? "" : undefined} style={!preserveTabLayout ? { display: "none" } : undefined} render={() => renderTab(tab, frame.id, false, false, false)} />
                      </WindowTeardownGuard>
                    )
                  }),
                  ...putAwayDrains,
                ]}
              </div>
            )
          })()}
        </WindowTeardownGuard>
      ) : drainingSplitLayout ? <WindowTeardownGuard key="split-layout" name={windowErrorName(active)} /> : null}
      {!splitColumns ? (
        <WindowTeardownGuard key="single-layout" name={windowErrorName(active)} resetKey={frame.activeTabId} fallback>
          {[
            ...mountedTabs.map(tab => {
              const isActive = tab.id === active.id
              const tabPutAway = !putAway && isTabPutAway(tab, activeMachineId)
              const preserveTabLayout = tab.kind === "app-view"
              return (
                <WindowTeardownGuard key={tab.id} name={windowErrorName(tab)} resetKey={tab.id} fallback>
                  <WindowErrorBoundary name={windowErrorName(tab)} resetKey={tab.id} className="window-body" data-tab-panel={tabPutAway ? undefined : tab.id} data-app-view-panel={preserveTabLayout ? "" : undefined} role={tabPutAway ? undefined : "region"} aria-label={String(tab.title ?? tab.id)} hidden={!isActive} inert={!isActive} data-put-away-tab={tabPutAway ? tab.id : undefined} style={!isActive && !preserveTabLayout ? { display: "none" } : undefined} render={() => renderTab(tab, frame.id, !hidden && !tabPutAway && focused && isActive, !hidden && isActive && !tabPutAway, covered)} />
                </WindowTeardownGuard>
              )
            }),
            ...singleDrains,
          ]}
        </WindowTeardownGuard>
      ) : drainingSingleLayout ? <WindowTeardownGuard key="single-layout" name={windowErrorName(active)} /> : null}
      {frame.float && !frame.maximized && !phone && !actions.returnWindow ? ["n", "e", "s", "w", "ne", "se", "sw", "nw"].map(edge => <span key={edge} className={`window-resize-handle resize-${edge}`} data-window-resize={edge} aria-hidden="true" onPointerDown={event => beginFloat(event, edge)} />) : null}
    </section>
  )
}, sameWindowViewProps)

/** Most recently visited Room tabs kept mounted per window so switching Rooms stays instant while bounding memory. */
export const retainedRoomTabsLimit = 4

const windowKind = (tab: WindowTab) => typeof tab.kind === "string" ? tab.kind : "blank"
