// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Large-key EN/ES layouts with shared normalized column geometry so the view and hit-zone resolver
// operate on the exact same key rectangles without extra DOM measurements during typing.

export type KeyboardLang = "en" | "es"
export type KeyboardMode = "alpha" | "symbols" | "symbols2" | "numeric"
export type ShiftState = "off" | "once" | "caps"

export type KeyAction =
  | "char"
  | "shift"
  | "backspace"
  | "mode-symbols"
  | "mode-symbols2"
  | "mode-alpha"
  | "lang"
  | "space"
  | "enter"
  | "dictate"
  | "dismiss"

export interface KeySpec {
  readonly id: string
  readonly label: string
  readonly value?: string
  readonly action: KeyAction
  /** Left edge in row-relative units [0..rowUnits]. */
  readonly col: number
  /** Width in row-relative units. */
  readonly span: number
  /** Row index 0..3. */
  readonly row: number
  /** Total columns in this row (typically 10, or 4 for numeric). */
  readonly rowUnits: number
  /** Optional long-press alternate characters (accents, punctuation). */
  readonly accents?: readonly string[]
  /** Whether this key participates in next-letter probability hit-zone expansion. */
  readonly letter?: boolean
}

const ACCENTS: Readonly<Record<string, readonly string[]>> = {
  a: ["á", "à", "ä", "â", "ã", "ª"],
  e: ["é", "è", "ë", "ê"],
  i: ["í", "ì", "ï", "î"],
  o: ["ó", "ò", "ö", "ô", "õ", "º"],
  u: ["ú", "ü", "ù", "û"],
  n: ["ñ"],
  c: ["ç"],
  "?": ["¿"],
  "!": ["¡"],
  ".": ["…", ".com", ".es", ".org"],
  "-": ["—", "–", "_"],
  '"': ["«", "»", "“", "”"],
}

function charRow(chars: readonly string[], row: number, offset = 0, rowUnits = 10): KeySpec[] {
  return chars.map((ch, i) => ({
    id: `r${row}-${ch}`,
    label: ch,
    value: ch,
    action: "char" as const,
    col: offset + i,
    span: 1,
    row,
    rowUnits,
    accents: ACCENTS[ch],
    letter: /^[a-zñ]$/.test(ch),
  }))
}

function buildAlphaRows(lang: KeyboardLang): readonly (readonly KeySpec[])[] {
  const row0 = charRow(["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"], 0, 0, 10)
  // Spanish places ñ directly on row 2 (10 columns); English keeps 9 centered keys with 0.5-col side margins.
  const row1 = lang === "es"
    ? charRow(["a", "s", "d", "f", "g", "h", "j", "k", "l", "ñ"], 1, 0, 10)
    : charRow(["a", "s", "d", "f", "g", "h", "j", "k", "l"], 1, 0.5, 10)
  const row2: KeySpec[] = [
    { id: "shift", label: "⇧", action: "shift", col: 0, span: 1.5, row: 2, rowUnits: 10 },
    ...charRow(["z", "x", "c", "v", "b", "n", "m"], 2, 1.5, 10),
    { id: "backspace", label: "⌫", action: "backspace", col: 8.5, span: 1.5, row: 2, rowUnits: 10 },
  ]
  // Extra-wide Spacebar spanning 5.05 columns (50.5% width, covering directly beneath c, v, b, and n)
  // so right-thumb space taps under 'n'/'b' never spill onto '.' or 'n'.
  const row3: KeySpec[] = [
    { id: "mode-symbols", label: "123", action: "mode-symbols", col: 0, span: 1.35, row: 3, rowUnits: 10 },
    { id: "lang", label: lang === "es" ? "ES" : "EN", action: "lang", col: 1.35, span: 1.0, row: 3, rowUnits: 10 },
    { id: "space", label: lang === "es" ? "espacio" : "space", value: " ", action: "space", col: 2.35, span: 5.05, row: 3, rowUnits: 10 },
    { id: "dot", label: ".", value: ".", action: "char", col: 7.4, span: 0.75, row: 3, rowUnits: 10, accents: ACCENTS["."] },
    { id: "dictate", label: "mic", action: "dictate", col: 8.15, span: 0.75, row: 3, rowUnits: 10 },
    { id: "enter", label: "↵", action: "enter", col: 8.9, span: 1.1, row: 3, rowUnits: 10 },
  ]
  return [row0, row1, row2, row3]
}

const SYMBOLS_ROW0 = charRow(["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"], 0, 0, 10)
const SYMBOLS_ROW1 = charRow(["-", "/", ":", ";", "(", ")", "€", "&", "@", '"'], 1, 0, 10)

