// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { markKeyboardLast } from "./input-modality.js"
import { OUT_OF_USE } from "../out-of-use.js"

const modifiers = new Set(["Shift", "Control", "Alt", "Meta"])

/**
 * The kernel's page owns Tab, so a keyboard user would never leave it (WCAG 2.1.2). Escape still goes to the page, and
 * the Tab right after it is left to the viewer: the call says whether this key is that Tab. Returns false for every other key.
 */
export function pageKeyExit(): (event: KeyboardEvent) => boolean {
  let escaped = false
  return event => {
    if (modifiers.has(event.key)) return false
    const leaves = escaped && event.key === "Tab" && !event.ctrlKey && !event.metaKey && !event.altKey
    escaped = event.key === "Escape"
    return leaves
  }
}

const stops = "a[href],area[href],button,input,select,textarea,details>summary:first-of-type,[contenteditable],[tabindex]"
const ACTIVE_BROWSER_PAGE =
  '.kernel-browser-window:not([inert]):not([aria-hidden="true"]) .kernel-browser-layer:not([inert]):not([aria-hidden="true"]) iframe:not([data-mirror-history-parked]):not([inert]), ' +
  '.kernel-browser-window:not([inert]):not([aria-hidden="true"]) .kernel-browser-layer:not([inert]):not([aria-hidden="true"]) canvas.screenshot-kernel-browser-surface:not([hidden])'

function hasComposedAncestor(el: Element, selector: string): boolean {
  for (let at: Element | null = el, depth = 0; at && depth < 64; depth++) {
    if (at.matches?.(selector)) return true
    const root = at.getRootNode?.() as (Node & { host?: Element }) | undefined
    at = at.assignedSlot ?? at.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null)
  }
  return false
}

function isVisibleControl(el: HTMLElement): boolean {
  if (!el.isConnected || hasComposedAncestor(el, `${OUT_OF_USE}, [hidden]`)) return false
  if (el.getClientRects().length === 0) return false
  const vis = el.ownerDocument.defaultView?.getComputedStyle(el)?.visibility
  return vis !== "hidden" && vis !== "collapse"
}

function isFieldsetDisabled(el: HTMLElement): boolean {
  for (let fs = el.closest("fieldset[disabled]"); fs; fs = fs.parentElement?.closest("fieldset[disabled]") ?? null) {
    let firstLegend: Element | null = null
    for (let child = fs.firstElementChild; child; child = child.nextElementSibling) {
      if (child.localName === "legend") { firstLegend = child; break }
    }
    if (!firstLegend || !firstLegend.contains(el)) return true
  }
  return false
}

/** Moves focus to the control after (Shift: before) the page frame in the viewer's own document; with none, the page just lets go. */
export function focusBeyond(frame: HTMLElement, backwards: boolean): void {
  const doc = frame.ownerDocument
  const root = doc.documentElement
  const before: HTMLElement[] = [], after: HTMLElement[] = []
  const visited = new WeakSet<Element>()
  let seenFrame = false
  const walk = (el: Element, depth: number, skipControls: boolean): void => {
    if (depth > 64 || visited.has(el)) return
    visited.add(el)
    if (el === frame) { seenFrame = true; return }
    if (el.hasAttribute("inert") || el.hasAttribute("hidden")) return
    const html = el as HTMLElement
    const isTabStop = html.tabIndex >= 0 || (html.isContentEditable && !el.parentElement?.isContentEditable && el.getAttribute("tabindex") === null)
    if (
      !skipControls &&
      el.matches(stops) &&
      isTabStop &&
      !el.hasAttribute("disabled") &&
      !isFieldsetDisabled(html) &&
      isVisibleControl(html)
    ) {
      (seenFrame ? after : before).push(html)
    }
    if (el.shadowRoot) {
      const skipShadow = el.getAttribute("tabindex") !== null && html.tabIndex < 0
      for (const child of Array.from(el.shadowRoot.children)) walk(child, depth + 1, skipControls || skipShadow)
      return
    }
    if (el.localName === "slot") {
      const assigned = (el as HTMLSlotElement).assignedElements()
      const children = assigned.length ? assigned : Array.from(el.children)
      for (const child of children) walk(child, depth + 1, skipControls)
      return
    }
    for (const child of Array.from(el.children)) walk(child, depth + 1, skipControls)
  }
  if (root) walk(root, 0, false)
  const next = seenFrame ? (backwards ? before[before.length - 1] : after[0]) : undefined
  if (next) next.focus()
  else (doc.activeElement as HTMLElement | null)?.blur()
}

/** F6, the key desktop apps use to move between panes: it leaves the embedded browser for the shell and comes back. */
export const isPaneKey = (event: KeyboardEvent): boolean => event.key === "F6" && !event.ctrlKey && !event.metaKey && !event.altKey

const leftByPaneKey = new WeakMap<Document, HTMLElement>()

function isUsableBrowserPage(el: HTMLElement): boolean {
  return isVisibleControl(el) && !el.closest('[aria-hidden="true"]')
}

/** Moves focus from the page to the shell's Prompt (with none, the control after the page); F6 in the shell then returns to this page. */
export function leavePageByPaneKey(page: HTMLElement): void {
  const doc = page.ownerDocument
  if (!leftByPaneKey.has(doc)) doc.addEventListener("keydown", event => {
    const back = leftByPaneKey.get(doc)
    if (event.defaultPrevented || !isPaneKey(event) || !back) return
    const target = isUsableBrowserPage(back)
      ? back
      : Array.from(doc.querySelectorAll<HTMLElement>(ACTIVE_BROWSER_PAGE)).find(isUsableBrowserPage) ?? null
    if (!target) return
    event.preventDefault(); target.focus()
  })
  leftByPaneKey.set(doc, page)
  // F6 was pressed in the page's own document, which the shell's modality watcher cannot hear: the focus that follows is the keyboard's.
  markKeyboardLast(doc)
  const prompt = doc.querySelector<HTMLElement>("[data-prompt-input]")
  if (prompt && isVisibleControl(prompt)) prompt.focus()
  else focusBeyond(page, false)
}
