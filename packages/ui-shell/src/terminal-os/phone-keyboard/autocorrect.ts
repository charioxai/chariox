// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lightweight EN/ES last-word autocorrect with easy one-tap undo.
// Supports QWERTY-adjacency-weighted typo fixes, unambiguous Spanish accent restoration,
// accidental 'n'/'b'/'v'/'c'-instead-of-space split recovery (e.g. "handlenthat" -> "handle that"),
// and session-scoped rejection so undoing an autocorrect never re-corrects that word.

import { keyDistance, type KeyboardLang } from "./layouts.js"
import { EN_DIRECT_FIX, ES_ACCENT_RESTORE, foldAccents, getLangModel } from "./lm-en-es.js"

export interface AutocorrectResult {
  readonly original: string
  readonly replacement: string
  /** Start offset (inclusive) of the replaced word in the full text. */
  readonly start: number
  /** End offset (exclusive) of the original word before the trailing delimiter. */
  readonly end: number
  /** Trailing delimiter inserted right after the word (e.g. " ", ".", ","). */
  readonly delimiter: string
}

/** Where one typed character's tap landed, from the keyboard's hit resolver. */
export interface TapEvidence {
  /** The character the keyboard committed for this tap. */
  readonly char: string
  /**
   * Other keys ("a".."z", "ñ", " ") the tap could plausibly have meant. Empty when the tap landed
   * near its key's centre; null when unknown (not typed by a tap on the in-app keyboard).
   */
  readonly alternatives: readonly string[] | null
}

/**
 * Per-character limits on what a correction may change, aligned to the typed word. null at a
 * position means no tap evidence (anything goes); a Set holds the only letters that character
 * may become, and an empty Set locks it (a centred tap on that exact key).
 */
type TapConstraints = readonly (ReadonlySet<string> | null)[]

/**
 * Aligns tap evidence with the last characters of `word` (earlier characters were typed before the
 * keyboard tracked them, or pasted). Returns null when the evidence does not describe this word.
 */
function alignTapEvidence(word: string, taps: readonly TapEvidence[] | null | undefined): TapConstraints | null {
  if (!taps?.length || taps.length > word.length) return null
  const folded = foldAccents(word)
  const offset = word.length - taps.length
  const out: (ReadonlySet<string> | null)[] = new Array(offset).fill(null)
  for (let i = 0; i < taps.length; i++) {
    const tap = taps[i]!
    if (foldAccents(tap.char) !== folded[offset + i]) return null
    out.push(tap.alternatives ? new Set(tap.alternatives.map(foldAccents)) : null)
  }
  return out
}

export interface AutocorrectUndoState {
  readonly original: string
  readonly replacement: string
  /** Start offset of the replacement in the field value. */
  readonly start: number
  /** End offset immediately after replacement + delimiter. */
  readonly endAfterDelimiter: number
  readonly delimiter: string
}

