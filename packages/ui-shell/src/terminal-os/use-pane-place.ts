// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useContext, useLayoutEffect, useMemo, useReducer, useRef, type RefObject } from "react"

import { placeOfReader, readPanePlace, savePanePlace, scrollTopOfPlace, type PaneAddress, type PanePlace, type TurnBox } from "@chariox/terminal-os-model"
import { PanePlaceContext } from "./pane-place-context.js"
import { onPageScreenBlanked, pageScreenIsBlanked } from "./page-screen-blank.js"
import { reportUiError } from "./ui-error.js"
import { END_GAP, hasBox } from "./use-pane-scroll.js"

export { PanePlaceContext } from "./pane-place-context.js"

/** How the pane's history stands: not read yet, with an older page to read, one being read, or read to its start. */
export type PaneHistory = "loading" | "older" | "paging" | "whole"

/** The save waits for the scrolling to pause; the last place is saved at once when the pane goes away. */
const SAVE_AFTER_MS = 200
/** A restored place is held for this long while the turn's long replies are read and the turns above it settle. */
const HOLD_MS = 4000
/** A saved place in turns older than the latest page is looked for through at most this many earlier pages; then the pane stays at the end. */
const MOST_PAGES = 20
/** The pane stays hidden while its place is restored for at most this long; then it shows where it is and the restoring stops. */
export const RESTORE_MS = 2500

function findTurnById(pane: HTMLElement, turnId: string): HTMLElement | undefined {
  const turns = pane.querySelectorAll<HTMLElement>("[data-turn-id]")
  for (let index = 0; index < turns.length; index += 1) {
    const candidate = turns[index]!
    if (candidate.dataset.turnId === turnId) return candidate
  }
  return undefined
}

/** Binary-search vertically stacked turns for the first turn whose bottom extends past the pane's top edge. */
function firstVisibleTurnBox(turns: NodeListOf<HTMLElement>, paneTop: number): TurnBox | null {
  let low = 0
  let high = turns.length - 1
  let found: TurnBox | null = null
  while (low <= high) {
    const mid = (low + high) >>> 1
    const turn = turns[mid]!
    const rect = turn.getBoundingClientRect()
    const bottom = rect.bottom - paneTop
    if (bottom > 1) {
      found = { turnId: turn.dataset.turnId!, top: rect.top - paneTop, bottom }
      high = mid - 1
    } else {
      low = mid + 1
    }
  }
  return found
}

/**
 * A pane returns its reader to where they were when the page was reloaded or the Room came back: the place is saved as they
 * scroll, and restored once the turn it names is loaded. A reader at the end is not restored; the pane follows its end.
 * `address` is absent for a pane that is only a carried view of another.
 * A pane without a layout box (`laidOut` false) restores nothing and starts no clock: the hold and the hide bound run from the moment it first has one,
 * and a pane that never gets one leaves the saved place as it was.
 * Returns whether a restore is pending: the pane is then hidden (like one that is filling), so no frame shows it anywhere else.
 */
