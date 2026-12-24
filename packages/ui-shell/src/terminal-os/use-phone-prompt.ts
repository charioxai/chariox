// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, useState } from "react"
import { clientStorageChoiceKey, type ClientStorage } from "@chariox/terminal-domain"
import { isPhoneKeyboardActive, isPhoneKeyboardVisible, subscribePhoneKeyboardActive, subscribePhoneKeyboardVisible } from "../kernel-browser/phone-keyboard-sink.js"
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
  const [keyboardOpen, setKeyboardOpen] = useState(() => !isPhoneKeyboardActive() || isPhoneKeyboardVisible())
  const visibility = clientStorageChoiceKey(`chariox.os.v1.phone-prompt.${principal}`, ["shown", "folded"])
  const [folded, setFolded] = useState(() => storage.read(visibility) === "folded")

  useLayoutEffect(() => {
    const shell = bar.current?.closest<HTMLElement>(".shell")
    if (!phone || !folded || !shell) return
    shell.dataset.phonePromptFolded = "true"
    return () => { delete shell.dataset.phonePromptFolded }
  }, [phone, folded])

  const winHeightRef = useRef<number>(0)

  useLayoutEffect(() => {
    const view = bar.current?.ownerDocument.defaultView
    if (!phone || !view) return
    winHeightRef.current = view.innerHeight
    const onResize = () => { if (!view.document.hidden) winHeightRef.current = view.innerHeight }
    view.addEventListener("resize", onResize)
    return () => view.removeEventListener("resize", onResize)
  }, [phone])

  // Row 2275: losing window focus on a phone closes the prompt bar while Chromium leaves
  // document.activeElement on the field inside it. When a later tap on Send, Stop, Hang up, or +
  // returns focus to the window, Chromium re-fires focus/focusin on that stale field and moves the
  // bar out from under the finger before click. Clear prompt-bar focus on phone window blur so DOM
  // focus matches the closed bar; desktop (!phone) keeps activeElement across window switches.
  useLayoutEffect(() => {
    const element = bar.current
    const doc = element?.ownerDocument
    const view = doc?.defaultView
    if (!phone || !doc || !view) return
    let windowBlurred = false
    const clearStaleFocus = (target?: EventTarget | null) => {
      const active = doc.activeElement
      if (!(active instanceof view.HTMLElement) || !element.contains(active)) return
      if (target instanceof view.Node && active.contains(target)) return
      active.blur()
    }
    const onWindowBlur = (event: FocusEvent) => {
      if (event.target !== view) return
      windowBlurred = true
      clearStaleFocus()
    }
    const onWindowFocus = (event: FocusEvent) => {
      if (event.target === view) windowBlurred = false
    }
    const onPointerDown = (event: PointerEvent) => {
      if (windowBlurred) clearStaleFocus(event.target)
    }
    view.addEventListener("blur", onWindowBlur)
    view.addEventListener("focus", onWindowFocus)
    doc.addEventListener("pointerdown", onPointerDown, { capture: true, passive: true })
    return () => {
      view.removeEventListener("blur", onWindowBlur)
      view.removeEventListener("focus", onWindowFocus)
      doc.removeEventListener("pointerdown", onPointerDown, { capture: true })
    }
  }, [phone])

  useLayoutEffect(() => {
    const element = bar.current
    const view = element?.ownerDocument.defaultView
    const viewport = view?.visualViewport, shell = element?.closest<HTMLElement>(".shell")
    if (!phone || !focused || !view || !shell || !element) return
    // Mutate only the directly affected sibling/edge nodes (.dock, .phone-home-edge) rather than .shell/.terminal-os
    // so prompt focus/blur never triggers a full-DOM style recalculation.
    const dock = shell.querySelector<HTMLElement>(":scope > .dock")
    const homeEdge = shell.parentElement?.querySelector<HTMLElement>(":scope > .phone-home-edge") ?? null
    // Hide the dock and home bar on prompt focus only while the keyboard is open; once the in-app keyboard closes, keep prompt, dock, and home bar in sync (row 2249).
    const syncTypingChrome = () => {
      const open = !isPhoneKeyboardActive() || isPhoneKeyboardVisible()
      setKeyboardOpen(open)
      for (const node of [dock, homeEdge]) {
        if (!node) continue
        if (open) node.dataset.phoneTyping = "true"
        else delete node.dataset.phoneTyping
      }
    }
    syncTypingChrome()
    const stopKeyboardActive = subscribePhoneKeyboardActive(syncTypingChrome)
    const stopKeyboardVisible = subscribePhoneKeyboardVisible(syncTypingChrome)
    if (!viewport) return () => {
      stopKeyboardActive()
      stopKeyboardVisible()
      if (dock) delete dock.dataset.phoneTyping
      if (homeEdge) delete homeEdge.dataset.phoneTyping
    }
    let lastInset = ""
    const update = (readWindowHeight = false) => {
      if (view.document.hidden) return
      const winH = readWindowHeight || winHeightRef.current <= 0 ? (winHeightRef.current = view.innerHeight) : winHeightRef.current
      const px = Math.max(0, winH - viewport.offsetTop - viewport.height)
      const next = px > 0 ? px + "px" : ""
      if (next === lastInset) return
      lastInset = next
      if (next) element.style.setProperty("--phone-keyboard-inset", next)
      else element.style.removeProperty("--phone-keyboard-inset")
    }
    const onViewport = () => update(false)
    const onViewResize = () => update(true)
    // Skip synchronous layout-forcing inset reads on initial focus when the in-app keyboard owns positioning.
    if (element.dataset.inappKeyboard !== "true") update(false)
    viewport.addEventListener("resize", onViewport)
    viewport.addEventListener("scroll", onViewport, { passive: true })
    view.addEventListener("resize", onViewResize)
    return () => {
      stopKeyboardActive()
      stopKeyboardVisible()
      if (dock) delete dock.dataset.phoneTyping
      if (homeEdge) delete homeEdge.dataset.phoneTyping
      viewport.removeEventListener("resize", onViewport)
      viewport.removeEventListener("scroll", onViewport)
      view.removeEventListener("resize", onViewResize)
      if (lastInset) element.style.removeProperty("--phone-keyboard-inset")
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

  return { bar, active: phone, focused, typing: phone && focused && keyboardOpen, setFocused, folded,
    fold(value: boolean) {
      setFolded(value)
      const saved = storage.write(visibility, value ? "folded" : "shown")
      if (!saved.saved) reportUiError("prompt.visibility", saved.reason)
    },
  }
}