function buildSymbolsRows(lang: KeyboardLang): readonly (readonly KeySpec[])[] {
  const row2: KeySpec[] = [
    { id: "mode-symbols2", label: "#+=", action: "mode-symbols2", col: 0, span: 1.5, row: 2, rowUnits: 10 },
    ...charRow(lang === "es" ? [".", ",", "¿", "?", "¡", "!", "'"] : [".", ",", "?", "!", "'", "¿", "¡"], 2, 1.5, 10),
    { id: "backspace", label: "⌫", action: "backspace", col: 8.5, span: 1.5, row: 2, rowUnits: 10 },
  ]
  const row3: KeySpec[] = [
    { id: "mode-alpha", label: "ABC", action: "mode-alpha", col: 0, span: 1.5, row: 3, rowUnits: 10 },
    { id: "lang", label: lang === "es" ? "ES" : "EN", action: "lang", col: 1.5, span: 1.0, row: 3, rowUnits: 10 },
    { id: "space", label: lang === "es" ? "espacio" : "space", value: " ", action: "space", col: 2.5, span: 4.9, row: 3, rowUnits: 10 },
    { id: "comma", label: ",", value: ",", action: "char", col: 7.4, span: 1.0, row: 3, rowUnits: 10 },
    { id: "enter", label: "↵", action: "enter", col: 8.4, span: 1.6, row: 3, rowUnits: 10 },
  ]
  return [SYMBOLS_ROW0, SYMBOLS_ROW1, row2, row3]
}

const SYMBOLS2_ROW0 = charRow(["[", "]", "{", "}", "#", "%", "^", "*", "+", "="], 0, 0, 10)
const SYMBOLS2_ROW1 = charRow(["_", "\\", "|", "~", "<", ">", "$", "£", "¥", "•"], 1, 0, 10)

function buildSymbols2Rows(lang: KeyboardLang): readonly (readonly KeySpec[])[] {
  const row2: KeySpec[] = [
    { id: "mode-symbols", label: "123", action: "mode-symbols", col: 0, span: 1.5, row: 2, rowUnits: 10 },
    ...charRow([".", ",", "?", "!", "'", "`", "~"], 2, 1.5, 10),
    { id: "backspace", label: "⌫", action: "backspace", col: 8.5, span: 1.5, row: 2, rowUnits: 10 },
  ]
  const row3: KeySpec[] = [
    { id: "mode-alpha", label: "ABC", action: "mode-alpha", col: 0, span: 1.5, row: 3, rowUnits: 10 },
    { id: "lang", label: lang === "es" ? "ES" : "EN", action: "lang", col: 1.5, span: 1.0, row: 3, rowUnits: 10 },
    { id: "space", label: lang === "es" ? "espacio" : "space", value: " ", action: "space", col: 2.5, span: 4.9, row: 3, rowUnits: 10 },
    { id: "slash", label: "/", value: "/", action: "char", col: 7.4, span: 1.0, row: 3, rowUnits: 10 },
    { id: "enter", label: "↵", action: "enter", col: 8.4, span: 1.6, row: 3, rowUnits: 10 },
  ]
  return [SYMBOLS2_ROW0, SYMBOLS2_ROW1, row2, row3]
}

const NUMERIC_ROWS: readonly (readonly KeySpec[])[] = [
  [
    ...charRow(["1", "2", "3"], 0, 0, 4),
    { id: "backspace", label: "⌫", action: "backspace", col: 3, span: 1, row: 0, rowUnits: 4 },
  ],
  [
    ...charRow(["4", "5", "6"], 1, 0, 4),
    { id: "slash", label: "/", value: "/", action: "char", col: 3, span: 1, row: 1, rowUnits: 4, accents: ["-", ":"] },
  ],
  [
    ...charRow(["7", "8", "9"], 2, 0, 4),
    { id: "dot", label: ".", value: ".", action: "char", col: 3, span: 1, row: 2, rowUnits: 4, accents: [",", "+", "*"] },
  ],
  [
    { id: "mode-alpha", label: "ABC", action: "mode-alpha", col: 0, span: 1, row: 3, rowUnits: 4 },
    { id: "r3-0", label: "0", value: "0", action: "char", col: 1, span: 1, row: 3, rowUnits: 4, accents: ["+"] },
    { id: "dash", label: "-", value: "-", action: "char", col: 2, span: 1, row: 3, rowUnits: 4, accents: ["#", "*"] },
    { id: "enter", label: "↵", action: "enter", col: 3, span: 1, row: 3, rowUnits: 4 },
  ],
]

const LAYOUT_CACHE = new Map<string, readonly (readonly KeySpec[])[]>()

export function getLayoutRows(mode: KeyboardMode, lang: KeyboardLang): readonly (readonly KeySpec[])[] {
  const key = `${mode}:${lang}`
  const cached = LAYOUT_CACHE.get(key)
  if (cached) return cached
  const rows = mode === "numeric"
    ? NUMERIC_ROWS
    : mode === "symbols"
      ? buildSymbolsRows(lang)
      : mode === "symbols2"
        ? buildSymbols2Rows(lang)
        : buildAlphaRows(lang)
  LAYOUT_CACHE.set(key, rows)
  return rows
}

/** Normalized center coordinates (col in 0..10, row in 0..3) for QWERTY proximity scoring in autocorrect. */
const KEY_POSITIONS = new Map<string, { readonly x: number; readonly y: number }>()
for (const lang of ["en", "es"] as const) {
  for (const row of buildAlphaRows(lang)) {
    for (const key of row) {
      if (key.value && !KEY_POSITIONS.has(key.value)) {
        KEY_POSITIONS.set(key.value, { x: key.col + key.span / 2, y: key.row + 0.5 })
      }
    }
  }
}

export function keyDistance(a: string, b: string): number {
  const pa = KEY_POSITIONS.get(a.toLowerCase())
  const pb = KEY_POSITIONS.get(b.toLowerCase())
  if (!pa || !pb) return 2.5
  return Math.hypot(pa.x - pb.x, (pa.y - pb.y) * 1.15)
}
