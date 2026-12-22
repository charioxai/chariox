// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect } from "react"
import { useCompact } from "./use-compact.js"

/** Space (CSS px) kept between the focused field and the keyboard. */
const clearance = 8
/** How long (ms) after a field loses focus the keyboard has to report its close. */
const settleMs = 600
const field = "textarea, [contenteditable]:not([contenteditable=false]), input:not([type=button], [type=checkbox], [type=radio], [type=range], [type=color], [type=file], [type=submit], [type=reset], [type=image], [type=hidden])"
/** The phone prompt sets itself on the keyboard in a shell that follows the keyboard (row 1070): it is left as it is. */
const promptBar = ".prompt-bar"
/** Surfaces that fit themselves to the visual viewport (phone sheets, model sheet) or live in the top layer (dialogs, popovers). */
const ownViewport = "[data-phone-sheet], [data-phone-model-sheet-scrim], dialog, [popover]"

/** Row 1342: on a phone the on-screen keyboard covers the shell, as on iOS, instead of shrinking it. While a field is focused the
 * shell keeps the height it had before the keyboard opened, so nothing reflows (the Browser's page keeps its size), and it moves
 * up only as far as the focused field needs to stay above the keyboard. Blurring and closing the keyboard put it back. */
export function usePhoneKeyboard(host: HTMLElement) {
  const phone = useCompact()
  useLayoutEffect(() => {
    const doc = host.ownerDocument, view = doc.defaultView, viewport = view?.visualViewport
    if (!phone || !view || !viewport) return
    // The shell's height without the keyboard, for the current width.
    let height = view.innerHeight, width = view.innerWidth, shifted = 0, held = false, frame = 0, settle = 0
    // The surface moved up to keep the focused field visible (normally `:scope > .shell`, so the kiosk status bar stays put).
    let moved: HTMLElement | null = null
    // The focused field currently keeping the shell held or shifted, watched in case it unmounts without firing focusout.
    let tracked: HTMLElement | null = null
    let watching = false
    const inPrompt = (target: EventTarget | null) =>
      target instanceof view.HTMLElement && host.contains(target) && Boolean(target.closest(promptBar))
    const typing = () => {
      const active = doc.activeElement
      return active instanceof view.HTMLElement && host.contains(active) && active.matches(field) && !active.closest(promptBar) ? active : null
    }
    const surfaceOf = (active: HTMLElement): HTMLElement | null => {
      let child: HTMLElement | null = active
      while (child && child.parentElement !== host) child = child.parentElement
      return child && !child.matches(".phone-status-bar") ? child : null
    }
    const move = (surface: HTMLElement | null) => {
      if (moved && moved !== surface) moved.style.removeProperty("transform")
      const nextMoved = shifted ? surface : null
      if (nextMoved) {
        moved = nextMoved
        moved.style.transform = `translateY(${-shifted}px)`
      } else {
        if (moved && moved === surface) moved.style.removeProperty("transform")
        moved = null
      }
    }
    const hold = (lock: boolean) => {
      if (lock === held) return
      held = lock
      if (lock) {
        host.style.bottom = "auto"
        host.style.height = height + "px"
      } else {
        host.style.removeProperty("bottom")
        host.style.removeProperty("height")
      }
    }
    const observer = view.MutationObserver ? new view.MutationObserver(() => {
      if (!tracked || (tracked.isConnected && host.contains(tracked))) return
      if (typing()) schedule()
      else release()
    }) : null
    const watch = (active: HTMLElement | null) => {
      tracked = active
      if (!observer) return
      if (active && (held || shifted)) {
        if (!watching) { observer.observe(host, { childList: true, subtree: true }); watching = true }
      } else if (watching) {
        observer.disconnect()
        watching = false
      }
    }
    const release = () => {
      if (frame) { view.cancelAnimationFrame(frame); frame = 0 }
      view.clearTimeout(settle)
      settle = 0
      shifted = 0
      move(null)
      hold(false)
      watch(null)
    }
    const syncBaseline = () => {
      if (view.innerWidth !== width) {
        width = view.innerWidth
        height = view.innerHeight
      } else if (view.innerHeight > height) {
        height = view.innerHeight
      }
    }
    const fit = () => {
      frame = 0
      if (doc.hidden) return
      syncBaseline()
      if (inPrompt(doc.activeElement)) { release(); return }
      const active = typing()
      if (!active) {
        if (view.innerHeight >= height || (tracked && (!tracked.isConnected || !host.contains(tracked)))) release()
        return
      }
      // Hold the height only while the layout viewport has shrunk below the pre-keyboard height; measure after holding so the
      // field's box is its place in the held shell.
      hold(view.innerHeight < height)
      const surface = active.closest(ownViewport) ? null : surfaceOf(active)
      const currentShift = moved && surface === moved ? shifted : 0
      const box = active.getBoundingClientRect()
      const top = box.top + currentShift, bottom = box.bottom + currentShift + clearance
      const inlineStatus = host.style.getPropertyValue("--phone-status-height").trim()
      const status = parseFloat(inlineStatus || (host.dataset.phoneStatusBar === "true" ? view.getComputedStyle(host).getPropertyValue("--phone-status-height") : "")) || 0
      const minTop = Math.max(viewport.offsetTop, status)
      shifted = surface
        ? Math.max(0, Math.min(bottom - (viewport.offsetTop + viewport.height), top - minTop))
        : 0
      // Only a moved surface is transformed: a transform makes it the containing block of its fixed panels.
      move(surface)
      watch(active)
    }
    // After the shell has laid out the resize.
    const schedule = () => { if (!frame) frame = view.requestAnimationFrame(fit) }
    const hasActiveState = () => Boolean(held || moved || tracked || frame || settle)
    const focus = () => {
      if (inPrompt(doc.activeElement)) { if (hasActiveState()) release(); return }
      const active = typing()
      if (!active && !hasActiveState()) return
      if (active && settle) { view.clearTimeout(settle); settle = 0 }
      schedule()
    }
    // Leaving a field releases the shell once the keyboard has closed, so the page does not reflow while it slides away; a
    // keyboard that never reports its close releases it after `settleMs` without overwriting the pre-keyboard height.
    const blur = (event: FocusEvent) => {
      if (inPrompt(event.relatedTarget)) { if (hasActiveState()) release(); return }
      const target = event.target
      const wasField = target instanceof view.HTMLElement && target.matches(field)
      if (!hasActiveState() && !typing() && !wasField) return
      schedule()
      view.clearTimeout(settle)
      settle = view.setTimeout(() => { settle = 0; if (!typing()) release() }, settleMs)
    }
    const onViewportEvent = () => {
      if (doc.hidden) return
      syncBaseline()
      if (!hasActiveState() && !typing()) return
      schedule()
    }
    if (typing()) schedule()
    doc.addEventListener("focusin", focus)
    doc.addEventListener("focusout", blur)
    viewport.addEventListener("resize", onViewportEvent)
    viewport.addEventListener("scroll", onViewportEvent, { passive: true })
    view.addEventListener("resize", onViewportEvent)
    return () => {
      doc.removeEventListener("focusin", focus)
      doc.removeEventListener("focusout", blur)
      viewport.removeEventListener("resize", onViewportEvent)
      viewport.removeEventListener("scroll", onViewportEvent)
      view.removeEventListener("resize", onViewportEvent)
      release()
    }
  }, [host, phone])
}
