// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const wordChar = /[\p{L}\p{N}_]/u

export function insertDictatedWords(text: string, selection: { readonly start: number; readonly end: number }, words: string): { readonly text: string; readonly cursor: number } {
  let start = selection.start, end = selection.end
  if (start === end && start > 0 && end < text.length && wordChar.test(text[start - 1]!) && wordChar.test(text[end]!)) {
    while (end < text.length && wordChar.test(text[end]!)) end += 1
    start = end
  }
  const before = text.slice(0, start), after = text.slice(end)
  const prefix = before && !/\s$/.test(before) && !/^[.,!?;:)\]}]/.test(words) ? " " : ""
  const suffix = after && !/^[\s.,!?;:)\]}]/.test(after) ? " " : ""
  return { text: `${before}${prefix}${words}${suffix}${after}`, cursor: start + prefix.length + words.length + suffix.length }
}
