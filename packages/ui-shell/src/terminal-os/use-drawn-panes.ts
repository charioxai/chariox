// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { startTransition, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react"

/** Turns at the end of a conversation laid out ahead; a phone shows no more than these when it opens. */
const turnsAhead = 5

/**
 * Which panes of a Room are drawn. A Room opens with the panes in view; the others follow one at a time while the page is idle, so a
 * phone, which shows one agent, does not build every agent's conversation before its first picture. A pane drawn once stays drawn.
 */
export function useDrawnPanes(agents: readonly string[], inView: ReadonlySet<string | null>, ready: boolean, view: RefObject<HTMLElement | null>): (id: string) => boolean {
  const seen = useRef(new Set<string | null>())
  const [ahead, setAhead] = useState<ReadonlySet<string>>(() => new Set())
  useLayoutEffect(() => { for (const id of inView) seen.current.add(id) }, [inView])
  const drawn = (id: string) => inView.has(id) || seen.current.has(id) || ahead.has(id)
  // The browser lays out nothing in a pane out of view until it comes into view. Its layout is done ahead too, before the next pane is
  // drawn, so the first look at an agent is as quick as a later one. A conversation is drawn over several frames, so this goes on until
  // its height stays the same. The browser also skips each turn out of view, so the last turns, where a conversation opens, are marked
  // and laid out one by one after that: a slide to the pane then finds them ready, and none of these steps holds a frame for long.
  const [laidOut, setLaidOut] = useState<ReadonlySet<string>>(() => new Set())
  const unlaid = ready ? agents.find(id => ahead.has(id) && !laidOut.has(id)) : undefined
  const next = ready && unlaid === undefined ? agents.find(id => !drawn(id)) : undefined
  useEffect(() => {
    const page = view.current?.ownerDocument.defaultView
    if (!page) return
    if (unlaid !== undefined) {
      let height: number | undefined, turn = 0, stop = () => {}
      const layOut = () => {
        const pane = [...view.current!.querySelectorAll<HTMLElement>("[data-out-of-view]")].find(candidate => candidate.dataset.stripPane === unlaid)
        const now = pane?.querySelector(".agent-terminal")?.scrollHeight
        if (now !== height) { height = now; stop = whenIdle(page, layOut); return }
        const skipped = turn < turnsAhead ? [...pane?.querySelectorAll(".ap-turn") ?? []].at(-1 - turn++) : undefined
        if (!skipped) { setLaidOut(previous => new Set(previous).add(unlaid)); return }
        skipped.setAttribute("data-laid-out", "")
        skipped.firstElementChild?.getBoundingClientRect()
        stop = whenIdle(page, layOut)
      }
      stop = whenIdle(page, layOut)
      return () => stop()
    }
    if (next !== undefined) return whenIdle(page, () => startTransition(() => setAhead(previous => new Set(previous).add(next))))
    return
  }, [next, unlaid, view])
  return drawn
}

function whenIdle(page: Window, run: () => void): () => void {
  if (typeof page.requestIdleCallback !== "function") {
    const timer = page.setTimeout(run, 200)
    return () => page.clearTimeout(timer)
  }
  const idle = page.requestIdleCallback(run)
  return () => page.cancelIdleCallback(idle)
}
