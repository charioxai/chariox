// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Whether a Room window is narrow enough that its panel collapses by itself (until the person expands it).
import { useLayoutEffect, useRef, useState, type RefObject } from "react"
import { flushSync } from "react-dom"

import { shouldCollapseInnerPanel } from "@chariox/terminal-os-model"

/** Narrow by the panel's own rule; a window not measured yet, or not laid out, counts as wide. */
const narrowAt = (width: number) => width > 0 && shouldCollapseInnerPanel({ width })

/** When the viewport itself is already narrow (e.g. a phone), start collapsed so ResizeObserver does not force a frame-1 flushSync double render. */
const initialNarrow = (): boolean => {
  const win = globalThis.document?.defaultView
  return win ? narrowAt(win.innerWidth) : false
}

// R1-D: the decision is taken in the browser's resize step, which comes after layout and before paint, so reading the width there lays
// nothing out again. Measured in this layout effect, a reload laid out the page React had just built inside the commit (10-15 ms per
// reload). A window not measured yet counts as wide unless the viewport itself is narrow: a wide desktop window redraws nothing, a phone
// window starts collapsed on frame 1, and a narrow desktop window is redrawn with its panel collapsed in that same step, before the frame
// paints. Without ResizeObserver (a test DOM) the width is read here, as before.
export function useRoomNarrow(shell: RefObject<HTMLElement | null>): boolean {
  const [narrow, setNarrow] = useState(initialNarrow)
  const current = useRef(narrow)
  current.current = narrow
  useLayoutEffect(() => {
    const element = shell.current
    const view = element?.ownerDocument.defaultView
    if (!element || !view) return
    const read = () => narrowAt(element.getBoundingClientRect().width)
    if (typeof view.ResizeObserver !== "function") { setNarrow(read()); return }
    const resize = new view.ResizeObserver(entries => {
      // Hidden phone windows ([hidden] / content-visibility: hidden) report width 0; preserve the last visible narrow state
      // so swiping Home and reopening a Room avoids redundant flushSync double renders and forced layout reads (Row 1394).
      if (element.ownerDocument.hidden || element.closest("[hidden]")) return
      const inlineSize = entries[0]?.borderBoxSize?.[0]?.inlineSize
      const width = typeof inlineSize === "number" && Number.isFinite(inlineSize) ? inlineSize : element.getBoundingClientRect().width
      if (width <= 0) return
      const next = narrowAt(width)
      if (next !== current.current) flushSync(() => setNarrow(next))
    })
    resize.observe(element)
    return () => resize.disconnect()
  }, [])
  return narrow
}
