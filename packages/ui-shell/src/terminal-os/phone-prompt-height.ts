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
    const desktops = (): HTMLElement[] => {
      const list = [...shell.querySelectorAll<HTMLElement>(":scope > .desktop")]
      return list.length > 0 ? list : [shell]
    }
    const windowLayers = (): HTMLElement[] => [...shell.querySelectorAll<HTMLElement>(":scope > .desktop > .window-layer")]
    // While typing the Desk keeps the height at rest (row 1365), while open windows follow the live prompt & keyboard synchronously (row 3093).
    const typing = () => element.dataset.phoneTyping === "true"
    let told = ""
    let toldWindowHeight = ""
    let toldKeyboardOffset = ""
    let lastHeight = 0

    const setWindowTypingSpace = () => {
      const layers = windowLayers()
      if (!typing()) {
        if (toldWindowHeight || toldKeyboardOffset) {
          toldWindowHeight = ""
          toldKeyboardOffset = ""
          for (const layer of layers) {
            layer.style.removeProperty("--phone-prompt-height")
            layer.style.removeProperty("--phone-keyboard-offset")
          }
        }
        if (lastHeight > 0) {
          const next = Math.round(lastHeight) + "px"
          if (next !== told) {
            told = next
            for (const target of desktops()) target.style.setProperty("--phone-prompt-height", next)
          }
        }
        return
      }
      const nextHeight = lastHeight > 0 ? Math.round(lastHeight) + "px" : ""
      const nextOffset = element.dataset.inappKeyboard === "true"
        ? "calc(var(--px) * 284 + env(safe-area-inset-bottom))"
        : element.style.getPropertyValue("--phone-keyboard-inset").trim()
      if (nextHeight !== toldWindowHeight) {
        toldWindowHeight = nextHeight
        for (const layer of layers) {
          if (nextHeight) layer.style.setProperty("--phone-prompt-height", nextHeight)
          else layer.style.removeProperty("--phone-prompt-height")
        }
      }
      if (nextOffset !== toldKeyboardOffset) {
        toldKeyboardOffset = nextOffset
        for (const layer of layers) {
          if (nextOffset) layer.style.setProperty("--phone-keyboard-offset", nextOffset)
          else layer.style.removeProperty("--phone-keyboard-offset")
        }
      }
    }

    const observer = new view.ResizeObserver(entries => {
      const height = entries.at(-1)?.borderBoxSize?.[0]?.blockSize
      if (!height) return
      lastHeight = height
      if (typing()) {
        setWindowTypingSpace()
        return
      }
      const next = Math.round(height) + "px"
      if (next !== told) {
        told = next
        for (const target of desktops()) target.style.setProperty("--phone-prompt-height", next)
      }
      setWindowTypingSpace()
    })
    const attributes = typeof view.MutationObserver === "function"
      ? new view.MutationObserver(() => { setWindowTypingSpace() })
      : null
    attributes?.observe(element, { attributes: true, attributeFilter: ["data-phone-typing", "data-inapp-keyboard", "style"] })
    // The whole box: without it a change of the padding alone is never told.
    observer.observe(element, { box: "border-box" })
    setWindowTypingSpace()
    return () => {
      attributes?.disconnect()
      observer.disconnect()
      if (told) {
        for (const target of desktops()) target.style.removeProperty("--phone-prompt-height")
      }
      if (toldWindowHeight || toldKeyboardOffset) {
        for (const layer of windowLayers()) {
          layer.style.removeProperty("--phone-prompt-height")
          layer.style.removeProperty("--phone-keyboard-offset")
        }
      }
    }
  }, [bar])
}
