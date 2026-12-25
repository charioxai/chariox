// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A key pressed outside any text field goes to the Prompt bar. The platform
// reports facts about the focused element; the model never sees the element.

const nonTextInputTypes = new Set(["button", "checkbox", "color", "file", "hidden", "image", "radio", "range", "reset", "submit"])

export interface FocusedElementFacts {
  tagName?: string
  inputType?: string
  isContentEditable?: boolean
  /** Inside an element with a textbox, combobox or editable role. */
  inTextRole?: boolean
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
}

export function isTextEntry(element: FocusedElementFacts | null | undefined): boolean {
  if (!element) return false
  if (element.isContentEditable || element.inTextRole) return true
  const rawTag = element.tagName
  if (!rawTag) return false
  if (rawTag === "TEXTAREA" || rawTag === "SELECT") return true
  const isInput = rawTag === "INPUT" || (rawTag.length === 5 && rawTag.toUpperCase() === "INPUT")
  if (!isInput) {
    if (rawTag.length !== 8 && rawTag.length !== 6) return false
    const upper = rawTag.toUpperCase()
    return upper === "TEXTAREA" || upper === "SELECT"
  }
  const inputType = element.inputType
  if (!inputType || inputType === "text") return true
  return !nonTextInputTypes.has(inputType) && !nonTextInputTypes.has(inputType.toLowerCase())
}

export function shouldFocusPromptForKey(event: KeyFacts, activeElement: FocusedElementFacts | null | undefined, { modalOpen = false, shortcut = false }: PromptRoutingContext = {}): boolean {
  if (event.defaultPrevented || modalOpen || shortcut || isTextEntry(activeElement)) return false
  const key = event.key || ""
  if (event.metaKey || event.ctrlKey) return !event.altKey && (key === "v" || key === "V")
  return key.length === 1 || key === "Backspace" || key === "Delete" || key === "Dead" || key === "Process"
}

/** Row 1808: Ctrl/Cmd+A outside a text field targets the prompt instead of selecting all shell chrome. */
export function shouldSelectPromptForKey(event: KeyFacts, activeElement: FocusedElementFacts | null | undefined, { modalOpen = false, shortcut = false }: PromptRoutingContext = {}): boolean {
  if (event.defaultPrevented || modalOpen || shortcut || isTextEntry(activeElement)) return false
  if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey) return false
  const key = event.key || ""
  return key === "a" || key === "A"
}
