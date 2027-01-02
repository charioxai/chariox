// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, useState, type RefObject } from "react"
import { paneScrollState, paneScrollUpdate, promptAbove, reservedTurnSpace, type PaneScrollState } from "@chariox/terminal-os-model"

/** Dispatched on the pane by a control inside the transcript that scrolls it for the person (Alt+Arrow between prompts, Find): their navigation, as much as a wheel turn. */
export const PANE_NAVIGATE = "pane-navigate"

/** Dispatched from a row a person opens or closes in the transcript, before it changes: their navigation, which keeps that row where it is on screen. */
export const PANE_DISCLOSE = "pane-disclose"

/** Tells the pane holding `row` that the person opens or closes it; called before the row changes. */
export function disclose(row: HTMLElement) {
  const view = row.ownerDocument.defaultView
  if (view) row.dispatchEvent(new view.CustomEvent(PANE_DISCLOSE, { bubbles: true, detail: row }))
}

/**
 * Dispatched on a pane, or inside it, to draw its whole transcript now. A newly opened pane draws its newest turn's tail first and the
 * rest over the next frames; find, keyboard navigation and copy need every turn in the DOM. `detail.sync === false` (from inside a React
 * effect, where React cannot flush) draws it with the next commit instead of at once.
 */
export const PANE_COMPLETE = "pane-complete"
export function completePane(element: Element | null | undefined, sync = true, scope: "all" | "initial" = "all") {
  const view = element?.ownerDocument.defaultView
  if (element && view) element.dispatchEvent(new view.CustomEvent(PANE_COMPLETE, { bubbles: true, detail: { sync, progressiveOnly: scope === "initial" } }))
}

/** Within this many pixels of the content's end the reader counts as being at the end. */
export const END_GAP = 24

/** Whether the pane has a box: hidden (display: none, under a fullscreen view, a Room kept mounted behind another) or squeezed to nothing, it has none. A page in the background keeps its panes' boxes. */
export const hasBox = (pane: HTMLElement) => pane.clientHeight > 0 && pane.clientWidth > 0

/** Whether the pane has a box to scroll: a pane in a page that is in the background has none, either. */
export const hasLayout = (pane: HTMLElement) => hasBox(pane) && pane.ownerDocument.visibilityState !== "hidden"

const SCROLL_KEYS = new Set(["PageUp", "PageDown", "Home", "End", "ArrowUp", "ArrowDown", " "])

/**
 * A pane keeps the reader's place; only their own scroll can opt back into following.
 * `onlyTurn`: the conversation is this one turn and nothing older. Only that first prompt is scrolled to the top of the pane; later prompts leave the scroll as it is.
 */
