// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { flushSync } from "react-dom"
import { useEffect, useLayoutEffect, useMemo, useRef, type RefObject } from "react"
import { acquirePhoneOverlay } from "./phone-overlay.js"
import { useCompact } from "./use-compact.js"
import { outOfReach } from "./out-of-reach.js"
import { useOutsidePressDismiss } from "./dismiss-gesture.js"

const isInert = (node: HTMLElement) => {
  for (let at: HTMLElement | null = node; at; at = at.parentElement) if (at.inert) return true
  return false
}

/** The menus whose rows open a second level: the pane's options and the Room panel's agent details, as the prototype's `compact` choices. */
export const submenuParents = ".agent-options-menu, .session-flyout-panel, .prompt-plus-menu"

/** True when a matched modal or sheet is still interactive, not hidden, inert, or animating out (`data-leaving`). */
function isActiveModal(element: Element): boolean {
  if (element.closest("[data-leaving], [inert], [hidden]")) return false
  for (let at: Element | null = element; at; at = at.parentElement) {
    if ("inert" in at && (at as HTMLElement).inert) return false
  }
  return true
}

/** True when CSS owns fixed bottom-sheet geometry for this menu: its PhoneSheet marks it before the menu is placed. A menu without one is placed at its control, on a phone too. */
export function isPhoneSheetMenu(menu: HTMLElement): boolean {
  return menu.hasAttribute("data-phone-sheet")
}

/** Marks the menu a list lies in, so that menu stops blurring by itself: a blurred menu would frame and cut off the list placed beside it. */
function markHolder(menu: HTMLElement): () => void {
  const holder = menu.parentElement
  if (!holder?.matches(".provider-menu, .session-flyout-panel")) return () => {}
  holder.setAttribute("data-has-list", "")
  // One list can open while the one before it is still closing.
  return () => { if (![...holder.children].some(child => child !== menu && child.matches(".agent-option-submenu"))) holder.removeAttribute("data-has-list") }
}

