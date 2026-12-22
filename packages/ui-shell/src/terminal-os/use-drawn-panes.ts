// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { startTransition, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react"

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
  // drawn, so the first look at an agent is as quick as a later one.
  const [laidOut, setLaidOut] = useState<ReadonlySet<string>>(() => new Set())
  const unlaid = ready ? agents.find(id => ahead.has(id) && !laidOut.has(id)) : undefined
  const next = ready && unlaid === undefined ? agents.find(id => !drawn(id)) : undefined
  useEffect(() => {
    const page = view.current?.ownerDocument.defaultView
    if (!page) return
    if (unlaid !== undefined) return whenIdle(page, () => {
      if (!inView.has(unlaid)) void [...view.current!.querySelectorAll<HTMLElement>("[data-strip-pane]")].find(pane => pane.dataset.stripPane === unlaid)?.querySelector(".agent-terminal")?.scrollHeight
      setLaidOut(previous => new Set(previous).add(unlaid))
    })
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
