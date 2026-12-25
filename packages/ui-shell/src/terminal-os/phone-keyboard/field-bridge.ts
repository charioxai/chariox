// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Chariox-only field bridge:
// - Marks eligible Chariox <input>/<textarea> fields with inputmode="none" so Chromium does NOT
//   open Wayland squeekboard or trigger phoc viewport resize, while keeping hardware keyboards active.
// - Explicitly skips external Kernel Browser surfaces (.kernel-browser-page-surface, [data-browser-tab],
//   [data-browser-region], canvas IME textarea) and dedicated PIN/dialer keypads so external web pages
//   keep the system keyboard (v1 scope).
// - Mutates React controlled inputs synchronously in the same frame via native prototype value setter
//   + setSelectionRange + InputEvent("input").

export type EditableField = HTMLInputElement | HTMLTextAreaElement

const ELIGIBLE_INPUT_TYPES = new Set(["", "text", "search", "email", "url", "password", "tel", "number"])

const EXCLUDED_ANCESTOR_SELECTOR = [
  ".kernel-browser-page-surface",
  "[data-browser-tab]",
  "[data-browser-region]",
  ".screenshot-kernel-browser-surface",
  "[data-room-terminal-screen]",
  ".xterm",
  ".device-lock-screen",
  "[data-phone-dialpad]",
  ".phone-keypad",
  ".sim-unlock-sheet",
  "[data-system-keyboard]",
  "[data-phone-keyboard]",
].join(",")

export function closestModalDialog(node: EventTarget | null): HTMLDialogElement | null {
  let current: Element | null = node && typeof (node as Element).closest === "function" ? (node as Element) : null
  for (let depth = 0; current && depth < 16; depth += 1) {
    const dialog = current.closest("dialog") as HTMLDialogElement | null
    if (dialog) {
      try {
        if (dialog.matches(":modal")) return dialog
      } catch { /* jsdom fallback below */ }
      if (dialog.hasAttribute("open") && dialog.getAttribute("aria-modal") === "true") return dialog
    }
    try {
      current = current.ownerDocument?.defaultView?.frameElement ?? null
    } catch {
      return null
    }
  }
  return null
}

export const ORIG_INPUTMODE_ATTR = "data-chariox-orig-inputmode"

/** Returns true if `node` is a Chariox text field eligible for the in-app keyboard (never external Browser, xterm generic DOM bridge, or dedicated PIN/dialer pads). */
export function isEligibleCharioxField(node: EventTarget | null): node is EditableField {
  if (!node || typeof (node as Element).tagName !== "string") return false
  const el = node as HTMLElement
  const tag = el.tagName.toLowerCase()
  if (tag !== "input" && tag !== "textarea") return false
  const field = el as EditableField
  if (field.disabled || field.readOnly) return false
  if (tag === "input" && !ELIGIBLE_INPUT_TYPES.has((field as HTMLInputElement).type.toLowerCase())) return false
  if (field.classList.contains("xterm-helper-textarea") || field.classList.contains("phone-dial-input")) return false
  if (field.getAttribute("aria-label") === "Browser text input") return false
  if (field.closest(EXCLUDED_ANCESTOR_SELECTOR)) return false
  return true
}

/** Reads the field's original inputMode (before we applied inputmode="none") to choose alpha vs numeric layout. */
export function preferredModeForField(field: EditableField): "alpha" | "numeric" {
  const orig = (field.getAttribute(ORIG_INPUTMODE_ATTR) ?? field.getAttribute("inputmode") ?? "").toLowerCase()
  const type = field.tagName.toLowerCase() === "input" ? (field as HTMLInputElement).type.toLowerCase() : ""
  if (orig === "numeric" || orig === "decimal" || orig === "tel" || type === "tel" || type === "number") {
    return "numeric"
  }
  return "alpha"
}