/** The prototype's flyout, anchored to its control (its start edge, or its end edge with `alignEnd`) and flipped at the viewport edge; "above" always draws it over the control, and "beside" puts it at the side of the menu that holds the control. */
export function useChoiceMenu(anchor: HTMLElement | null, panel: RefObject<HTMLElement | null>, close: () => void, revision: unknown = null, placement: "auto" | "above" | "beside" | "beside-bottom" = "auto", takeFocus = true, alignEnd = false, returnFocus: HTMLElement | null = null, onHome?: () => void, outsideIgnoreSelector?: string) {
  const compact = useCompact()
  const closeRef = useRef(close)
  closeRef.current = close
  const homeCloseRef = useRef<() => void>(onHome ?? close)
  homeCloseRef.current = onHome ?? close
  const anchorPrompt = useMemo(() => {
    const box = anchor?.closest<HTMLElement>(".prompt-box") ?? null
    const bar = box?.parentElement?.classList.contains("prompt-bar") ? box.parentElement : null
    return { box, bar }
  }, [anchor])
  useLayoutEffect(() => {
    const menu = panel.current, view = anchor?.ownerDocument.defaultView
    if (!anchor || !menu || !view) return
    const scrollOptions = { capture: true, passive: true } as const
    const position = () => {
      // On phone, [data-phone-sheet] pins fixed bottom-sheet geometry via CSS; skip desktop anchor measurements and forced layouts.
      if (isPhoneSheetMenu(menu)) return
      const rect = anchor.getBoundingClientRect(), edge = 8, gap = 5
      // A kiosk shell contains fixed descendants below its status bar. Anchor rectangles are viewport-relative.
      const vw = view.innerWidth, vh = view.innerHeight
      const shell = menu.closest(".phone-status-bar + .shell")?.getBoundingClientRect()
      const inset = shell?.top ?? 0
      const origin = menu.closest(".shell-overlay")?.getBoundingClientRect() ?? shell
      const parent = (placement === "beside" || placement === "beside-bottom") ? anchor.closest(submenuParents) : null
      if (parent) {
        // A row's choices sit beside its menu, level with the row, on the other side when the viewport has no room.
        const side = parent.getBoundingClientRect(), edge = gap, right = side.right + gap
        menu.style.maxHeight = `${Math.max(0, vh - inset - edge * 2)}px`
        const mw = menu.offsetWidth, mh = menu.offsetHeight
        const top = placement === "beside-bottom" ? side.bottom - mh : rect.top
        menu.style.left = `${Math.max(edge, right + mw <= vw - edge ? right : side.left - mw - gap) - (origin?.left ?? 0)}px`
        menu.style.top = `${Math.max(inset + edge, Math.min(vh - mh - edge, top)) - (origin?.top ?? 0)}px`
        return
      }
      const floatingBox = anchorPrompt.box && anchorPrompt.bar?.dataset.desktopHidden === "true" && anchorPrompt.bar.dataset.desktopFloating === "true"
        ? anchorPrompt.box
        : null
      const floatingRect = floatingBox?.getBoundingClientRect() ?? null
      const upwardEdge = floatingRect ? Math.min(rect.top, floatingRect.top) : rect.top
      const downwardEdge = floatingRect ? Math.max(rect.bottom, floatingRect.bottom) : rect.bottom
      const below = vh - downwardEdge - gap - edge, above = upwardEdge - gap - edge - inset
      const anchorWidth = Math.ceil(rect.width)
      if (anchorWidth > 0 && menu.offsetWidth < anchorWidth) menu.style.minWidth = `${anchorWidth}px`
      const down = placement === "auto" && (menu.scrollHeight <= below || below >= above)
      menu.style.maxHeight = `${Math.max(0, down ? below : above)}px`
      const mw = menu.offsetWidth, mh = down ? 0 : menu.offsetHeight
      menu.style.left = `${Math.max(edge, Math.min(alignEnd ? rect.right - mw : rect.left, vw - mw - edge)) - (origin?.left ?? 0)}px`
      menu.style.top = `${(down ? downwardEdge + gap : Math.max(inset + edge, upwardEdge - gap - mh)) - (origin?.top ?? 0)}px`
    }
    let observer: ResizeObserver | null = null
    let scrollAttached = false
    const attachDesktop = () => {
      if (!observer && typeof view.ResizeObserver === "function") {
        observer = new view.ResizeObserver(position)
        observer.observe(menu); observer.observe(anchor)
      }
      if (!scrollAttached) {
        anchor.ownerDocument.addEventListener("scroll", position, scrollOptions)
        scrollAttached = true
      }
    }
    const detachDesktop = () => {
      observer?.disconnect(); observer = null
      if (scrollAttached) {
        anchor.ownerDocument.removeEventListener("scroll", position, scrollOptions)
        scrollAttached = false
      }
    }
    const onResize = () => {
      if (isPhoneSheetMenu(menu)) { detachDesktop(); return }
      attachDesktop()
      position()
    }
    const phoneSheet = isPhoneSheetMenu(menu)
    // Compact choice dropdowns without a PhoneSheet (e.g. PhoneBar window/more, BrowserAudioPill)
    // register as phone overlays so home swipe lifts over them and dismisses them cleanly.
    const terminalHost = compact && !phoneSheet
      ? (menu.closest<HTMLElement>(".terminal-os") ?? anchor.closest<HTMLElement>(".terminal-os"))
      : null
    const releasePhoneOverlay = terminalHost ? acquirePhoneOverlay(terminalHost, () => { homeCloseRef.current() }) : null
    const unmark = phoneSheet ? null : markHolder(menu)
    if (!phoneSheet) {
      position()
      attachDesktop()
    }
    // On phone, PhoneSheetControls owns initial focus in a passive effect so opening a sheet never forces layout inside click.
    if (takeFocus && !phoneSheet && (!menu.contains(anchor.ownerDocument.activeElement) || menu === anchor.ownerDocument.activeElement)) {
      const current = menu.querySelector<HTMLElement>('[aria-checked="true"]:not(:disabled)') ?? menu.querySelector<HTMLElement>("button:not(:disabled)")
      ;(current ?? menu).focus()
    }
    const onFloatingPromptClosed = () => { closeRef.current() }
    anchorPrompt.bar?.addEventListener("chariox:floating-prompt-closed", onFloatingPromptClosed)
    view.addEventListener("resize", onResize)
    return () => { anchorPrompt.bar?.removeEventListener("chariox:floating-prompt-closed", onFloatingPromptClosed); releasePhoneOverlay?.(); unmark?.(); detachDesktop(); view.removeEventListener("resize", onResize) }
  }, [anchor, anchorPrompt, panel, revision, placement, takeFocus, alignEnd, compact])
  useMenuKeys(anchor, panel, close, true, returnFocus, outsideIgnoreSelector)
}

