// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useEffectEvent, useRef, useState } from "react"

// As long as a Tab that is not shown keeps its stream (page-runtime hideGraceMs).
const PUT_AWAY_GRACE_MS = 60_000

/** Lets go of the one page that is kept. A phone keeps the page put away last, never one for each window. */
let letGo: (() => void) | null = null

/** True once a put-away window has given its web page up. Until then going home and back shows the page as it was. */
export function usePutAwayPage(putAway: boolean, atOnce: () => boolean): boolean {
  const [gone, setGone] = useState(putAway)
  const shown = useRef(!putAway)
  const notWorthKeeping = useEffectEvent(atOnce)
  useEffect(() => {
    if (!putAway) { shown.current = true; setGone(false); return }
    if (!shown.current) return
    if (notWorthKeeping()) { setGone(true); return }
    const release = () => { if (letGo === mine) letGo = null; clearTimeout(timer) }
    const mine = () => { release(); setGone(true) }
    const timer = setTimeout(mine, PUT_AWAY_GRACE_MS)
    letGo?.()
    letGo = mine
    return release
  }, [putAway])
  return putAway && gone
}