export function usePaneScroll(area: RefObject<HTMLElement | null>, revision: string, turnId: string | undefined, live: boolean, outputRevision = revision, onlyTurn = false, readBack?: (top: number) => void, trackLayout = true) {
  const state = useRef(paneScrollState())
  const [display, setDisplay] = useState<PaneScrollState & { away: boolean; scrolled: boolean; awayStart: boolean; laidOut: boolean }>({ ...state.current, away: false, scrolled: false, awayStart: false, laidOut: false })
  const previous = useRef({ outputRevision, turnId, live })
  const mounted = useRef(false)
  const intent = useRef(-Infinity)
  const scrollingUntil = useRef(-Infinity)
  const anchor = useRef<{ element: HTMLElement; top: number; scrollTop: number; measuredScrollTop: number } | null>(null)
  const anchorUntil = useRef(-Infinity)
  const lastRememberAt = useRef(-Infinity)
  const lastScrollPublishAt = useRef(-Infinity)
  const scrollFlushTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const firstPromptRef = useRef<HTMLElement | null>(null)
  const sentPrompt = useRef<{ element: HTMLElement; top: number; stay?: boolean } | null>(null)
  // The send scroll unfollowed the first turn and the person has not scrolled away from its end since: the chat follows again once the end is in view after it settled.
  const resumeAtEnd = useRef(false)
  // Whether the reader was at the end when the pane last settled: output that arrives in one burst moves the end before the next check.
  const wasAtEnd = useRef(false)
  // The person has scrolled this pane since it mounted: a place saved by an earlier visit no longer applies.
  const touched = useRef(false)
  const held = useRef<{ where: () => number | null; until: number } | null>(null)
  // Called whenever the reader navigates the pane (scroll gestures, keys, the jump buttons): what the pane saved of their place no longer applies.
  const moved = useRef<(() => void) | null>(null)
  const topTurn = useRef<string | undefined>(undefined)
  const stayed = useRef<boolean | undefined>(undefined)
  const reserveHeight = useRef("")
  // Where the reader last scrolled up from; while set, being near the end is not being at the end.
  const upFrom = useRef<number | null>(null)
  const reduced = () => area.current?.ownerDocument.defaultView?.matchMedia?.("(prefers-reduced-motion: reduce)").matches
  const remember = (force = true) => {
    const now = Date.now()
    if (!force && now - lastRememberAt.current < 80) return
    if (now < anchorUntil.current && anchor.current?.element.isConnected) return
    const pane = area.current
    if (!pane || pane.ownerDocument.hidden || pane.closest("[hidden]")) return
    lastRememberAt.current = now
    const scrollTop = pane.scrollTop
    const top = pane.getBoundingClientRect().top
    // A turn wholly above the pane holds no anchor, and reading a box inside a turn the browser skips (content-visibility) would lay it out.
    const paneAnchors = pane.hasAttribute("data-pane-anchor")
    const turns = pane.getElementsByClassName("ap-turn")
    let found: { readonly element: HTMLElement; readonly top: number; readonly scrollTop: number; readonly measuredScrollTop: number } | null = null
    if (turns.length > 0) {
      let low = 0
      let high = turns.length - 1
      let firstIdx = turns.length
      while (low <= high) {
        const mid = (low + high) >>> 1
        if ((turns[mid] as HTMLElement).getBoundingClientRect().bottom > top + 32) {
          firstIdx = mid
          high = mid - 1
        } else {
          low = mid + 1
        }
      }
      for (let i = firstIdx; i < turns.length && !found; i += 1) {
        const turn = turns[i] as HTMLElement
        if (turn.getBoundingClientRect().bottom <= top + 32) continue
        const items = turn.querySelectorAll<HTMLElement>("[data-entry-key], [data-turn-prompt], .ap-md > *")
        // The rest of a cut answer is drawn at its mark and carries down whatever stands below it. While a mark is below the reader, only
        // what stands above it holds their place, if need be the block they are in the middle of.
        const mark = paneAnchors && [...turn.querySelectorAll<HTMLElement>("[data-answer-rest]")].find(rest => rest.getBoundingClientRect().top >= top)
        let above: { readonly element: HTMLElement; readonly top: number } | null = null
        for (let j = 0; j < items.length; j += 1) {
          const item = items[j]!
          if (mark && (mark.compareDocumentPosition(item) & 4) !== 0) break
          // Markdown replaces its children when the rest arrives. The entry itself survives.
          if (mark && item.matches(".ap-md > *") && item.closest("[data-entry-key]")) continue
          const rect = item.getBoundingClientRect()
          if (rect.bottom > top + 32 && rect.top >= top) {
            found = { element: item, top: rect.top, scrollTop, measuredScrollTop: scrollTop }
            break
          }
          if (mark || (paneAnchors && !above && rect.top < top && rect.bottom > top + 32)) above = { element: item, top: rect.top }
        }
        // Inside a tall answer there may be no later line to anchor, even at the end of the transcript.
        if (!found && above) found = { ...above, scrollTop, measuredScrollTop: scrollTop }
      }
    }
    if (!found) {
      const items = pane.querySelectorAll<HTMLElement>("[data-entry-key], [data-turn-prompt], .ap-md > *")
      for (let i = 0; i < items.length; i += 1) {
        const item = items[i]!
        if (item.closest(".ap-turn")) continue
        const rect = item.getBoundingClientRect()
        if (rect.bottom > top + 32 && rect.top >= top) {
          found = { element: item, top: rect.top, scrollTop, measuredScrollTop: scrollTop }
          break
        }
      }
    }
    anchor.current = found
  }
  // Our scroll adjustment can report scroll and scrollend after a skipped turn gets its real
  // height but before ResizeObserver runs again. Keep the same line until the reader moves.
  const rememberScroll = () => {
    const current = anchor.current
    if (area.current?.hasAttribute("data-pane-anchor") && current?.element.isConnected && current.measuredScrollTop === area.current?.scrollTop && current.scrollTop === current.measuredScrollTop) return
    remember()
  }
  const publish = () => {
    const pane = area.current
    if (!pane) return
    // The send scroll passes through the history on its way to the new prompt; that is not the reader leaving the latest turn.
    wasAtEnd.current = pane.scrollHeight - pane.scrollTop - pane.clientHeight <= END_GAP
    // A pane following its end is about to be there; the jump button is for a reader who has left it.
    const away = !sentPrompt.current && !wasAtEnd.current && !state.current.following
    const unread = state.current.unread
    // Nothing is above the viewport once the first prompt starts at its top (the send scroll leaves it a few pixels past it).
    // At the end of the chat neither jump button shows: they are for a reader who has left the latest output.
    let first: HTMLElement | null = null
    if (away) {
      const cached = firstPromptRef.current
      if (cached && cached.isConnected && pane.contains(cached)) {
        first = cached
      } else {
        first = pane.querySelector<HTMLElement>("[data-turn-prompt]")
        firstPromptRef.current = first
      }
    }
    const awayStart = first !== null && (first.closest<HTMLElement>(".ap-turn") ?? first).getBoundingClientRect().top - pane.getBoundingClientRect().top < -16
    const scrolled = pane.scrollTop > 0
    const laidOut = trackLayout ? hasLayout(pane) : false
    setDisplay(old => old.following === state.current.following && old.unread === unread && old.away === away && old.scrolled === scrolled && old.awayStart === awayStart && old.laidOut === laidOut ? old : { ...state.current, unread, away, scrolled, awayStart, laidOut })
  }
  // Whether the new prompt's turn is already near the top of the pane, decided once per send once both the pane and prompt have layout:
  // it then stays where it is, and no space is reserved under it, since nothing has to scroll it up.
  const stays = () => {
    const pane = area.current
    if (!pane || !hasBox(pane)) return true
    let target = sentPrompt.current
    if (!target?.element.isConnected) {
      if (stayed.current !== undefined) return stayed.current
      const prompt = [...pane.querySelectorAll<HTMLElement>("[data-turn-prompt]")].at(-1)
      if (!prompt) return true
      target = sentPrompt.current = { element: prompt, top: Number.NaN }
    }
    if (target.stay === undefined) {
      const turn = target.element.closest<HTMLElement>(".ap-turn") ?? target.element
      const offset = turn.getBoundingClientRect().top - pane.getBoundingClientRect().top
      target.stay = stayed.current = offset >= 0 && offset < Math.max(pane.clientHeight / 3, 96)
    }
    return target.stay
  }
  // Whether the live turn still waits for its prompt to be placed. A turn that already fills the pane without its prompt (a page
  // reloaded into a long reply draws the newest parts first) has nothing to keep in view, so it does not wait: it follows its end.
  const awaitsPrompt = () => {
    const pane = area.current
    if (!live || stayed.current !== undefined || !pane) return false
    const turn = pane.querySelector<HTMLElement>(".ap-turn:last-of-type")
    return !turn || turn.offsetHeight < pane.clientHeight || turn.querySelector("[data-turn-prompt]") !== null
  }
  // The send scroll heads for the new prompt's turn; the Room may re-read the turns above it meanwhile, so it follows the turn.
  // It measures the turn, so the prompt lands whole under the pane's top edge.
  // A turn already near the top of the pane stays where it is, its prompt whole.
  const aim = () => {
    const pane = area.current, target = sentPrompt.current
    if (!pane || !target?.element.isConnected) return
    if (stays()) return
    const turn = target.element.closest<HTMLElement>(".ap-turn") ?? target.element
    const top = pane.scrollTop + turn.getBoundingClientRect().top - pane.getBoundingClientRect().top
    if (Math.abs(top - target.top) <= 1) return
    target.top = top
    pane.scrollTo?.({ top, behavior: reduced() ? "instant" : "smooth" })
  }
  // While the reply streams too: once it fills the space under the prompt, the pane follows its end until the person scrolls away.
  const resumeIfAtEnd = (reserved = 0) => {
    const pane = area.current
    if (!resumeAtEnd.current || reserved > 0 || (topTurn.current === turnId && awaitsPrompt()) || !pane || (!wasAtEnd.current && pane.scrollHeight - pane.scrollTop - pane.clientHeight > END_GAP)) return
    resumeAtEnd.current = false
    state.current = paneScrollUpdate(state.current, { kind: "latest" })
  }
  const resize = () => {
    const pane = area.current
    if (!pane) return
    const turn = live && topTurn.current === turnId && !stays() ? pane.querySelector<HTMLElement>(".ap-turn:last-of-type") : null
    const padBottom = turn ? Number.parseFloat(pane.ownerDocument.defaultView?.getComputedStyle(pane).paddingBottom ?? "0") || 0 : 0
    const reserved = turn ? reservedTurnSpace(Math.max(0, pane.clientHeight - padBottom), turn.offsetHeight, true) : 0
    // No reserve is no height: writing "0px" over "" changes a style the browser must recompute before the next pane's read, once
    // per pane in the frame that opens a Room (A6: 28 panes, 1 s).
    const height = reserved > 0 ? `${reserved}px` : ""
    if (height !== reserveHeight.current) {
      const reserve = pane.querySelector<HTMLElement>(".ap-reserve")
      if (reserve) {
        if (reserve.style.height !== height) reserve.style.height = height
        reserveHeight.current = height
      }
    }
    // Once the first reply fills the space under its prompt (or its turn has settled), a reader who has not scrolled since
    // sending follows it, even while the send scroll is still under way: a reply that arrives in one burst is never left below the fold.
    if (topTurn.current === turnId && reserved === 0 && !awaitsPrompt() && (resumeAtEnd.current || (state.current.following && Date.now() < scrollingUntil.current))) {
      resumeAtEnd.current = false
      scrollingUntil.current = -Infinity
      sentPrompt.current = null
      state.current = paneScrollUpdate(state.current, { kind: "latest" })
    }
    resumeIfAtEnd(reserved)
    if (Date.now() < scrollingUntil.current) { aim(); publish(); return }
    if (state.current.following) pane.scrollTop = pane.scrollHeight
    else if (held.current && !touched.current && Date.now() < held.current.until) {
      const top = held.current.where()
      if (top !== null && Math.abs(top - pane.scrollTop) > 0.5) pane.scrollTop = top
    } else if (anchor.current?.element.isConnected) {
      const current = anchor.current
      const paneAnchors = pane.hasAttribute("data-pane-anchor")
      // The compositor may have scrolled before its event reaches us. Compensate
      // only the change in document coordinates, preserving that movement.
      const before = pane.scrollTop
      const moved = paneAnchors && anchorUntil.current <= Date.now() ? before - current.scrollTop : 0
      const drift = current.element.getBoundingClientRect().top - current.top + moved
      if (Math.abs(drift) > 0.1) {
        pane.scrollTop = before + drift
        // remember() skips a held anchor. Only then keep its adjusted coordinates here.
        if (paneAnchors && anchorUntil.current > Date.now()) {
          const scrollTop = pane.scrollTop
          anchor.current = { ...current, top: current.top - moved, scrollTop, measuredScrollTop: scrollTop }
        }
      }
    }
    // A pane following the end tracks its scroll height. It needs an anchor only when the reader leaves it.
    if (!state.current.following) remember()
    publish()
  }
  const currentResize = useRef(resize)
  currentResize.current = resize
  const touchY = useRef<number | undefined>(undefined)
  const dragTop = useRef<number | undefined>(undefined)
  const currentTouchMove = useRef<(event: TouchEvent) => void>(() => {})
  const inFrame = useRef<(() => void) | null>(null)
  const measure = () => { if (inFrame.current) inFrame.current(); else currentResize.current() }
  // FORCED LAYOUT: in a browser the layout is read in the frame, not in the React commit, so opening a pane or drawing new output does
  // not lay the pane out inside the click or message task. The frame's ResizeObserver step (after layout, before paint, also for a
  // commit made inside an animation frame) or its animation frame keeps the end, so the first painted frame is still at the end.
  // The observers are set up in a layout effect before the one below, so a pane's first commit already finds them.
  useLayoutEffect(() => {
    firstPromptRef.current = null
    const pane = area.current, view = pane?.ownerDocument.defaultView
    if (!pane || !view) return
    let frame = 0
    const cancelFrame = () => {
      if (!frame) return
      view.cancelAnimationFrame(frame)
      frame = 0
    }
    const schedule = () => {
      if (frame) return
      frame = view.requestAnimationFrame(() => {
        frame = 0
        currentResize.current()
      })
    }
    const observer = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(() => {
      cancelFrame()
      currentResize.current()
    }) : null
    observer?.observe(pane)
    const observedTurns = new Set<Element>()
    const liveTurns = observer ? pane.getElementsByClassName("ap-turn") : null
    const observeTurn = (element: Element): boolean => {
      if (!observer || observedTurns.has(element)) return false
      observedTurns.add(element)
      observer.observe(element)
      return true
    }
    const unobserveTurn = (element: Element): void => {
      if (!observer || !observedTurns.delete(element)) return
      observer.unobserve(element)
    }
    const walkTurns = (node: Node, visit: (turn: Element) => unknown): boolean => {
      if (node.nodeType !== 1) return false
      const element = node as Element
      if (element.classList.contains("ap-turn") || element.hasAttribute("data-wait-row")) return Boolean(visit(element))
      let matched = false
      if (element.childElementCount > 0) {
        for (const turn of element.getElementsByClassName("ap-turn")) if (visit(turn)) matched = true
        for (const wait of element.querySelectorAll("[data-wait-row]")) if (visit(wait)) matched = true
      }
      return matched
    }
    if (liveTurns) for (const element of liveTurns) observeTurn(element)
    const initialWaitRow = observer ? pane.querySelector("[data-wait-row]") : null
    if (initialWaitRow) observeTurn(initialWaitRow)
    // Without a ResizeObserver (a test DOM) the commit reads the layout itself, as before.
    inFrame.current = observer ? () => {
      let added = false
      if (liveTurns && liveTurns.length > observedTurns.size) {
        for (const element of liveTurns) if (observeTurn(element)) added = true
      }
      // Observing a newly mounted .ap-turn guarantees a post-layout ResizeObserver tick before paint;
      // skip scheduling a redundant pre-layout rAF that forces synchronous scrollHeight layout.
      if (!added) schedule()
    } : null
    // A streamed reply mutates the pane many times a frame; its layout is read and the scroll kept once per frame, before paint.
    const mutation = new view.MutationObserver(records => {
      for (const record of records) {
        if (record.type === "childList" && (record.addedNodes.length > 0 || record.removedNodes.length > 0)) {
          firstPromptRef.current = null
          break
        }
      }
      if (!observer) { schedule(); return }
      let needsFallback = false
      for (const record of records) {
        if (record.type === "childList") {
          let observedAdded = false
          for (const node of record.addedNodes) if (walkTurns(node, observeTurn)) observedAdded = true
          if (observedTurns.size > 0) for (const node of record.removedNodes) walkTurns(node, unobserveTurn)
          if (!observedAdded) {
            if (record.removedNodes.length > 0) {
              needsFallback = true
            } else {
              const target = record.target.nodeType === 1 ? (record.target as Element) : record.target.parentElement
              const turn = target?.closest(".ap-turn")
              if (!turn || !observedTurns.has(turn)) needsFallback = true
            }
          }
        } else {
          const target = record.target.nodeType === 1 ? (record.target as Element) : record.target.parentElement
          const turn = target?.closest(".ap-turn")
          if (!turn || !observedTurns.has(turn)) needsFallback = true
        }
      }
      // Paging can leave the latest output revision unchanged. Keep the line
      // before the next layout read, even when a preview above it expands later.
      const line = anchor.current?.element
      if (!state.current.following && line?.isConnected && pane.hasAttribute("data-pane-anchor") && records.some(record => {
        const node = record.target.contains(line) ? record.nextSibling : record.target
        return node?.isConnected && (node.contains(line) || (node.compareDocumentPosition(line) & 4) !== 0)
      })) {
        cancelFrame()
        currentResize.current()
      } else if (needsFallback) schedule()
    })
    mutation.observe(pane, { childList: true, subtree: true, characterData: true })
    const keep = (event: Event) => {
      const row = (event as CustomEvent<HTMLElement>).detail
      if (pane.contains(row)) disclosing(row)
    }
    pane.addEventListener(PANE_DISCLOSE, keep)
    const navigate = (event: Event) => navigating((event as CustomEvent<number>).detail)
    pane.addEventListener(PANE_NAVIGATE, navigate)
    const scrolled = () => {
      if (scrollFlushTimer.current !== null) { clearTimeout(scrollFlushTimer.current); scrollFlushTimer.current = null }
      scrollingUntil.current = -Infinity
      sentPrompt.current = null
      if (!state.current.following) rememberScroll()
      publish()
    }
    pane.addEventListener("scrollend", scrolled)
    // Native passive touchmove avoids React SyntheticEvent dispatch and main-thread touch-blocking on every 60-120 Hz finger move (row 2476).
    const onTouchMove = (event: TouchEvent) => currentTouchMove.current(event)
    pane.addEventListener("touchmove", onTouchMove, { passive: true })
    // A page in the background draws nothing and runs no observers; coming to the front measures only visible panes on the next frame.
    const shown = () => {
      if (pane.ownerDocument.hidden || pane.closest("[hidden]")) return
      schedule()
    }
    pane.ownerDocument.addEventListener("visibilitychange", shown)
    // ResizeObserver already measures after the first layout before paint; only schedule a rAF fallback when ResizeObserver is unavailable.
    if (!observer) schedule()
    return () => { if (scrollFlushTimer.current !== null) { clearTimeout(scrollFlushTimer.current); scrollFlushTimer.current = null } inFrame.current = null; reserveHeight.current = ""; pane.ownerDocument.removeEventListener("visibilitychange", shown); pane.removeEventListener("touchmove", onTouchMove); pane.removeEventListener("scrollend", scrolled); pane.removeEventListener(PANE_DISCLOSE, keep); pane.removeEventListener(PANE_NAVIGATE, navigate); cancelFrame(); observedTurns.clear(); observer?.disconnect(); mutation.disconnect() }
  }, [area])
  useLayoutEffect(() => {
    firstPromptRef.current = null
    const pane = area.current
    if (!pane) return
    const firstMount = !mounted.current
    mounted.current = true
    const sent = previous.current.turnId === undefined && turnId !== undefined && onlyTurn && live
    if (sent) {
      topTurn.current = turnId
      stayed.current = undefined
      wasAtEnd.current = false
      state.current = paneScrollUpdate(state.current, { kind: "sent" })
      resumeAtEnd.current = true
      anchor.current = null
      const prompt = [...pane.querySelectorAll<HTMLElement>("[data-turn-prompt]")].at(-1)
      scrollingUntil.current = Date.now() + 2000
      sentPrompt.current = prompt ? { element: prompt, top: Number.NaN } : null
      measure()
    } else {
      if (previous.current.turnId !== turnId && turnId !== undefined && live) {
        sentPrompt.current = null
        scrollingUntil.current = -Infinity
        resumeAtEnd.current = false
        stayed.current = undefined
      }
      if (previous.current.outputRevision !== outputRevision) state.current = paneScrollUpdate(state.current, { kind: "output" })
      // On initial mount with ResizeObserver active, let ResizeObserver fire after natural layout before paint instead of scheduling a pre-layout rAF that forces synchronous scrollHeight layout.
      if (!firstMount || !inFrame.current) measure()
    }
    // The first prompt's send scroll left the pane unfollowed; once the end is in view the chat follows it like any chat.
    // A long turn's end can still be out of view when it settles and come into view when its work folds, so resize() keeps asking until the person scrolls.
    // In a browser the frame's resize() asks it, as it does after every check.
    if (previous.current.live && !live && !inFrame.current) { resumeIfAtEnd(); publish() }
    previous.current = { outputRevision, turnId, live }
  }, [revision, turnId, live, outputRevision, onlyTurn])
  // A scroll gesture; clicks and text selection in the transcript are not one and leave the pending follow alone.
  // Finish the initial progressive draw without mounting every distant turn on each wheel event.
  const person = (force = true) => {
    const now = Date.now()
    if (force || now - intent.current >= 120) completePane(area.current, true, "initial")
    moved.current?.()
    touched.current = true
    intent.current = now
    anchorUntil.current = -Infinity
    scrollingUntil.current = -Infinity
    sentPrompt.current = null
    if (force || !anchor.current) remember(force)
  }
  currentTouchMove.current = event => {
    person(false)
    const y = event.touches?.[0]?.clientY
    if (y !== undefined && touchY.current !== undefined && y > touchY.current && area.current) readBack?.(area.current.scrollTop)
    touchY.current = y
  }
  // A gesture upward leaves the end on purpose, even one too small to leave the end gap: the reply then grows below the reader.
  const up = () => {
    person()
    upFrom.current = area.current?.scrollTop ?? null
    resumeAtEnd.current = false
    state.current = paneScrollUpdate(state.current, { kind: "scroll", user: true, atEnd: false })
    publish()
    // An upward gesture at the boundary cannot move the pane or fire a scroll event.
    if (upFrom.current !== null) readBack?.(upFrom.current)
  }
  // A scroll to a prompt: when it will really leave the end, the reader has left now, not when the smooth scroll's first scroll event arrives; until then streamed output would scroll the pane back and cancel it.
  // The browser clamps the destination to the scrollable range; a navigation that cannot move the pane fires no scroll event and leaves the reader where they were.
  const navigating = (top: number, instant = false) => {
    person()
    const pane = area.current
    if (!pane) return
    const last = Math.max(0, pane.scrollHeight - pane.clientHeight)
    const destination = Math.min(Math.max(top, 0), last)
    if (Math.abs(destination - pane.scrollTop) <= END_GAP) return
    const atEnd = last - destination <= END_GAP
    state.current = paneScrollUpdate(state.current, { kind: "scroll", user: true, atEnd })
    if (!atEnd) resumeAtEnd.current = false
    scrollingUntil.current = instant || reduced() ? -Infinity : Date.now() + 2000
  }
  // Opening or closing a row: the reader stops following the end, and the row stays where it is on screen until they scroll, also while
  // what it opens is read and drawn later.
  const disclosing = (row: HTMLElement) => {
    person()
    resumeAtEnd.current = false
    state.current = paneScrollUpdate(state.current, { kind: "scroll", user: true, atEnd: false })
    const scrollTop = area.current?.scrollTop ?? 0
    anchor.current = { element: row, top: row.getBoundingClientRect().top, scrollTop, measuredScrollTop: scrollTop }
    anchorUntil.current = Infinity
    publish()
  }
  // Puts the reader back where an earlier visit left them: not at the end, so the pane no longer follows it. A turn's long reply is read
  // after the turn is shown, so the pane keeps the place for `holdMs` as that content arrives, instead of holding the element below it,
  // which would carry the reader down by everything that loads above it.
  const place = (where: () => number | null, holdMs: number) => {
    const pane = area.current
    if (!pane || touched.current) return false
    upFrom.current = null
    resumeAtEnd.current = false
    scrollingUntil.current = -Infinity
    sentPrompt.current = null
    state.current = paneScrollUpdate(state.current, { kind: "scroll", user: true, atEnd: false })
    held.current = { where, until: Date.now() + holdMs }
    resize()
    return true
  }
  const latest = () => {
    moved.current?.()
    upFrom.current = null
    anchorUntil.current = -Infinity
    const pane = area.current
    state.current = paneScrollUpdate(state.current, { kind: "latest" })
    resumeAtEnd.current = false
    scrollingUntil.current = Date.now() + 2000
    pane?.scrollTo?.({ top: pane.scrollHeight, behavior: reduced() ? "instant" : "smooth" })
    publish()
  }
  // The nearest prompt above the viewport that is not fully on screen; a reader inside the first turn goes to the start of the chat.
  const previousPrompt = () => {
    const pane = area.current
    if (!pane || pane.ownerDocument.hidden || pane.closest("[hidden]")) return
    const top = pane.getBoundingClientRect().top
    const prompts = [...pane.querySelectorAll<HTMLElement>("[data-turn-prompt]")]
    const index = promptAbove(prompts.map(prompt => (prompt.closest<HTMLElement>(".ap-turn") ?? prompt).getBoundingClientRect().top - top))
    const target = index === undefined ? undefined : prompts[index]
    const to = target ? pane.scrollTop + (target.closest<HTMLElement>(".ap-turn") ?? target).getBoundingClientRect().top - top : 0
    // A second press measures the prompt we landed on. Restarting a smooth
    // scroll mid-flight can keep landing inside the same long answer.
    navigating(to, true)
    readBack?.(to)
    pane.scrollTo?.({ top: to, behavior: "instant" })
    target?.focus({ preventScroll: true })
  }
  return {
    away: display.away, awayStart: display.awayStart, unread: display.unread, following: display.following, laidOut: display.laidOut, latest, previousPrompt, place, moved,
    events: {
      "data-scrolled": display.scrolled || undefined,
      onWheel: (event: React.WheelEvent) => { if (event.deltaY < 0) up(); else person() },
      onTouchStart: (event: React.TouchEvent) => { touchY.current = event.touches[0]?.clientY },
      // Only a press on the pane itself can be the scrollbar.
      onPointerDown: (event: React.PointerEvent) => {
        if (event.target !== event.currentTarget) return
        person()
        dragTop.current = area.current?.scrollTop
      },
      onPointerUp: () => { dragTop.current = undefined },
      onPointerCancel: () => { dragTop.current = undefined },
      onKeyDown: (event: React.KeyboardEvent) => {
        const target = event.target as Element
        // Portaled popups keep the pane's React ancestry. Their controls and
        // editable transcript content own these keys, including native End.
        if (event.defaultPrevented || !event.currentTarget.contains(target) || target.closest("input, textarea, select, [contenteditable]:not([contenteditable=false]), [role=dialog]")) return
        // Reading up, or moving between prompts, reaches turns a newly opened pane may not have drawn yet.
        if (event.altKey && (event.key === "ArrowUp" || event.key === "ArrowDown")) completePane(event.currentTarget)
        if (SCROLL_KEYS.has(event.key)) { if (!event.altKey && ["ArrowUp", "PageUp", "Home"].includes(event.key)) up(); else person() }
        if (event.key === "End" && !event.altKey) { event.preventDefault(); latest() }
        if (event.altKey && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
          const pane = area.current
          if (!pane) return
          event.preventDefault()
          const prompts = [...pane.querySelectorAll<HTMLElement>("[data-turn-prompt]")]
          const top = pane.getBoundingClientRect().top
          let index = -1
          for (let i = prompts.length - 1; i >= 0; i--) if (prompts[i]!.getBoundingClientRect().top <= top + 10) { index = i; break }
          if (index < 0) index = 0
          if (event.key === "ArrowUp") readBack?.(pane.scrollTop)
          const target = prompts[index + (event.key === "ArrowUp" ? -1 : 1)]
          if (target) {
            const to = pane.scrollTop + target.getBoundingClientRect().top - top
            navigating(to)
            pane.scrollTo?.({ top: to, behavior: reduced() ? "instant" : "smooth" })
            target.focus({ preventScroll: true })
          }
        }
      },
      onScroll: () => {
        const pane = area.current
        if (!pane) return
        const now = Date.now()
        if (dragTop.current !== undefined) {
          if (pane.scrollTop < dragTop.current) readBack?.(pane.scrollTop)
          dragTop.current = pane.scrollTop
        }
        const user = now - intent.current < 800
        // Programmatic scroll while already following the tail cannot leave the tail; only sync data-scrolled without forcing scrollHeight/clientHeight layout.
        if (!user && upFrom.current === null && state.current.following) {
          const scrolled = pane.scrollTop > 0
          setDisplay(old => old.scrolled === scrolled ? old : { ...old, scrolled })
          return
        }
        // After an upward gesture the end gap no longer counts as the end: the reader is back only once they scroll down past where they turned, or to the very end.
        const scrollTop = pane.scrollTop
        const distFromEnd = pane.scrollHeight - scrollTop - pane.clientHeight
        if (upFrom.current !== null && (scrollTop > upFrom.current || distFromEnd <= 1)) upFrom.current = null
        const atEnd = upFrom.current === null && distFromEnd <= END_GAP
        const prevFollowing = state.current.following
        state.current = paneScrollUpdate(state.current, { kind: "scroll", user, atEnd })
        if (user && !atEnd) resumeAtEnd.current = false
        const atBoundary = scrollTop <= 0 || atEnd || state.current.following !== prevFollowing || wasAtEnd.current !== atEnd
        if (!state.current.following) {
          const currentAnchor = anchor.current
          const driftedFar = !currentAnchor || Math.abs(scrollTop - currentAnchor.measuredScrollTop) > Math.max(120, pane.clientHeight * 0.5)
          if (atBoundary || driftedFar || now - lastRememberAt.current >= 80) {
            rememberScroll()
          } else if (now >= anchorUntil.current || !currentAnchor.element.isConnected) {
            // Keep anchor.top exact in O(1) for the scroll delta while throttled so mid-scroll resize() never snaps scrollTop back.
            const delta = scrollTop - currentAnchor.scrollTop
            if (delta !== 0) {
              anchor.current = { ...currentAnchor, top: currentAnchor.top - delta, scrollTop }
            }
          }
        }
        // Coalesce steady mid-scroll publish() calls (which read bounding rects and check React state) while flushing immediately on boundary/state transitions, scrollend, or a trailing 80 ms timer.
        const elapsed = now - lastScrollPublishAt.current
        if (atBoundary || elapsed >= 80) {
          if (scrollFlushTimer.current !== null) { clearTimeout(scrollFlushTimer.current); scrollFlushTimer.current = null }
          lastScrollPublishAt.current = now
          publish()
        } else if (scrollFlushTimer.current === null) {
          scrollFlushTimer.current = setTimeout(() => {
            scrollFlushTimer.current = null
            lastScrollPublishAt.current = Date.now()
            if (!state.current.following) rememberScroll()
            publish()
          }, 80 - elapsed)
        }
      },
    },
  }
}