/** Shared dismissal and keyboard behavior for choice lists and their parent menus. */
export function useMenuKeys(anchor: HTMLElement | null, panel: RefObject<HTMLElement | null>, close: () => void, navigation = true, returnFocus: HTMLElement | null = null, outsideIgnoreSelector?: string) {
  const dismissedOutsideRef = useRef(false)
  useOutsidePressDismiss(
    () => anchor?.ownerDocument,
    Boolean(anchor),
    target => {
      // A phone bottom-sheet scrim dismisses on click so touch taps are absorbed and never tap through to underlying controls.
      if (target?.closest?.("[data-appearance-scrim], [data-phone-menu-scrim]")) { dismissedOutsideRef.current = true; return true }
      // The bottom home edge owns the phone home swipe and dismisses overlays on commit via acquirePhoneOverlay; do not close before touchstart runs.
      if (target?.closest?.(".phone-home-edge")) return true
      return Boolean(
        panel.current?.contains(target)
        || anchor?.contains(target)
        || (outsideIgnoreSelector && target?.closest?.(outsideIgnoreSelector)),
      )
    },
    () => { dismissedOutsideRef.current = true; close() },
  )
  useEffect(() => {
    if (!anchor) return
    const doc = anchor.ownerDocument
    const opener = returnFocus ?? anchor
    const dismiss = () => { opener.focus(); close() }
    dismissedOutsideRef.current = false
    let typed = "", typedAt = 0
    const key = (event: KeyboardEvent) => {
      if (event.defaultPrevented || ((event.key === "Escape" || event.key === "Tab") && anchor.contains(doc.activeElement) && (doc.activeElement as Element)?.matches("input, textarea, select, [contenteditable=true]"))) return
      // A phone sheet owns Tab throughout, including while its anchored choices are open.
      if (event.key === "Tab" && panel.current?.hasAttribute("data-phone-sheet")) return
      const modal = [...doc.querySelectorAll(".shell-overlay > [aria-modal='true']")].filter(isActiveModal).at(-1)
      if (modal && !modal.contains(anchor) && !modal.contains(panel.current)) return
      const dialog = (event.target as Element | null)?.closest?.('[role="dialog"]')
      if (dialog && dialog !== panel.current && panel.current?.contains(dialog)) return
      const focusedMenu = (doc.activeElement as Element | null)?.closest('[role="menu"]')
      const parentMenu = focusedMenu?.parentElement?.closest('[role="menu"]')
      if (!navigation && focusedMenu?.matches(".agent-option-submenu") && focusedMenu !== panel.current) return
      // A wrapper owns its first menu level; nested menus handle their own keys.
      if (focusedMenu && !anchor.contains(focusedMenu) && !focusedMenu.contains(anchor) && (!panel.current?.contains(focusedMenu) || panel.current.contains(parentMenu ?? null))) return
      if (event.key === "Escape") {
        const active = doc.activeElement as HTMLInputElement | null
        if (active?.matches("input[data-model-search]") && active.value) return
        event.preventDefault(); event.stopPropagation(); dismiss(); return
      }
      if (!navigation) return
      const menu = panel.current
      if (!menu?.contains(doc.activeElement) || (doc.activeElement as Element)?.matches("input, textarea, select, [contenteditable=true]")) return
      const buttons = [...menu.querySelectorAll<HTMLElement>('button:not(:disabled), a[role="menuitem"]')]
      const index = buttons.indexOf(doc.activeElement as HTMLElement)
      let next: number | null = null
      if (event.key === "ArrowDown") next = (index + 1) % buttons.length
      if (event.key === "ArrowUp") next = (index + buttons.length - 1) % buttons.length
      if (event.key === "Home") next = 0
      if (event.key === "End") next = buttons.length - 1
      if (next !== null) { event.preventDefault(); event.stopPropagation(); buttons[next]?.focus(); return }
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault(); event.stopPropagation()
        // A newly opened popup owns focus; return to the opener only when nothing replaced the closed menu.
        flushSync(() => buttons[index]?.click())
        const remaining = panel.current
        if (!remaining?.isConnected) { if (doc.activeElement === doc.body) opener.focus() }
        else if (!doc.activeElement || doc.activeElement === doc.body) (remaining.querySelector<HTMLElement>('[aria-checked="true"]:not(:disabled)') ?? remaining.querySelector<HTMLElement>("button:not(:disabled)") ?? remaining).focus()
      }
      if (event.key === "Tab") { event.preventDefault(); close(); opener.focus() }
      if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
        const now = Date.now(), letter = event.key.toLowerCase()
        typed = now - typedAt > 500 ? letter : typed + letter; typedAt = now
        const search = [...buttons.slice(index + 1), ...buttons.slice(0, index + 1)]
        const match = search.find(button => button.textContent?.trim().toLowerCase().startsWith(typed))
          ?? (typed.split("").every(value => value === letter) ? search.find(button => button.textContent?.trim().toLowerCase().startsWith(letter)) : undefined)
        if (match) { event.preventDefault(); event.stopPropagation(); match.focus() }
      }
    }
    doc.addEventListener("keydown", key, true)
    return () => {
      doc.removeEventListener("keydown", key, true)
      const modal = [...doc.querySelectorAll(".shell-overlay > [aria-modal='true'], [data-phone-sheet]")].filter(isActiveModal).at(-1)
      if (!dismissedOutsideRef.current && !panel.current?.isConnected && doc.activeElement === doc.body && !opener.closest(".shell[data-phone-window='true'] .dock") && !opener.closest(outOfReach) && !isInert(opener) && (!modal || modal.contains(opener))) opener.focus({ preventScroll: true })
    }
  }, [anchor, panel, close, navigation, returnFocus])
}
