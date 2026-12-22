// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The tab drag on the Desktop: starts on a tab's pointer-down, reads where the pointer can drop from the
// screen, and runs the move when the pointer is released over a drop.
import { useCallback, useEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react"

import { tabsForFrame, tileDropAction, type Desk, type WindowTab } from "@chariox/terminal-os-model"

import { canStartTabDrag, dropForPoint, trackPointerDrag, type DragScene, type Rect, type TabDrop } from "./tab-drag.js"

export type TabDragActions = {
  readonly focusWindow: (windowId: string) => void
  readonly moveTab: (sourceWindowId: string, tabId: string, targetWindowId: string, beforeTabId: string | null) => void
  readonly detachTab: (windowId: string, tabId: string, besideWindowId: string | null) => void
}

/** What the Desktop shows while a tab is being dragged. */
export type TabDragView = {
  readonly sourceFrameId: string
  readonly tab: WindowTab
  readonly x: number
  readonly y: number
  readonly drop: TabDrop | null
}

const dragStartDistance = 5

const rectOf = (element: Element): Rect => {
  const { left, top, right, bottom } = element.getBoundingClientRect()
  return { left, top, right, bottom }
}

/** The screen as the drag sees it. Windows are told apart by the ids their headers and frames carry. */
function readScene(doc: Document, desk: Desk, sourceFrameId: string, sourceTabId: string): DragScene | null {
  const desktop = doc.querySelector<HTMLElement>('.desktop[data-desk-active="true"]')
  if (!desktop) return null
  const frames = [...desktop.querySelectorAll<HTMLElement>(".window-layer > .window-frame")]
  const source = frames.find(element => element.dataset.windowId === sourceFrameId)
  const frame = desk.windows.find(candidate => candidate.id === sourceFrameId)
  if (!source || !frame) return null
  const headers = [...desktop.querySelectorAll<HTMLElement>("[data-drag-window]")].map(header => ({
    frameId: header.dataset.dragWindow!, rect: rectOf(header),
    tabs: [...header.querySelectorAll<HTMLElement>(".window-tab:not(.tab-drop-placeholder)")].map(tab => ({ id: tab.dataset.tabShell!, rect: rectOf(tab) })),
  }))
  const bodies = frames
    .filter(element => element.dataset.windowId !== sourceFrameId)
    .sort((left, right) => Number(right.style.zIndex) - Number(left.style.zIndex))
    .map(element => ({ frameId: element.dataset.windowId!, rect: rectOf(element), action: tileDropAction(desk, sourceFrameId, element.dataset.windowId!, false, true) as "split" | "bundle" | null }))
  return { source: { frameId: sourceFrameId, tabCount: tabsForFrame(frame).length, rect: rectOf(source) }, headers, bodies, sourceTabId }
}

export function useTabDrag(desk: Desk, actions: TabDragActions, active: boolean): {
  readonly drag: TabDragView | null
  readonly begin: (frameId: string, tabId: string, event: ReactPointerEvent<HTMLElement>) => void
  /** The click that ends a drag lands on the tab it started on; it must not select it. */
  readonly consumeClick: (tabId: string) => boolean
} {
  const [drag, setDrag] = useState<TabDragView | null>(null)
  const cancelCurrent = useRef<(() => void) | null>(null)
  const swallowed = useRef<string | null>(null)
  const latest = useRef({ desk, actions })
  latest.current = { desk, actions }
  useEffect(() => () => cancelCurrent.current?.(), [])
  useEffect(() => { if (!active) cancelCurrent.current?.() }, [active])

  const begin = useCallback((frameId: string, tabId: string, event: ReactPointerEvent<HTMLElement>) => {
    cancelCurrent.current?.()
    if (!canStartTabDrag(event)) return
    const button = event.currentTarget
    const view = button.ownerDocument.defaultView
    const frame = latest.current.desk.windows.find(candidate => candidate.id === frameId)
    const tab = frame ? tabsForFrame(frame).find(candidate => candidate.id === tabId) : undefined
    if (!view || !frame || !tab) return
    const start = { x: event.clientX, y: event.clientY }
    let dragging = false
    let drop: TabDrop | null = null
    let cachedScene: DragScene | null = null
    let cachedDesk: Desk | null = null
    let lastHeaderKey = ""
    const doc = button.ownerDocument
    const headerPlaceholderKey = (candidate: TabDrop | null) =>
      candidate?.type === "header" ? `${candidate.frameId}\u0000${candidate.beforeTabId ?? ""}` : ""
    const scrollOptions = { capture: true, passive: true } as const
    const invalidateScene = () => { cachedScene = null }
    const stopInvalidation = () => {
      view.removeEventListener("resize", invalidateScene)
      doc.removeEventListener("scroll", invalidateScene, scrollOptions)
    }
    view.addEventListener("resize", invalidateScene)
    doc.addEventListener("scroll", invalidateScene, scrollOptions)
    latest.current.actions.focusWindow(frameId)
    const move = (moveEvent: PointerEvent) => {
      if (!dragging && Math.hypot(moveEvent.clientX - start.x, moveEvent.clientY - start.y) < dragStartDistance) return
      dragging = true
      const deskNow = latest.current.desk
      if (cachedScene === null || cachedDesk !== deskNow) {
        cachedScene = readScene(doc, deskNow, frameId, tabId)
        cachedDesk = deskNow
      }
      drop = cachedScene ? dropForPoint(moveEvent.clientX, moveEvent.clientY, cachedScene) : null
      const nextHeaderKey = headerPlaceholderKey(drop)
      if (nextHeaderKey !== lastHeaderKey) {
        // An in-flow tab-drop placeholder shifts tabs in that header after React commits; refresh on the next move.
        lastHeaderKey = nextHeaderKey
        cachedScene = null
      }
      setDrag({ sourceFrameId: frameId, tab, x: moveEvent.clientX, y: moveEvent.clientY, drop })
    }
    const finish = (endEvent: { readonly type: string }) => {
      stopInvalidation()
      cancelCurrent.current = null
      setDrag(null)
      if (!dragging || endEvent.type !== "pointerup") return
      swallowed.current = tabId
      view.setTimeout(() => { if (swallowed.current === tabId) swallowed.current = null }, 0)
      const { moveTab, detachTab } = latest.current.actions
      if (drop?.type === "header") moveTab(frameId, tabId, drop.frameId, drop.beforeTabId)
      else if (drop?.type === "split") detachTab(frameId, tabId, drop.frameId)
      else if (drop?.type === "detach") detachTab(frameId, tabId, null)
    }
    const stopPointer = trackPointerDrag(event.pointerId, move, finish, view)
    cancelCurrent.current = () => { stopInvalidation(); stopPointer() }
  }, [])
  const consumeClick = useCallback((tabId: string) => swallowed.current === tabId, [])
  return useMemo(() => ({ drag, begin, consumeClick }), [drag, begin, consumeClick])
}
