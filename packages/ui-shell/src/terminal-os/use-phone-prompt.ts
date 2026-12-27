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

export function usePhonePrompt(storage: ClientStorage, principal: string, forceShown = false) {
  const bar = useRef<HTMLDivElement>(null)
  const phone = useCompact()
  const [focused, setFocused] = useState(false)
  const [keyboardOpen, setKeyboardOpen] = useState(() => !isPhoneKeyboardActive() || isPhoneKeyboardVisible())
  const visibility = clientStorageChoiceKey(`chariox.os.v1.phone-prompt.${principal}`, ["shown", "folded"])
  const [folded, setFolded] = useState(() => storage.read(visibility) === "folded")
  const effectivelyFolded = folded && !forceShown

  // Track real DOM focus of the prompt field via native focusin/focusout so modal dialogs or overlays
  // restoring focus during React's commit phase (when synthetic events are disabled) never desync
  // data-phone-typing or keyboard inset from document.activeElement and PhoneKeyboardHost.
  useLayoutEffect(() => {
    const element = bar.current
    const doc = element?.ownerDocument
    if (!phone || !element || !doc) return
    const isPromptInput = (node: EventTarget | null): node is Element =>
      Boolean(
        node &&
        typeof (node as Element).matches === "function" &&
        element.contains(node as Node) &&
        (node as Element).matches("[data-prompt-input]"),
      )
    const sync = () => {
      const next = isPromptInput(doc.activeElement)
      setFocused(prev => (prev === next ? prev : next))
    }
    const onFocusIn = (event: FocusEvent) => {
      if (isPromptInput(event.target)) setFocused(prev => (prev ? prev : true))
    }
    const onFocusOut = (event: FocusEvent) => {
      if (isPromptInput(event.target) && !isPromptInput(event.relatedTarget)) {
        setFocused(prev => (prev ? false : prev))
      }
    }
    sync()
    element.addEventListener("focusin", onFocusIn)
    element.addEventListener("focusout", onFocusOut)
    return () => {
      element.removeEventListener("focusin", onFocusIn)
      element.removeEventListener("focusout", onFocusOut)
    }
  }, [phone])

  useLayoutEffect(() => {
    // When Talk ends the saved fold can return without a Hide prompt click.
    // Release the field so the keyboard and dock follow the native focus change.
    if (phone && effectivelyFolded && focused) {
      bar.current?.querySelector<HTMLElement>("[data-prompt-input]:focus")?.blur()
    }
  }, [phone, effectivelyFolded, focused])

  const winHeightRef = useRef<number>(0)

  useLayoutEffect(() => {
    const view = bar.current?.ownerDocument.defaultView
    if (!phone || !view) return
    winHeightRef.current = view.innerHeight
    const onResize = () => { if (!view.document.hidden) winHeightRef.current = view.innerHeight }
    view.addEventListener("resize", onResize)
    return () => view.removeEventListener("resize", onResize)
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

  return { bar, active: phone, focused, typing: phone && !effectivelyFolded && focused && keyboardOpen, folded: effectivelyFolded,
    fold(value: boolean) {
      setFolded(value)
      const saved = storage.write(visibility, value ? "folded" : "shown")
      if (!saved.saved) reportUiError("prompt.visibility", saved.reason)
    },
  }
}
