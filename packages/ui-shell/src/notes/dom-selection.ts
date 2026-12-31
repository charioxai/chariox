// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { NoteWindow } from "@chariox/kernel-client/notes"
import { privateOverlaySelector, protectedSelector } from "../screenshot/protection.js"
import type { NoteSource } from "@chariox/terminal-domain"
import type { NativeSelection, NoteSurface } from "./registry.js"

export type DomNoteTarget = { element: Element; agentId: string | null; native: NativeSelection; surface: NoteSurface }
const elementFor = (node: Node | null) => node instanceof Element ? node : node?.parentElement ?? null
/** Sheets, modals and popups never show the floating "Leave a note" button (row 1842). */
export const sheetOrPopupSelector = '.shell-overlay,dialog,[role="alertdialog"],[aria-modal="true"],[data-phone-sheet],.app-popup,.provider-menu,.session-flyout-panel,.sub-agents-popup,.desk-arrangement-popover,.phone-model-sheet,.phone-room-menu'
const openModalSelector = '[aria-modal="true"],dialog[open]:not([data-modeless])'
/** Prompt bar and window/browser chrome are never note-eligible content (row 2925). */
export const nonContentChromeSelector = '[data-prompt-bar],.prompt-bar,.prompt-box,.window-header,.window-resize-handle,.phone-sheet-controls,.kernel-browser-toolbar,.kernel-browser-bar,.kernel-browser-band'
/** Form inputs are never note-eligible targets (rows 1929, 2925). */
const fieldSelector = 'input,textarea,select'
/** What the person operates or types into is not content of an App or a page: no note on it (row 1929). */
const controlSelector = 'button,input,textarea,select,label,summary,[contenteditable]:not([contenteditable="false"]),'
  + ['button', 'textbox', 'searchbox', 'combobox', 'tab', 'switch', 'checkbox', 'radio', 'slider', 'menu', 'menubar', 'listbox', 'toolbar'].map(role => `[role="${role}"]`).join(",")
  + ',' + nonContentChromeSelector
