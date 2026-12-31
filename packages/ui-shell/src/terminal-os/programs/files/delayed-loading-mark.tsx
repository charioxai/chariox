// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useState } from "react"

import { LoadingMark } from "../../loading-mark.js"

/** A load shorter than this shows nothing: the loader is for the slow ones, and a quick open never blinks. */
export const loaderDelayMs = 300

export function useDelayedReveal(active: boolean): boolean {
  const [late, setLate] = useState(false)
  useEffect(() => {
    if (!active) {
      setLate(false)
      return
    }
    const timer = setTimeout(() => setLate(true), loaderDelayMs)
    return () => clearTimeout(timer)
  }, [active])
  return active && late
}

export const DelayedLoadingMark = memo(function DelayedLoadingMark() {
  return useDelayedReveal(true) ? <LoadingMark data-loading-revealed="true" /> : null
})
