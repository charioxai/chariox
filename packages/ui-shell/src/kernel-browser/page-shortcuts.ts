// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Page shortcuts forwarded from the viewer into the Linux Chromium page.
// Chariox's own shortcuts, browser/OS-reserved chords, and native viewer
// editing/clipboard chords stay with their owners.

export type MirrorKeyChord = { readonly kind: "key"; readonly key: string; readonly modifiers: number }

type ShortcutEvent = {
  readonly key: string
  readonly code?: string
  readonly altKey: boolean
  readonly ctrlKey: boolean
  readonly metaKey: boolean
  readonly shiftKey: boolean
  readonly defaultPrevented?: boolean
  readonly isComposing?: boolean
  readonly keyCode?: number
}

const MAC_PLATFORM = /Mac|iPhone|iPad/

// Unshifted primary-modifier chords (Ctrl on PC, Cmd on Mac) owned by web pages/editors.
// Excludes native viewer clipboard/selection (A, C, V, X) and browser/OS reserved keys
// (F, G, H, J, L, N, O, P, Q, R, T, W, 0-9, =/+/-, Space, Tab).
const COMMON_PRIMARY_LETTERS = new Set(["b", "d", "e", "i", "k", "s", "u", "z"])
const PC_ONLY_PRIMARY_LETTERS = new Set(["m"])
const COMMON_PRIMARY_PUNCT = new Set(["/", "\\", ".", "'", ";"])
const PC_ONLY_PRIMARY_PUNCT = new Set(["[", "]", ",", "`"])

// Primary+Shift chords owned by web pages/editors.
// Excludes native paste-plain (V), Chariox capture (S), Mac Chariox shortcuts (K, Enter, Space),
// and browser/OS reserved keys (A, B, C, D, F, G, H, I, J, M, N, O, P, Q, R, T, W, 0-6, Delete, Tab).
const COMMON_SHIFT_LETTERS = new Set(["e", "l", "u", "x", "z"])
const PC_ONLY_SHIFT_LETTERS = new Set(["k"])
const SHIFTED_DIGITS: Readonly<Record<string, string>> = {
  Digit7: "7", Digit8: "8", Digit9: "9",
  "7": "7", "8": "8", "9": "9",
  "&": "7", "*": "8", "(": "9",
}
const SHIFTED_PUNCT: Readonly<Record<string, string>> = {
  Comma: ",", Period: ".",
  ",": ",", ".": ".",
  "<": ",", ">": ".",
}
const CODE_PUNCT: Readonly<Record<string, string>> = {
  Slash: "/", Backslash: "\\", BracketLeft: "[", BracketRight: "]",
  Period: ".", Comma: ",", Backquote: "`", Quote: "'", Semicolon: ";",
}

export function isMacPageShortcutPlatform(platform?: string): boolean {
  const value = platform ?? globalThis.window?.navigator.platform ?? ""
  return MAC_PLATFORM.test(value)
}

/**
 * True for a key of a non-Latin layout (Cyrillic, Greek, ...), where the physical key names the shortcut.
 * A Latin layout's own key is what the person pressed: German Ctrl+- is not Ctrl+/, Dvorak Ctrl+V is not Ctrl+.
 */
function isNonLatinKey(key: string): boolean {
  return [...key].length === 1 && !/[\x20-\x7e]|\p{Script=Latin}/u.test(key)
}

function normalizedLetter(key: string, code?: string): string | null {
  if (/^[a-z]$/i.test(key)) return key.toLowerCase()
  if (!isNonLatinKey(key)) return null
  const fromCode = code?.match(/^Key([A-Z])$/)?.[1]
  return fromCode ? fromCode.toLowerCase() : null
}

/** Control chords a page on a Mac is given as well, beside Cmd: undo, redo, link and send. */
function macControlChord(event: ShortcutEvent): MirrorKeyChord | null {
  const key = event.key.toLowerCase()
  if (key === "z") return { kind: "key", key: "z", modifiers: event.shiftKey ? 10 : 2 }
  if (event.shiftKey) return null
  if (key === "y") return { kind: "key", key: "z", modifiers: 10 }
  if (key === "k") return { kind: "key", key: "k", modifiers: 2 }
  return key === "enter" ? { kind: "key", key: "Enter", modifiers: 2 } : null
}

/**
 * Returns the Linux Chromium key chord for a page shortcut pressed in the viewer,
 * or null if the chord belongs to Chariox, the browser/OS, or native viewer editing.
 */
export function mirrorPageShortcut(event: ShortcutEvent, platform?: string): MirrorKeyChord | null {
  if (event.defaultPrevented || event.isComposing || event.key === "Process" || event.keyCode === 229) return null
  if (event.altKey) return null
  const mac = isMacPageShortcutPlatform(platform)
  const primary = mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey
  if (!primary) return mac && event.ctrlKey && !event.metaKey ? macControlChord(event) : null

  const letter = normalizedLetter(event.key, event.code)
  if (!event.shiftKey) {
    if (!mac && letter === "y") return { kind: "key", key: "z", modifiers: 10 }
    if (letter && (COMMON_PRIMARY_LETTERS.has(letter) || (!mac && PC_ONLY_PRIMARY_LETTERS.has(letter)))) {
      return { kind: "key", key: letter, modifiers: 2 }
    }
    if (event.key === "Enter") return { kind: "key", key: "Enter", modifiers: 2 }
    const punct = COMMON_PRIMARY_PUNCT.has(event.key) || (!mac && PC_ONLY_PRIMARY_PUNCT.has(event.key))
      ? event.key
      : event.code && isNonLatinKey(event.key) ? CODE_PUNCT[event.code] : undefined
    if (punct && (COMMON_PRIMARY_PUNCT.has(punct) || (!mac && PC_ONLY_PRIMARY_PUNCT.has(punct)))) {
      return { kind: "key", key: punct, modifiers: 2 }
    }
    return null
  }

  if (letter && (COMMON_SHIFT_LETTERS.has(letter) || (!mac && PC_ONLY_SHIFT_LETTERS.has(letter)))) {
    return { kind: "key", key: letter, modifiers: 10 }
  }
  if (letter) return null
  if (!mac && event.key === "Enter") return { kind: "key", key: "Enter", modifiers: 10 }
  const digit = (event.code ? SHIFTED_DIGITS[event.code] : undefined) ?? SHIFTED_DIGITS[event.key]
  if (digit) return { kind: "key", key: digit, modifiers: 10 }
  const punct = SHIFTED_PUNCT[event.key] ?? (event.code ? SHIFTED_PUNCT[event.code] : undefined)
  if (punct) return { kind: "key", key: punct, modifiers: 10 }
  return null
}

/** Encodes a Linux Chromium page chord as the named mirror key string accepted by the kernel. */
export function mirrorChordKey(chord: { readonly key: string; readonly modifiers: number }): string {
  const token = /^[a-z]$/i.test(chord.key) ? chord.key.toUpperCase() : chord.key
  return chord.modifiers & 8 ? `Ctrl+Shift+${token}` : `Ctrl+${token}`
}
