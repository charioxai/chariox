// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useLayoutEffect, useRef, useState } from "react"

// As long as a Tab that is not shown keeps its stream (page-runtime hideGraceMs).
const PUT_AWAY_GRACE_MS = 60_000
// A page that draws nothing (a hidden one) gets no frames: then this long is enough.
const DRAWN_LATEST_MS = 120

/** Runs `then` right after the next picture. A movement that has begun in it goes on by itself, so longer work holds nothing up. The answer calls it off. */
function afterPicture(view: Window | null, then: () => void): () => void {
  let frame = 0
  const run = () => { view?.cancelAnimationFrame?.(frame); clearTimeout(timer); then() }
  let timer = setTimeout(run, DRAWN_LATEST_MS)
  if (typeof view?.requestAnimationFrame === "function") frame = view.requestAnimationFrame(() => { clearTimeout(timer); timer = setTimeout(run, 0) })
  return () => { view?.cancelAnimationFrame?.(frame); clearTimeout(timer) }
}

/** Lets go of the one page that is kept. A phone keeps the page put away last, never one for each window. */
let letGo: (() => void) | null = null

/** True once a put-away window has given its web page up. Until then going home and back shows the page as it was. A page given up,
 * after its minute or because `giveUp` came true in it, is built again once its window is on the screen: the window comes in first. */
export function usePutAwayPage(putAway: boolean, giveUp: boolean): boolean {
  const [gone, setGone] = useState(putAway)
  const held = useRef(!putAway)
  // From here, before the window's first picture is drawn: it is that picture the page waits for.
  useLayoutEffect(() => {
    if (!putAway && !held.current) return afterPicture(document.defaultView, () => { held.current = true; setGone(false) })
  }, [putAway])
  useEffect(() => {
    if (!putAway || !held.current) return
    if (giveUp) { held.current = false; setGone(true); return }
    const release = () => { if (letGo === mine) letGo = null; clearTimeout(timer) }
    const mine = () => { release(); held.current = false; setGone(true) }
    const timer = setTimeout(mine, PUT_AWAY_GRACE_MS)
    letGo?.()
    letGo = mine
    return release
  }, [putAway, giveUp])
  return gone
}
