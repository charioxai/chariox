// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// (BROWSER-UX-14): Chrome history keyboard shortcuts.
// The kernel keeps Alt-arrow as page input (macOS Option-arrow moves the caret), so the client
// maps platform history chords (Alt+Arrow on non-Mac, Cmd+[/] and non-editing Cmd+Arrow on Mac,
// plus BrowserBack/BrowserForward keys on every platform) to explicit history requests.
const NON_TEXT_INPUT_TYPES = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
])

type HistoryShortcutEvent = {
  key: string
  altKey: boolean
  ctrlKey: boolean
  metaKey: boolean
  shiftKey: boolean
  target?: EventTarget | null
  composedPath?: () => EventTarget[]
}

function isEditableTarget(event: HistoryShortcutEvent): boolean {
  const raw = event.composedPath?.()[0] ?? event.target ?? null
  if (!raw || typeof raw !== "object") return false
  const node = raw as { nodeType?: number; parentElement?: Element | null }
  let cur: Element | null = node.nodeType === 1 ? (raw as Element) : node.parentElement ?? null
  if (!cur) return false
  const tag = cur.localName?.toLowerCase() ?? cur.tagName?.toLowerCase() ?? ""
  if (tag === "textarea") return true
  if (tag === "input") {
    const type = (cur.getAttribute?.("type") ?? (cur as HTMLInputElement).type ?? "text").trim().toLowerCase()
    return !NON_TEXT_INPUT_TYPES.has(type)
  }
  const ice = (cur as HTMLElement).isContentEditable
  if (typeof ice === "boolean") return ice
  if ((cur.ownerDocument as { designMode?: string } | null)?.designMode?.toLowerCase() === "on") return true
  while (cur) {
    const attr = cur.getAttribute?.("contenteditable")
    if (attr !== null && attr !== undefined) {
      const value = attr.trim().toLowerCase()
      if (value === "false") return false
      if (value === "" || value === "true" || value === "plaintext-only") return true
    }
    cur = cur.parentElement
  }
  return false
}

export function historyShortcut(event: HistoryShortcutEvent): "back" | "forward" | null {
  if (!event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
    if (event.key === "BrowserBack") return "back"
    if (event.key === "BrowserForward") return "forward"
    return null
  }
  if (event.ctrlKey || event.shiftKey) return null
  const mac = /Mac|iPhone|iPad/.test(globalThis.window?.navigator.platform ?? "")
  if (mac) {
    if (!event.metaKey || event.altKey) return null
    if (event.key === "[") return "back"
    if (event.key === "]") return "forward"
    if ((event.key === "ArrowLeft" || event.key === "ArrowRight") && !isEditableTarget(event)) {
      return event.key === "ArrowLeft" ? "back" : "forward"
    }
    return null
  }
  if (!event.altKey || event.metaKey) return null
  return event.key === "ArrowLeft" ? "back" : event.key === "ArrowRight" ? "forward" : null
}

/** The mirrored page's document cannot reach the view's key handler; it asks through this bubbling event on the mirror container. */
export const browserHistoryEvent = "kernel-browser-history"
