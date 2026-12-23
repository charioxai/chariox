// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"

let shownBefore = false

/**
 * Whether the rows of the Files window are drawn now. Folders read ahead are all there when the window opens, and the first time their rows take
 * longer to draw than the window itself. So the first window of a page stands one picture before its rows; every later one has them from the start.
 */
export function useRowsAfterWindow(): boolean {
  const [drawn, setDrawn] = useState(() => shownBefore || typeof requestAnimationFrame !== "function")
  useEffect(() => {
    if (drawn) { shownBefore = true; return }
    let after = 0
    // The frame comes before the picture, the timer right after it.
    const frame = requestAnimationFrame(() => { after = window.setTimeout(() => setDrawn(true)) })
    return () => { cancelAnimationFrame(frame); window.clearTimeout(after) }
  }, [drawn])
  return drawn
}