/** Matches tokens that look like code, identifiers, paths, or acronyms and must NEVER be autocorrected. */
export function isCodeOrLiteralToken(word: string): boolean {
  if (word.length <= 1) return true
  if (/[\d_\-/@\\:#$%^&*+=<>[\]{}|~]/.test(word)) return true
  // Internal uppercase (camelCase / PascalCase / ALLCAPS >= 2 chars)
  if (/^[A-ZÑÁÉÍÓÚÜ]{2,}$/.test(word)) return true
  if (/[a-zñáéíóúü][A-ZÑÁÉÍÓÚÜ]/.test(word)) return true
  return false
}

/** Preserves initial capitalization (e.g. "Teh" -> "The") or all-caps when applying a correction. */
function matchCase(original: string, target: string): string {
  if (!original || !target) return target
  if (target === "I'm" || target === "I've" || target === "I") return target
  if (original[0] === original[0]!.toUpperCase() && original[0] !== original[0]!.toLowerCase()) {
    return target[0]!.toUpperCase() + target.slice(1)
  }
  return target
}

/**
 * Keyboard-geometry-weighted Damerau-Levenshtein distance.
 * Adjacent QWERTY substitutions (dist <= 1.25) cost 0.48; adjacent transpositions cost 0.52;
 * other edits cost 1.0. Aborts early once row minimum exceeds maxCost.
 * With `constraints` (aligned to `a`), a character may only be substituted by one of its tap's
 * alternatives, and a locked (centred-tap) character is never substituted, deleted or transposed.
 */
export function qwertyEditDistance(a: string, b: string, maxCost = 1.65, constraints?: TapConstraints | null): number {
  const m = a.length
  const n = b.length
  if (Math.abs(m - n) > 2) return maxCost + 1
  if (a === b) return 0

  const dp: number[][] = Array.from({ length: m + 1 }, () => new Array<number>(n + 1).fill(0))
  // Deleting a prefix of `a` is barred once it would delete a locked (centred-tap) character.
  for (let i = 1; i <= m; i++) dp[i]![0] = constraints?.[i - 1]?.size === 0 ? Infinity : dp[i - 1]![0]! + 1
  for (let j = 0; j <= n; j++) dp[0]![j] = j

  for (let i = 1; i <= m; i++) {
    let rowMin = Infinity
    const ca = a[i - 1]!
    const allowed = constraints?.[i - 1] ?? null
    const locked = allowed !== null && allowed.size === 0
    for (let j = 1; j <= n; j++) {
      const cb = b[j - 1]!
      let subCost = 0
      if (ca !== cb) {
        const dist = keyDistance(ca, cb)
        subCost = allowed && !allowed.has(cb) ? Infinity : dist <= 1.25 ? 0.48 : dist <= 1.75 ? 0.78 : 1.0
      }
      let best = Math.min(
        locked ? Infinity : dp[i - 1]![j]! + 1.0, // deletion
        dp[i]![j - 1]! + 1.0, // insertion
        dp[i - 1]![j - 1]! + subCost, // substitution
      )
      const prevLocked = constraints?.[i - 2]?.size === 0
      if (i > 1 && j > 1 && !locked && !prevLocked && ca === b[j - 2] && a[i - 2] === cb) {
        best = Math.min(best, dp[i - 2]![j - 2]! + 0.52) // transposition
      }
      dp[i]![j] = best
      if (best < rowMin) rowMin = best
    }
    if (rowMin > maxCost) return maxCost + 1
  }
  return dp[m]![n]!
}

const SPACE_NEIGHBORS = new Set(["n", "b", "v", "c", "m"])

/**
 * Checks whether an unknown concatenated token like "handlenthat" or "innthe" was caused by
 * accidentally hitting a spacebar neighbor ('n','b','v','c','m') instead of Space between two
 * valid dictionary words.
 */
function trySpaceSplitRecovery(lower: string, lang: KeyboardLang, constraints: TapConstraints | null): string | null {
  if (lower.length < 5 || lower.length > 22) return null
  const model = getLangModel(lang)
  let bestSplit: string | null = null
  let bestScore = -1

  for (let i = 2; i <= lower.length - 3; i++) {
    const ch = lower[i]!
    if (!SPACE_NEIGHBORS.has(ch)) continue
    // Only split where that tap could have been meant for Space.
    const allowed = constraints?.[i]
    if (allowed && !allowed.has(" ")) continue
    const left = lower.slice(0, i)
    const right = lower.slice(i + 1)
    if (left.length < 2 || right.length < 2) continue
    const wl = model.words.get(left) ?? model.words.get(model.folded.get(left) ?? "")
    const wr = model.words.get(right) ?? model.words.get(model.folded.get(right) ?? "")
    if (!wl || !wr) continue
    const score = wl + wr
    if (score > bestScore) {
      bestScore = score
      const leftCanon = model.folded.get(left) ?? left
      const rightCanon = model.folded.get(right) ?? right
      bestSplit = `${leftCanon} ${rightCanon}`
    }
  }
  return bestSplit
}

/**
 * Extracts the active word immediately preceding `caret` in `text`.
 */
export function extractWordBeforeCaret(text: string, caret: number): { readonly word: string; readonly start: number; readonly end: number } {
  const safeCaret = Math.max(0, Math.min(text.length, caret))
  let start = safeCaret
  while (start > 0 && /[A-Za-zÀ-ÖØ-öø-ÿñÑ0-9_'\-/]/.test(text[start - 1]!)) {
    start -= 1
  }
  return { word: text.slice(start, safeCaret), start, end: safeCaret }
}

/**
 * Computes a conservative autocorrect candidate for `word` in `lang`, or `null` if the word
 * is already valid, rejected by the user, code-like, or has no confident match.
 * `taps` (one per typed character, oldest first) limits corrections to keys the finger could
 * have hit: when every tap landed near its key's centre the typed word is kept, even if the
 * small built-in vocabulary does not know it (e.g. "fox" must never become "fix").
 */
export function resolveAutocorrect(
  word: string,
  lang: KeyboardLang,
  rejected?: ReadonlySet<string>,
  taps?: readonly TapEvidence[] | null,
): string | null {
  if (!word || isCodeOrLiteralToken(word)) return null
  const lower = word.toLowerCase()
  if (rejected?.has(lower)) return null

  const model = getLangModel(lang)

  // 1. Direct unambiguous fixes (Spanish accents / English contractions & common transpositions).
  if (lang === "es") {
    const accented = ES_ACCENT_RESTORE[lower]
    if (accented && accented !== lower) return matchCase(word, accented)
  } else {
    const direct = EN_DIRECT_FIX[lower]
    if (direct && direct.toLowerCase() !== lower) return matchCase(word, direct)
  }

  // 2. If the word is already a known word in either active language (or folded Spanish), leave it alone.
  if (model.words.has(lower)) return null

  // Centred taps on every key: the user typed exactly this word.
  const constraints = alignTapEvidence(word, taps)
  if (constraints && constraints.every(c => c !== null && c.size === 0)) return null

  // 3. Spacebar-neighbor split recovery (e.g. "handlenthat" -> "handle that").
  const split = trySpaceSplitRecovery(lower, lang, constraints)
  if (split) return matchCase(word, split)

  // 4. Conservative QWERTY-weighted edit distance search over the vocabulary.
  if (lower.length < 3) return null
  const foldedLower = foldAccents(lower)
  const maxCost = lower.length <= 4 ? 0.65 : 1.15
  let bestWord: string | null = null
  let bestRankScore = Infinity

  for (const [candidate, freq] of model.words) {
    if (Math.abs(candidate.length - lower.length) > 1) continue
    const foldedCand = foldAccents(candidate)
    if (foldedCand[0] !== foldedLower[0] && keyDistance(foldedCand[0]!, foldedLower[0]!) > 1.25) continue
    const dist = qwertyEditDistance(foldedLower, foldedCand, maxCost, constraints)
    if (dist <= maxCost) {
      // Lower rankScore wins: prioritize tiny QWERTY distance, breaking ties by word frequency.
      const rankScore = dist - Math.min(0.22, Math.log10(freq + 1) * 0.08)
      if (rankScore < bestRankScore) {
        bestRankScore = rankScore
        bestWord = candidate
      }
    }
  }

  if (!bestWord || bestWord === lower) return null
  return matchCase(word, bestWord)
}

/**
 * Returns up to `limit` live word completions/corrections for the thin suggestion strip.
 */
export function suggestWords(prefix: string, lang: KeyboardLang, limit = 3): readonly string[] {
  if (!prefix || prefix.length < 2 || isCodeOrLiteralToken(prefix)) return []
  const lower = prefix.toLowerCase()
  const folded = foldAccents(lower)
  const model = getLangModel(lang)
  const results: string[] = []
  const seen = new Set<string>()

  // Include direct fix / accent restoration first if applicable.
  const direct = lang === "es" ? ES_ACCENT_RESTORE[lower] : EN_DIRECT_FIX[lower]
  if (direct && direct.toLowerCase() !== lower) {
    const cased = matchCase(prefix, direct)
    results.push(cased)
    seen.add(cased.toLowerCase())
  }

  // Exact prefix completions ordered by corpus frequency.
  for (const word of model.wordList) {
    if (results.length >= limit) break
    const f = foldAccents(word)
    if (f.startsWith(folded) && word !== lower && !seen.has(word)) {
      results.push(matchCase(prefix, word))
      seen.add(word)
    }
  }

  // If no prefix completion matched, surface a typo correction candidate.
  if (results.length === 0 && lower.length >= 3) {
    const fix = resolveAutocorrect(prefix, lang)
    if (fix && !seen.has(fix.toLowerCase())) results.push(fix)
  }

  return results.slice(0, limit)
}

/**
 * Applies a one-tap autocorrect undo when the caret is right after `undo.endAfterDelimiter`,
 * restoring the original typed word cleanly.
 */
export function applyAutocorrectUndo(
  text: string,
  caret: number,
  undo: AutocorrectUndoState,
  keepDelimiter: boolean,
): { readonly nextText: string; readonly nextCaret: number } | null {
  if (caret !== undo.endAfterDelimiter) return null
  const expected = undo.replacement + undo.delimiter
  if (text.slice(undo.start, undo.endAfterDelimiter) !== expected) return null
  const restored = keepDelimiter ? undo.original + undo.delimiter : undo.original
  const nextText = text.slice(0, undo.start) + restored + text.slice(undo.endAfterDelimiter)
  return { nextText, nextCaret: undo.start + restored.length }
}