const windowFrameSelector = '.window-frame:not([hidden]):not([inert])'
const windowBodySelector = '.window-body:not([hidden]):not([inert])'
const subwindowSelector = '.tab-subwindow:not([hidden]):not([inert])'
const standalonePaneSelector = '[data-agent-id].freeform-agent-pane:not([hidden]):not([inert])'
export function hasOpenNoteBlockingModal(doc: Document = document): boolean {
  for (const modal of doc.querySelectorAll(openModalSelector)) {
    if (!modal.closest('[hidden],[inert],[aria-hidden="true"]') && !modal.closest(privateOverlaySelector)) return true
  }
  return false
}
/** Resolves the single visible window-content root enclosing both endpoints, or null if outside window content. */
function windowContentRoot(start: Element, end: Element): Element | null {
  const frame = start.closest(windowFrameSelector)
  if (frame) {
    if (end.closest(windowFrameSelector) !== frame) return null
    if (frame.querySelector('.window-body')) {
      const body = start.closest(windowBodySelector)
      if (!body || !frame.contains(body) || end.closest(windowBodySelector) !== body) return null
      const sub = start.closest(subwindowSelector)
      if (sub) return body.contains(sub) && end.closest(subwindowSelector) === sub ? sub : null
      if (end.closest(subwindowSelector)) return null
      return body
    }
    return frame
  }
  const pane = start.closest(standalonePaneSelector)
  if (pane && pane.contains(end)) return pane
  return null
}
const stableSelector = '[data-vault-panel],[data-extensions-panel],[data-slices-panel],[data-note-surface-id],[data-entry-key],[data-render-key],[data-workflow-node-id],[data-id],[id]'
function stableId(element: Element): string {
  for (const key of ["data-note-surface-id", "data-entry-key", "data-render-key", "data-workflow-node-id", "data-id", "id"]) {
    const value = element.getAttribute(key)
    if (value) return key + ":" + value
  }
  // Deterministic structural identity for chrome without a model-owned ID.
  const path: string[] = []
  for (let node: Element | null = element; node && node !== document.body; node = node.parentElement) {
    path.unshift(node.tagName.toLowerCase() + ":" + Array.from(node.parentElement?.children ?? []).indexOf(node))
  }
  return path.join("/") || "body"
}
/** Does the marked text take in words of a control? A triple click ends at the start of whatever follows, without a word of it. */
function marksControl(range: Range, end: Element): boolean {
  const first = elementFor(range.startContainer)?.closest(controlSelector), last = end.closest(controlSelector)
  return [first, last].some(control => {
    if (!control) return false
    const words = document.createRange()
    words.selectNodeContents(control)
    if (control.contains(range.startContainer)) words.setStart(range.startContainer, range.startOffset)
    if (control.contains(range.endContainer)) words.setEnd(range.endContainer, range.endOffset)
    return words.toString().trim() !== ""
  })
}
export function readDomNoteTarget(sessionId: string | null = null): DomNoteTarget | null {
  if (hasOpenNoteBlockingModal()) return null
  const active = document.activeElement
  if ((active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement)
    && active.selectionStart !== null && active.selectionStart !== active.selectionEnd) return null
  const selection = window.getSelection()
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return null
  const range = selection.getRangeAt(0), start = elementFor(range.startContainer), end = elementFor(range.endContainer)
  if (!start || !end || !start.isConnected || !end.isConnected
    || start.closest(privateOverlaySelector + "," + sheetOrPopupSelector + "," + nonContentChromeSelector + "," + fieldSelector)
    || end.closest(privateOverlaySelector + "," + sheetOrPopupSelector + "," + nonContentChromeSelector + "," + fieldSelector)
    || marksControl(range, end)) return null
  const contentRoot = windowContentRoot(start, end)
  if (!contentRoot) return null
  const pane = start.closest('[data-agent-id].freeform-agent-pane')
  if (pane && !pane.contains(end)) return null
  const closestStable = start.closest(stableSelector)
  const closestBlock = start.closest('section,article,main,dialog,aside')
  const element = (closestStable && contentRoot.contains(closestStable) ? closestStable : null)
    ?? (closestBlock && contentRoot.contains(closestBlock) ? closestBlock : null)
    ?? contentRoot
  if (!element.contains(end)) return null
  // The static Vault header is public chrome. Credential content remains
  // protected; screenshots mask the entire panel regardless of this exception.
  const vault = start.closest('[data-vault-panel]'), publicVaultHeader = start.closest('.vault-panel-header')
  const publicVaultRange = Boolean(vault && publicVaultHeader?.contains(end)
    && !vault.matches('[data-chariox-observation-protected],[data-sensitive],[data-screenshot-sensitive],[data-credential-field]'))
  // Public endpoints must not admit private overlay text or neighboring secrets.
  for (const node of document.querySelectorAll(protectedSelector + ',' + privateOverlaySelector + ',iframe,frame')) {
    if (node === vault && publicVaultRange) continue
    if (range.intersectsNode(node)) return null
  }
  for (const node of [start, end]) {
    const protectedAncestor = node.closest(protectedSelector)
    if (protectedAncestor && !(protectedAncestor === vault && publicVaultRange)) return null
    const style = getComputedStyle(node)
    if (style.display === "none" || style.visibility === "hidden") return null
  }
  const exact = range.toString()
  if (!exact.trim() || new TextEncoder().encode(exact).length > 16384 || exact.includes('\0')) return null
  const box = range.getBoundingClientRect()
  if (box.width <= 0 || box.height <= 0) return null
  return makeTarget(element, exact, { x: box.x, y: box.y, width: box.width, height: box.height }, sessionId)
}
function makeTarget(element: Element, exact: string, box: NativeSelection["box_css"], sessionId: string | null): DomNoteTarget | null {
  const pane = element.closest('[data-agent-id].freeform-agent-pane')
  const id = stableId(element), agentId = pane?.getAttribute('data-agent-id') ?? null
  const kind = agentId ? "agent_transcript" : element.closest("[data-vault-panel]") ? "vault" : element.closest("[data-extensions-panel]") ? "extensions"
    : element.closest("[data-slices-panel]") ? "slices" : element.closest('[data-workflow-node-id],.react-flow,[data-workflow-inspector-side-panel]') ? "workflow" : "web_panel"
  const scope = agentId ?? location.pathname
  const windowId = `web:${kind}:${scope}`
  if (windowId.length > 512 || id.length > 512) return null
  const noteWindow: NoteWindow = agentId && sessionId ? { kind: "terminal", session_id: sessionId, window_id: windowId }
    : { kind: "panel", window_id: windowId }
  const native: NativeSelection = { anchor: { window: noteWindow, url: null, document_id: id, hint: kind,
    quote: { exact, prefix: "", suffix: "" } }, box_css: box }
  // Which kernel object holds the text: an agent message (session + turn) or a plain panel.
  const turn = element.closest("[data-turn-key]")?.getAttribute("data-turn-key")?.replace(/:segment-\d+$/, "")
  const source: NoteSource = agentId
    ? { kind: "agent", agent_id: agentId, session_id: sessionId ?? undefined, turn_id: turn ?? undefined }
    : { kind: "panel", title: document.title || undefined }
  return { element, agentId, native, surface: { window: noteWindow, source, page: { width: innerWidth, height: innerHeight },
    rendered: { x: 0, y: 0, width: innerWidth, height: innerHeight },
    selection: async () => {
      const current = readDomNoteTarget(sessionId)
      return current && JSON.stringify(current.surface.window) === JSON.stringify(noteWindow)
        && current.element === element ? current.native : null
    } } }
}
