// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, type PointerEvent as ReactPointerEvent } from "react"
import { tileLeaves, type Desk } from "@chariox/terminal-os-model"
import { trackPointerDrag } from "./tab-drag.js"

/** A header moves the whole tiled frame; dragging a tab continues to move only that tab. */
export function useWindowSwap(desk: Desk, actions: { readonly swapWindows: (first: string, second: string) => void }, active: boolean) {
  const cancel = useRef<(() => void) | null>(null)
  const latest = useRef({ desk, actions })
  latest.current = { desk, actions }
  useEffect(() => () => cancel.current?.(), [])
  useEffect(() => { if (!active) cancel.current?.() }, [active])
  return useCallback((id: string, event: ReactPointerEvent<HTMLElement>) => {
    if (event.button !== 0 || (event.target as Element).closest("button, input, a, .window-tab")) return
    const doc = event.currentTarget.ownerDocument, view = doc.defaultView
    const source = event.currentTarget.closest<HTMLElement>(".window-frame")
    if (!view || !source || !tileLeaves(latest.current.desk.tiling).some(tile => tile.id === id)) return
    event.preventDefault(); cancel.current?.()
    const start = { x: event.clientX, y: event.clientY }, bounds = source.getBoundingClientRect()
    let ghost: HTMLElement | null = null, target: HTMLElement | null = null, targetHeader: HTMLElement | null = null
    let cachedTiling = latest.current.desk.tiling
    let candidates: { readonly frame: HTMLElement; readonly header: HTMLElement | null; readonly rect: DOMRect }[] | null = null
    const scrollOptions = { capture: true, passive: true } as const
    const invalidateCandidates = () => { candidates = null }
    view.addEventListener("resize", invalidateCandidates)
    doc.addEventListener("scroll", invalidateCandidates, scrollOptions)
    const readCandidates = () => {
      const tiling = latest.current.desk.tiling
      if (candidates && cachedTiling === tiling) return candidates
      cachedTiling = tiling
      const tiled = new Set(tileLeaves(tiling).map(tile => tile.id))
      const layer = source.closest(".window-layer")
      const next: { readonly frame: HTMLElement; readonly header: HTMLElement | null; readonly rect: DOMRect }[] = []
      if (layer) {
        for (const frame of layer.querySelectorAll<HTMLElement>(":scope > .window-frame")) {
          if (frame === source || !tiled.has(frame.dataset.windowId!)) continue
          next.push({ frame, header: frame.querySelector<HTMLElement>(".window-header"), rect: frame.getBoundingClientRect() })
        }
      }
      candidates = next
      return next
    }
    const clearTarget = () => { targetHeader?.classList.remove("window-drop-target"); target = null; targetHeader = null }
    const move = (moved: PointerEvent) => {
      if (!ghost && Math.hypot(moved.clientX - start.x, moved.clientY - start.y) < 5) return
      const next = readCandidates().find(({ rect }) => moved.clientX >= rect.left && moved.clientX <= rect.right && moved.clientY >= rect.top && moved.clientY <= rect.bottom) ?? null
      if (!ghost) {
        ghost = source.cloneNode(true) as HTMLElement
        ghost.classList.add("window-drag-ghost"); ghost.setAttribute("aria-hidden", "true"); ghost.inert = true
        ghost.style.width = `${bounds.width}px`; ghost.style.height = `${bounds.height}px`
        const canvases = source.querySelectorAll("canvas")
        ghost.querySelectorAll("canvas").forEach((canvas, index) => { const original = canvases[index]; if (original?.width && original.height) canvas.getContext("2d")?.drawImage(original, 0, 0) })
        source.closest(".shell")!.appendChild(ghost)
      }
      ghost.style.transform = `translate(${bounds.left + moved.clientX - start.x}px, ${bounds.top + moved.clientY - start.y}px)`
      const nextFrame = next?.frame ?? null
      if (nextFrame !== target) {
        clearTarget()
        target = nextFrame
        targetHeader = next?.header ?? null
        targetHeader?.classList.add("window-drop-target")
      }
    }
    const finish = (ended: { readonly type: string }) => {
      view.removeEventListener("resize", invalidateCandidates)
      doc.removeEventListener("scroll", invalidateCandidates, scrollOptions)
      const targetId = target?.dataset.windowId
      clearTarget(); ghost?.remove(); cancel.current = null
      if (ended.type !== "pointerup" || !targetId) return
      latest.current.actions.swapWindows(id, targetId)
    }
    cancel.current = trackPointerDrag(event.pointerId, move, finish, view)
  }, [])
}
