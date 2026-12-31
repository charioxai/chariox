// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A key pressed outside any text field goes to the Prompt bar. The platform
// reports facts about the focused element; the model never sees the element.

const buttonInputTypes = new Set(["button", "image", "reset", "submit"])
const nonTextControlInputTypes = new Set(["checkbox", "color", "file", "hidden", "radio", "range"])
const blockAllKeyRoles = new Set(["textbox", "searchbox", "combobox", "spinbutton", "slider", "separator", "listbox", "menu", "menubar", "tree", "grid", "dialog", "alertdialog"])
const spaceActivatesRoles = new Set(["button", "link", "tab", "checkbox", "switch", "radio", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "treeitem"])

export interface FocusedElementFacts {
  tagName?: string
  inputType?: string
  isContentEditable?: boolean
  /** Inside an element with a textbox, searchbox, combobox, spinbutton or editable role. */
  inTextRole?: boolean
  /** ARIA role on the focused element, when present. */
  role?: string
  /** True on `<a href>` where Space activates or scrolls rather than typing into the prompt. */
  hasHref?: boolean
  /** Focused inside a terminal, browser surface, note overlay, screenshot editor, dialog, or menu. */
  inProtectedSurface?: boolean
}

export interface KeyFacts {
  key?: string
  /** The physical key (`KeyD`), so Option on a Mac does not change which letter is meant. */
  code?: string
  shiftKey?: boolean
  metaKey?: boolean
  ctrlKey?: boolean
  altKey?: boolean
  defaultPrevented?: boolean
}

export interface PromptRoutingContext {
  modalOpen?: boolean
  shortcut?: boolean
  /** True when the prompt area is hidden on desktop and its draft is empty (blocks Backspace/Delete/Cmd+A from opening an empty float). */
  hiddenEmpty?: boolean
}

function matchTag(rawTag: string | undefined, expected: string): boolean {
  if (!rawTag || rawTag.length !== expected.length) return false
  return rawTag === expected || rawTag.toUpperCase() === expected
}

function lowerRole(role: string | undefined): string | undefined {
  if (!role) return undefined
  return blockAllKeyRoles.has(role) || spaceActivatesRoles.has(role) ? role : role.toLowerCase()
}

export function isTextEntry(element: FocusedElementFacts | null | undefined): boolean {
  if (!element) return false
  if (element.isContentEditable || element.inTextRole) return true
  const role = lowerRole(element.role)
  if (role === "textbox" || role === "searchbox" || role === "combobox" || role === "spinbutton") return true
  const rawTag = element.tagName
  if (!rawTag) return false
  if (rawTag === "TEXTAREA" || rawTag === "SELECT" || rawTag === "IFRAME" || rawTag === "EMBED" || rawTag === "OBJECT") return true
  const isInput = matchTag(rawTag, "INPUT")
  if (!isInput) {
    const len = rawTag.length
    if (len !== 5 && len !== 6 && len !== 8) return false
    const upper = rawTag.toUpperCase()
    return upper === "TEXTAREA" || upper === "SELECT" || upper === "IFRAME" || upper === "EMBED" || upper === "OBJECT"
  }
  const inputType = element.inputType
  if (!inputType || inputType === "text") return true
  if (buttonInputTypes.has(inputType) || nonTextControlInputTypes.has(inputType)) return false
  const lower = inputType.toLowerCase()
  return !buttonInputTypes.has(lower) && !nonTextControlInputTypes.has(lower)
}

function blocksAllPromptKeys(element: FocusedElementFacts | null | undefined): boolean {
  if (!element) return false
  if (element.inProtectedSurface) return true
  const role = lowerRole(element.role)
  if (role && blockAllKeyRoles.has(role)) return true
  if (matchTag(element.tagName, "INPUT")) {
    const inputType = element.inputType
    if (inputType && (nonTextControlInputTypes.has(inputType) || nonTextControlInputTypes.has(inputType.toLowerCase()))) return true
  }
  return false
}

function blocksSpaceForPrompt(element: FocusedElementFacts | null | undefined): boolean {
  if (!element) return false
  const rawTag = element.tagName
  if (matchTag(rawTag, "BUTTON") || matchTag(rawTag, "SUMMARY")) return true
  if (element.hasHref && matchTag(rawTag, "A")) return true
  if (matchTag(rawTag, "INPUT")) {
    const inputType = element.inputType
    if (inputType) {
      if (buttonInputTypes.has(inputType) || nonTextControlInputTypes.has(inputType)) return true
      const lower = inputType.toLowerCase()
      if (buttonInputTypes.has(lower) || nonTextControlInputTypes.has(lower)) return true
    }
  }
  const role = lowerRole(element.role)
  return Boolean(role && spaceActivatesRoles.has(role))
}

/** True when a single-character Alt/Option press produces a printable symbol or accented character rather than a Linux/Windows Alt+letter/digit menu shortcut. */
export function isPrintableAltChar(key: string): boolean {
  return key.length === 1 && !/^[a-z0-9]$/i.test(key)
}

export function shouldFocusPromptForKey(event: KeyFacts, activeElement: FocusedElementFacts | null | undefined, { modalOpen = false, shortcut = false, hiddenEmpty = false }: PromptRoutingContext = {}): boolean {
  if (event.defaultPrevented || modalOpen || shortcut || isTextEntry(activeElement) || blocksAllPromptKeys(activeElement)) return false
  const key = event.key || ""
  if (key === " " && blocksSpaceForPrompt(activeElement)) return false
  if (event.metaKey || event.ctrlKey) return !event.altKey && (key === "v" || key === "V")
  // Bare Alt+letter/digit (Linux/Windows) never opens the prompt; macOS Option dead keys, symbols (@ $ [ { | \), and accents still write.
  if (event.altKey) return key === "Dead" || isPrintableAltChar(key)
  if (hiddenEmpty && (key === "Backspace" || key === "Delete")) return false
  return key.length === 1 || key === "Backspace" || key === "Delete" || key === "Dead" || key === "Process"
}

/** Row 1808: Ctrl/Cmd+A outside a text field targets the prompt instead of selecting all shell chrome. */
export function shouldSelectPromptForKey(event: KeyFacts, activeElement: FocusedElementFacts | null | undefined, { modalOpen = false, shortcut = false, hiddenEmpty = false }: PromptRoutingContext = {}): boolean {
  if (event.defaultPrevented || modalOpen || shortcut || hiddenEmpty || isTextEntry(activeElement) || blocksAllPromptKeys(activeElement)) return false
  if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey) return false
  const key = event.key || ""
  return key === "a" || key === "A"
}
