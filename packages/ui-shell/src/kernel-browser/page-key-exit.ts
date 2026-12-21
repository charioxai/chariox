// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { markKeyboardLast } from "./input-modality.js"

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

const stops = "a[href],button,input,select,textarea,[tabindex]"
const ACTIVE_BROWSER_PAGE =
  '.kernel-browser-window:not([inert]):not([aria-hidden="true"]) .kernel-browser-layer:not([inert]):not([aria-hidden="true"]) iframe:not([data-mirror-history-parked]):not([inert]), ' +
  '.kernel-browser-window:not([inert]):not([aria-hidden="true"]) .kernel-browser-layer:not([inert]):not([aria-hidden="true"]) canvas.screenshot-kernel-browser-surface:not([hidden])'

function isVisibleControl(el: HTMLElement): boolean {
  if (!el.isConnected || el.closest("[inert],[hidden]")) return false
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
  const side = backwards ? 2 : 4 // DOCUMENT_POSITION_PRECEDING / _FOLLOWING
  const beyond = [...doc.querySelectorAll<HTMLElement>(stops)].filter(
    item => item.tabIndex >= 0 && !item.hasAttribute("disabled") && !isFieldsetDisabled(item) && isVisibleControl(item) && !frame.contains(item) && (frame.compareDocumentPosition(item) & side),
  )
  const next = backwards ? beyond[beyond.length - 1] : beyond[0]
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
