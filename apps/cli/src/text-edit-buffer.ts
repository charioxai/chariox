// Pure text editing for dialogs that own raw key events (the Environment dialog fields).
export type TextBuffer = { readonly text: string; readonly cursor: number }

export type EditKey = {
  readonly name: string
  readonly sequence?: string | undefined
  readonly ctrl?: boolean | undefined
  readonly meta?: boolean | undefined
  readonly alt?: boolean | undefined
  readonly super?: boolean | undefined
  readonly shift?: boolean | undefined
}

// Pasted text may carry CRLF or terminal control bytes; only newlines and tabs are text.
function isDisallowedControlCode(code: number): boolean {
  return (code <= 0x08)
    || (code >= 0x0b && code <= 0x1f)
    || code === 0x7f
    || (code >= 0x80 && code <= 0x9f)
}

function hasDisallowedControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    if (isDisallowedControlCode(value.charCodeAt(i))) return true
  }
  return false
}

function stripDisallowedControlChars(value: string): string {
  let out = ""
  for (let i = 0; i < value.length; i += 1) {
    if (!isDisallowedControlCode(value.charCodeAt(i))) {
      out += value[i]
    }
  }
  return out
}

function clampCursor(text: string, cursor: number): number {
  if (!Number.isFinite(cursor) || cursor <= 0) return 0
  const whole = Math.floor(cursor)
  return whole >= text.length ? text.length : whole
}

export function cleanPastedText(text: string, multiline: boolean): string {
  const unified = stripDisallowedControlChars(text.replace(/\r\n?/gu, "\n"))
  return multiline ? unified : unified.replace(/\n/gu, "")
}

export function bufferAtEnd(text: string): TextBuffer {
  return { text, cursor: text.length }
}

export function insertText(buffer: TextBuffer, inserted: string): TextBuffer {
  const cursor = clampCursor(buffer.text, buffer.cursor)
  return {
    text: buffer.text.slice(0, cursor) + inserted + buffer.text.slice(cursor),
    cursor: cursor + inserted.length,
  }
}

function previousBoundary(text: string, rawCursor: number): number {
  const cursor = clampCursor(text, rawCursor)
  if (cursor <= 0) return 0
  const low = text.charCodeAt(cursor - 1)
  const high = cursor >= 2 ? text.charCodeAt(cursor - 2) : 0
  return low >= 0xdc00 && low <= 0xdfff && high >= 0xd800 && high <= 0xdbff ? cursor - 2 : cursor - 1
}

function nextBoundary(text: string, rawCursor: number): number {
  const cursor = clampCursor(text, rawCursor)
  if (cursor >= text.length) return text.length
  const high = text.charCodeAt(cursor)
  const low = cursor + 1 < text.length ? text.charCodeAt(cursor + 1) : 0
  return high >= 0xd800 && high <= 0xdbff && low >= 0xdc00 && low <= 0xdfff ? cursor + 2 : cursor + 1
}

function lineStart(text: string, rawCursor: number): number {
  const cursor = clampCursor(text, rawCursor)
  return text.lastIndexOf("\n", cursor - 1) + 1
}

function lineEnd(text: string, rawCursor: number): number {
  const cursor = clampCursor(text, rawCursor)
  const end = text.indexOf("\n", cursor)
  return end === -1 ? text.length : end
}

function moveVertically(buffer: TextBuffer, direction: -1 | 1): TextBuffer {
  const text = buffer.text
  const cursor = clampCursor(text, buffer.cursor)
  const start = lineStart(text, cursor)
  const column = cursor - start
  if (direction === -1) {
    if (start === 0) return { text, cursor: 0 }
    const previousStart = lineStart(text, start - 1)
    return { text, cursor: Math.min(previousStart + column, start - 1) }
  }
  const end = lineEnd(text, cursor)
  if (end === text.length) return { text, cursor: text.length }
  const nextStart = end + 1
  return { text, cursor: Math.min(nextStart + column, lineEnd(text, nextStart)) }
}

/** The text a key press types, or "" for keys that do not type. */
export function typedText(key: EditKey): string {
  if (key.ctrl || key.meta || key.alt || key.super) return ""
  if (key.sequence) {
    return hasDisallowedControlChar(key.sequence) || /[\n\r\t]/u.test(key.sequence) ? "" : key.sequence
  }
  if (key.name === "space") return " "
  if (Array.from(key.name).length !== 1 || hasDisallowedControlChar(key.name)) return ""
  return key.shift ? key.name.toLocaleUpperCase() : key.name
}

/** Applies one key to the buffer; null when the key does not edit. */
export function applyEditKey(buffer: TextBuffer, key: EditKey, multiline: boolean): TextBuffer | null {
  const cursor = clampCursor(buffer.text, buffer.cursor)
  const normalized: TextBuffer = cursor === buffer.cursor ? buffer : { text: buffer.text, cursor }
  if (!key.ctrl && !key.meta && !key.alt && !key.super) {
    switch (key.name) {
      case "left": return { text: normalized.text, cursor: previousBoundary(normalized.text, normalized.cursor) }
      case "right": return { text: normalized.text, cursor: nextBoundary(normalized.text, normalized.cursor) }
      case "up": return multiline ? moveVertically(normalized, -1) : { text: normalized.text, cursor: 0 }
      case "down": return multiline ? moveVertically(normalized, 1) : { text: normalized.text, cursor: normalized.text.length }
      case "home": return { text: normalized.text, cursor: lineStart(normalized.text, normalized.cursor) }
      case "end": return { text: normalized.text, cursor: lineEnd(normalized.text, normalized.cursor) }
      case "backspace": {
        const from = previousBoundary(normalized.text, normalized.cursor)
        return { text: normalized.text.slice(0, from) + normalized.text.slice(normalized.cursor), cursor: from }
      }
      case "delete": {
        const to = nextBoundary(normalized.text, normalized.cursor)
        return { text: normalized.text.slice(0, normalized.cursor) + normalized.text.slice(to), cursor: normalized.cursor }
      }
      case "return":
      case "enter":
        return multiline ? insertText(normalized, "\n") : null
      case "tab":
        return multiline ? insertText(normalized, "\t") : null
    }
  }
  const typed = typedText(key)
  return typed ? insertText(normalized, typed) : null
}
