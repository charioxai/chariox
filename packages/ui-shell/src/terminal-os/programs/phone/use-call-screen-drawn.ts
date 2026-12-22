// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef } from "react"

/** Tells that the ringing screen of `card` is drawn, `agoMs` before now. */
export type CallScreenDrawn = (card: string, agoMs: number) => void

/**
 * Tells `drawn` once for each ringing screen, when the frame with its Answer button is finished: the start of the frame
 * after it. A hidden page and a dark screen draw no frame, so there it comes with the first frame once they show again.
 */
export function useCallScreenDrawn(card: string | null, drawn: CallScreenDrawn | undefined): void {
  const told = useRef<string | null>(null)
  useLayoutEffect(() => {
    if (!card || !drawn || told.current === card) return
    const view = window
    let frame = view.requestAnimationFrame(() => {
      frame = view.requestAnimationFrame(startedAt => {
        told.current = card
        drawn(card, Math.max(0, view.performance.now() - startedAt))
      })
    })
    return () => view.cancelAnimationFrame(frame)
  }, [card, drawn])
}
