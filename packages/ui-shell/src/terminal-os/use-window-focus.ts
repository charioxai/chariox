// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, type RefObject } from "react"

import type { Desk } from "@chariox/terminal-os-model"

import { outOfReach } from "./out-of-reach.js"

// When a press has been answered: after the menus and dialogs that hand the focus back themselves, and again for an answer the machine takes longer for. The next press ends the wait.
const answeredMs = [120, 400, 1200, 2500]
// The window itself: an App inside a window carries the id of its tab, which is another one once the tab was moved into this window.
const windowFrame = ".window-frame"
const openLayers = ".shell-overlay, [role='dialog'], [role='menu'], [role='listbox'].provider-menu"

const away = `${outOfReach}, [hidden]`

// A menu may stay in the page while it is closed; only one on the screen keeps the keyboard for itself.
const layerOpen = (doc: Document) => [...doc.querySelectorAll(openLayers)].some(layer => !layer.closest(away))

/**
 * A control that goes away with what it does (a window that closes, a row that is hidden, a button its own press replaces) takes the focus
 * with it, and the browser then leaves the keyboard on nothing. It goes to the nearest place around that control that is still there, else to
 * the window in front, else to the Desktop. A focus that is somewhere stays, and so does a page the person has not put it anywhere on.
 */
export function useWindowFocus(area: RefObject<HTMLElement | null>, desk: Desk, active: boolean): void {
  const front = useRef(desk.focusedWindowId)
  front.current = desk.focusedWindowId
  const around = useRef<readonly HTMLElement[]>([])
  const lastPress = useRef<Element | null>(null)
  /** What this press switched off while it did its work; a field that only put the keyboard down is not in here. */
  const switchedOff = useRef<HTMLElement | null>(null)
  /** The place that has the keyboard while that control is still off. */
  const standIn = useRef<HTMLElement | null>(null)
  const restore = useRef((_pressed?: Node | null, _own?: HTMLElement | null) => {})
  restore.current = (pressed, own) => {
    const desktop = area.current, doc = desktop?.ownerDocument
    if (!active || !desktop || !doc) return
    const at = doc.activeElement, waiting = switchedOff.current
    if (at && at !== standIn.current && at !== doc.body && !at.closest(away)) return
    // The dock of a phone goes away by its style alone.
    const usable = (node: HTMLElement) => node.isConnected && !node.closest(away) && node.checkVisibility?.({ visibilityProperty: true }) !== false
    // Whatever takes the keyboard in a window behind brings that window forward again.
    const inFront = (node: HTMLElement) => { const frame = node.closest<HTMLElement>(windowFrame); return !frame || frame.dataset.windowId === front.current }
    if (at && at === standIn.current && at !== doc.body) {
      if (waiting && pressed && waiting.contains(pressed) && usable(waiting) && !waiting.matches(":disabled") && inFront(waiting)) waiting.focus({ preventScroll: true })
      if (doc.activeElement !== at || !at.closest(away)) return
    }
    const [control] = around.current
    if (control && control !== desktop && usable(control) && !control.matches(":disabled")) {
      // Switched off while it did its work, it lost the keyboard and has it again. Otherwise it put the keyboard down on purpose (a swipe, Escape), or a press elsewhere did.
      const itself = !control.matches(windowFrame) && !!pressed && control.contains(pressed)
      if (!itself) { if (own && inFront(own) && usable(own)) own.focus({ preventScroll: true }); return }
      if (switchedOff.current !== control) return
      if (inFront(control)) { control.focus({ preventScroll: true }); return }
    }
    const near = around.current.find(node => node !== control && node !== desktop && node.hasAttribute("tabindex") && inFront(node) && usable(node))
    const windows = [...desktop.querySelectorAll<HTMLElement>(windowFrame)]
    const place = near ?? (own && inFront(own) && usable(own) ? own : undefined) ?? windows.find(node => node.dataset.windowId === front.current && usable(node)) ?? desktop
    place.focus({ preventScroll: true })
    if (switchedOff.current) standIn.current = place
  }
  useEffect(() => {
    const doc = area.current?.ownerDocument, view = doc?.defaultView
    if (!active || !doc || !view) return
    const timers = new Set<number>()
    const watch = new view.MutationObserver(() => { const [control] = around.current; if (control?.matches(":disabled")) switchedOff.current = control })
    const focused = (event: FocusEvent) => {
      const path: HTMLElement[] = []
      for (let node = event.target as HTMLElement | null; node?.parentElement; node = node.parentElement) path.push(node)
      around.current = path
    }
    const pressed = (event: Event) => {
      if (event.type === "keydown" && !/^(?:Enter| |Escape|Delete|Backspace)$/.test((event as KeyboardEvent).key)) return
      const target = event.target as (Node & { closest?: Element["closest"] }) | null
      lastPress.current = typeof target?.closest === "function" ? (target as unknown as Element) : target?.parentElement ?? null
      // The person has gone on: what an earlier press still wanted to give back would pull the keyboard away from here.
      for (const timer of timers) view.clearTimeout(timer)
      timers.clear()
      switchedOff.current = standIn.current = null
      watch.disconnect(); watch.observe(doc.body, { subtree: true, attributes: true, attributeFilter: ["disabled"] })
      const menu = lastPress.current?.closest<HTMLElement>("[role='menu'], [role='dialog']")
      // A finger puts the keyboard nowhere when it presses a button: the window it pressed in keeps it, also when the pressed row is gone by then.
      const own = lastPress.current?.closest<HTMLElement>(windowFrame) ?? null
      for (const wait of answeredMs) {
        const timer = view.setTimeout(() => {
          timers.delete(timer)
          if (timers.size === 0) watch.disconnect()
          if (!layerOpen(doc)) restore.current(event.target as Node | null, own)
          // A list inside an open menu that took the pressed row away: the keyboard stays in that menu.
          else if (menu && doc.activeElement === doc.body && menu.isConnected && !menu.closest(away)) {
            if (!menu.hasAttribute("tabindex")) menu.tabIndex = -1
            menu.focus({ preventScroll: true })
          }
        }, wait)
        timers.add(timer)
      }
    }
    doc.addEventListener("focusin", focused)
    doc.addEventListener("click", pressed, true)
    doc.addEventListener("keydown", pressed, true)
    return () => {
      for (const timer of timers) view.clearTimeout(timer)
      watch.disconnect()
      doc.removeEventListener("focusin", focused)
      doc.removeEventListener("click", pressed, true)
      doc.removeEventListener("keydown", pressed, true)
    }
  }, [area, active])
  // A window opened or brought forward from the dock, the bar or the list of agents takes the keyboard with it, unless its own content already has it.
  const inFront = useRef(desk.focusedWindowId)
  useEffect(() => {
    if (inFront.current === desk.focusedWindowId) return
    inFront.current = desk.focusedWindowId
    const desktop = area.current, focus = desktop?.ownerDocument.activeElement
    const at = focus && focus !== desktop?.ownerDocument.body ? focus : lastPress.current
    if (!active || !desktop || !at?.closest(".dock, .system-bar, .agents-panel") || at.matches("input, textarea") || layerOpen(desktop.ownerDocument)) return
    const frame = [...desktop.querySelectorAll<HTMLElement>(windowFrame)].find(node => node.dataset.windowId === desk.focusedWindowId)
    if (frame && !frame.closest(away)) frame.focus({ preventScroll: true })
  }, [area, active, desk.focusedWindowId])
  // The windows themselves: at once, also when something else than a press took one away.
  const shown = `${desk.id} ${desk.focusedWindowId} ${desk.windows.map(frame => `${frame.id}:${frame.minimized ? "away" : ""}`).join(" ")}`
  const before = useRef(shown)
  useEffect(() => {
    if (before.current === shown) return
    before.current = shown
    restore.current()
  }, [shown])
}