/** Whether autocorrect and next-letter probability biasing should be disabled for this field. */
export function shouldDisableSmartText(field: EditableField): boolean {
  const orig = (field.getAttribute(ORIG_INPUTMODE_ATTR) ?? field.getAttribute("inputmode") ?? "").toLowerCase()
  const type = field.tagName.toLowerCase() === "input" ? (field as HTMLInputElement).type.toLowerCase() : ""
  if (type === "password" || type === "email" || type === "url" || type === "number" || type === "tel") return true
  if (orig === "url" || orig === "email" || orig === "numeric" || orig === "decimal" || orig === "tel") return true
  if (field.getAttribute("autocorrect") === "off" || field.getAttribute("spellcheck") === "false") return true
  return false
}

const DICTATABLE_INPUT_TYPES = new Set(["", "text", "search", "url"])

/** What the phone keyboard's dictation key slot offers for a Chariox field: "@" on non-dictatable, password, email, numeric, or key fields, "dictate" elsewhere. */
export function dictationKeyForField(field: EditableField): "dictate" | "at" {
  const orig = (field.getAttribute(ORIG_INPUTMODE_ATTR) ?? field.getAttribute("inputmode") ?? "").toLowerCase()
  if (orig === "email" || orig === "numeric" || orig === "decimal" || orig === "tel") return "at"
  if (field.hasAttribute("data-secret-key-input") || field.hasAttribute("data-voice-key") || field.hasAttribute("data-dictation-key")) {
    return "at"
  }
  if (field.hasAttribute("data-dictation-own") && !field.closest(".prompt-bar, [data-messages-compose], .messages-composer, .mail-compose")) {
    return "at"
  }
  if (field.disabled || field.readOnly) return "at"
  if (field.tagName.toLowerCase() === "input") {
    const type = ((field as HTMLInputElement).getAttribute("type") ?? (field as HTMLInputElement).type ?? "text").toLowerCase()
    if (!DICTATABLE_INPUT_TYPES.has(type)) return "at"
  }
  return "dictate"
}

/** Label for the Enter/action key derived from the focused field's actual Enter behavior. */
export function enterLabelForField(field: EditableField): string {
  const hint = (field.getAttribute("enterkeyhint") ?? "").toLowerCase()
  if (hint === "send") return "Send"
  if (hint === "search") return "Go"
  if (hint === "done") return "Done"
  if (hint === "next") return "Next"
  if (field.tagName.toLowerCase() === "input" && (field as HTMLInputElement).type === "search") return "Go"
  return "↵"
}

/** Suppresses Wayland squeekboard on a Chariox field by setting inputmode="none" while remembering the original value. */
export function suppressSystemKeyboard(field: EditableField): void {
  if (!field.hasAttribute(ORIG_INPUTMODE_ATTR)) {
    field.setAttribute(ORIG_INPUTMODE_ATTR, field.getAttribute("inputmode") ?? "")
  }
  if (field.getAttribute("inputmode") !== "none") {
    field.setAttribute("inputmode", "none")
  }
}

/** Restores the original inputmode attribute on teardown. */
export function restoreSystemKeyboard(field: EditableField): void {
  if (!field.hasAttribute(ORIG_INPUTMODE_ATTR)) return
  const orig = field.getAttribute(ORIG_INPUTMODE_ATTR) ?? ""
  field.removeAttribute(ORIG_INPUTMODE_ATTR)
  if (orig) field.setAttribute("inputmode", orig)
  else field.removeAttribute("inputmode")
}

/**
 * Synchronously updates a React controlled <input> or <textarea> value, moves the caret,
 * and dispatches an InputEvent("input") so React 19 updates in the exact same frame (~1 frame scanout).
 */
