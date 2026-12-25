// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, type RefObject } from "react"

/**
 * Tells the Desk how high the phone's Prompt bar is at rest, so windows and conversations end above it.
 * Runs where the phone styles are attached and after them: measured before, the bar still has its desktop height, and the browser does not
 * report the change those styles bring. The Desk then kept a wrong height until the next blur or unlock and laid out every conversation again.
 */
export function usePhonePromptHeight(bar: RefObject<HTMLDivElement | null>): void {
  // Not a layout effect: this runs inside the bar, whose own ref is set after those of its children.
  useEffect(() => {
    const element = bar.current, view = element?.ownerDocument.defaultView
    const shell = element?.closest<HTMLElement>(".shell")
    if (!element || !view || !shell || typeof view.ResizeObserver !== "function") return
    const target = shell.querySelector<HTMLElement>(":scope > .desktop") ?? shell
    // While typing the Desk keeps the height at rest: every element inherits it, so focus and blur would restyle all of them.
    const typing = () => element.dataset.phoneTyping === "true"
    let told = ""
    let pendingFrame = 0
    const observer = new view.ResizeObserver(entries => {
      if (typing()) return
      const height = entries.at(-1)?.borderBoxSize[0]?.blockSize
      if (!height) return
      // In the next frame, so the heights a fold passes through are skipped.
      if (pendingFrame) view.cancelAnimationFrame(pendingFrame)
      pendingFrame = view.requestAnimationFrame(() => {
        const next = Math.round(height) + "px"
        if (typing() || next === told) return
        told = next
        target.style.setProperty("--phone-prompt-height", next)
      })
    })
    // The whole box: without it a change of the padding alone is never told.
    observer.observe(element, { box: "border-box" })
    return () => {
      if (pendingFrame) view.cancelAnimationFrame(pendingFrame)
      observer.disconnect()
      if (told) target.style.removeProperty("--phone-prompt-height")
    }
  }, [bar])
}
