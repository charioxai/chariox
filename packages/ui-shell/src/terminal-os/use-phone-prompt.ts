// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, useState } from "react"
import { clientStorageChoiceKey, type ClientStorage } from "@chariox/terminal-domain"
import { useCompact } from "./use-compact.js"
import { reportUiError } from "./ui-error.js"

/** How far (CSS px) a downward swipe outside the prompt travels before it collapses the on-screen keyboard. */
export const swipeDownDistance = 48

/** Sent to a folded phone Prompt bar by the shell's focus-the-prompt path. */
export const unfoldPromptEvent = "chariox:unfold-prompt"
/** Sent after "press, identify, talk" unlocks the lock screen to unfold, focus, and start dictation at once. */
export const startTalkEvent = "chariox:start-talk"

export function usePhonePrompt(storage: ClientStorage, principal: string) {
  const bar = useRef<HTMLDivElement>(null)
  const phone = useCompact()
  const [focused, setFocused] = useState(false)
  const visibility = clientStorageChoiceKey(`chariox.os.v1.phone-prompt.${principal}`, ["shown", "folded"])
  const [folded, setFolded] = useState(() => storage.read(visibility) === "folded")

  useLayoutEffect(() => {
    const element = bar.current, view = element?.ownerDocument.defaultView
    const shell = element?.closest<HTMLElement>(".shell")
    if (!phone || !element || !view || !shell) return
    let lastHeight = ""
    const applyHeight = (px: number) => {
      const next = Math.round(px) + "px"
      if (next === lastHeight) return
      lastHeight = next
      shell.style.setProperty("--phone-prompt-height", next)
    }
    const measure = () => applyHeight(element.offsetHeight)
    measure()
    const observer = view.ResizeObserver && new view.ResizeObserver(entries => {
      const box = entries?.[entries.length - 1]?.borderBoxSize
      const block = Array.isArray(box) ? box[0]?.blockSize : (box as unknown as ResizeObserverSize | undefined)?.blockSize
      if (typeof block === "number" && block > 0) applyHeight(block)
      else measure()
    })
    observer?.observe(element)
    return () => { observer?.disconnect(); if (lastHeight) shell.style.removeProperty("--phone-prompt-height") }
  }, [phone])

  useLayoutEffect(() => {
    const shell = bar.current?.closest<HTMLElement>(".shell")
    if (!phone || !folded || !shell) return
    shell.dataset.phonePromptFolded = "true"
    return () => { delete shell.dataset.phonePromptFolded }
  }, [phone, folded])

  useLayoutEffect(() => {
    const view = bar.current?.ownerDocument.defaultView
    const viewport = view?.visualViewport, shell = bar.current?.closest<HTMLElement>(".shell")
    if (!phone || !focused || !view || !shell) return
    const root = shell.closest<HTMLElement>(".terminal-os")
    shell.dataset.phoneTyping = "true"
    if (root) root.dataset.phoneTyping = "true"
    if (!viewport) return () => { delete shell.dataset.phoneTyping; if (root) delete root.dataset.phoneTyping }
    let lastInset = ""
    const update = () => {
      const px = Math.max(0, view.innerHeight - viewport.offsetTop - viewport.height)
      const next = px > 0 ? px + "px" : ""
      if (next === lastInset) return
      lastInset = next
      if (next) shell.style.setProperty("--phone-keyboard-inset", next)
      else shell.style.removeProperty("--phone-keyboard-inset")
    }
    update()
    viewport.addEventListener("resize", update)
    viewport.addEventListener("scroll", update)
    view.addEventListener("resize", update)
    return () => {
      delete shell.dataset.phoneTyping
      if (root) delete root.dataset.phoneTyping
      viewport.removeEventListener("resize", update)
      viewport.removeEventListener("scroll", update)
      view.removeEventListener("resize", update)
      if (lastInset) shell.style.removeProperty("--phone-keyboard-inset")
    }
  }, [phone, focused])

  // Row 1070: with the keyboard up, a downward swipe outside the prompt collapses it, as on a phone's own apps. Blurring the field
  // is what hides the on-screen keyboard; the page under the swipe still scrolls as before (passive listeners, nothing prevented).
  useLayoutEffect(() => {
    const doc = bar.current?.ownerDocument
    if (!phone || !focused || !doc) return
    let start: { x: number; y: number } | null = null
    const down = (event: TouchEvent) => {
      const touch = event.touches[0]
      const target = event.target as Element | null
      start = touch && event.touches.length === 1 && !bar.current?.contains(target) && !target?.closest?.("[data-phone-keyboard]") ? { x: touch.clientX, y: touch.clientY } : null
    }
    const move = (event: TouchEvent) => {
      const touch = event.touches[0]
      if (!start || !touch) return
      const dy = touch.clientY - start.y, dx = Math.abs(touch.clientX - start.x)
      if (dy < swipeDownDistance || dy < dx * 1.5) return
      start = null
      const active = doc.activeElement
      if (active instanceof doc.defaultView!.HTMLElement && bar.current?.contains(active)) active.blur()
    }
    const end = () => { start = null }
    doc.addEventListener("touchstart", down, { passive: true, capture: true })
    doc.addEventListener("touchmove", move, { passive: true, capture: true })
    doc.addEventListener("touchend", end, { passive: true, capture: true })
    doc.addEventListener("touchcancel", end, { passive: true, capture: true })
    return () => {
      doc.removeEventListener("touchstart", down, { capture: true })
      doc.removeEventListener("touchmove", move, { capture: true })
      doc.removeEventListener("touchend", end, { capture: true })
      doc.removeEventListener("touchcancel", end, { capture: true })
    }
  }, [phone, focused])

  return { bar, active: phone, focused, setFocused, folded,
    fold(value: boolean) {
      setFolded(value)
      const saved = storage.write(visibility, value ? "folded" : "shown")
      if (!saved.saved) reportUiError("prompt.visibility", saved.reason)
    },
  }
}