export function setFieldValueSync(
  field: EditableField,
  nextValue: string,
  nextCaret: number,
  inputType: string,
  data: string | null,
): void {
  const view = field.ownerDocument.defaultView
  const proto = field.tagName.toLowerCase() === "textarea"
    ? view?.HTMLTextAreaElement.prototype ?? HTMLTextAreaElement.prototype
    : view?.HTMLInputElement.prototype ?? HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set
  if (setter) setter.call(field, nextValue)
  else field.value = nextValue

  const clamped = Math.max(0, Math.min(nextValue.length, nextCaret))
  try {
    field.setSelectionRange(clamped, clamped)
  } catch {
    // Inputs like type="number" or "email" in some engines throw on setSelectionRange.
  }

  const InputEventCtor = view?.InputEvent
  const event = typeof InputEventCtor === "function"
    ? new InputEventCtor("input", { bubbles: true, cancelable: false, inputType, data })
    : new (view?.Event ?? Event)("input", { bubbles: true })
  field.dispatchEvent(event)
}

export function getCaretRange(field: EditableField): { readonly start: number; readonly end: number } {
  try {
    const start = field.selectionStart ?? field.value.length
    const end = field.selectionEnd ?? start
    return { start, end }
  } catch {
    return { start: field.value.length, end: field.value.length }
  }
}

/** Inserts text at the current selection/caret, replacing any selected range. */
export function insertTextAtCaret(field: EditableField, text: string): { readonly value: string; readonly caret: number } {
  const { start, end } = getCaretRange(field)
  const cur = field.value
  const nextValue = cur.slice(0, start) + text + cur.slice(end)
  const nextCaret = start + text.length
  setFieldValueSync(field, nextValue, nextCaret, "insertText", text)
  return { value: nextValue, caret: nextCaret }
}

/** Deletes the current selection or one character (or whole word) before the caret. */
export function deleteBeforeCaret(field: EditableField, byWord = false): { readonly value: string; readonly caret: number } {
  const { start, end } = getCaretRange(field)
  const cur = field.value
  if (end > start) {
    const nextValue = cur.slice(0, start) + cur.slice(end)
    setFieldValueSync(field, nextValue, start, "deleteContentBackward", null)
    return { value: nextValue, caret: start }
  }
  if (start === 0) return { value: cur, caret: 0 }
  let nextStart = start - 1
  if (byWord) {
    while (nextStart > 0 && /\s/.test(cur[nextStart]!)) nextStart -= 1
    while (nextStart > 0 && !/\s/.test(cur[nextStart - 1]!)) nextStart -= 1
  }
  const nextValue = cur.slice(0, nextStart) + cur.slice(start)
  setFieldValueSync(field, nextValue, nextStart, "deleteContentBackward", null)
  return { value: nextValue, caret: nextStart }
}

/** Moves the caret horizontally by `delta` characters (used by Spacebar drag cursor control). */
export function moveCaretBy(field: EditableField, delta: number): number {
  const { end } = getCaretRange(field)
  const next = Math.max(0, Math.min(field.value.length, end + delta))
  try {
    field.setSelectionRange(next, next)
  } catch { /* ignore */ }
  return next
}

/**
 * Dispatches an Enter keydown/keyup on the focused field; if not prevented by a custom handler
 * (such as PromptBar's Enter-to-send), inserts a newline in multiline textareas or submits a form.
 */
export function triggerEnterKey(field: EditableField): void {
  const view = field.ownerDocument.defaultView
  const KeyEventCtor = view?.KeyboardEvent ?? KeyboardEvent
  const down = new KeyEventCtor("keydown", { key: "Enter", code: "Enter", bubbles: true, cancelable: true })
  const notPrevented = field.dispatchEvent(down)
  if (notPrevented) {
    if (field.tagName.toLowerCase() === "textarea") {
      insertTextAtCaret(field, "\n")
    } else if (field.form) {
      let submitted = false
      if (typeof field.form.requestSubmit === "function") {
        try { field.form.requestSubmit(); submitted = true } catch { /* jsdom */ }
      }
      if (!submitted) {
        field.form.dispatchEvent(new (view?.Event ?? Event)("submit", { bubbles: true, cancelable: true }))
      }
    }
  }
  field.dispatchEvent(new KeyEventCtor("keyup", { key: "Enter", code: "Enter", bubbles: true, cancelable: true }))
}
