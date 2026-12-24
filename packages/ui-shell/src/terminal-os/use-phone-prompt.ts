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
  const focusedRef = useRef(false)
  focusedRef.current = focused
  const visibility = clientStorageChoiceKey(`chariox.os.v1.phone-prompt.${principal}`, ["shown", "folded"])
  const [folded, setFolded] = useState(() => storage.read(visibility) === "folded")

  useLayoutEffect(() => {
    const element = bar.current, view = element?.ownerDocument.defaultView
    const shell = element?.closest<HTMLElement>(".shell")
    if (!phone || !element || !view || !shell) return
    const target = shell.querySelector<HTMLElement>(":scope > .desktop") ?? shell
    let lastHeight = ""
    let pendingFrame = 0
    const applyHeight = (px: number) => {
      // Avoid mutating inherited --phone-prompt-height while typing/keyboard is up;
      // background scroll reserve stays at its resting height so focus/blur never invalidates all descendants.
      if (focusedRef.current) return
      const next = Math.round(px) + "px"
      if (next === lastHeight) return
      lastHeight = next
      target.style.setProperty("--phone-prompt-height", next)
    }
    const measure = () => applyHeight(element.offsetHeight)
    const observer = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(entries => {
      if (focusedRef.current) return
      const box = entries?.[entries.length - 1]?.borderBoxSize
      const block = Array.isArray(box) ? box[0]?.blockSize : (box as unknown as ResizeObserverSize | undefined)?.blockSize
      // Coalesce collapse/expand transitions into the next frame so intermediate expanded heights during blur are skipped.
      const commit = () => {
        pendingFrame = 0
        if (focusedRef.current) return
        if (typeof block === "number" && block > 0) applyHeight(block)
        else measure()
      }
      if (typeof view.requestAnimationFrame === "function") {
        if (pendingFrame) view.cancelAnimationFrame(pendingFrame)
        pendingFrame = view.requestAnimationFrame(commit)
      } else {
        commit()
      }
    }) : null
    if (observer) observer.observe(element)
    else measure()
    return () => {
      if (pendingFrame) view.cancelAnimationFrame(pendingFrame)
      observer?.disconnect()
      if (lastHeight) target.style.removeProperty("--phone-prompt-height")
    }
  }, [phone])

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
