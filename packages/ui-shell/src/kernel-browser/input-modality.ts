// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Whether the keyboard or a pointer was used last in a document. A text field matches :focus-visible after a click too, so the
// Prompt's focus ring follows this instead.
const keyboardLast = new WeakMap<Document, boolean>()
// Bare modifier/lock keys (e.g. Ctrl/Shift for modified clicks, Alt/Meta for OS window switching) do not flip modality into keyboard focus.
const MODIFIER_KEYS = new Set(["Shift", "Control", "Alt", "Meta", "AltGraph", "CapsLock", "NumLock", "ScrollLock"])

export function watchInputModality(doc: Document) {
  if (keyboardLast.has(doc)) return
  keyboardLast.set(doc, false)
  doc.addEventListener("keydown", event => {
    if (!MODIFIER_KEYS.has((event as KeyboardEvent).key)) keyboardLast.set(doc, true)
  }, { capture: true, passive: true })
  doc.addEventListener("pointerdown", () => keyboardLast.set(doc, false), { capture: true, passive: true })
}

/**
 * A key pressed in another document (the mirrored page's iframe) never reaches the shell's listener, so whoever moves focus to the
 * shell on that key says so here, before the focus moves: the field it lands in then shows the keyboard ring.
 */
export function markKeyboardLast(doc: Document): void {
  if (keyboardLast.has(doc)) keyboardLast.set(doc, true)
}

export const keyboardWasLast = (doc: Document) => keyboardLast.get(doc) === true
