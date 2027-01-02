// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef } from "react"

/** Tells that the ringing screen of `card` is drawn, `agoMs` before now. */
export type CallScreenDrawn = (card: string, agoMs: number) => void

type ElementTiming = PerformanceEntry & { readonly identifier: string; readonly renderTime: number; readonly element: Element | null }

const answerOf = (card: string) => `answer:${card}`

/** The attribute that makes the browser report when the Answer button of `card` is shown. */
export const answerShownTiming = (card: string) => ({ elementtiming: answerOf(card) })

/**
 * Tells `drawn` once for each ringing screen, when its Answer button is shown. Only the browser knows that: a frame the page
 * has handed over is still painted and composed, on a phone for 0.1 s and more. A hidden page and a dark screen show
 * nothing, so there it comes once they show again. The browser also repeats what it showed before, and a modem that starts again counts its
 * calls from the beginning: only the button on the page now counts, once.
 */
export function useCallScreenDrawn(card: string | null, drawn: CallScreenDrawn | undefined): void {
  const told = useRef<Element | null>(null)
  useLayoutEffect(() => {
    if (!card || !drawn || typeof window.PerformanceObserver !== "function") return
    const shown = new window.PerformanceObserver(list => {
      const answer = (list.getEntries() as ElementTiming[]).find(entry => entry.identifier === answerOf(card) && entry.element !== null)
      if (!answer) return
      shown.disconnect()
      if (told.current === answer.element) return
      told.current = answer.element
      drawn(card, Math.max(0, window.performance.now() - answer.renderTime))
    })
    shown.observe({ type: "element", buffered: true })
    return () => shown.disconnect()
  }, [card, drawn])
}
