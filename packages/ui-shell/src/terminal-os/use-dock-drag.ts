// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Dragging app tiles: from the Desktop onto the dock to keep one, along the dock to reorder, and off the dock to remove one.
// A press that does not move is a click, so the tile still opens its app.
import { useCallback, useEffect, useRef, useState, type RefObject } from "react"

import type { DockApp } from "./dock-apps.js"

export type DockDrag = {
  readonly app: DockApp
  readonly from: "desktop" | "dock"
  readonly x: number
  readonly y: number
  /** Over the dock, where the drop keeps the tile at `index` among the kept tiles. */
  readonly overDock: boolean
  readonly index: number
}

/** How far the pointer moves before a press becomes a drag. */
const dragThreshold = 6
/** On touch, a tile is picked up by holding it this long; a swipe that starts sooner scrolls the dock instead. */
export const touchHoldMs = 350
/** The dock takes a drop this far past its edge. */
const dockReach = 16

/** The kept tiles' centres as they rest when a drag begins, the dragged one left out. Gaps open and close while the tile moves;
 *  measuring the resting places once keeps where a drop lands from following that animation. */
export interface RestingTile {
  readonly id: string
  readonly centre: number
}

export function restingTiles(list: HTMLElement | null, dragged: string): readonly RestingTile[] {
  if (!list) return []
  const tiles: RestingTile[] = []
  for (const tile of list.querySelectorAll<HTMLElement>('[data-dock-item][data-kept="true"]')) {
    const id = tile.dataset.dockItem
    if (!id || id === dragged) continue
    const rect = tile.getBoundingClientRect()
    tiles.push({ id, centre: rect.top + rect.height / 2 })
  }
  return tiles
}

/** Where a tile dropped at this height lands among the kept tiles. */
export const dropIndex = (tiles: readonly RestingTile[], y: number): number => {
  let index = 0
  for (const tile of tiles) if (tile.centre < y) index += 1
  return index
}

export type DockDrop = { readonly before: string | undefined } | null

export function useDockDrag(list: RefObject<HTMLUListElement | null>, dock: () => HTMLElement | null, drop: (app: DockApp, target: DockDrop) => void) {
  const [drag, setDrag] = useState<DockDrag | null>(null)
  const stop = useRef<(() => void) | null>(null)
  useEffect(() => () => stop.current?.(), [])
  const begin = useCallback((app: DockApp, from: "desktop" | "dock", down: React.PointerEvent) => {
    // One pointer owns a press until it lifts or is cancelled; another finger or pen pressing a tile meanwhile changes nothing.
    if (down.button !== 0 || stop.current) return
    const view = down.currentTarget.ownerDocument.defaultView!
    const startX = down.clientX, startY = down.clientY, pointer = down.pointerId
    let last: DockDrag | null = null
    let tiles: ReturnType<typeof restingTiles> = []
    let blockingTouch = false
    // A mouse or pen drags at once; a finger first holds the tile, so a swipe across the tiles scrolls the dock (touch-action: pan-y).
    let held = down.pointerType !== "touch"
    const hold = held ? 0 : view.setTimeout(() => { held = true }, touchHoldMs)
    // While a finger drags a tile, the dock does not scroll under it.
    const keepStill = (event: TouchEvent) => { if (last) event.preventDefault() }
    // A hidden dock that is not revealed is off screen: nothing is dropped on it.
    const dockRight = () => { const rect = dock()?.getBoundingClientRect(); return rect && rect.right > 8 ? rect.right : -Infinity }
    // Only the pointer that pressed the tile drags it: a second finger or pen is not this drag.
    const move = (event: PointerEvent) => {
      if (event.pointerId !== pointer) return
      if (!last && Math.hypot(event.clientX - startX, event.clientY - startY) < dragThreshold) return
      if (!held) { stop.current?.(); return }
      if (!last) {
        view.getSelection()?.removeAllRanges()
        tiles = restingTiles(list.current, app.id)
        if (down.pointerType === "touch" && !blockingTouch) {
          blockingTouch = true
          view.addEventListener("touchmove", keepStill, { capture: true, passive: false })
        }
      }
      const overDock = event.clientX <= dockRight() + dockReach
      last = { app, from, x: event.clientX, y: event.clientY, overDock, index: overDock ? dropIndex(tiles, event.clientY) : -1 }
      setDrag(last)
    }
    // A cancelled pointer (the browser took the gesture, the window lost it) puts the tile back where it was.
    const cancel = (event: PointerEvent) => {
      if (event.pointerId !== pointer) return
      stop.current?.()
      if (last) setDrag(null)
    }
    const end = (event: PointerEvent) => {
      if (event.pointerId !== pointer) return
      stop.current?.()
      if (!last) return
      // The click that ends a drag does not open the tile.
      const swallow = (event: MouseEvent) => { event.stopPropagation(); event.preventDefault() }
      view.addEventListener("click", swallow, { capture: true, once: true })
      view.setTimeout(() => view.removeEventListener("click", swallow, true), 0)
      if (last.overDock) drop(app, { before: tiles[last.index]?.id })
      else if (from === "dock") drop(app, null)
      setDrag(null)
    }
    stop.current = () => {
      view.clearTimeout(hold)
      view.removeEventListener("pointermove", move, true); view.removeEventListener("pointerup", end, true); view.removeEventListener("pointercancel", cancel, true)
      if (blockingTouch) {
        blockingTouch = false
        view.removeEventListener("touchmove", keepStill, true)
      }
      stop.current = null
    }
    view.addEventListener("pointermove", move, { capture: true, passive: true }); view.addEventListener("pointerup", end, { capture: true, passive: true }); view.addEventListener("pointercancel", cancel, { capture: true, passive: true })
  }, [list, dock, drop])
  return { drag, begin }
}
