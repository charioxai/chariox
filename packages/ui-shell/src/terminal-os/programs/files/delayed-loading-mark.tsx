// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useState } from "react"

import { LoadingMark } from "../../loading-mark.js"

/** A load shorter than this shows nothing: the loader is for the slow ones, and a quick open never blinks. */
export const loaderDelayMs = 300

export const DelayedLoadingMark = memo(function DelayedLoadingMark() {
  const [late, setLate] = useState(false)
  useEffect(() => { const timer = setTimeout(() => setLate(true), loaderDelayMs); return () => clearTimeout(timer) }, [])
  return late ? <LoadingMark /> : null
})
