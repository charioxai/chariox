// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { afterPicture } from "./after-picture.js"

// As long as a Tab that is not shown keeps its stream (page-runtime hideGraceMs).
const PUT_AWAY_GRACE_MS = 60_000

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
