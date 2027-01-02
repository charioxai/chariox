// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, useState, type RefObject } from "react"
import { flushSync } from "react-dom"
import { PANE_COMPLETE } from "./use-pane-scroll.js"

export const TURN_BUFFER = 60
const TALL_TAIL_BUFFER = 4
const SHORT_TAIL_BUFFER = 20
const MOVE = 24
const TALL_TAIL_MOVE = 2
const SHORT_TAIL_MOVE = 8
// Same unmeasured box as .ap-turn (intrinsic size, padding and gap).
const ESTIMATE = 176

type Turn = { readonly turn_id: string }

/** Keep the current turn by id across prepends. The two gaps reserve the space
 * outside the window. The newest turn stays mounted for live output and follow. */
export function useTurnWindow(mark: RefObject<HTMLElement | null>, turns: readonly Turn[], mode: "opening" | "ready" | "expanded", tallTail = false) {
  // Before the first scroll a fresh pane is at the newest turn. After a
  // restoration or expansion the reader could be anywhere (null).
  const [center, setCenter] = useState<string | null>()
  const enabled = mode === "ready"
  const [complete, setComplete] = useState(false)
  const heights = useRef(new Map<string, number>())
  const last = turns.length - 1
  const atTail = center === undefined
  const index = atTail ? last : center === null ? -1 : turns.findIndex(turn => turn.turn_id === center)
  const middle = index < 0 ? last : index
  const buffer = atTail ? (tallTail ? TALL_TAIL_BUFFER : SHORT_TAIL_BUFFER) : TURN_BUFFER
  // Do not guess the reading place while restoring. The first scroll after
  // placement identifies the turn to keep before we remove anything.
  const active = enabled && !complete && index >= 0 && last >= 2 * TURN_BUFFER
  const start = active ? Math.max(0, middle - buffer) : 0
  const end = active ? Math.min(last, middle + buffer + 1) : last
  const height = (i: number) => heights.current.get(turns[i]!.turn_id) ?? ESTIMATE
  let before = 0, after = 0
  for (let i = 0; i < start; i++) before += height(i)
  for (let i = end; i < last; i++) after += height(i)

  useLayoutEffect(() => {
    const pane = mark.current?.closest<HTMLElement>(".agent-terminal")
    // Expanding can move the reader far from the old center. Wait for a
    // scroll to locate the visible turn before windowing again.
    if (mode === "expanded" || complete) setCenter(null)
    if (!pane || last < TURN_BUFFER) return
    const locate = () => {
      if (!enabled || !pane.clientHeight || pane.closest("[hidden]")) return
      const top = pane.getBoundingClientRect().top + 32
      const boxes = pane.querySelectorAll<HTMLElement>("article[data-turn-id]")
      const first = boxes[0]
      if (!first) return
      let low = 0, high = boxes.length
      while (low < high) {
        const mid = (low + high) >>> 1
        if (boxes[mid]!.getBoundingClientRect().bottom > top) high = mid
        else low = mid + 1
      }
      let at = Math.min(start + low, last)
      // Thumb drags may land inside either gap without passing a mounted turn.
      if (before && low === 0) {
        let y = first.getBoundingClientRect().top
        while (at > 0 && y > top) y -= height(--at)
      } else if (after && low >= boxes.length - 1) {
        const tail = boxes[boxes.length - 1]!.getBoundingClientRect().top
        let y = tail - after
        at = end
        while (at < last && y + height(at) <= top) y += height(at++)
      }
      const move = atTail ? (tallTail ? TALL_TAIL_MOVE : SHORT_TAIL_MOVE) : MOVE
      if (index >= 0 && Math.abs(at - middle) < move) return
      const selection = pane.ownerDocument.getSelection()
      if (selection && !selection.isCollapsed && selection.containsNode(pane, true)) {
        setComplete(true)
        return
      }
      // Only measure the outgoing strip, never the contents of skipped turns.
      for (let i = start; active && i < end; i++) {
        if (Math.abs(i - at) <= TURN_BUFFER) continue
        const box = boxes[i - start]
        if (!box || !box.dataset.turnId) continue
        const margin = parseFloat(box.ownerDocument.defaultView!.getComputedStyle(box).marginBottom) || 0
        heights.current.set(box.dataset.turnId, box.getBoundingClientRect().height + margin)
      }
      setCenter(turns[at]?.turn_id)
    }
    const showAll = (event: Event) => {
      if ((event as CustomEvent<{ progressiveOnly?: boolean }>).detail?.progressiveOnly) return
      if ((event as CustomEvent<{ sync?: boolean }>).detail?.sync === false) setComplete(true)
      else flushSync(() => setComplete(true))
    }
    const resume = () => {
      if (pane.ownerDocument.getSelection()?.isCollapsed !== false) setComplete(false)
    }
    pane.addEventListener("scroll", locate, { passive: true })
    pane.addEventListener(PANE_COMPLETE, showAll)
    pane.addEventListener("copy", showAll, true)
    pane.addEventListener("wheel", resume, { passive: true })
    pane.addEventListener("touchstart", resume, { passive: true })
    return () => {
      pane.removeEventListener("scroll", locate)
      pane.removeEventListener(PANE_COMPLETE, showAll)
      pane.removeEventListener("copy", showAll, true)
      pane.removeEventListener("wheel", resume)
      pane.removeEventListener("touchstart", resume)
    }
  }, [turns, start, end, middle, before, after, mark, mode, enabled, complete, active, index, atTail, tallTail])
  return { start, end, before, after, last }
}