export function usePanePlace(area: RefObject<HTMLElement | null>, place: (where: () => number | null, holdMs: number) => boolean, moved: RefObject<(() => void) | null>, address: PaneAddress | undefined, laidOut: boolean, turns: string, history: PaneHistory, pageOlder: () => void, loaded: (turnId: string) => boolean) {
  const memory = useContext(PanePlaceContext)
  const identity = useMemo(
    () => memory && address ? JSON.stringify([memory.principal, address.kernelId, address.roomId, address.agentId]) : null,
    [memory, address?.kernelId, address?.roomId, address?.agentId],
  )
  // `pending` is the saved place still to restore; saving starts once the pane has decided what it opens at.
  // `target` is where the restore wants the pane, until `until`. `keeping`: while a saved place is pending the pane writes nothing of its own.
  // Only the reader navigating, or the restore completing (see `restored`), lets the pane save again; an abandoned restore keeps the saved place as it was.
  const visit = useRef<{ identity: string | null; pending: PanePlace | undefined; settled: boolean; pages: number; keeping: boolean; target: (() => number | null) | null; until: number; seen: string | null }>({ identity: null, pending: undefined, settled: true, pages: 0, keeping: false, target: null, until: 0, seen: null })
  if (visit.current.identity !== identity) {
    const saved = memory && address ? readPanePlace(memory.storage, memory.principal, address) : undefined
    visit.current = { identity, pending: saved, settled: saved === undefined || saved === "end", pages: 0, keeping: saved !== undefined && saved !== "end", target: null, until: 0, seen: null }
  }
  const turnLoaded = useRef(loaded)
  turnLoaded.current = loaded
  const [, shown] = useReducer((count: number) => count + 1, 0)
  const hide = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const restoreControl = useRef<{ start: () => void; stop: () => void } | null>(null)
  const settle = () => { clearTimeout(hide.current); if (visit.current.settled) return; visit.current.settled = true; shown() }
  // The reader navigating (every input goes through the pane's `moved`) ends the restore: the pane shows where it is and asks for no further page.
  moved.current = () => { visit.current.keeping = false; restoreControl.current?.stop(); settle() }

  useLayoutEffect(() => {
    const current = visit.current, pane = area.current
    // A restore under way when the pane loses its box starts again when the box comes back: its hold ran out unseen.
    if (!laidOut && current.keeping && current.settled && current.target !== null && Date.now() <= current.until) { current.target = null; current.settled = false; restoreControl.current?.stop(); shown() }
    if (current.settled || !pane || !laidOut || history === "loading") return
    const saved = current.pending
    const turn = saved && saved !== "end" ? findTurnById(pane, saved.turnId) : undefined
    if (saved && saved !== "end" && turn) {
      current.target = () => {
        const box = findTurnById(pane, saved.turnId)
        return box ? scrollTopOfPlace(saved, box.getBoundingClientRect().top - pane.getBoundingClientRect().top, pane.scrollTop) : null
      }
      current.until = Date.now() + HOLD_MS
      place(current.target, HOLD_MS)
      settle()
      restoreControl.current?.start()
    } else if (history === "older" && current.pages < MOST_PAGES) {
      current.pages += 1
      pageOlder()
    } else if (history !== "paging") settle()
  }, [identity, turns, history, laidOut])

  // A restore that cannot finish (a page that never arrives) never leaves the pane hidden.
  useLayoutEffect(() => {
    if (visit.current.settled || !area.current || !laidOut) return
    hide.current = setTimeout(settle, RESTORE_MS)
    return () => clearTimeout(hide.current)
  }, [area, identity, laidOut])

  useLayoutEffect(() => {
    const pane = area.current, view = pane?.ownerDocument.defaultView
    if (!pane || !view || !memory || !address) return
    let latest: PanePlace | null = null
    let timer: ReturnType<typeof setTimeout> | undefined
    let scrollFrame = 0
    let dirty = false
    const capturePlace = () => {
      dirty = false
      // A pane that is not laid out (hidden, or not drawn yet) reports no position worth keeping. One in a page that just went to
      // the background still stands where its reader left it.
      if (!visit.current.settled || visit.current.keeping || pane.closest("[hidden]") || !hasBox(pane)) return
      const distanceFromEnd = pane.scrollHeight - pane.scrollTop - pane.clientHeight
      if (distanceFromEnd <= END_GAP) {
        latest = "end"
      } else {
        const top = pane.getBoundingClientRect().top
        const first = firstVisibleTurnBox(pane.querySelectorAll<HTMLElement>("[data-turn-id]"), top)
        latest = placeOfReader(distanceFromEnd, END_GAP, first ? [first] : [])
      }
    }
    const capturePending = () => {
      scrollFrame = 0
      if (dirty) capturePlace()
    }
    const flush = () => {
      clearTimeout(timer)
      timer = undefined
      if (scrollFrame) {
        if (typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(scrollFrame)
        scrollFrame = 0
        if (dirty) capturePlace()
      }
      if (latest === null) return
      const saved = savePanePlace(memory.storage, memory.principal, address, latest)
      latest = null
      if (!saved.saved) reportUiError("pane-place.save", saved.reason)
    }
    // The restore completes when the saved turn is whole, the place lies inside it and the pane stands there, with the turn
    // measuring the same as one frame before. Until the hold runs out; a restore that did not complete by then is abandoned.
    let frame = 0
    const cancelRestore = () => {
      if (!frame) return
      if (typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(frame)
      frame = 0
    }
    const scheduleRestore = () => {
      if (frame) return
      const current = visit.current, saved = current.pending
      if (!current.keeping || !saved || saved === "end" || current.target === null || Date.now() > current.until) return
      if (pane.ownerDocument.hidden || pageScreenIsBlanked() || pane.closest("[hidden]")) return
      if (typeof view.requestAnimationFrame === "function") {
        frame = view.requestAnimationFrame(restored)
      }
    }
    const restored = () => {
      frame = 0
      const current = visit.current, saved = current.pending
      if (!current.keeping || !saved || saved === "end" || current.target === null || Date.now() > current.until) return
      if (pane.ownerDocument.hidden || pageScreenIsBlanked() || pane.closest("[hidden]")) return
      const box = findTurnById(pane, saved.turnId)
      const target = current.target()
      if (!box || target === null || target === undefined || !turnLoaded.current(saved.turnId)) {
        current.seen = null
        scheduleRestore()
        return
      }
      const rect = box.getBoundingClientRect()
      const measured = `${rect.height}:${pane.scrollTop + rect.top - pane.getBoundingClientRect().top}`
      const stable = measured === current.seen
      current.seen = measured
      if (stable && saved.offset < rect.height && Math.abs(target - pane.scrollTop) <= 1) {
        current.keeping = false
        return
      }
      scheduleRestore()
    }
    const onVisibilityChange = () => {
      if (pane.ownerDocument.hidden) {
        cancelRestore()
        flush()
      } else {
        scheduleRestore()
      }
    }
    const stopBlankWatch = onPageScreenBlanked(() => {
      if (pageScreenIsBlanked()) {
        cancelRestore()
        flush()
      } else {
        scheduleRestore()
      }
    })
    const scrolled = () => {
      if (!visit.current.settled || visit.current.keeping || pane.ownerDocument.hidden || pageScreenIsBlanked() || pane.closest("[hidden]")) return
      if (!scrollFrame) {
        // Capture immediately on the leading scroll while the pane still has layout,
        // then coalesce any further scroll events in the same frame into one trailing rAF.
        capturePlace()
        if (typeof view.requestAnimationFrame === "function") {
          scrollFrame = view.requestAnimationFrame(capturePending)
        }
      } else {
        dirty = true
      }
      clearTimeout(timer)
      timer = setTimeout(flush, SAVE_AFTER_MS)
    }
    restoreControl.current = { start: scheduleRestore, stop: cancelRestore }
    scheduleRestore()
    pane.addEventListener("scroll", scrolled, { passive: true })
    view.addEventListener("pagehide", flush)
    pane.ownerDocument.addEventListener("visibilitychange", onVisibilityChange)
    return () => {
      restoreControl.current = null
      cancelRestore()
      stopBlankWatch()
      pane.removeEventListener("scroll", scrolled)
      view.removeEventListener("pagehide", flush)
      pane.ownerDocument.removeEventListener("visibilitychange", onVisibilityChange)
      flush()
    }
  }, [area, identity])
  return !visit.current.settled
}
