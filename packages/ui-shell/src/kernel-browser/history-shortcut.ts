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
  isComposing?: boolean
  keyCode?: number
  target?: EventTarget | null
  composedPath?: () => EventTarget[]
}

function parentOrHost(node: { parentElement?: Element | null; parentNode?: Node | null; getRootNode?: () => Node }): Element | null {
  if (node.parentElement) return node.parentElement
  const parent = node.parentNode as { nodeType?: number; host?: Element | null } | null | undefined
  if (parent?.nodeType === 1) return parent as unknown as Element
  if (parent?.host) return parent.host
  const root = node.getRootNode?.() as { host?: Element | null } | undefined
  return root?.host ?? null
}

function isEditableTarget(event: HistoryShortcutEvent): boolean {
  const raw = event.composedPath?.()[0] ?? event.target ?? null
  if (!raw || typeof raw !== "object") return false
  const node = raw as { nodeType?: number; parentElement?: Element | null; parentNode?: Node | null; getRootNode?: () => Node }
  let cur: Element | null = node.nodeType === 1 ? (raw as Element) : parentOrHost(node)
  if (!cur) return false
  const tag = cur.localName?.toLowerCase() ?? cur.tagName?.toLowerCase() ?? ""
  if (tag === "textarea") return true
  if (tag === "input") {
    const type = (cur.getAttribute?.("type") ?? (cur as HTMLInputElement).type ?? "text").trim().toLowerCase()
    return !NON_TEXT_INPUT_TYPES.has(type)
  }
  if ((cur as HTMLElement).isContentEditable === true) return true
  if ((cur.ownerDocument as { designMode?: string } | null)?.designMode?.toLowerCase() === "on") return true
  while (cur) {
    const attr = cur.getAttribute?.("contenteditable")
    if (attr !== null && attr !== undefined) {
      const value = attr.trim().toLowerCase()
      if (value === "false") return false
      if (value === "" || value === "true" || value === "plaintext-only") return true
    }
    cur = parentOrHost(cur)
  }
  return false
}

export function historyShortcut(event: HistoryShortcutEvent): "back" | "forward" | null {
  if (event.isComposing || event.key === "Process" || event.keyCode === 229) return null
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
